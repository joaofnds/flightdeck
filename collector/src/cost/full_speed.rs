//! CPU time counted at full speed, as the recorder's CPU limit counts it
//! (docs/implementation-plan.md, Recording CPU). The time the same work takes depends on the clock
//! macOS picks for it, and the cycles it takes hardly do.
use std::io;

use super::{NANOSECONDS_PER_SECOND, own_usage};
use crate::clock::Timebase;
use crate::processes::Usage;

/// The highest clock of an M5 Pro's Performance cores, the cores macOS runs the app's recorder on.
/// Every limit is a share of the cycles one of them turns at it.
pub const FULL_SPEED_HZ: u64 = 4_380_000_000;

/// Reads how long a core at full speed takes for what this process has run.
pub fn own_cpu_ns(timebase: Timebase) -> io::Result<u64> {
    cpu_ns_of(&own_usage(timebase)?)
}

fn cpu_ns_of(usage: &Usage) -> io::Result<u64> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    if usage.cycles == 0 {
        // A virtual Mac counts none, and work that seemed free would never rest.
        return usage
            .user_ns
            .checked_add(usage.system_ns)
            .ok_or_else(invalid);
    }

    let cpu_ns = (u128::from(usage.cycles) * u128::from(NANOSECONDS_PER_SECOND))
        .div_ceil(u128::from(FULL_SPEED_HZ));
    u64::try_from(cpu_ns).map_err(|_| invalid())
}

#[cfg(test)]
mod tests;
