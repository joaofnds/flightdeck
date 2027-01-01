//! Whether the app of a bundle's identity runs on this Mac, read from outside it. The app users
//! install takes no commands, so this asks macOS and launchd about it and reads its recording,
//! and starts, writes and changes nothing.
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use core_foundation::array::CFArray as PlistArray;
use core_foundation::base::{CFType as PlistValue, TCFType};
use core_foundation::bundle::CFBundle;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary as PlistDictionary;
use core_foundation::propertylist::{CFPropertyList, create_with_data, kCFPropertyListImmutable};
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
    let plist = folder.join(format!("{identifier}.plist"));
    let held = Launchctl::new()
        .holds(&label)
        .map_err(|error| error.to_string())?;
    let files = report_files(&plist)?;
    // Only the app users install records into their own folder unasked.
    let own = (identifier == RELEASE_IDENTIFIER).then(|| folder.join("recording"));
    let recording = match files.or(own) {
        Some(files) => report_recording(&files)?,
        None => Value::Null,
    };

    Ok(json!({
        "identifier": identifier,
        "launchd_holds": held,
        "apps": report_apps(identifier)?,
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

/// Each running copy of the app, with the bundle it runs from and its windows on the screen.
fn report_apps(identifier: &str) -> Result<Vec<Value>, String> {
    let identifier = NSString::from_str(identifier);
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&identifier);
    let apps = running.iter().map(|app| {
        let pid = app.processIdentifier();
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
    let mut path = [0_u8; PATH_BYTES_MAX];
    let size = u32::try_from(PATH_BYTES_MAX).ok()?;
    // SAFETY: the call writes at most `size` bytes of `path`.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), size) };
    let written = path.get(..usize::try_from(length).ok()?)?;
    let executable = Path::new(std::str::from_utf8(written).ok()?);
    if !executable.exists() {
        return None;
    }
    collector::helpers::bundle_contents(executable)?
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

/// The files the agent's `plist` has it record into. None where there is no plist, or it names
/// none, as an app that records into its user's own.
fn report_files(plist: &Path) -> Result<Option<PathBuf>, String> {
    let bytes = match std::fs::read(plist) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", plist.display())),
    };
    let unread = || format!("{} is no agent's plist", plist.display());
    let program = report_files_program(&bytes).ok_or_else(unread)?;
    let mut words = program.iter().skip_while(|word| *word != "--files");
    Ok(words.nth(1).map(PathBuf::from))
}

/// The program the plist in `bytes` runs, each argument a word.
fn report_files_program(bytes: &[u8]) -> Option<Vec<String>> {
    let data = CFData::from_buffer(bytes);
    let (plist, _) = create_with_data(data, kCFPropertyListImmutable).ok()?;
    // SAFETY: the plist was created for the caller, which owns it.
    let plist = unsafe { CFPropertyList::wrap_under_create_rule(plist) };
    let plist = plist.downcast_into::<PlistDictionary>()?;
    let key = PlistText::from_static_string("ProgramArguments");
    let program = plist.find(key.as_CFTypeRef())?;
    // SAFETY: the dictionary holds the value, which the get rule retains.
    let program = unsafe { PlistValue::wrap_under_get_rule(*program) };
    let program = program.downcast::<PlistArray>()?;
    let words = program.iter().map(|word| {
        // SAFETY: the array holds the value, which the get rule retains.
        let word = unsafe { PlistValue::wrap_under_get_rule(*word) };
        word.downcast::<PlistText>().map(|word| word.to_string())
    });
    words.collect()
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
