//! The recording process's build, stop limit, clocks and boot session.

pub mod child;

/// The fingerprint of the code this collector is built from.
pub const BUILD: u64 = include!(concat!(env!("OUT_DIR"), "/build"));

/// How long a collector may take to finish once asked to stop, after which it is ended, so a
/// collector still finishing lets go of its recording within this many seconds.
pub const STOP_LIMIT_SECONDS: u32 = 150;

use std::ffi::{c_char, c_int, c_void};
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::clock::{self, ObservationTimes, Timebase};
use recording_files::retention::ClockReading;

/// Read the clocks and boot session used to age the recording.
pub fn retention_reading(timebase: Timebase) -> io::Result<ClockReading> {
    let times = observation_times(timebase)?;
    Ok(ClockReading {
        boot: boot_identity()?,
        continuous_ns: times.continuous_ns,
        wall_ns: times.wall_ns,
    })
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn sysctlbyname(
        name: *const c_char,
        output: *mut c_void,
        size: *mut usize,
        input: *mut c_void,
        input_size: usize,
    ) -> c_int;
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

fn boot_identity() -> io::Result<u128> {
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
        if count == digits.len() || !byte.is_ascii_hexdigit() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        digits[count] = byte;
        count += 1;
    }
    if count != digits.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }

    let text = std::str::from_utf8(&digits).map_err(|_| io::ErrorKind::InvalidData)?;
    u128::from_str_radix(text, 16).map_err(|_| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocator_count::allocator_calls_in;
    use std::time::Duration;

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
