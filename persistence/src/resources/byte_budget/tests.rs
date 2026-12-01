use std::sync::Arc;

use super::{ByteBudget, Refusal, refusal_adopt, refusal_carried};

#[test]
fn releases_unused_capacity_without_detaching_the_remaining_owner() {
    // Goal: bounded preflight room can return without an unaccounted ownership gap.
    // Method: shrink one of two owners and reuse exactly the newly available capacity.
    let budget = Arc::new(ByteBudget::new(100));
    let mut first = budget.reserve(80).unwrap();
    let second = budget.reserve(10).unwrap();

    first.shrink_to(30);

    assert_eq!(first.bytes(), 30);
    assert_eq!(budget.used(), 40);
    assert_eq!(budget.used_peak(), 90);
    let reused = budget.reserve(60).unwrap();
    assert_eq!(budget.used(), 100);
    drop(first);
    assert_eq!(budget.used(), 70);
    drop(second);
    drop(reused);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.used_peak(), 100);
}

#[test]
fn grows_an_owner_only_by_room_that_fits() {
    // Goal: an owner charged as its allocation grows never takes more than the budget holds.
    // Method: grow one owner to the limit, refuse one byte more, then release it whole.
    let budget = Arc::new(ByteBudget::new(100));
    let mut reservation = budget.reserve(60).unwrap();

    let grown = reservation.grow(40);
    let refused = reservation.grow(1);

    assert!(grown);
    assert!(!refused);
    assert_eq!(reservation.bytes(), 100);
    assert_eq!(budget.used(), 100);
    assert_eq!(budget.used_peak(), 100);
    drop(reservation);
    assert_eq!(budget.used(), 0);
}

#[test]
fn names_the_budget_an_owner_is_charged_to() {
    // Goal: a holder can tell which budget an owner's bytes count against.
    // Method: reserve from one of two budgets of equal size and ask the owner about each.
    let budget = Arc::new(ByteBudget::new(100));
    let other_budget = Arc::new(ByteBudget::new(100));

    let reservation = budget.reserve(10).unwrap();

    assert!(reservation.charged_to(&budget));
    assert!(!reservation.charged_to(&other_budget));
}

#[test]
fn permits_an_unchanged_or_empty_reservation_without_releasing_twice() {
    // Goal: no-op and full release preserve accounting through the owner's later drop.
    // Method: shrink one owner to its current charge and then to zero.
    let budget = Arc::new(ByteBudget::new(80));
    let mut reservation = budget.reserve(80).unwrap();

    reservation.shrink_to(80);
    assert_eq!(budget.used(), 80);
    reservation.shrink_to(0);

    assert_eq!(reservation.bytes(), 0);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.used_peak(), 80);
    drop(reservation);
    assert_eq!(budget.used(), 0);
}

#[test]
fn retains_the_largest_overlapping_reservation_after_release() {
    // Goal: the peak records overlap rather than the limit or cumulative requests.
    // Method: release part of a peak, reserve again below it, then release every owner.
    let budget = Arc::new(ByteBudget::new(100));
    let first = budget.reserve(30).unwrap();
    let second = budget.reserve(20).unwrap();

    drop(first);
    let third = budget.reserve(10).unwrap();
    drop(second);
    drop(third);

    assert_eq!(budget.used(), 0);
    assert_eq!(budget.used_peak(), 50);
    assert_eq!(budget.maximum(), 100);
}

#[test]
fn excludes_refused_requests_and_accepts_the_exact_limit() {
    // Goal: refused work cannot inflate the peak or consume room for a later valid request.
    // Method: refuse an overlapping request, then fill the exact remaining capacity.
    let budget = Arc::new(ByteBudget::new(100));
    let first = budget.reserve(60).unwrap();

    assert!(budget.reserve(41).is_none());
    assert_eq!(budget.used(), 60);
    assert_eq!(budget.used_peak(), 60);
    let second = budget.reserve(40).unwrap();

    assert_eq!(budget.used(), 100);
    assert_eq!(budget.used_peak(), 100);
    drop(first);
    drop(second);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.used_peak(), 100);
}

#[test]
fn rejects_overflow_without_changing_the_peak() {
    // Goal: reservation arithmetic cannot wrap either counter.
    // Method: hold the largest representable reservation and refuse one additional byte.
    let budget = Arc::new(ByteBudget::new(usize::MAX));
    let reservation = budget.reserve(usize::MAX).unwrap();

    assert!(budget.reserve(1).is_none());
    drop(reservation);

    assert_eq!(budget.used(), 0);
    assert_eq!(budget.used_peak(), usize::MAX);
}

#[test]
fn records_overlapping_reservations_from_shared_callers() {
    // Goal: all callers contribute to one peak, independent of their execution order.
    // Method: join eight reserving threads while retaining every returned owner.
    let budget = Arc::new(ByteBudget::new(64));

    let reservations = std::thread::scope(|scope| {
        let callers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| budget.reserve(8).unwrap()))
            .collect();

        callers
            .into_iter()
            .map(|caller| caller.join().unwrap())
            .collect::<Vec<_>>()
    });

    assert_eq!(budget.used(), 64);
    assert_eq!(budget.used_peak(), 64);
    drop(reservations);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.used_peak(), 64);
}

#[test]
fn records_the_charge_it_refused_on_this_thread_with_the_bytes_in_use() {
    // Goal: a caller the budget refused learns what its refused charge asked for and how many
    // bytes were in use as it was refused, so it can tell when the charge would fit.
    let budget = Arc::new(ByteBudget::new(100));
    let _held = budget.reserve(90).unwrap();

    assert!(budget.reserve(20).is_none());

    assert_eq!(
        budget.refusal_here(),
        Some(Refusal {
            charge_bytes: 20,
            used_bytes: 90,
        })
    );
}

#[test]
fn keeps_the_last_refusal_of_a_grow() {
    let budget = Arc::new(ByteBudget::new(100));
    let mut held = budget.reserve(90).unwrap();
    assert!(budget.reserve(40).is_none());

    assert!(!held.grow(30));

    assert_eq!(budget.refusal_here().unwrap().charge_bytes, 30);
}

#[test]
fn records_no_refusal_another_thread_met() {
    // Goal: a refusal of another holder of the budget, on its own thread, is not this thread's.
    let budget = Arc::new(ByteBudget::new(100));
    let _held = budget.reserve(90).unwrap();

    std::thread::scope(|scope| {
        scope.spawn(|| assert!(budget.reserve(20).is_none()));
    });

    assert_eq!(budget.refusal_here(), None);
}

#[test]
fn hands_a_refusal_to_the_thread_that_joins_the_one_that_met_it() {
    // Goal: a thread working for another, as a loader works for the Store, hands its refusal back.
    let budget = Arc::new(ByteBudget::new(100));
    let _held = budget.reserve(90).unwrap();

    let carried = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                assert!(budget.reserve(20).is_none());
                refusal_carried()
            })
            .join()
            .unwrap()
    });
    refusal_adopt(carried);

    assert_eq!(budget.refusal_here().unwrap().charge_bytes, 20);
}

#[test]
fn forgets_the_refusal_on_this_thread() {
    let budget = Arc::new(ByteBudget::new(100));
    let _held = budget.reserve(90).unwrap();
    assert!(budget.reserve(20).is_none());

    budget.refusal_forget_here();

    assert_eq!(budget.refusal_here(), None);
}

#[test]
fn names_no_refusal_another_budget_met_on_this_thread() {
    let budget = Arc::new(ByteBudget::new(100));
    let other_budget = Arc::new(ByteBudget::new(10));

    assert!(other_budget.reserve(20).is_none());

    assert_eq!(budget.refusal_here(), None);
}
