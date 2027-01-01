//! What the app does with launchd and with its own output. The app is the process macOS starts,
//! and no launchd job keeps it running. An earlier release kept its app running as one, so a start
//! removes what that release left, and a Settings trial still measures the app as a job of its
//! own. See "Running as the app macOS opens" in docs/architecture.md.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[path = "agent_alert.rs"]
pub mod alert;
#[path = "agent_bundle.rs"]
pub mod bundle;
#[cfg(any(test, feature = "automation"))]
#[path = "agent_job.rs"]
pub mod job;
#[path = "agent_launchctl.rs"]
pub mod launchctl;
#[path = "agent_termination.rs"]
pub mod termination;

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;

/// A label launchd knows a job by, which is a bundle's identifier: letters, digits, dots and
/// hyphens, in parts no dot leaves empty, so it is also a file name and part of a launchd
/// target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label(String);

impl Label {
    pub fn parse(text: &str) -> Result<Self, String> {
        let valid = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        let parts_valid = text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(valid));
        if !parts_valid {
            return Err(format!(
                "{text:?} is no bundle identifier to label a job with"
            ));
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// launchd's jobs in the user's graphical session, as `launchctl` reaches them.
pub trait Launchd {
    /// Whether launchd holds a job of `label`, running or not.
    fn holds(&self, label: &Label) -> io::Result<bool>;
    /// Loads the plist at `plist`, whose `RunAtLoad` starts it. Fails where launchd holds a job
    /// of its label already.
    #[cfg(any(test, feature = "automation"))]
    fn bootstrap(&mut self, plist: &Path) -> io::Result<()>;
    /// Stops the job of `label` and unloads it, returning once launchd no longer holds it.
    fn bootout(&mut self, label: &Label) -> io::Result<()>;
    /// Starts the job of `label` where it is not running, and leaves a running one alone.
    #[cfg(any(test, feature = "automation"))]
    fn kickstart(&mut self, label: &Label) -> io::Result<()>;
}

/// Where the plist of the job `label` names is kept in `directory`.
fn plist_path(label: &Label, directory: &Path) -> PathBuf {
    directory.join(format!("{}.plist", label.as_str()))
}

/// Stops and unloads the job labeled `label` and deletes its plist from `directory`, where
/// either is there, so nothing is left for launchd to start.
pub fn unregister(label: &Label, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    if launchd.holds(label)? {
        launchd.bootout(label)?;
    }
    plist_remove(label, directory)
}

/// Removes what an earlier release left for launchd, which kept its app running as a job of
/// `label`: the job, its plist in `agents`, and the plist a release before that left in
/// `login_agents`, where launchd loads one at every login. The login plist goes first, so a job
/// launchd will not unload fails the removal and still never starts the app at a login.
pub fn earlier_remove(
    label: &Label,
    agents: &Path,
    login_agents: &Path,
    launchd: &mut impl Launchd,
) -> io::Result<()> {
    let login_removed = plist_remove(label, login_agents);
    unregister(label, agents, launchd)?;
    login_removed
}

/// Deletes the plist of `label` from `directory`, where it is there.
fn plist_remove(label: &Label, directory: &Path) -> io::Result<()> {
    match std::fs::remove_file(plist_path(label, directory)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The most of its log the app keeps. The log lasts across the app's starts, so the app empties
/// it once it has grown past this, at its start and while it runs, which bounds it whatever the
/// number of starts and however long each runs.
pub const LOG_BYTES_MAX: u64 = 1024 * 1024;

/// How often the running app bounds its log, so the log holds at most `LOG_BYTES_MAX` and what
/// the app writes in one interval.
pub const LOG_BOUND_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// The descriptors the app's log is opened on: its standard output and error.
const LOG_DESCRIPTORS: [std::ffi::c_int; 2] = [libc::STDOUT_FILENO, libc::STDERR_FILENO];

/// Sends this process's standard output and error to `<label>.log` in `logs`, each only where
/// macOS discards it, as it does for an app Launch Services starts, so a start from a terminal
/// keeps its output there. Says whether either goes to the log now, which is bounded as at every
/// start, so the caller keeps bounding only a log and never a file the user sent the output to.
pub fn log_open(label: &Label, logs: &Path) -> io::Result<bool> {
    let log = logs.join(format!("{}.log", label.as_str()));
    if !log_open_descriptors(&log, LOG_DESCRIPTORS)? {
        return Ok(false);
    }

    log_bound()?;
    Ok(true)
}

/// Points each of `descriptors` that discards what is written to it at the file `log`, made where
/// it is not there, and says whether any writes to it now.
fn log_open_descriptors<const COUNT: usize>(
    log: &Path,
    descriptors: [std::ffi::c_int; COUNT],
) -> io::Result<bool> {
    let discard = std::fs::File::open("/dev/null")?;
    let discard = log_status(discard.as_raw_fd())?;
    let mut opened = false;
    for descriptor in descriptors {
        let status = log_status(descriptor)?;
        let device = status.st_mode & libc::S_IFMT == libc::S_IFCHR;
        if device && status.st_rdev == discard.st_rdev {
            log_open_descriptor(log, descriptor)?;
            opened = true;
        }
    }
    Ok(opened)
}

/// Points `descriptor` at the file `log`, whose every write lands at its end.
fn log_open_descriptor(log: &Path, descriptor: std::ffi::c_int) -> io::Result<()> {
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
fn log_status(descriptor: std::ffi::c_int) -> io::Result<libc::stat> {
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
/// `LOG_BYTES_MAX`.
fn log_bound() -> io::Result<()> {
    for descriptor in LOG_DESCRIPTORS {
        log_bound_descriptor(descriptor)?;
    }
    Ok(())
}

/// Bounds the app's log every `LOG_BOUND_INTERVAL` while the app runs, since each window the
/// user opens writes to it.
pub fn log_bound_keep(cx: &gpui::App) {
    log_bound_keep_descriptors(cx, LOG_DESCRIPTORS);
}

/// Bounds the files `descriptors` open every `LOG_BOUND_INTERVAL` until one cannot be bounded,
/// which it reports once rather than at every interval.
fn log_bound_keep_descriptors<const COUNT: usize>(
    cx: &gpui::App,
    descriptors: [std::ffi::c_int; COUNT],
) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            loop {
                executor.timer(LOG_BOUND_INTERVAL).await;
                for descriptor in descriptors {
                    if let Err(error) = log_bound_descriptor(descriptor) {
                        eprintln!("Flightdeck stopped bounding its log: {error}");
                        return;
                    }
                }
            }
        })
        .detach();
}

/// Empties the file `descriptor` opens where it is a regular file longer than `LOG_BYTES_MAX`.
fn log_bound_descriptor(descriptor: std::ffi::c_int) -> io::Result<()> {
    let status = log_status(descriptor)?;
    let regular = status.st_mode & libc::S_IFMT == libc::S_IFREG;
    let length = u64::try_from(status.st_size).map_err(io::Error::other)?;
    if regular && length > LOG_BYTES_MAX {
        log_bound_descriptor_append(descriptor)?;
        // SAFETY: ftruncate changes only the length of the file the descriptor opens.
        if unsafe { libc::ftruncate(descriptor, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Makes every write through `descriptor` land at the end of its file, so a writer goes on at
/// the start of a file emptied under it rather than at the offset it had reached.
fn log_bound_descriptor_append(descriptor: std::ffi::c_int) -> io::Result<()> {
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

/// The most bytes the user's account record takes, past which it is refused. macOS's own
/// `sysconf(_SC_GETPW_R_SIZE_MAX)` answers 4,096.
const ACCOUNT_BYTES_MAX: usize = 16 * 1024;

/// The home folder of the user this process runs as, from the account record, which is where
/// launchd reads the user's agents whatever `HOME` says, as in the sandbox Homebrew runs a
/// cask's steps in.
pub fn account_home() -> Result<PathBuf, String> {
    let mut buffer = vec![0_u8; ACCOUNT_BYTES_MAX];
    // SAFETY: getpwuid_r writes the record into `entry` and its strings into `buffer`, both
    // whole, and `found` points at `entry` or is null.
    let (status, found, entry) = unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let status = libc::getpwuid_r(
            libc::getuid(),
            &raw mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &raw mut found,
        );
        (status, found, entry)
    };
    if status != 0 {
        return Err(format!(
            "Flightdeck cannot read the user's account: {}",
            io::Error::from_raw_os_error(status)
        ));
    }
    if found.is_null() || entry.pw_dir.is_null() {
        return Err("Flightdeck finds no account for the user it runs as".to_owned());
    }
    // SAFETY: a found record's home is a C string in `buffer`, which lives across the copy.
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())))
}
