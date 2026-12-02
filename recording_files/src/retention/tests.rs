use super::{Clock, ClockReading, RetentionPeriod};
use crate::directory::Directory;
use crate::directory::tests::Scratch;

const SECOND: u64 = 1_000_000_000;

fn at(boot: u128, continuous: u64, wall: u64) -> ClockReading {
    ClockReading {
        boot,
        continuous_ns: continuous * SECOND,
        wall_ns: wall * SECOND,
    }
}

#[test]
fn within_a_boot_the_clock_follows_the_continuous_clock_whatever_the_wall_clock_does() {
    // Goal: no step of the wall clock changes a file's age (docs/recording-format.md,
    // Retention).
    // Method: advance a clock 10 s of continuous time while the wall steps a day back, and
    // another 10 s while it steps a week ahead.
    let clock = Clock::started_at(&at(1, 100, 1_000_000));

    let back = clock.advanced_to(&at(1, 110, 1_000_000 - 86_400));
    let ahead = back.advanced_to(&at(1, 120, 1_000_000 + 7 * 86_400));

    assert_eq!(back.progress_ns(), (1_000_000 + 10) * SECOND);
    assert_eq!(ahead.progress_ns(), (1_000_000 + 20) * SECOND);
}

#[test]
fn across_a_reboot_the_clock_takes_the_wall_clocks_step_and_never_goes_back() {
    // Goal: the time a Mac was off ages the recording, and a wall clock set back ages nothing.
    // Method: advance across a reboot an hour of wall time later, then across one a day earlier.
    let clock = Clock::started_at(&at(1, 100, 1_000_000));

    let later = clock.advanced_to(&at(2, 5, 1_000_000 + 3_600));
    let earlier = later.advanced_to(&at(3, 5, 1_000_000 - 86_400));

    assert_eq!(later.progress_ns(), (1_000_000 + 3_600) * SECOND);
    assert_eq!(earlier.progress_ns(), later.progress_ns());
}

#[test]
fn a_saved_clock_reads_back_advanced_to_now() {
    // Goal: the clock goes on from where the last seal saved it.
    // Method: save a clock, then read it 30 s of continuous time later in the same boot.
    let scratch = Scratch::new("clock");
    let root = Directory::open(&scratch.0).unwrap();
    let clock = Clock::started_at(&at(1, 100, 5_000));
    clock.write(&root).unwrap();

    let read = Clock::read(&root, &at(1, 130, 4_000), 0).unwrap();

    assert_eq!(read.progress_ns(), 5_030 * SECOND);
}

#[test]
fn a_lost_clock_starts_at_the_wall_clock_and_no_lower_than_the_newest_stamp() {
    // Goal: a lost clock never makes a file look young.
    // Method: read a root with no clock at a wall time below the newest stamp, then above it.
    let scratch = Scratch::new("lost-clock");
    let root = Directory::open(&scratch.0).unwrap();

    let below = Clock::read(&root, &at(1, 1, 1_000), 2_000).unwrap();
    let above = Clock::read(&root, &at(1, 1, 3_000), 2_000).unwrap();

    assert_eq!(below.progress_ns(), 2_000 * SECOND);
    assert_eq!(above.progress_ns(), 3_000 * SECOND);
}

#[test]
fn a_damaged_clock_starts_again_rather_than_read_its_bytes() {
    // Goal: a clock file that does not read stops nothing and dates nothing from its bytes.
    // Method: write a clock file of the wrong length, and read the root.
    let scratch = Scratch::new("damaged-clock");
    std::fs::write(scratch.0.join("clock"), b"FDCLOCK1 short").unwrap();
    let root = Directory::open(&scratch.0).unwrap();

    let read = Clock::read(&root, &at(1, 1, 3_000), 0).unwrap();

    assert_eq!(read.progress_ns(), 3_000 * SECOND);
}

#[test]
fn the_period_is_a_day_where_none_is_saved_and_refuses_text_out_of_range() {
    // Goal: the process reads the period the app wrote, and never makes one up from damage.
    // Method: read a root with no period, then with a valid one, then with damaged ones.
    let scratch = Scratch::new("period");
    let root = Directory::open(&scratch.0).unwrap();

    let missing = RetentionPeriod::read(&root).unwrap();
    std::fs::write(scratch.0.join("period"), b"3600\n").unwrap();
    let hour = RetentionPeriod::read(&root).unwrap();
    let mut refused = Vec::new();
    for text in ["59", "abc", "", "999999999999999999999", "316224001"] {
        std::fs::write(scratch.0.join("period"), text).unwrap();
        refused.push(RetentionPeriod::read(&root).is_err());
    }

    assert_eq!(missing.seconds(), 86_400);
    assert_eq!(hour.seconds(), 3_600);
    assert_eq!(refused, [true; 5]);
}
