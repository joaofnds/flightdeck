use super::{Clock, ClockReading, RetentionPeriod};
use crate::directory::Directory;
use crate::directory::tests::Scratch;
use crate::lifecycle::{InProcessBuild, Recording, Run, Sealer, Shared, no_steps};
use crate::names::date_name;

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
fn across_reboots_only_measured_uptime_ages_the_recording() {
    // Goal: a wall clock change in either direction cannot change the measured age.
    // Method: move an hour ahead and a day back on successive boots, then stay in that boot.
    let clock = Clock::started_at(&at(1, 100, 1_000_000));

    let later = clock.advanced_to(&at(2, 5, 1_000_000 + 3_600));
    let earlier = later.advanced_to(&at(3, 11, 1_000_000 - 86_400));
    let same_boot = earlier.advanced_to(&at(3, 12, 1_000_000));

    assert_eq!(later.progress_ns(), 1_000_005 * SECOND);
    assert_eq!(earlier.progress_ns(), 1_000_016 * SECOND);
    assert_eq!(same_boot.progress_ns(), 1_000_017 * SECOND);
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
fn a_lost_clock_resumes_from_the_recording_even_if_the_wall_clock_is_ahead() {
    // Goal: a missing clock cannot turn a wall correction into evidence of age.
    // Method: read a root with no clock at a wall time below the newest stamp, then above it.
    let scratch = Scratch::new("lost-clock");
    let root = Directory::open(&scratch.0).unwrap();

    let below = Clock::read(&root, &at(1, 1, 1_000), 2_000).unwrap();
    let above = Clock::read(&root, &at(1, 1, 3_000), 2_000).unwrap();

    assert_eq!(below.progress_ns(), 2_000 * SECOND);
    assert_eq!(above.progress_ns(), 2_000 * SECOND);
}

#[test]
fn a_damaged_clock_starts_again_rather_than_read_its_bytes() {
    // Goal: a clock file that does not read stops nothing and dates nothing from its bytes.
    // Method: write a clock file of the wrong length, and read the root.
    let scratch = Scratch::new("damaged-clock");
    std::fs::write(scratch.0.join("clock"), b"FDCLOCK1 short").unwrap();
    let root = Directory::open(&scratch.0).unwrap();

    let read = Clock::read(&root, &at(1, 1, 3_000), 0).unwrap();

    assert_eq!(read.progress_ns(), 0);
}

#[test]
fn a_clock_whose_bytes_changed_starts_again_from_the_newest_stamp() {
    // Goal: a clock file damaged on disk, its magic and length intact, dates nothing from its
    // bytes, so a flipped high bit cannot age the whole recording at the next pass.
    // Method: save a clock, flip the top bit of its value, and read the root at a wall time
    // below the newest stamp.
    let scratch = Scratch::new("flipped-clock");
    let root = Directory::open(&scratch.0).unwrap();
    Clock::started_at(&at(1, 100, 5_000)).write(&root).unwrap();
    let mut bytes = std::fs::read(scratch.0.join("clock")).unwrap();
    bytes[8] ^= 0x80;
    std::fs::write(scratch.0.join("clock"), &bytes).unwrap();

    let read = Clock::read(&root, &at(1, 130, 1_000), 2_000).unwrap();

    assert_eq!(read.progress_ns(), 2_000 * SECOND);
}

#[test]
fn a_clock_file_too_long_to_read_keeps_the_newest_stamp_as_the_floor() {
    // Goal: a lost clock never makes a file look young, whatever made it unreadable.
    // Method: write a clock file longer than any clock, and read the root at a wall time below
    // the newest stamp.
    let scratch = Scratch::new("long-clock");
    std::fs::write(scratch.0.join("clock"), [7_u8; 4_096]).unwrap();
    let root = Directory::open(&scratch.0).unwrap();

    let read = Clock::read(&root, &at(1, 1, 1_000), 2_000).unwrap();

    assert_eq!(read.progress_ns(), 2_000 * SECOND);
}

#[test]
fn a_start_whose_clock_file_does_not_open_keeps_the_newest_stamp_as_the_floor() {
    // Make the saved clock a directory and set the wall clock back ten days.
    // The sealed reading still establishes a lower bound.
    use crate::lifecycle::harness::{Mac, Process, second_at};
    use crate::second::Second;

    let scratch = Scratch::new("unread-clock");
    let path = scratch.0.join("recording");
    let mut mac = Mac::booted_at(1_796_119_200);
    let mut first = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let stamp = first.sealer.clock().stamp();
    let mut tick = Second::new();
    second_at(&mut tick, &mac, 1, 1);
    first.append(&tick);
    first.appender.end();
    first
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();
    drop(first);
    std::fs::remove_file(path.join("clock")).unwrap();
    std::fs::create_dir(path.join("clock")).unwrap();
    mac.step_wall(-10 * 86_400);

    let restarted = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();

    assert_eq!(restarted.sealer.clock().stamp(), stamp);
}

#[test]
fn a_crafted_name_past_the_clock_s_range_sets_no_floor_for_a_lost_clock() {
    // Goal: one file name in a day directory cannot push a lost clock past the range of its
    // offset, after which every second sealed would count as expired at once.
    // Method: put a minute file named with the largest stamp in the newest day directory of a
    // recording with no clock, and start a sealer.
    let scratch = Scratch::new("crafted-stamp");
    let path = scratch.0.join("recording");
    let recording = Recording::open(&path).unwrap();
    let wall = 1_796_119_200;
    let date = date_name(wall / 86_400);
    std::fs::create_dir(path.join(date.as_str())).unwrap();
    let crafted = format!("09-01Z-{}-1-{}.minute", "01".repeat(16), u64::MAX);
    std::fs::write(path.join(date.as_str()).join(crafted), b"").unwrap();

    let sealer = Sealer::start(
        &recording,
        Run {
            identity: [2; 16],
            boot: 1,
            shared: Shared::new(),
        },
        InProcessBuild,
        &at(1, 60, wall),
        &mut no_steps,
    );

    assert_eq!(sealer.unwrap().clock().stamp(), wall);
}

#[test]
fn a_file_is_kept_until_its_stamp_is_more_than_a_period_behind_the_clock() {
    // Goal: retention deletes a file whose stamp is older than the period, and a reader stops
    // reading the same file, by one rule (docs/recording-format.md, Retention). Method: ask a
    // clock at 1,000 s which stamps a minute's period keeps.
    let clock = Clock::started_at(&at(1, 100, 1_000));
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    let expired = [939, 940].map(|stamp| clock.expired(stamp, minute));

    assert_eq!((expired, clock.kept_from(minute)), ([true, false], 940));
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
