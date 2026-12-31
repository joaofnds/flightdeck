use std::io;

use super::{FULL_SPEED_HZ, cpu_ns_of};
use crate::processes::Usage;

const MS: u64 = 1_000_000;

#[test]
fn work_a_slow_core_took_long_over_counts_as_at_full_speed() {
    // Goal: the same work counts the same whatever clock macOS picked for it.
    // Method: read a second of CPU time on a core at half of full speed.
    let usage = usage_of(FULL_SPEED_HZ / 2, 600 * MS, 400 * MS);

    assert_eq!(cpu_ns_of(&usage).unwrap(), 500 * MS);
}

#[test]
fn a_part_of_a_nanosecond_counts_whole() {
    // Goal: no work counts as less than it was, so nothing that rests by it passes its share.
    // Method: read five cycles, which take 1.14 ns at full speed.
    assert_eq!(cpu_ns_of(&usage_of(5, 3, 0)).unwrap(), 2);
}

#[test]
fn a_mac_that_counts_no_cycles_counts_its_cpu_time() {
    // Goal: a builder on a virtual Mac, which counts no cycles, still rests.
    // Method: read CPU time and no cycles.
    assert_eq!(cpu_ns_of(&usage_of(0, 3 * MS, 2 * MS)).unwrap(), 5 * MS);
}

#[test]
fn refuses_cpu_time_past_what_a_u64_holds() {
    // Goal: CPU time too long to add up is an error, never a made-up time.
    // Method: read no cycles and one nanosecond more than a u64 holds.
    let read = cpu_ns_of(&usage_of(0, u64::MAX, 1));

    assert_eq!(read.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

fn usage_of(cycles: u64, user_ns: u64, system_ns: u64) -> Usage {
    Usage {
        awake_ns_at_start: 0,
        user_ns,
        system_ns,
        energy_nj: 0,
        instructions: 0,
        fastest_ns: 0,
        cycles,
        idle_wakeups: 0,
        interrupt_wakeups: 0,
        pageins: 0,
        resident_bytes: 0,
        footprint_bytes: 0,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
    }
}
