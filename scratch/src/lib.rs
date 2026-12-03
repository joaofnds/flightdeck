//! The one directory each test process makes its files in, so that nothing it made stays
//! behind however the process ends. The process removes the directory as it exits, whether its
//! tests passed or failed. A process that never exits, killed or aborted, cannot, so the next
//! test process to start removes it: each directory holds a lock its process keeps until it
//! dies, when the kernel releases it, and a directory whose lock can be taken has no process.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Set in the environment to keep the directory past the process, for a reader of what a test
/// left. The directory is then renamed so that no sweep takes it, and its new name printed.
pub const RETAIN: &str = "FLIGHTDECK_DIAGNOSTIC_RETAIN";

/// The start of each directory's name, `flightdeck-test-<pid>-<seconds>`, the seconds since the
/// epoch in hexadecimal, which no other process with that pid can share, since pids do not come
/// round again within a second. The name is kept short, since a test's Unix socket path in it
/// may hold no more than 104 bytes.
const PREFIX: &str = "flightdeck-test-";
/// What a directory is named while it is made, before it holds its lock, so no sweep meets it
/// unlocked.
const MAKING_SUFFIX: &str = ".making";
const RETAINED_SUFFIX: &str = ".retained";
const LOCK: &str = "lock";

const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;
const EWOULDBLOCK: i32 = 35;

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn flock(fd: i32, operation: i32) -> i32;
}

static DIRECTORY: OnceLock<Held> = OnceLock::new();

/// A directory and the lock that marks its process alive, kept open until the process ends.
struct Held {
    path: PathBuf,
    _lock: File,
}

/// This process's directory, private to the user, made at the first call after a sweep of the
/// directories that processes killed earlier left.
#[must_use]
pub fn directory() -> &'static Path {
    &DIRECTORY
        .get_or_init(|| {
            let parent = std::env::temp_dir();
            sweep(&parent);
            let held = directory_made(&parent).unwrap_or_else(|error| {
                panic!("no test directory in {}: {error}", parent.display())
            });
            // SAFETY: `directory_removed` is a function with no arguments, as `atexit` takes.
            let registered = unsafe { atexit(directory_removed) };
            assert!(
                registered == 0,
                "atexit refused: {}",
                io::Error::last_os_error()
            );
            held
        })
        .path
}

/// Makes the directory under a name no sweep reads, locks it, then gives it its name.
fn directory_made(parent: &Path) -> io::Result<Held> {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let name = format!("{PREFIX}{}-{:x}", std::process::id(), since.as_secs());
    let making = parent.join(format!("{name}{MAKING_SUFFIX}"));
    fs::DirBuilder::new().mode(0o700).create(&making)?;
    let lock = File::create(making.join(LOCK))?;
    // SAFETY: the descriptor is open for the call, since `lock` owns it.
    if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let path = parent.join(name);
    fs::rename(&making, &path)?;
    Ok(Held { path, _lock: lock })
}

/// Removes this process's directory as it exits, or renames it for a reader when `RETAIN` is
/// set.
extern "C" fn directory_removed() {
    let Some(held) = DIRECTORY.get() else {
        return;
    };
    let ended = if std::env::var_os(RETAIN).is_some() {
        let retained = retained_path(&held.path);
        fs::rename(&held.path, &retained).map(|()| format!("retained {}", retained.display()))
    } else {
        fs::remove_dir_all(&held.path).map(|()| String::new())
    };
    let report = match ended {
        Ok(report) => report,
        Err(error) => format!("{} stayed: {error}", held.path.display()),
    };
    if !report.is_empty() {
        // stderr is the ending process's last channel, so a report it refuses is lost, and
        // the next start's sweep still removes a directory that stayed.
        if writeln!(io::stderr(), "{report}").is_err() {}
    }
}

/// Where a retained directory goes.
fn retained_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(RETAINED_SUFFIX);
    PathBuf::from(name)
}

/// Removes each test directory in `parent` whose lock no process holds.
fn sweep(parent: &Path) {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => panic!("cannot list {}: {error}", parent.display()),
    };
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => panic!("cannot list {}: {error}", parent.display()),
        };
        if sweep_named(&path) && sweep_unlocked(&path) {
            match fs::remove_dir_all(&path) {
                Ok(()) => {}
                // Another process's sweep took it first.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => eprintln!("{} stayed: {error}", path.display()),
            }
        }
    }
}

/// Whether `path` is named as a test directory with its lock, `<PREFIX><pid>-<seconds>`.
fn sweep_named(path: &Path) -> bool {
    let Some(rest) = path
        .file_name()
        .and_then(|name| name.to_str()?.strip_prefix(PREFIX))
    else {
        return false;
    };
    let Some((pid, since)) = rest.split_once('-') else {
        return false;
    };
    let digits = |text: &str, radix: u32| {
        !text.is_empty() && text.chars().all(|character| character.is_digit(radix))
    };
    digits(pid, 10) && digits(since, 16)
}

/// Whether the lock of the directory at `path` can be taken, so no process holds it.
fn sweep_unlocked(path: &Path) -> bool {
    let lock = match File::open(path.join(LOCK)) {
        Ok(lock) => lock,
        // Removed by another sweep since it was listed.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
        Err(error) => panic!("cannot open the lock of {}: {error}", path.display()),
    };
    // SAFETY: the descriptor is open for the call, since `lock` owns it.
    if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        return true;
    }
    let error = io::Error::last_os_error();
    assert!(
        error.raw_os_error() == Some(EWOULDBLOCK),
        "cannot lock {}: {error}",
        path.display()
    );
    false
}

#[cfg(test)]
mod tests;
