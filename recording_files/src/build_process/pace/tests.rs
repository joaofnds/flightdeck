use std::io;
use std::sync::Arc;

use super::hand::Hand;
use super::{Clock, Pace, STEP_NS};

/// A fifth of a percent of one core.
const SHARE_PPM: u32 = 2_000;
const MS: u64 = 1_000_000;

#[test]
fn a_build_rests_until_its_cpu_is_its_share_of_the_time() {
    // Goal: a build adds no more than its share of a core to the time it runs in.
    // Method: use 3 ms of CPU in 4 ms, look twice, and read the rests asked.
    let hand = Hand::at(3 * MS, 4 * MS);
    let pace = Pace::new(Box::new(Arc::clone(&hand)), SHARE_PPM);

    pace.keep().unwrap();
    pace.keep().unwrap();

    assert_eq!(hand.rests(), [1_496 * MS]);
}

#[test]
fn a_long_build_stays_within_its_share_to_the_nanosecond() {
    // Goal: no rest takes off the time of the rest before it, and none is rounded short, so a
    // build of a thousand steps used no more than its share of the time it took.
    // Method: use a step at each of a thousand looks, at a share a step's time does not divide by.
    let hand = Hand::busy();
    let pace = Pace::new(Box::new(Arc::clone(&hand)), 1_999);

    for _look in 0..1_000 {
        pace.keep().unwrap();
    }

    // 2 ms at 1,999 millionths is 1,000,500,250.1 ns.
    assert_eq!(hand.awake_ns(), 1_000 * 1_000_500_251);
}

#[test]
fn a_build_that_used_less_than_a_step_does_not_rest() {
    // Goal: a build rests in whole steps and not at each of its thousands of reads.
    // Method: use one nanosecond less than a step.
    let hand = Hand::at(STEP_NS - 1, STEP_NS - 1);
    let pace = Pace::new(Box::new(Arc::clone(&hand)), SHARE_PPM);

    pace.keep().unwrap();

    assert!(hand.rests().is_empty());
}

#[test]
fn a_build_that_waited_long_saves_up_no_work() {
    // Goal: a build that a busy disk held up does not then work through its wait at once, which
    // would put all of it in one minute.
    // Method: use a step over ten minutes, then a step at once, and read the one rest asked.
    let hand = Hand::at(STEP_NS, 600_000 * MS);
    let pace = Pace::new(Box::new(Arc::clone(&hand)), SHARE_PPM);
    pace.keep().unwrap();
    hand.move_to(2 * STEP_NS, 600_002 * MS);

    pace.keep().unwrap();

    assert_eq!(hand.rests(), [998 * MS]);
}

#[test]
fn a_build_given_a_whole_core_never_rests() {
    // Goal: a test of the builder, or a use with no recorder beside it, waits for no rest.
    // Method: use a second of CPU in a second with a share of a million millionths.
    let hand = Hand::at(1_000 * MS, 1_000 * MS);
    let pace = Pace::new(Box::new(Arc::clone(&hand)), 1_000_000);

    pace.keep().unwrap();

    assert!(hand.rests().is_empty());
}

#[test]
fn a_build_nobody_waits_for_fails_at_its_rest() {
    // Goal: a builder whose recorder ended does not go on for minutes.
    // Method: use a step with a clock whose rest fails.
    let hand = Hand::at(STEP_NS, STEP_NS);
    hand.leave_alone();
    let pace = Pace::new(Box::new(Arc::clone(&hand)), SHARE_PPM);

    let kept = pace.keep();

    assert_eq!(kept.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn a_rest_ends_by_the_time_given() {
    // Goal: work that may rest only so long goes on then, whatever it owes.
    // Method: use a second of CPU, which owes 500 s, and allow 20 s and then no more.
    let hand = Hand::at(1_000 * MS, 1_000 * MS);
    let pace = Pace::new(Box::new(Arc::clone(&hand)), SHARE_PPM);

    pace.keep_until(21_000 * MS).unwrap();
    hand.use_more(1_000 * MS);
    pace.keep_until(21_000 * MS).unwrap();

    assert_eq!(hand.rests(), [20_000 * MS]);
}

#[test]
fn other_work_owes_nothing_for_the_work_before_it() {
    // Goal: a pass pays for its own work alone.
    // Method: use a second of CPU, start other work, and use a step.
    let hand = Hand::at(1_000 * MS, 1_000 * MS);
    let pace = Pace::new(Box::new(Arc::clone(&hand)), SHARE_PPM);

    pace.restart();
    pace.keep().unwrap();
    hand.use_more(STEP_NS);
    pace.keep().unwrap();

    assert_eq!(hand.rests(), [1_000 * MS]);
}
