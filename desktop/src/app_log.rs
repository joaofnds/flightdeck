//! The app's log. macOS discards the standard output and error of an app Launch Services
//! starts, so the app sends them to a file of its own, which it keeps bounded.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::launchd::Label;

#[cfg(test)]
#[path = "app_log_tests.rs"]
mod tests;

/// The most of its log the app keeps. The log lasts across the app's starts, so the app empties
/// it once it has grown past this, at its start and while it runs, which bounds it whatever the
/// number of starts and however long each runs.
pub const BYTES_MAX: u64 = 1024 * 1024;

/// How often the running app bounds its log, so the log holds at most `BYTES_MAX` and what
/// the app writes in one interval.
pub const BOUND_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// The descriptors the app's log is opened on: its standard output and error.
const DESCRIPTORS: [std::ffi::c_int; 2] = [libc::STDOUT_FILENO, libc::STDERR_FILENO];

/// Sends this process's standard output and error to `<label>.log` in `logs`, each only where
/// macOS discards it, as it does for an app Launch Services starts, so a start from a terminal
/// keeps its output there. Says whether either goes to the log now, which is bounded as at every
/// start, so the caller keeps bounding only a log and never a file the user sent the output to.
pub fn open(label: &Label, logs: &Path) -> io::Result<bool> {
    let log = logs.join(format!("{}.log", label.as_str()));
    if !open_descriptors(&log, DESCRIPTORS)? {
        return Ok(false);
    }

    bound()?;
    Ok(true)
}

/// Points each of `descriptors` that discards what is written to it at the file `log`, made where
/// it is not there, and says whether any writes to it now.
fn open_descriptors<const COUNT: usize>(
    log: &Path,
    descriptors: [std::ffi::c_int; COUNT],
) -> io::Result<bool> {
    let discard = std::fs::File::open("/dev/null")?;
    let discard = file_status(discard.as_raw_fd())?;
    let mut opened = false;
    for descriptor in descriptors {
        let status = file_status(descriptor)?;
        let device = status.st_mode & libc::S_IFMT == libc::S_IFCHR;
        if device && status.st_rdev == discard.st_rdev {
            open_descriptor(log, descriptor)?;
            opened = true;
        }
    }
    Ok(opened)
}

/// Points `descriptor` at the file `log`, whose every write lands at its end.
fn open_descriptor(log: &Path, descriptor: std::ffi::c_int) -> io::Result<()> {
    let log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(log)?;
    // SAFETY: dup2 makes `descriptor` open the log's file and touches no memory.
    if unsafe { libc::dup2(log.as_raw_fd(), descriptor) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What the kernel says of the file `descriptor` opens.
fn file_status(descriptor: std::ffi::c_int) -> io::Result<libc::stat> {
    // SAFETY: fstat writes the whole record for a descriptor this process holds.
    unsafe {
        let mut status: libc::stat = std::mem::zeroed();
        if libc::fstat(descriptor, &raw mut status) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status)
    }
}

/// Empties the app's standard output and error where either is a log file longer than
/// `BYTES_MAX`.
fn bound() -> io::Result<()> {
    for descriptor in DESCRIPTORS {
        bound_descriptor(descriptor)?;
    }
    Ok(())
}

/// Bounds the app's log every `BOUND_INTERVAL` while the app runs, since each window the
/// user opens writes to it.
pub fn bound_keep(cx: &gpui::App) {
    bound_keep_descriptors(cx, DESCRIPTORS);
}

/// Bounds the files `descriptors` open every `BOUND_INTERVAL` until one cannot be bounded,
/// which it reports once rather than at every interval.
fn bound_keep_descriptors<const COUNT: usize>(
    cx: &gpui::App,
    descriptors: [std::ffi::c_int; COUNT],
) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            loop {
                executor.timer(BOUND_INTERVAL).await;
                for descriptor in descriptors {
                    if let Err(error) = bound_descriptor(descriptor) {
                        eprintln!("Flightdeck stopped bounding its log: {error}");
                        return;
                    }
                }
            }
        })
        .detach();
}

/// Empties the file `descriptor` opens where it is a regular file longer than `BYTES_MAX`.
fn bound_descriptor(descriptor: std::ffi::c_int) -> io::Result<()> {
    let status = file_status(descriptor)?;
    let regular = status.st_mode & libc::S_IFMT == libc::S_IFREG;
    let length = u64::try_from(status.st_size).map_err(io::Error::other)?;
    if regular && length > BYTES_MAX {
        bound_descriptor_append(descriptor)?;
        // SAFETY: ftruncate changes only the length of the file the descriptor opens.
        if unsafe { libc::ftruncate(descriptor, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Makes every write through `descriptor` land at the end of its file, so a writer goes on at
/// the start of a file emptied under it rather than at the offset it had reached.
fn bound_descriptor_append(descriptor: std::ffi::c_int) -> io::Result<()> {
    // SAFETY: F_GETFL only reads the status flags of the file the descriptor opens.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: F_SETFL changes only the status flags of the file the descriptor opens.
    if unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags | libc::O_APPEND) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
