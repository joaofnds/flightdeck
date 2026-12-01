use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Instant;

use super::*;
use crate::cancellation::Cancellation;
use crate::live::identity_fixture::Fixture;
use crate::store::recording::staged::{Advance, Input, Startup};
use crate::store::startup_tests::{primary_fixture, usage};

/// A launch over `primary_fixture`'s three sealed minutes, turned as the Store's thread turns it.
struct Launch {
    fixture: Fixture,
    held: Held,
    ring: Ring,
    startup: Startup,
    blocked: Option<StartupCapacity>,
    shared: Shared,
    budget: Arc<ByteBudget>,
    operation: Operation,
}

impl Launch {
    fn new() -> Self {
        let fixture = primary_fixture();
        let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
        let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
        held.startup = StartupState::Loading;
        let ring = make_ring(&fixture.root, &budget);

        Self {
            fixture,
            held,
            ring,
            startup: Startup::new(),
            blocked: None,
            shared: Shared::starting(),
            budget,
            operation: Arc::new(Cancellation::default()).operation(0).unwrap(),
        }
    }

    /// A launch turned until it handed over its first View.
    fn primary() -> Self {
        let mut launch = Self::new();
        for _ in 0..recording::MINUTES_MAX * 4 {
            if launch.held.startup == StartupState::Primary {
                return launch;
            }
            assert!(!launch.turn());
        }
        panic!("the launch handed over no View");
    }

    /// One turn of the launch, which says whether it is complete. A turn whose attempt waits for
    /// bytes rests until the thread is unparked, so the test unparks it first.
    fn turn(&mut self) -> bool {
        thread::current().unpark();
        let input = Input {
            root: &self.fixture.root,
            budget: &self.budget,
            operation: &self.operation,
        };
        startup_staged_turn(
            &input,
            &mut self.held,
            &mut self.ring,
            &self.shared,
            &mut self.startup,
            &mut self.blocked,
        )
        .unwrap()
    }

    /// One turn of the store's thread: a turn of the launch while it has not completed, and a
    /// started store's step once it has.
    fn store_turn(&mut self) {
        if self.held.startup == StartupState::Primary {
            self.turn();
            return;
        }

        step(
            &mut self.held,
            &mut self.ring,
            Ok(()),
            &Mailbox::new(),
            &self.operation,
            Publication::Progress,
        )
        .unwrap();
    }

    fn lease_all(&self) -> ByteReservation {
        self.budget
            .reserve(self.budget.maximum() - self.budget.used())
            .unwrap()
    }

    /// Frees all but one byte short of what `refused` needs to fit again from `lease`, then acts
    /// five times with `act` around a reservation of those bytes taken and dropped, as a page
    /// takes and drops a question's, and returns how many times `refused` ran meanwhile.
    fn held_back(
        &mut self,
        lease: &mut ByteReservation,
        refused: Attempt,
        mut act: impl FnMut(&mut Self),
    ) -> u64 {
        let bytes = self.held.refusals.need_bytes(refused).unwrap() - 1;
        tests::free(lease, &self.budget, bytes);
        let attempts = self.held.refusals.attempts(refused);
        for _turn in 0..5 {
            let question = self.budget.reserve(bytes).unwrap();
            act(self);
            drop(question);
            act(self);
        }
        self.held.refusals.attempts(refused) - attempts
    }
}

#[test]
fn a_launch_step_the_budget_refused_waits_for_the_bytes_it_asked_for() {
    // Goal: a launch step the budget refused while the launch loads (R4) is not taken again while
    // a page takes and drops less than it asked for, and is once that much came free.
    let mut launch = Launch::new();
    let mut lease = launch.lease_all();
    assert!(!launch.turn());
    assert!(launch.held.refusals.refused(Attempt::Launch));
    assert!(launch.held.refusals.shown().load(Ordering::Acquire));

    let held_back = launch.held_back(&mut lease, Attempt::Launch, |launch| {
        assert!(!launch.turn());
    });
    drop(lease);
    let attempts = launch.held.refusals.attempts(Attempt::Launch);
    assert!(!launch.turn());

    assert_eq!(held_back, 0);
    assert_eq!(launch.held.refusals.attempts(Attempt::Launch) - attempts, 1);
    assert!(!launch.held.refusals.refused(Attempt::Launch));
    assert!(!launch.held.refusals.shown().load(Ordering::Acquire));
}

#[test]
fn a_live_read_the_budget_refused_at_the_launchs_barrier_waits_for_the_bytes_it_asked_for() {
    // Goal: the launch's read of the ring before its first View (R5a) waits as a started store's
    // read does.
    // Method: turn the launch to the barrier before its first View, lease every byte, turn, then
    // free less than the refused charge, then all of it.
    let mut launch = Launch::new();
    let input = Input {
        root: &launch.fixture.root,
        budget: &launch.budget,
        operation: &launch.operation,
    };
    for _ in 0..recording::MINUTES_MAX * 4 {
        let advance = launch
            .startup
            .advance(&input, &mut launch.held, &mut launch.ring)
            .unwrap();
        if matches!(advance, Advance::Primary) {
            break;
        }
    }
    // A tick past the sealed minutes, which the barrier's first turn finds unread once it opens
    // the ring, so the launch hands over no View before the next turn reads it.
    launch.fixture.publish_with_usage(1122, &usage(122));
    assert!(!launch.turn());
    assert!(launch.held.startup == StartupState::Loading);
    let mut lease = launch.lease_all();
    assert!(!launch.turn());
    assert!(launch.held.refusals.refused(Attempt::LiveAdmission));

    let held_back = launch.held_back(&mut lease, Attempt::LiveAdmission, |launch| {
        assert!(!launch.turn());
    });
    drop(lease);
    let attempts = launch.held.refusals.attempts(Attempt::LiveAdmission);
    assert!(!launch.turn());

    assert_eq!(held_back, 0);
    assert_eq!(
        launch.held.refusals.attempts(Attempt::LiveAdmission) - attempts,
        1
    );
    assert!(!launch.held.refusals.refused(Attempt::LiveAdmission));
}

#[test]
fn a_live_read_the_budget_refused_after_the_launchs_first_view_waits_for_the_bytes_it_asked_for() {
    // Goal: the launch's read of the ring once it handed over a View (R5b), which it takes at
    // every turn before anything gates the launch, waits as a started store's read does.
    // Method: refuse that read, then turn the store five times around a smaller reservation and
    // once more after freeing the lease. This launch has nothing left to charge, so it completes
    // at the turn after the refusal, and the store's later turns are a started store's steps.
    let mut launch = Launch::primary();
    launch.fixture.publish_with_usage(1122, &usage(122));
    let newest = launch.held.newest.unwrap().publication;
    let mut lease = launch.lease_all();
    assert!(!launch.turn());
    assert!(launch.held.refusals.refused(Attempt::LiveAdmission));

    let held_back = launch.held_back(&mut lease, Attempt::LiveAdmission, Launch::store_turn);
    drop(lease);
    let attempts = launch.held.refusals.attempts(Attempt::LiveAdmission);
    launch.store_turn();

    assert_eq!(held_back, 0);
    assert_eq!(
        launch.held.refusals.attempts(Attempt::LiveAdmission) - attempts,
        1
    );
    assert!(launch.held.newest.unwrap().publication > newest);
}

#[test]
fn a_launch_the_budget_refused_outside_a_step_shows_it_and_restarts_waiting_for_its_bytes() {
    // Goal: a refusal that ends a launch turn outside its steps, which no route reaches at HEAD
    // since the launch's check charges nothing, still shows the pages the budget failure, and the
    // launch it restarts waits for the bytes rather than reading the hour again at once.
    // Method: refuse a charge on the store's thread, then end a turn as such a refusal does.
    let Launch {
        fixture,
        mut held,
        mut ring,
        shared,
        budget,
        ..
    } = Launch::primary();
    let mut staged = Staged::new();
    staged.untouched = false;
    let lease = budget.reserve(budget.maximum() - budget.used()).unwrap();
    assert!(budget.reserve(1).is_none());

    thread::current().unpark();
    startup_staged_next_blocked(&mut held, &mut ring, &shared, &mut staged);
    startup_staged_next_restart(&fixture.root, &mut held, &mut ring, &shared, &mut staged);

    assert!(held.refusals.refused(Attempt::Launch));
    assert!(held.refusals.shown().load(Ordering::Acquire));
    assert!(staged.blocked.is_some());
    drop(lease);
}

#[test]
fn a_new_runs_ring_the_budget_refused_to_open_waits_for_the_bytes_it_asked_for() {
    // Goal: the opening of a new run's ring the budget refused (R7) is not tried again at the
    // registry's next look while a page takes and drops less than it asked for, and is once that
    // much came free, after which the store follows the new run.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    let mut ring = make_ring(&fixture.root, &budget);
    let look = |held: &mut Held, ring: &mut Ring| {
        ring.look_at_registry_next();
        step(
            held,
            ring,
            Ok(()),
            &Mailbox::new(),
            &operation,
            Publication::Progress,
        )
        .unwrap();
    };
    // The first look opens the ring, and the second reads its tick, so the store has caught up
    // with the old run when the new one registers.
    look(&mut held, &mut ring);
    look(&mut held, &mut ring);
    let old = ring.identity().unwrap();
    let mut later = Fixture::new_mode(true, 2, Some(&fixture));
    later.publish_with_system_rows(200);
    let mut lease = budget.reserve(budget.maximum() - budget.used()).unwrap();
    look(&mut held, &mut ring);
    assert!(held.refusals.refused(Attempt::Follow));
    assert_eq!(held.failure, Some(Failure::Budget));
    let bytes = held.refusals.need_bytes(Attempt::Follow).unwrap() - 1;
    tests::free(&mut lease, &budget, bytes);
    let attempts = held.refusals.attempts(Attempt::Follow);

    for _turn in 0..5 {
        let question = budget.reserve(bytes).unwrap();
        look(&mut held, &mut ring);
        drop(question);
        look(&mut held, &mut ring);
    }
    let held_back = held.refusals.attempts(Attempt::Follow) - attempts;
    drop(lease);
    look(&mut held, &mut ring);

    assert_eq!(held_back, 0);
    assert_eq!(held.refusals.attempts(Attempt::Follow) - attempts, 1);
    assert!(!held.refusals.refused(Attempt::Follow));
    assert_ne!(ring.identity(), Some(old));
    drop(later);
}

#[test]
fn a_refused_launch_past_its_first_view_waits_while_a_page_waits_on_its_question() {
    // Goal: a launch whose step the budget refused once it handed over a View rests between
    // turns while a page that follows live keeps a question waiting, as a started store does,
    // rather than turning again at once.
    // Method: leave a question in the Store's mailbox, which the launch's wait finds, and time the
    // wait of a refused turn with nothing published.
    let launch = Launch::primary();
    assert!(launch.ring.wakes_on_publication());
    launch
        .shared
        .queries
        .handle(thread::current())
        .submit(QueryRequest {
            epoch: 0,
            source: None,
            selection: QuerySelection::FollowLatest,
        })
        .unwrap();
    let started = Instant::now();

    startup_staged_refused_wait(&launch.held, &launch.ring, &launch.shared);

    assert!(started.elapsed() >= WAIT, "{:?}", started.elapsed());
}
