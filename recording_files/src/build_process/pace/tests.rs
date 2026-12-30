use std::io;
use std::rc::Rc;

use super::hand::Hand;
use super::{Pace, STEP_NS};

/// A fifth of a percent of one core.
const SHARE_PPM: u32 = 2_000;
const MS: u64 = 1_000_000;

#[test]
fn a_build_rests_until_its_cpu_is_its_share_of_the_time() {
    // Goal: a build adds no more than its share of a core to the time it runs in.
    // Method: use 3 ms of CPU in 4 ms, look twice, and read the rests asked.
    let hand = Hand::at(3 * MS, 4 * MS);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), SHARE_PPM);

    pace.keep().unwrap();
    pace.keep().unwrap();

    assert_eq!(*hand.rests.borrow(), [1_496 * MS]);
}

#[test]
fn a_long_build_stays_within_its_share_to_the_nanosecond() {
    // Goal: no rest takes off the time of the rest before it, and none is rounded short, so a
    // build of a thousand steps used no more than its share of the time it took.
    // Method: use a step at each of a thousand looks, at a share a step's time does not divide by.
    let hand = Hand::at(0, 0);
    hand.cpu_per_look_ns.set(STEP_NS);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), 1_999);

    for _look in 0..1_000 {
        pace.keep().unwrap();
    }

    // 2 ms at 1,999 millionths is 1,000,500,250.1 ns.
    assert_eq!(hand.awake_ns.get(), 1_000 * 1_000_500_251);
}

#[test]
fn a_build_that_used_less_than_a_step_does_not_rest() {
    // Goal: a build rests in whole steps and not at each of its thousands of reads.
    // Method: use one nanosecond less than a step.
    let hand = Hand::at(STEP_NS - 1, STEP_NS - 1);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), SHARE_PPM);

    pace.keep().unwrap();

    assert!(hand.rests.borrow().is_empty());
}

#[test]
fn a_build_that_waited_long_saves_up_no_work() {
    // Goal: a build that a busy disk held up does not then work through its wait at once, which
    // would put all of it in one minute.
    // Method: use a step over ten minutes, then a step at once, and read the one rest asked.
    let hand = Hand::at(STEP_NS, 600_000 * MS);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), SHARE_PPM);
    pace.keep().unwrap();
    hand.cpu_ns.set(2 * STEP_NS);
    hand.awake_ns.set(600_002 * MS);

    pace.keep().unwrap();

    assert_eq!(*hand.rests.borrow(), [998 * MS]);
}

#[test]
fn a_build_given_a_whole_core_never_rests() {
    // Goal: a test of the builder, or a use with no recorder beside it, waits for no rest.
    // Method: use a second of CPU in a second with a share of a million millionths.
    let hand = Hand::at(1_000 * MS, 1_000 * MS);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), 1_000_000);

    pace.keep().unwrap();

    assert!(hand.rests.borrow().is_empty());
}

#[test]
fn a_build_nobody_waits_for_fails_at_its_rest() {
    // Goal: a builder whose recorder ended does not go on for minutes.
    // Method: use a step with a clock whose rest fails.
    let hand = Hand::at(STEP_NS, STEP_NS);
    hand.alone.set(true);
    let pace = Pace::new(Box::new(Rc::clone(&hand)), SHARE_PPM);

    let kept = pace.keep();

    assert_eq!(kept.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}
