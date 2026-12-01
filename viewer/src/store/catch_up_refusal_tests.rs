use std::sync::Arc;

use super::*;
use crate::cancellation::Cancellation;
use crate::live::identity_fixture::Fixture;
use crate::store::startup_tests::usage;

/// A one-second span that took the first of twelve ticks, whose minute the collector then sealed,
/// so a catch-up reads the other eleven from it.
struct Sealed {
    fixture: Fixture,
    held: Held,
    ring: Ring,
    shared: Shared,
    operation: Operation,
    budget: Arc<ByteBudget>,
}

impl Sealed {
    fn new() -> Self {
        Self::with_bytes(256 * 1024 * 1024)
    }

    /// As `new`, with a budget of `bytes`.
    fn with_bytes(bytes: usize) -> Self {
        let mut fixture = Fixture::new();
        for second in 0..12 {
            fixture.publish_with_usage(100 + second, &usage(second));
        }
        let budget = Arc::new(ByteBudget::new(bytes));
        let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
        let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
        held.span = Span::new(1, Buffers::new(2, MachineSecond::default));
        held.apps = block::BlockSpan::with_fewest_buffers(1);
        let mut ring = make_ring(&fixture.root, &budget);
        ring.follow().unwrap();
        let previous = held.apps.newest_held().map(Arc::clone);
        let read = ring.read_prepared(&budget, &operation, previous.as_deref(), |run, prepared| {
            let machine = prepared.machine.as_ref().unwrap();
            held.take(run, machine, TickApps::Loaded(&mut prepared.apps))
        });
        assert_eq!(read.unwrap(), NativeRead::Accepted);
        fixture.seal_minute(0);

        Self {
            fixture,
            held,
            ring,
            shared: Shared::starting(),
            operation,
            budget,
        }
    }

    /// One catch-up, as a show asks for, which says whether the store caught up.
    fn catch_up(&mut self) -> bool {
        run_catch_up(
            &self.fixture.root,
            &mut self.held,
            &mut self.ring,
            &self.shared,
            &self.operation,
        )
        .unwrap()
    }

    fn newest_publication(&self) -> u64 {
        self.held.newest.unwrap().publication
    }
}

#[test]
fn a_minute_left_out_for_the_budget_is_read_again_only_once_its_bytes_came_free() {
    // Goal: the hour's re-read of a minute a catch-up left out for the budget (R8) does not run
    // again while a page takes and drops less than it asked for, and runs once that much came
    // free, which reads the minute.
    // Method: lease every byte before a catch-up, then hold all but one byte short of the refused
    // charge across five shows around a smaller reservation, then free the lease and show again.
    let mut sealed = Sealed::new();
    let newest = sealed.newest_publication();
    let mut lease = sealed
        .budget
        .reserve(sealed.budget.maximum() - sealed.budget.used())
        .unwrap();
    assert!(sealed.catch_up());
    assert_eq!(sealed.held.left_out, Some(Failure::Budget));
    assert_eq!(sealed.newest_publication(), newest);
    let bytes = sealed.held.refusals.need_bytes(Attempt::LeftOut).unwrap() - 1;
    tests::free(&mut lease, &sealed.budget, bytes);
    let attempts = sealed.held.refusals.attempts(Attempt::LeftOut);

    for _show in 0..5 {
        let question = sealed.budget.reserve(bytes).unwrap();
        sealed.catch_up();
        drop(question);
        sealed.catch_up();
    }
    let held_back = sealed.held.refusals.attempts(Attempt::LeftOut) - attempts;
    drop(lease);
    let caught_up = sealed.catch_up();

    assert_eq!(held_back, 0);
    assert!(caught_up);
    assert_eq!(
        sealed.held.refusals.attempts(Attempt::LeftOut) - attempts,
        1
    );
    assert_eq!(sealed.held.left_out, None);
    assert!(sealed.newest_publication() > newest);
}

#[test]
fn a_catch_up_that_reads_on_from_its_newest_second_keeps_the_minute_it_left_out_owed() {
    // Goal: a catch-up that goes on from the newest second while a minute left out for the budget
    // waits for its bytes keeps that minute owed, so the hour is read again once they are free.
    // Method: hold a minute left out whose refusal asked for more than the budget holds, then
    // catch up on a new ring, which does not cover the newest second, so the catch-up reads the
    // minute sealed since it.
    let mut sealed = Sealed::new();
    let newest = sealed.newest_publication();
    sealed.held.left_out = Some(Failure::Budget);
    assert!(!sealed.held.refusals.waits(Attempt::LeftOut, &sealed.budget));
    sealed
        .held
        .refusals
        .attempt_now(Attempt::LeftOut, &sealed.budget);
    assert!(sealed.budget.reserve(sealed.budget.maximum()).is_none());
    sealed
        .held
        .refusals
        .refuse(Attempt::LeftOut, &sealed.budget);
    sealed.ring = make_ring(&sealed.fixture.root, &sealed.budget);

    let caught_up = sealed.catch_up();

    assert!(caught_up);
    assert!(sealed.newest_publication() > newest);
    assert_eq!(sealed.held.left_out, Some(Failure::Budget));
}

#[test]
fn a_refused_catch_up_waits_for_the_bytes_it_asked_for() {
    // Goal: a catch-up the budget refused (R3) does not run again while a page takes and drops
    // less than it asked for, and runs once that much came free.
    // Method: no input this test can build makes a catch-up's take the charge the budget refuses,
    // since a minute's decoding charges more than every take of it, so the test refuses a charge
    // of its own in the catch-up's place and asks the store to catch up around a smaller
    // reservation, then frees it.
    let mut sealed = Sealed::new();
    let newest = sealed.newest_publication();
    assert!(!sealed.held.refusals.waits(Attempt::CatchUp, &sealed.budget));
    sealed
        .held
        .refusals
        .attempt_now(Attempt::CatchUp, &sealed.budget);
    let room = sealed.budget.maximum() - sealed.budget.used();
    let lease = sealed.budget.reserve(room - 100).unwrap();
    assert!(sealed.budget.reserve(101).is_none());
    sealed
        .held
        .refusals
        .refuse(Attempt::CatchUp, &sealed.budget);
    let attempts = sealed.held.refusals.attempts(Attempt::CatchUp);

    let mut caught_up = Vec::new();
    for _show in 0..5 {
        let question = sealed.budget.reserve(100).unwrap();
        caught_up.push(sealed.catch_up());
        drop(question);
        caught_up.push(sealed.catch_up());
    }
    let held_back = sealed.held.refusals.attempts(Attempt::CatchUp) - attempts;
    drop(lease);
    let freed = sealed.catch_up();

    assert_eq!(held_back, 0);
    assert!(caught_up.iter().all(|caught_up| !caught_up));
    assert!(freed);
    assert_eq!(
        sealed.held.refusals.attempts(Attempt::CatchUp) - attempts,
        1
    );
    assert!(!sealed.held.refusals.refused(Attempt::CatchUp));
    assert!(sealed.newest_publication() > newest);
}

#[test]
fn a_new_ring_forgets_the_live_read_the_budget_refused_on_the_old() {
    // Goal: a catch-up that replaces the ring lets go of the refusal of the candidate the old ring
    // held, so the store reads the new ring at its next step rather than waiting for bytes the
    // gone candidate asked for.
    let mut sealed = Sealed::new();
    let lease = sealed
        .budget
        .reserve(sealed.budget.maximum() - sealed.budget.used())
        .unwrap();
    assert_eq!(
        step_take_native(&mut sealed.held, &mut sealed.ring, &sealed.operation),
        Err(Failure::Budget)
    );

    assert!(sealed.catch_up());

    assert!(!sealed.held.refusals.refused(Attempt::LiveAdmission));
    drop(lease);
}

#[test]
fn a_catch_up_that_reads_the_hour_again_owes_no_minute_it_read() {
    // Goal: a catch-up that reads the whole hour again, as one does after the ring overran, takes
    // what it left out from its own load, so a minute owed before and read now is owed no more.
    // Method: owe a minute whose refusal waits for good, catch up from the newest second, overrun
    // the ring, read past the overrun, and catch up again, under a budget that holds the hour's
    // grouped load.
    let mut sealed = Sealed::with_bytes(1024 * 1024 * 1024);
    sealed.held.left_out = Some(Failure::Budget);
    sealed
        .held
        .refusals
        .attempt_now(Attempt::LeftOut, &sealed.budget);
    assert!(sealed.budget.reserve(sealed.budget.maximum()).is_none());
    sealed
        .held
        .refusals
        .refuse(Attempt::LeftOut, &sealed.budget);
    assert!(sealed.catch_up());
    for second in 0..100 {
        sealed
            .fixture
            .publish_with_usage(200 + second, &usage(second));
    }
    assert!(step_take_native(&mut sealed.held, &mut sealed.ring, &sealed.operation).is_ok());
    assert!(sealed.ring.reload_required());

    let caught_up = sealed.catch_up();

    assert!(caught_up);
    assert_eq!(sealed.held.left_out, None);
}
