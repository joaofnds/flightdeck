use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::activity_tests::wait_until_paused;
use super::tests::view_where;
use super::{ByteBudget, Store};
use crate::live::identity_fixture::Fixture;

/// How long the test waits between two of the ring's publications, longer than the wait a store
/// took after a refused read, so a store that read again at each wait turns more often than the
/// ring publishes.
const PUBLICATION_INTERVAL: Duration = Duration::from_millis(150);

const PUBLICATIONS: u64 = 20;

/// A started store over a ring of one second, whose budget the test then leases whole, so the
/// store's read of the next second is refused.
fn refused_store(fixture: &mut Fixture) -> (Store, crate::store::ByteReservation) {
    fixture.publish_with_system_rows(100);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&fixture.root, Arc::clone(&budget)).unwrap();
    view_where(&store, |view| view.seconds.len() == 1);
    let lease = budget.reserve(budget.maximum() - budget.used()).unwrap();
    fixture.publish_with_system_rows(101);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !store.budget_refused() {
        assert!(
            Instant::now() < deadline,
            "the store's read was never refused"
        );
        thread::sleep(Duration::from_millis(5));
    }

    (store, lease)
}

fn publish_paced(fixture: &mut Fixture) {
    for second in 0..PUBLICATIONS {
        thread::sleep(PUBLICATION_INTERVAL);
        fixture.publish_with_system_rows(102 + second);
    }
}

#[test]
fn a_shown_store_whose_read_the_budget_refused_turns_no_more_often_than_its_ring_publishes() {
    // Goal: a store waiting for the bytes its refused read asked for rests between turns rather
    // than reading again at every short wait.
    // Method: refuse a started store's read, publish twenty seconds slower than its short wait,
    // and count its turns.
    let mut fixture = Fixture::new();
    let (store, lease) = refused_store(&mut fixture);
    let turns = store.run_turns();

    publish_paced(&mut fixture);

    let taken = store.run_turns() - turns;
    assert!(taken <= PUBLICATIONS, "{taken} turns");
    assert!(store.budget_refused());
    drop(lease);
}

#[test]
fn a_hidden_store_whose_read_the_budget_refused_takes_no_turn() {
    let mut fixture = Fixture::new();
    let (store, lease) = refused_store(&mut fixture);
    store.set_active(false);
    wait_until_paused(&store);
    let turns = store.run_turns();

    publish_paced(&mut fixture);

    assert_eq!(store.run_turns(), turns);
    drop(lease);
}

#[test]
fn a_store_whose_read_the_budget_refused_takes_the_second_in_once_the_bytes_come_free() {
    let mut fixture = Fixture::new();
    let (store, lease) = refused_store(&mut fixture);

    drop(lease);

    view_where(&store, |view| {
        view.seconds
            .last()
            .is_some_and(|second| second.wall_ns == 101_000_000_000)
    });
    assert!(!store.budget_refused());
}

/// A store whose launch over three sealed minutes the budget refuses before its first View.
fn refused_launch() -> (Store, Fixture) {
    let fixture = crate::store::startup_tests::primary_fixture();
    let store =
        Store::start_with_budget(&fixture.root, Arc::new(ByteBudget::new(64 * 1024))).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !store.budget_refused() {
        assert!(Instant::now() < deadline, "the launch was never refused");
        thread::sleep(Duration::from_millis(5));
    }

    (store, fixture)
}

#[test]
fn a_shown_store_whose_launch_the_budget_refused_turns_no_more_often_than_its_ring_publishes() {
    let (store, mut fixture) = refused_launch();
    let turns = store.startup_turns();

    for second in 0..PUBLICATIONS {
        thread::sleep(PUBLICATION_INTERVAL);
        fixture.publish_with_system_rows(1_200 + second);
    }

    let taken = store.startup_turns() - turns;
    assert!(taken <= PUBLICATIONS, "{taken} turns");
    assert!(store.budget_refused());
}

#[test]
fn a_hidden_store_whose_launch_the_budget_refused_takes_no_turn() {
    let (store, mut fixture) = refused_launch();
    store.set_active(false);
    wait_until_paused(&store);
    let turns = store.startup_turns();

    for second in 0..PUBLICATIONS {
        thread::sleep(PUBLICATION_INTERVAL);
        fixture.publish_with_system_rows(1_200 + second);
    }

    assert_eq!(store.startup_turns(), turns);
}
