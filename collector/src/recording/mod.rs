//! What the collector keeps of an older version's recording, `flightdeck.recording`: its
//! identity file, its recorder's control file, through which the app asks that recorder to stop,
//! and its deletion. Beside them are the build's fingerprint and the clocks and boot a tick of
//! the files recording is read at.

mod age;
pub mod child;
pub mod control;
mod delete;
mod format;
#[cfg(test)]
mod legacy_fixture;
mod older_rings;
pub mod private;
mod receipt;
mod tree;
mod upgrade;

pub use upgrade::Upgrade;

/// The fingerprint of the code this collector is built from.
pub const BUILD: u64 = include!(concat!(env!("OUT_DIR"), "/build"));

/// How long a collector may take to finish once asked to stop, after which it is ended, so a
/// collector still finishing lets go of its recording within this many seconds.
pub const STOP_LIMIT_SECONDS: u32 = 150;

use std::ffi::{c_char, c_int, c_void};
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::clock::{self, ObservationTimes, Timebase};
use recording_files::retention::ClockReading;

/// Give both retention clocks the same boot identifier and units.
pub fn retention_reading(timebase: Timebase) -> io::Result<ClockReading> {
    let times = observation_times(timebase)?;
    let session = boot_identity()?;
    Ok(ClockReading {
        boot: (u128::from(session.0[0]) << 64) | u128::from(session.0[1]),
        continuous_ns: times.continuous_ns,
        wall_ns: times.wall_ns,
    })
}

unsafe extern "C" {
    fn getentropy(buffer: *mut c_void, length: usize) -> c_int;
    fn mach_absolute_time() -> u64;
    fn sysctlbyname(
        name: *const c_char,
        output: *mut c_void,
        size: *mut usize,
        input: *mut c_void,
        input_size: usize,
    ) -> c_int;
}

/// An opaque identity, of a recording, a run or a boot, independent of clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity(pub [u64; 2]);

/// Reads a root's identity, whichever version wrote it, which says nothing of whether this version
/// can read its windows or write to it.
pub fn read_identity(root: &Path) -> io::Result<Identity> {
    format::read_identity(root)
}

pub fn random_identity() -> io::Result<Identity> {
    let mut words = [0_u64; 2];
    if unsafe { getentropy(words.as_mut_ptr().cast(), size_of_val(&words)) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if words == [0, 0] {
        return Err(io::Error::other("empty random recording identity"));
    }

    Ok(Identity(words))
}

pub struct IdentityText(Identity);

impl std::fmt::Display for IdentityText {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:016x}{:016x}", self.0.0[0], self.0.0[1])
    }
}

#[must_use]
pub fn identity_text(identity: Identity) -> IdentityText {
    IdentityText(identity)
}

pub fn parse_identity(text: &str) -> io::Result<Identity> {
    if text.len() != 32 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let first = u64::from_str_radix(&text[..16], 16)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let second = u64::from_str_radix(&text[16..], 16)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    Ok(Identity([first, second]))
}

pub fn observation_times(timebase: Timebase) -> io::Result<ObservationTimes> {
    observation_times_at(timebase, SystemTime::now())
}

fn observation_times_at(timebase: Timebase, wall: SystemTime) -> io::Result<ObservationTimes> {
    let wall = wall
        .duration_since(UNIX_EPOCH)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let wall_ns =
        u64::try_from(wall.as_nanos()).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let continuous_ns = timebase.nanoseconds(clock::now())?;
    let awake_ns = timebase.nanoseconds(unsafe { mach_absolute_time() })?;
    Ok(ObservationTimes {
        wall_ns,
        continuous_ns,
        awake_ns,
    })
}

pub fn boot_identity() -> io::Result<Identity> {
    let mut bytes = [0_u8; 64];
    let mut length = bytes.len();
    let result = unsafe {
        sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if length > bytes.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // The UUID's 32 hex digits, its hyphens and the NUL after it left out, gathered in place so
    // the seal thread's read at each pass allocates nothing.
    let mut digits = [0_u8; 32];
    let mut count = 0_usize;
    for &byte in bytes[..length]
        .iter()
        .filter(|&&byte| byte != b'-' && byte != 0)
    {
        if count == digits.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        digits[count] = byte;
        count += 1;
    }
    let text = std::str::from_utf8(&digits[..count])
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    parse_identity(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocator_count::allocator_calls_in;
    use private::create_private_dir;
    use std::time::Duration;

    #[test]
    fn canonical_identity_reads_and_refusals_allocate_nothing() {
        // Goal: every shared disk identity reader uses the same fixed boundary.
        // Method: count reads of the valid 33-byte form and an extra line ending.
        let root =
            scratch::directory().join(format!("flightdeck-identity-fixed-{}", std::process::id()));
        create_private_dir(&root).unwrap();
        private::atomic_write(&root, "identity", b"00000000000000010000000000000002\n").unwrap();

        let valid = allocator_calls_in(|| {
            assert_eq!(Identity([1, 2]), read_identity(&root).unwrap());
        });
        private::atomic_write(&root, "identity", b"00000000000000010000000000000002\n\n").unwrap();
        let refused = allocator_calls_in(|| {
            assert_eq!(
                io::ErrorKind::InvalidData,
                read_identity(&root).unwrap_err().kind()
            );
        });

        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(0, valid);
        assert_eq!(0, refused);
    }

    #[test]
    fn the_boot_identity_reads_without_allocating() {
        // Goal: the seal thread names its boot at every pass, which the collector's memory rule
        // lets allocate nothing.
        // Method: count the allocator calls of a second read, after a first gave the value.
        let first = boot_identity().unwrap();

        let calls = allocator_calls_in(|| {
            assert_eq!(first, boot_identity().unwrap());
        });

        assert_eq!(0, calls);
    }

    #[test]
    fn refuses_a_wall_clock_before_the_epoch_without_allocating() {
        // Goal: a wall clock outside the stored range remains explicitly unavailable.
        // Method: inject a pre-epoch clock and count allocations on the refused snapshot.
        let timebase = Timebase::read().unwrap();
        let wall = UNIX_EPOCH - Duration::from_secs(1);

        let calls = allocator_calls_in(|| {
            assert_eq!(
                io::ErrorKind::InvalidData,
                observation_times_at(timebase, wall).unwrap_err().kind()
            );
        });

        assert_eq!(0, calls);
    }
}
