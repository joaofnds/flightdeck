//! The directories each test process makes its files in, so that nothing it made stays behind
//! however the process ends: one private to the user in the temporary directory, and one in
//! /private/tmp that every user may enter, for a test that starts a process of another user. The
//! process removes each directory as it exits, whether its tests passed or failed. A process
//! that never exits, killed or aborted, cannot, so the next test process to start removes it:
//! beside each directory is a lock file its process holds
//! until it dies, when the kernel releases it, and a directory whose lock can be taken has no
//! process.
//!
//! A directory goes through these states, and each one a process can be stopped in is one a
//! later sweep ends:
//! - a lock file without its directory, from a process stopped between making the two, which a
//!   sweep removes once no process has the pid in its name, since the kernel makes the file
//!   before it takes the lock, so a process still making it may not hold the lock yet;
//! - the directory beside its held lock, which no sweep touches while its process lives;
//! - the directory, whole or partly removed, beside a lock nobody holds, which a sweep removes
//!   whatever modes the test left on it, the lock file last, so a sweep stopped partway leaves
//!   the same state for the next;
//! - a directory renamed for a reader, `<name>.retained`, which no sweep takes.
//!
//! Removal stays on the directory's own file system, so a disk image a test left attached inside
//! keeps what it holds, and its directory goes at a sweep after the image is detached.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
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
/// What ends the name of a directory's lock file, which sits beside it.
const LOCK_SUFFIX: &str = ".lock";
const RETAINED_SUFFIX: &str = ".retained";
/// Where the enterable directory goes, which every user may enter, as no user's temporary
/// directory is.
const ENTERABLE_PARENT: &str = "/private/tmp";

/// `fcntl.h`'s flags: take an exclusive `flock` as the file opens, and fail rather than wait.
const O_EXLOCK: i32 = 0x20;
const O_NONBLOCK: i32 = 0x4;
const O_NOFOLLOW: i32 = 0x100;
/// `errno.h`'s error for a link `O_NOFOLLOW` refused to follow.
const ELOOP: i32 = 62;
/// `errno.h`'s error for a pid no process has.
const ESRCH: i32 = 3;

/// The entries one removal walks at most, far above what any test's directory holds, so a
/// directory that keeps growing under the walk ends it.
const REMOVAL_ENTRIES_MAX: u64 = 1 << 24;

unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

static DIRECTORY: OnceLock<Held> = OnceLock::new();
static ENTERABLE_DIRECTORY: OnceLock<Held> = OnceLock::new();

/// A directory and the lock that marks its process alive, kept open until the process ends.
struct Held {
    path: PathBuf,
    lock_path: PathBuf,
    _lock: File,
}

/// This process's directory, private to the user, made at the first call after a sweep of what
/// processes killed earlier left.
#[must_use]
pub fn directory() -> &'static Path {
    &DIRECTORY
        .get_or_init(|| held(&std::env::temp_dir(), 0o700, directory_removed))
        .path
}

/// This process's directory that every user may enter, and none but the user may list or
/// change, for what a process of another user must reach by its path. It is made and goes as
/// `directory` does.
#[must_use]
pub fn enterable_directory() -> &'static Path {
    &ENTERABLE_DIRECTORY
        .get_or_init(|| {
            held(
                Path::new(ENTERABLE_PARENT),
                0o711,
                enterable_directory_removed,
            )
        })
        .path
}

/// Removes `path`, a directory of one test in this process's, as that test ends, whatever modes
/// the test left on it. One that stays fails a test that passed. While a failed test unwinds it
/// is reported instead, since a second panic there aborts the process, which loses the first
/// one's words and every test still to run.
pub fn test_directory_removed(path: &Path) {
    let Err(error) = removed(path) else {
        return;
    };
    let report = format!("{} stayed: {error}", path.display());
    if std::thread::panicking() {
        eprintln!("{report}");
    } else {
        panic!("{report}");
    }
}

/// A directory of mode `mode` in `parent`, made after a sweep of what processes killed earlier
/// left there, which `removal` removes as the process exits.
fn held(parent: &Path, mode: u32, removal: extern "C" fn()) -> Held {
    sweep(parent);
    let held = held_made(parent, mode)
        .unwrap_or_else(|error| panic!("no test directory in {}: {error}", parent.display()));
    // SAFETY: `removal` is a function with no arguments, as `atexit` takes.
    let registered = unsafe { atexit(removal) };
    assert!(
        registered == 0,
        "atexit refused: {}",
        io::Error::last_os_error()
    );
    held
}

/// Makes the lock file and takes its lock, then the directory beside it, of mode `mode`
/// whatever the process's umask, so a sweep that finds the lock free and the directory there
/// knows this process has ended.
fn held_made(parent: &Path, mode: u32) -> io::Result<Held> {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let name = format!("{PREFIX}{}-{:x}", std::process::id(), since.as_secs());
    let lock_path = parent.join(format!("{name}{LOCK_SUFFIX}"));
    let lock = lock_created(&lock_path)?;
    let path = parent.join(name);
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    Ok(Held {
        path,
        lock_path,
        _lock: lock,
    })
}

/// Creates the lock file at `path` and takes its lock, waiting while a sweep holds it, since
/// the kernel makes the file before it takes the lock and a sweep may open the file between.
fn lock_created(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_EXLOCK)
        .open(path)
}

extern "C" fn directory_removed() {
    if let Some(held) = DIRECTORY.get() {
        held_removed(held);
    }
}

extern "C" fn enterable_directory_removed() {
    if let Some(held) = ENTERABLE_DIRECTORY.get() {
        held_removed(held);
    }
}

/// Removes a directory of this process as it exits, then its lock file, or renames the
/// directory for a reader when `RETAIN` is set. A directory that stays keeps its lock file, so
/// the next sweep finds it.
fn held_removed(held: &Held) {
    let ended = if std::env::var_os(RETAIN).is_some() {
        let retained = retained_path(&held.path);
        fs::rename(&held.path, &retained).map(|()| format!("retained {}", retained.display()))
    } else {
        removed(&held.path).map(|()| String::new())
    };
    let report = match ended {
        Ok(report) => match fs::remove_file(&held.lock_path) {
            Ok(()) => report,
            Err(error) => format!("{} stayed: {error}", held.lock_path.display()),
        },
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

/// Removes each test directory in `parent` whose lock no process holds, then its lock file.
fn sweep(parent: &Path) {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => panic!("cannot list {}: {error}", parent.display()),
    };
    for entry in entries {
        let lock_path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => panic!("cannot list {}: {error}", parent.display()),
        };
        let Some((path, pid)) = sweep_directory_of(&lock_path) else {
            continue;
        };
        let _lock = match sweep_lock_taken(&lock_path) {
            Ok(Some(lock)) => lock,
            Ok(None) => continue,
            Err(error) => {
                eprintln!("{} passed over: {error}", lock_path.display());
                continue;
            }
        };
        let emptied = match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if sweep_process_running(pid) {
                    continue;
                }
                fs::remove_file(&lock_path)
            }
            _ => match removed(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => fs::remove_file(&lock_path),
            },
        };
        match emptied {
            Ok(()) => {}
            // Another process's sweep took it first.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("{} stayed: {error}", path.display()),
        }
    }
}

/// The directory whose lock file `lock_path` is, and the pid of the process that made it, where
/// it is named as one, `<PREFIX><pid>-<seconds><LOCK_SUFFIX>`.
fn sweep_directory_of(lock_path: &Path) -> Option<(PathBuf, i32)> {
    let name = lock_path.file_name()?.to_str()?.strip_suffix(LOCK_SUFFIX)?;
    let (pid, since) = name.strip_prefix(PREFIX)?.split_once('-')?;
    let digits = |text: &str, radix: u32| {
        !text.is_empty() && text.chars().all(|character| character.is_digit(radix))
    };
    if digits(pid, 10) && digits(since, 16) {
        let pid = pid.parse::<i32>().ok().filter(|pid| *pid > 0)?;
        Some((lock_path.with_file_name(name), pid))
    } else {
        None
    }
}

/// Whether a process may hold `pid`, as it does unless `kill` answers that no process does. A
/// process of another user answers with a refusal, and it still runs.
fn sweep_process_running(pid: i32) -> bool {
    // SAFETY: signal 0 sends nothing and only asks after the process.
    let answer = unsafe { kill(pid, 0) };
    if answer == 0 {
        true
    } else {
        io::Error::last_os_error().raw_os_error() != Some(ESRCH)
    }
}

/// The lock at `lock_path`, taken, or `None` where a process holds it or the entry is no lock
/// file a test process made: a link, a pipe or anything else that is not a plain file.
fn sweep_lock_taken(lock_path: &Path) -> io::Result<Option<File>> {
    let lock = match OpenOptions::new()
        .read(true)
        .custom_flags(O_EXLOCK | O_NONBLOCK | O_NOFOLLOW)
        .open(lock_path)
    {
        Ok(lock) => lock,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::NotFound | io::ErrorKind::Unsupported
            ) || error.raw_os_error() == Some(ELOOP) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if lock.metadata()?.is_file() {
        Ok(Some(lock))
    } else {
        Ok(None)
    }
}

/// Removes the directory at `root` and what it holds on its own file system, giving each
/// directory in it back to its owner first, since a test may leave one it made read-only. What
/// lies on another file system stays, with the directories above it, and the first entry that
/// stayed is the error.
fn removed(root: &Path) -> io::Result<()> {
    let device = fs::symlink_metadata(root)?.dev();
    // Each directory to empty, and each emptied one to remove once what it held is gone.
    let mut pending = vec![(root.to_path_buf(), false)];
    let mut stayed = None;
    for _entry in 0..REMOVAL_ENTRIES_MAX {
        let Some((directory, emptied)) = pending.pop() else {
            return stayed.map_or(Ok(()), Err);
        };
        if emptied {
            removed_entry(fs::remove_dir(&directory), &mut stayed);
            continue;
        }
        let opened = fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
            .and_then(|()| fs::read_dir(&directory));
        let entries = match opened {
            Ok(entries) => entries,
            Err(error) => {
                removed_entry(Err(error), &mut stayed);
                continue;
            }
        };
        pending.push((directory, true));
        for entry in entries {
            let held = entry.and_then(|entry| Ok((entry.path(), entry.metadata()?)));
            match held {
                Ok((path, metadata)) if metadata.is_dir() && metadata.dev() == device => {
                    pending.push((path, false));
                }
                Ok((path, metadata)) if metadata.is_dir() => removed_entry(
                    Err(io::Error::other(format!(
                        "{} is on another file system",
                        path.display()
                    ))),
                    &mut stayed,
                ),
                Ok((path, _)) => removed_entry(fs::remove_file(path), &mut stayed),
                Err(error) => removed_entry(Err(error), &mut stayed),
            }
        }
    }
    Err(io::Error::other(format!(
        "{} holds more than {REMOVAL_ENTRIES_MAX} entries",
        root.display()
    )))
}

/// Keeps the first error of a removal in `stayed`, passing over an entry already gone.
fn removed_entry(removal: io::Result<()>, stayed: &mut Option<io::Error>) {
    match removal {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            if stayed.is_none() {
                *stayed = Some(error);
            }
        }
    }
}

#[cfg(test)]
mod tests;
