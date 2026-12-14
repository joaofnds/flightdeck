use super as tests;
use super::super::*;
use crate::identity::ProcessIdentity;
use crate::programs::test_dictionary::TestDictionary;
use crate::programs::{self, sweep::Sweep};

/// What one scripted wait gives: a signal, a wake with no event, or a failure of another kind.
#[derive(Clone, Copy)]
enum Waited {
    Interrupted,
    Woke,
    Failed,
}

/// Follows `tracker` through waits that give `script` in order and then signals, giving what
/// the follow returned and how many waits it ran.
fn follow(tracker: &mut Tracker, script: &[Waited]) -> (io::Result<usize>, usize) {
    let mut waits = 0;
    let returned = tracker.follow_until_wake_through_signals(|_tracker| {
        let waited = script.get(waits).copied().unwrap_or(Waited::Interrupted);
        waits += 1;
        match waited {
            Waited::Interrupted => Err(io::ErrorKind::Interrupted.into()),
            Waited::Woke => Ok(0),
            Waited::Failed => Err(io::ErrorKind::InvalidData.into()),
        }
    });
    (returned, waits)
}

/// A one-slot tracker holding the start of a held child it did not know at its first scan,
/// observed with its program's identity, and that child.
fn holding_start() -> (Tracker, tests::ExitChild) {
    let mut tracker = tests::tracker_with_event_capacity(1);
    let child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    tracker
        .observe_with_identity(
            &[pid],
            &mut Meter::default(),
            &mut Sweep::new(4),
            &mut TestDictionary::new(4),
        )
        .unwrap();
    (tracker, child)
}

#[test]
fn signals_in_the_wait_keep_a_held_start_for_the_wake() {
    // Goal: a stop's signal that ends the wait of a tracker holding a start neither ends the
    // follow nor changes the start, so the tick at the deadline records it once, with the
    // identity observed before the signal.
    // Method: hold a child's start with its creation, follow through two signals and a wake,
    // then drain twice.
    let (mut tracker, mut child) = holding_start();
    let pid = child.0.id().cast_signed();
    let mut creation = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut creation);

    let (returned, waits) = follow(
        &mut tracker,
        &[Waited::Interrupted, Waited::Interrupted, Waited::Woke],
    );
    let drained: Vec<_> = tracker.drain_observations().collect();
    let drained_again = tracker.drain_observations().count();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert_eq!(0, returned.unwrap());
    assert_eq!(3, waits);
    assert_eq!(1, drained.len());
    assert!(matches!(drained[0].event, Event::Start { pid: found, .. } if found == pid));
    assert!(matches!(drained[0].identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { creation: found, .. }, Some(_))
        if found == creation.unwrap()));
    assert_eq!(0, drained_again);
}

#[test]
fn a_signal_in_the_wait_of_a_tracker_holding_nothing_ends_the_follow_at_once() {
    // Goal: a stop with nothing held to record is prompt, ending the follow as a stop.
    // Method: follow an empty tracker through a signal and a wake.
    let mut tracker = tests::tracker_with_event_capacity(1);

    let (returned, waits) = follow(&mut tracker, &[Waited::Interrupted, Waited::Woke]);

    assert_eq!(io::ErrorKind::Interrupted, returned.unwrap_err().kind());
    assert_eq!(1, waits);
}

#[test]
fn a_failed_wait_after_a_signal_fails_the_follow() {
    // Goal: waiting again after a signal hides no other failure of the wait.
    // Method: follow a tracker holding a start through a signal and a failure of another kind.
    let (mut tracker, _child) = holding_start();

    let (returned, waits) = follow(&mut tracker, &[Waited::Interrupted, Waited::Failed]);

    assert_eq!(io::ErrorKind::InvalidData, returned.unwrap_err().kind());
    assert_eq!(2, waits);
}

#[test]
fn signals_past_the_bound_fail_the_follow_rather_than_stop_it() {
    // Goal: a fault that keeps signalling ends the follow after a bounded count of waits with a
    // failure the run reports, never with the signal a clean stop ends on, since the held start
    // is then lost.
    // Method: follow a tracker holding a start through nothing but signals.
    let (mut tracker, _child) = holding_start();

    let (returned, waits) = follow(&mut tracker, &[]);

    assert_eq!(io::ErrorKind::Other, returned.unwrap_err().kind());
    assert_eq!(usize::try_from(INTERRUPTS_PER_WAIT_MAX).unwrap(), waits);
}
