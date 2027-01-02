//! The account of the user the app runs as.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;

/// The most bytes the user's account record takes, past which it is refused. macOS's own
/// `sysconf(_SC_GETPW_R_SIZE_MAX)` answers 4,096.
const BYTES_MAX: usize = 16 * 1024;

/// The home folder of the user this process runs as, from the account record, which is where
/// launchd reads the user's jobs and macOS keeps the user's logs, whatever `HOME` says.
pub fn home() -> Result<PathBuf, String> {
    let mut buffer = vec![0_u8; BYTES_MAX];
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
