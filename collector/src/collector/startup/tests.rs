use std::time::{Duration, Instant};

use super::*;
use crate::clock;
use crate::collector::tests::held_child;
use crate::cost::Meter;
use crate::identity::ProcessIdentity;
use crate::processes;
use crate::tracker::{EVENTS_PER_TICK_MAX, Event, EventCreation, Limits};

fn tracker() -> Tracker {
    let limits = Limits {
        process_limit: processes::process_limit().unwrap(),
        events_per_tick_max: EVENTS_PER_TICK_MAX,
    };
    Tracker::new(Timebase::read().unwrap(), Duration::ZERO, limits).unwrap()
}

#[test]
fn keeps_the_start_and_identity_of_a_child_reaped_while_opening() {
    // Goal: a child born and reaped during opening reaches the first tick with its name.
    // Method: wait inside the opening for the worker to see a held child, then reap it.
    let (follower, pid) = follow_while(tracker(), Some(FilesDictionary::new()), |follower| {
        let mut child = follower.after_exec(held_child);
        let pid = child.child.id().cast_signed();
        follower.wait_for_start(pid);
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
        Ok(pid)
    })
    .unwrap();

    let mut tracking = follower.acquire().unwrap();
    let start = tracking
        .tracker
        .drain_observations()
        .find(|item| matches!(item.event, Event::Start { pid: found, .. } if found == pid))
        .expect("no start for the child reaped while opening");
    let EventCreation::Program(ProcessIdentity::Measured { program, .. }, _) =
        start.identity.creation
    else {
        panic!("child's program missing: {start:?}");
    };
    let recorded = tracking
        .dictionary
        .as_ref()
        .unwrap()
        .program(program.number());
    assert_eq!(b"cat", recorded.executable_name);
}

#[test]
fn gives_what_the_opening_gave_and_leaves_the_tracker_usable() {
    // Goal: the acquisition thread can use the same tracker after opening.
    // Method: open a value and give the tracker a deadline on this thread.
    let (mut follower, opened) =
        follow_while(tracker(), Some(FilesDictionary::new()), |_| Ok(7_u32)).unwrap();
    let deadline = clock::now() + Timebase::read().unwrap().ticks(1_000_000).unwrap();
    let (_consumer, mut tracking) = follower.acquire_for_poll().unwrap();
    let super::super::Tracking {
        tracker,
        capture,
        dictionary,
        ..
    } = &mut *tracking;
    let waited = tracker.follow_until_with_identity(
        deadline,
        &mut Meter::default(),
        capture,
        dictionary.as_mut().unwrap(),
    );

    assert_eq!(7, opened);
    assert!(waited.is_ok());
}

#[test]
fn ends_the_following_when_the_opening_fails() {
    // Goal: a failed opening returns its own error and wakes a waiting follower.
    // Method: fail the opening and bound the time to join it.
    let tracker = tracker();
    let start = Instant::now();

    let opened = follow_while(
        tracker,
        Some(FilesDictionary::new()),
        |_| -> io::Result<()> { Err(io::Error::new(io::ErrorKind::NotFound, "no source")) },
    );

    assert_eq!(io::ErrorKind::NotFound, opened.err().unwrap().kind());
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn ends_the_following_when_the_opening_panics() {
    // Goal: a panic during opening still wakes the follower and reaches the caller.
    // Method: catch the panic after the join.
    let tracker = tracker();
    let start = Instant::now();

    let caught = std::panic::catch_unwind(|| {
        follow_while(
            tracker,
            Some(FilesDictionary::new()),
            |_| -> io::Result<()> { panic!("opening failed") },
        )
    });

    assert!(caught.is_err());
    assert!(start.elapsed() < Duration::from_secs(5));
}
