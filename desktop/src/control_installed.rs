//! Whether the app of a bundle's identity runs on this Mac, read from outside it. The app users
//! install takes no commands, so this asks macOS and launchd about it and reads its recording,
//! and starts, writes and changes nothing.
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use core_foundation::bundle::CFBundle;
use core_foundation::string::CFString as PlistText;
use core_foundation::url::CFURL;
use objc2_app_kit::NSRunningApplication;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowBounds, kCGWindowLayer,
    kCGWindowOwnerPID,
};
use objc2_foundation::NSString;
use recording_files::read::Reader;
use serde_json::{Value, json};

use super::answer;
use crate::agent::launchctl::Launchctl;
use crate::agent::{Label, Launchd, account_home};
use crate::bundle::{BUILD_IDENTIFIER, RELEASE_IDENTIFIER};

#[path = "control_installed_arguments.rs"]
mod arguments;
#[path = "control_installed_listed.rs"]
mod listed;

/// The longest path macOS gives for a process, `PROC_PIDPATHINFO_MAXSIZE`.
const PATH_BYTES_MAX: usize = 4096;

/// Prints what this Mac says of the app `identity` names, `release` or `build`, as one reply.
pub fn run(identity: &str) -> Result<(), String> {
    let identifier = match identity {
        "release" => RELEASE_IDENTIFIER,
        "build" => BUILD_IDENTIFIER,
        other => return Err(format!("--installed takes release or build, not {other:?}")),
    };
    println!("{}", answer(report(identifier)));
    Ok(())
}

fn report(identifier: &str) -> Result<Value, String> {
    let label = Label::parse(identifier)?;
    let folder = account_home()?.join("Library/Application Support/Flightdeck");
    let held = Launchctl::new()
        .holds(&label)
        .map_err(|error| error.to_string())?;
    let apps = report_running(identifier);
    let files = match apps.first() {
        Some(pid) => arguments::files(*pid)?,
        None => None,
    };
    // Only the app users install records into their own folder unasked.
    let own = (identifier == RELEASE_IDENTIFIER).then(|| folder.join("recording"));
    let recording = match files.or(own) {
        Some(files) => report_recording(&files)?,
        None => Value::Null,
    };

    Ok(json!({
        "identifier": identifier,
        "launchd_holds": held,
        "apps": report_apps(&apps)?,
        "listed": report_listed(identifier)?,
        "recording": recording,
    }))
}

/// Each entry Launch Services keeps of the app, which is one for an app that runs and none for
/// one that does not.
fn report_listed(identifier: &str) -> Result<Vec<Value>, String> {
    let listed = listed::listed(identifier)?;
    let entries = listed.iter().map(|entry| {
        json!({
            "pid": entry.pid,
            "ready": entry.ready,
            "exited": entry.exited,
        })
    });
    Ok(entries.collect())
}

/// The process of each running copy of the app. macOS lists an app for a moment after its process
/// ended, as after a crash, which is no running copy.
fn report_running(identifier: &str) -> Vec<i32> {
    let identifier = NSString::from_str(identifier);
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&identifier);
    let listed = running.iter().map(|app| app.processIdentifier());
    listed
        .filter(|pid| report_running_executable(*pid).is_some())
        .collect()
}

/// The executable the process `pid` runs, which macOS gives of none that has ended.
fn report_running_executable(pid: i32) -> Option<PathBuf> {
    let mut path = [0_u8; PATH_BYTES_MAX];
    let size = u32::try_from(PATH_BYTES_MAX).ok()?;
    // SAFETY: the call writes at most `size` bytes of `path`.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), size) };
    let written = path.get(..usize::try_from(length).ok()?)?;
    if written.is_empty() {
        return None;
    }
    Some(PathBuf::from(std::str::from_utf8(written).ok()?))
}

/// Each running copy of the app, with the bundle it runs from and its windows on the screen.
fn report_apps(running: &[i32]) -> Result<Vec<Value>, String> {
    let apps = running.iter().map(|&pid| {
        let bundle = report_apps_bundle(pid);
        Ok(json!({
            "pid": pid,
            "bundle": bundle,
            "version": bundle.as_deref().and_then(version),
            "windows": windows(pid)?,
        }))
    });
    apps.collect()
}

/// The bundle that holds the executable the process `pid` runs. None where the file is gone, as
/// after an upgrade that did not restart the app, whose version the new bundle would misstate.
fn report_apps_bundle(pid: i32) -> Option<PathBuf> {
    let executable = report_running_executable(pid)?;
    if !executable.exists() {
        return None;
    }
    collector::helpers::bundle_contents(&executable)?
        .parent()
        .map(Path::to_owned)
}

fn version(bundle: &Path) -> Option<String> {
    let bundle = CFBundle::new(CFURL::from_path(bundle, true)?)?;
    let info = bundle.info_dictionary();
    let version = info.find(PlistText::from_static_string("CFBundleShortVersionString"))?;
    version
        .downcast::<PlistText>()
        .map(|version| version.to_string())
}

/// The windows of the process `pid` on the desktop that shows now. The menu bar's item is on a
/// layer of its own and is none of them.
fn windows(pid: i32) -> Result<Vec<Value>, String> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let listed = CGWindowListCopyWindowInfo(options, 0).ok_or("macOS lists no windows")?;
    // SAFETY: macOS documents the array's values as dictionaries whose keys are strings.
    let listed: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(listed) };
    let windows = listed.iter().filter_map(|window| {
        // SAFETY: the keys are constants the framework sets before any code runs.
        let (owner_key, layer_key, bounds_key) =
            unsafe { (kCGWindowOwnerPID, kCGWindowLayer, kCGWindowBounds) };
        let owner = window.get(owner_key)?.downcast::<CFNumber>().ok()?;
        let layer = window.get(layer_key)?.downcast::<CFNumber>().ok()?;
        if owner.as_i32() != Some(pid) || layer.as_i32() != Some(0) {
            return None;
        }
        let bounds = window.get(bounds_key)?.downcast::<CFDictionary>().ok()?;
        // SAFETY: a rectangle's dictionary holds its four sides, each a number under its name.
        let bounds = unsafe { bounds.cast_unchecked::<CFString, CFNumber>() };
        let side = |name| bounds.get(&CFString::from_static_str(name))?.as_f64();
        Some(json!({"width": side("Width"), "height": side("Height")}))
    });
    Ok(windows.collect())
}

/// How far the recording at `files` has come, in the seconds since its newest.
fn report_recording(files: &Path) -> Result<Value, String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_err(|error| error.to_string())?.as_secs();
    let newest = Reader::new()
        .newest_second(files, now.strict_add(1))
        .map_err(|error| format!("{}: {error:?}", files.display()))?;
    Ok(json!({
        "path": files,
        "newest_second": newest,
        "age_seconds": newest.map(|newest| now.strict_sub(newest)),
    }))
}

#[cfg(test)]
#[path = "control_installed_tests.rs"]
mod tests;
