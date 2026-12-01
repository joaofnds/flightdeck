//! A refused attempt the store's state made moot by another route lets go of its refusal.

use std::sync::Arc;
use std::thread;

use super::*;
use crate::cancellation::Cancellation;
use crate::live::identity_fixture::Fixture;

/// Two saved minutes, the newer of them damaged, and a run that goes on past them.
fn damaged_newest_minute() -> Fixture {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(160);
    fixture.seal_minute(1);
    fixture.skip_run_ticks(59);
    for second in 220..228 {
        fixture.publish_with_system_rows(second);
    }
    tests::empty_ticks_file(&fixture, 1);
    fixture
}

fn operation() -> Operation {
    Arc::new(Cancellation::default()).operation(0).unwrap()
}

/// Refuses `attempt` with a charge one byte past what `budget` has free, then frees `lease`, so
/// the attempt waits for nothing.
fn refuse_then_free(held: &mut Held, attempt: Attempt, budget: &Arc<ByteBudget>) {
    let lease = budget.reserve(budget.maximum() - budget.used()).unwrap();
    held.refusals.attempt_now(attempt, budget);
    assert!(budget.reserve(1).is_none());
    held.refusals.refuse(attempt, budget);
    drop(lease);
    assert!(!held.refusals.waits(attempt, budget));
}

#[test]
fn a_launch_that_ends_on_a_damaged_minute_lets_go_of_its_refused_step() {
    // Goal: a launch step the budget refused stands no longer once the launch ends, whatever ends
    // it, so a healthy store shows the pages no budget failure.
    // Method: turn a launch over a damaged newest minute with a step refused before each turn,
    // until a turn ends the launch.
    let fixture = damaged_newest_minute();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    held.startup = StartupState::Loading;
    let mut ring = make_ring(&fixture.root, &budget);
    let shared = Shared::starting();
    let operation = operation();
    let mut staged = Staged::new();
    let mut ended = false;

    for _turn in 0..recording::MINUTES_MAX * 4 {
        refuse_then_free(&mut held, Attempt::Launch, &budget);
        thread::current().unpark();
        ended = startup_staged_next(
            &fixture.root,
            &mut held,
            &mut ring,
            &shared,
            &operation,
            &mut staged,
        )
        .unwrap();
        if ended {
            break;
        }
    }

    assert!(ended);
    assert!(!held.refusals.refused(Attempt::Launch));
}

#[test]
fn a_catch_up_its_ring_covers_lets_go_of_its_refusal() {
    // Goal: a catch-up the budget refused stands no longer once a catch-up goes through with no
    // load, as one does where the ring still holds every second after the newest.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    let mut ring = make_ring(&fixture.root, &budget);
    let operation = operation();
    for _look in 0..2 {
        step(
            &mut held,
            &mut ring,
            Ok(()),
            &Mailbox::new(),
            &operation,
            Publication::Progress,
        )
        .unwrap();
    }
    assert!(held.newest.is_some());
    held.resumes_from_newest = true;
    refuse_then_free(&mut held, Attempt::CatchUp, &budget);

    let caught_up = run_catch_up(
        &fixture.root,
        &mut held,
        &mut ring,
        &Shared::starting(),
        &operation,
    )
    .unwrap();

    assert!(caught_up);
    assert!(!held.refusals.refused(Attempt::CatchUp));
}

#[test]
fn a_ring_the_catch_up_replaces_lets_go_of_the_refused_opening_of_a_run() {
    // Goal: the opening of a run's ring the budget refused stands no longer once the store follows
    // the newest run by another route, as a show's catch-up that resumes the ring does.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    let mut ring = make_ring(&fixture.root, &budget);
    let shared = Shared::starting();
    let operation = operation();
    for _look in 0..2 {
        ring.look_at_registry_next();
        step(
            &mut held,
            &mut ring,
            Ok(()),
            &Mailbox::new(),
            &operation,
            Publication::Progress,
        )
        .unwrap();
    }
    refuse_then_free(&mut held, Attempt::Follow, &budget);
    shared.catch_up.store(true, Ordering::Release);
    let mut waited = Ok(());

    thread::current().unpark();
    let flow = run_turn(
        &fixture.root,
        &mut held,
        &mut ring,
        &shared,
        &operation,
        &mut waited,
    );

    assert!(flow.is_continue());
    assert!(ring.follows_newest());
    assert!(!held.refusals.refused(Attempt::Follow));
}
