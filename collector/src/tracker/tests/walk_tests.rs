use super as tests;
use super::super::walk::{newest_after, pid_after};
use super::super::*;

#[test]
fn the_pid_after_the_last_one_macos_hands_out_is_the_first_after_a_wrap() {
    // Goal: a walk follows the order macOS hands pids out in, which wraps from 99,998 to 100.
    // Method: step from a pid in the middle, from the last before the wrap and from the first
    // after it.
    assert_eq!(1_235, pid_after(1_234));
    assert_eq!(100, pid_after(99_998));
    assert_eq!(101, pid_after(100));
}

#[test]
fn a_pid_macos_does_not_hand_out_in_a_lap_is_followed_by_the_next_one_it_does() {
    // Goal: the newest pid known comes from a listing, so a pid macOS has never handed out in a
    // lap, such as the highest the known table holds, moves a walk on rather than stopping the
    // collector.
    // Method: step from the highest pid the known table holds and from the kernel's own.
    assert_eq!(100, pid_after(processes::PID_MAX));
    assert_eq!(1, pid_after(0));
}

#[test]
fn the_newest_pid_moves_to_the_furthest_new_pid_ahead_of_it() {
    // Goal: the newest pid known moves to the new pid handed out last, counting across a wrap,
    // and never back to a pid handed out before it.
    // Method: give new pids ahead of it, across a wrap, and behind it.
    assert_eq!(1_003, newest_after(1_000, &[1_001, 1_003, 1_002]));
    assert_eq!(150, newest_after(99_990, &[99_995, 150]));
    assert_eq!(1_000, newest_after(1_000, &[999, 400]));
    assert_eq!(1_000, newest_after(1_000, &[]));
}

#[test]
fn a_tracker_starts_from_the_newest_process_it_lists() {
    // Goal: the first walk starts at the process macOS started last, so it finds what starts
    // after the tracker does.
    // Method: start a child, then a tracker, and check its newest pid is the child's or one
    // handed out after it.
    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();

    let tracker = tests::tracker(Duration::ZERO);

    child.wait().unwrap();
    assert_eq!(tracker.newest, newest_after(child_pid, &[tracker.newest]));
}

#[test]
fn a_fork_is_found_by_a_walk_without_listing_every_pid() {
    // Goal: after a wake that carries a fork, the tracker finds the new process by walking the
    // pids past the newest one it knows, rather than by listing every pid.
    // Method: start a child while following until its start is reported, and count the walks.
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut meter = Meter::default();
    let before = tracker.counts();
    let scans_before = tracker.scans;

    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();
    follow_until_started(&mut tracker, &mut meter, child_pid);
    child.wait().unwrap();

    let since = tracker.counts().since(&before);
    assert!(since.walks() > 0, "{since:?}");
    // A walk lists every pid only where it fell short, which a busy Mac makes rare and never
    // every time.
    assert!(since.short_walk_rescans < since.walks(), "{since:?}");
    assert_eq!(
        scans_before + since.short_walk_rescans,
        tracker.scans,
        "{since:?}"
    );
}

#[test]
fn a_walk_that_falls_short_of_the_forks_lists_every_pid() {
    // Goal: a walk that accounts for fewer pids than the wake's forks has lost its place, so the
    // tracker lists every pid and finds the new process that way.
    // Method: put the newest pid known behind a run of pids no process holds, so a walk from it
    // ends before it reaches the pids handed out since, start a child, and follow until its
    // start is reported.
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut meter = Meter::default();
    tracker.newest = empty_run_start(&tracker);
    let before = tracker.counts();

    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();
    follow_until_started(&mut tracker, &mut meter, child_pid);
    child.wait().unwrap();

    let since = tracker.counts().since(&before);
    assert!(since.short_walk_rescans > 0, "{since:?}");
}

#[test]
fn a_walk_takes_no_exited_process_s_unreaped_pid_for_a_new_one() {
    // Goal: a pid that a process the tracker saw exit still holds, until its parent reaps it,
    // is that old process and not a new one.
    // Method: hold an exited, unreaped child that the tracker lists and marks exited, put the
    // newest pid known just before it, start a second child, follow until its start is
    // reported, and look for a start of the first.
    let mut exited = processes::child_that_has_exited();
    let exited_pid = i32::try_from(exited.id()).unwrap();
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut meter = Meter::default();
    let index = known_index(exited_pid, tracker.known.len()).unwrap();
    assert_eq!(tracker.scans, tracker.known[index].listed_in);
    tracker.known[index].exited = true;
    tracker.newest = exited_pid - 1;
    tracker.drain_observations().for_each(drop);

    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();
    let starts = follow_until_started(&mut tracker, &mut meter, child_pid);
    child.wait().unwrap();
    exited.wait().unwrap();

    assert!(!starts.contains(&exited_pid), "{starts:?}");
}

/// Follows `tracker` a step at a time until it reports the start of `pid`, and gives every
/// start it reported on the way. Fails after `STEPS_MAX` steps.
fn follow_until_started(tracker: &mut Tracker, meter: &mut Meter, pid: i32) -> Vec<i32> {
    let mut starts = Vec::new();
    for _ in 0..tests::STEPS_MAX {
        tests::follow_for(tracker, meter, tests::STEP_MS);
        starts.extend(tracker.drain_events().filter_map(|event| match event {
            Event::Start { pid, .. } => Some(pid),
            Event::Exec { .. } | Event::Exit { .. } => None,
        }));
        if starts.contains(&pid) {
            return starts;
        }
    }
    panic!("no start of {pid} after {} steps", tests::STEPS_MAX);
}

/// A pid behind the newest one `tracker` knows, after which at least the pids a walk stops at
/// hold no process the tracker lists.
fn empty_run_start(tracker: &Tracker) -> i32 {
    let empty_max = i32::try_from(walk::WALK_EMPTY_PIDS_MAX).unwrap();
    let listed = |pid: i32| {
        let index = known_index(pid, tracker.known.len()).unwrap();
        tracker.known[index].listed_in == tracker.scans
    };
    (1_000..90_000)
        .map(|back| tracker.newest - back)
        .filter(|&start| start > 100)
        .find(|&start| (1..=empty_max + 4).all(|ahead| !listed(start + ahead)))
        .expect("a run of pids no listed process holds")
}
