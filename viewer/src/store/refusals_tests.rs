use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Attempt, Refusals};
use crate::store::ByteBudget;

/// A record whose flag the test reads, beside a budget of 100 bytes of which `used` are held.
fn record(
    used: usize,
) -> (
    Refusals,
    Arc<AtomicBool>,
    Arc<ByteBudget>,
    crate::store::ByteReservation,
) {
    let shown = Arc::new(AtomicBool::new(false));
    let budget = Arc::new(ByteBudget::new(100));
    let held = budget.reserve(used).unwrap();

    (Refusals::new(Arc::clone(&shown)), shown, budget, held)
}

/// Whether `attempt` runs now, as the Store's thread asks it, counting it where it does.
fn runs(refusals: &mut Refusals, attempt: Attempt, budget: &ByteBudget) -> bool {
    if refusals.waits(attempt, budget) {
        return false;
    }
    refusals.attempt_now(attempt, budget);
    true
}

/// Refuses `attempt` on `budget` with a charge of `bytes`, as an attempt the budget refused does.
fn refuse(refusals: &mut Refusals, attempt: Attempt, budget: &Arc<ByteBudget>, bytes: usize) {
    assert!(runs(refusals, attempt, budget));
    assert!(budget.reserve(bytes).is_none());
    refusals.refuse(attempt, budget);
}

#[test]
fn shows_a_refused_attempt() {
    let (mut refusals, shown, budget, _held) = record(90);

    refuse(&mut refusals, Attempt::LiveAdmission, &budget, 20);

    assert!(shown.load(Ordering::Acquire));
}

#[test]
fn keeps_showing_while_another_attempt_stays_refused() {
    // Goal: an attempt that goes through leaves the flag up while another attempt is refused.
    // Method: refuse the live admission and the catch-up, then let the live admission through.
    let (mut refusals, shown, budget, held) = record(90);
    refuse(&mut refusals, Attempt::LiveAdmission, &budget, 20);
    refuse(&mut refusals, Attempt::CatchUp, &budget, 30);
    drop(held);

    assert!(runs(&mut refusals, Attempt::LiveAdmission, &budget));
    refusals.clear(Attempt::LiveAdmission);

    assert!(shown.load(Ordering::Acquire));
}

#[test]
fn shows_nothing_once_every_refused_attempt_went_through() {
    let (mut refusals, shown, budget, held) = record(90);
    refuse(&mut refusals, Attempt::Launch, &budget, 20);
    drop(held);

    assert!(runs(&mut refusals, Attempt::Launch, &budget));
    refusals.clear(Attempt::Launch);

    assert!(!shown.load(Ordering::Acquire));
}

#[test]
fn shows_no_minute_left_out_for_the_budget() {
    // Goal: a minute a load left out costs its seconds and stops nothing, so the pages show no
    // failure for it.
    let (mut refusals, shown, budget, _held) = record(90);

    refuse(&mut refusals, Attempt::LeftOut, &budget, 20);

    assert!(!shown.load(Ordering::Acquire));
}

#[test]
fn runs_a_refused_attempt_once_the_free_bytes_cover_its_charge() {
    // Goal: an attempt that keeps what it held as it was refused, as a live candidate does, runs
    // again once the free bytes cover its refused charge, and not before.
    // Method: refuse a charge of 20 bytes with 10 free, free 9 more and ask, then one more and ask.
    let (mut refusals, _shown, budget, mut held) = record(90);
    refuse(&mut refusals, Attempt::LiveAdmission, &budget, 20);
    let attempts = refusals.attempts(Attempt::LiveAdmission);

    held.shrink_to(81);
    let held_back = runs(&mut refusals, Attempt::LiveAdmission, &budget);
    held.shrink_to(80);
    let let_through = runs(&mut refusals, Attempt::LiveAdmission, &budget);

    assert!(!held_back);
    assert!(let_through);
    assert_eq!(refusals.attempts(Attempt::LiveAdmission), attempts + 1);
}

#[test]
fn needs_what_a_refused_attempt_let_go_of_as_well_as_its_charge() {
    // Goal: an attempt that lets go of what it held once refused, as a launch step does, waits for
    // room for that too, so it is not tried again the moment its own frees leave room for the
    // charge alone.
    // Method: hold 30 bytes for the step, refuse its charge of 20 with 10 free, let the 30 go, and
    // ask with the room for the charge and with the room for both.
    let (mut refusals, _shown, budget, mut held) = record(60);
    assert!(runs(&mut refusals, Attempt::Launch, &budget));
    let partial = budget.reserve(30).unwrap();
    assert!(budget.reserve(20).is_none());
    drop(partial);
    refusals.refuse(Attempt::Launch, &budget);

    let room_for_the_charge = runs(&mut refusals, Attempt::Launch, &budget);
    held.shrink_to(50);
    let room_for_both = runs(&mut refusals, Attempt::Launch, &budget);

    assert!(!room_for_the_charge);
    assert!(room_for_both);
}

#[test]
fn holds_a_charge_larger_than_the_budget_for_good() {
    let (mut refusals, _shown, budget, held) = record(10);
    refuse(&mut refusals, Attempt::CatchUp, &budget, 200);

    drop(held);

    assert!(refusals.waits(Attempt::CatchUp, &budget));
}

#[test]
fn reads_no_refusal_of_another_thread_as_its_own() {
    // Goal: a charge another holder of the budget was refused on its own thread, as the page's
    // reader or the packing thread is, sets no need on the store's attempt.
    // Method: refuse a large charge on another thread, then the attempt's own small one.
    let (mut refusals, _shown, budget, mut held) = record(90);
    assert!(runs(&mut refusals, Attempt::LiveAdmission, &budget));
    assert!(budget.reserve(20).is_none());
    std::thread::scope(|scope| {
        scope.spawn(|| assert!(budget.reserve(80).is_none()));
    });

    refusals.refuse(Attempt::LiveAdmission, &budget);
    held.shrink_to(80);

    assert!(!refusals.waits(Attempt::LiveAdmission, &budget));
}

#[test]
fn holds_a_refused_attempt_through_smaller_reservations_taken_and_dropped() {
    // Goal: a page that takes and drops a reservation smaller than the refused charge at every
    // turn starts no attempt, as a page's question does.
    let (mut refusals, _shown, budget, mut held) = record(70);
    refuse(&mut refusals, Attempt::CatchUp, &budget, 40);
    held.shrink_to(61);
    let attempts = refusals.attempts(Attempt::CatchUp);

    for _turn in 0..5 {
        let question = budget.reserve(29).unwrap();
        assert!(!runs(&mut refusals, Attempt::CatchUp, &budget));
        drop(question);
        assert!(!runs(&mut refusals, Attempt::CatchUp, &budget));
    }

    assert_eq!(refusals.attempts(Attempt::CatchUp), attempts);
}
