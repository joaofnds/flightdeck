//! Tests of a launch taken turn by turn as the window sees it: what it hands the window at its
//! first View, and while it goes on reading the processes of the minutes before the newest.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{Held, Ring, Shared, Staged, StartupState, View, recording};
use crate::live::identity_fixture::Fixture;

#[test]
fn a_launch_shown_again_during_its_fill_hands_the_window_a_view_before_it_completes() {
    // Goal: a window hidden and shown again while the launch reads the processes of the
    // minutes before the newest takes a View of the launch as it stands, not one that waits
    // until the launch completes. Method: launch on four minutes sealed with their Apps to the
    // first View, hide the window and take the launch's turn, show it again, and take turns
    // until the window can take a View.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    drop(launch.until_view());
    assert!(launch.shared.set_active(false));
    assert!(!launch.turn());

    assert!(launch.shared.set_active(true));
    let view = launch.until_view();

    assert!(launch.held.startup == StartupState::Primary);
    assert!(!view.apps.is_empty());
}

#[test]
fn a_question_asked_before_the_first_view_is_answered_at_primary_once_the_launch_reads_its_second()
{
    // Goal: a page that asks while the launch reads takes the reading it asked for as soon as
    // the launch has read that second's processes, which it reads first, while the launch still
    // reads the minutes before, rather than hear that the second is not read yet and ask again
    // after the launch ends. Method: launch on four minutes sealed with their Apps, ask for the
    // newest second before the first turn, and take turns until the Store answers.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    let handle = launch.shared.queries.handle(std::thread::current());
    handle.submit(follow_latest()).unwrap();

    let outcome = launch.until_answered(&handle);

    let super::QueryOutcome::Ready(context) = outcome else {
        panic!("the launch did not answer with the reading: {outcome:?}");
    };
    assert_eq!(context.readiness(), super::QueryReadiness::Primary);
}

#[test]
fn a_question_asked_of_a_hidden_window_during_the_fill_hears_its_second_is_not_read_yet() {
    // Goal: a launch parked for a hidden window, which reads no second until the window shows
    // again, tells a page that asks for a second whose processes it has not read so at once,
    // rather than leave the page to wait out its whole bound. Method: launch on four minutes
    // sealed with their Apps to the first View, hide the window, ask for the newest second, and
    // take the turn that parks.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    drop(launch.until_view());
    assert!(!launch.staged.startup.selected_loaded());
    assert!(launch.shared.set_active(false));
    let handle = launch.shared.queries.handle(std::thread::current());
    handle.submit(follow_latest()).unwrap();

    assert!(!launch.turn());

    let reply = handle.take().unwrap();
    assert!(
        matches!(
            reply.outcome,
            super::QueryOutcome::NeedsLoad(super::QueryNeedsLoad::AppsPending)
        ),
        "{:?}",
        reply.outcome
    );
}

#[test]
fn a_launch_that_starts_again_after_its_first_view_has_the_window_wait_for_its_next() {
    // Goal: a launch that lets go of what it read and starts again after its first View, as it
    // does when the collector starts a new run, has the window wait for the View of the launch
    // that starts again rather than take the readings the store let go of as caught up.
    // Method: launch on four minutes sealed with their Apps to the first View, start the
    // collector's next run, and take turns until the launch starts again.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    drop(launch.until_view());
    let _next = Fixture::new_mode(true, 2, Some(&fixture));

    launch.until_restart();

    assert!(launch.shared.pending());
    assert!(launch.shared.take().is_none());
}

#[test]
fn a_launch_shown_again_on_another_recording_during_its_fill_keeps_its_view_and_says_why() {
    // Goal: a window hidden and shown again while the launch reads the processes of the
    // minutes before the newest, when the recording's identity names another recording by
    // then, keeps the seconds it showed and hears that the recording is foreign, as a started
    // store's window does, rather than wait for a View that never comes. Method: launch on
    // four minutes sealed with their Apps to the first View, hide the window, change the
    // identity, take the turn that wakes from the hidden window's park, show the window
    // again, and take one turn.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    let shown = launch.until_view();
    assert!(launch.shared.set_active(false));
    let mut foreign = collector::recording::read_identity(&fixture.root).unwrap();
    foreign.0[0] ^= 1;
    std::fs::write(
        fixture.root.join("identity"),
        format!("{}\n", collector::recording::identity_text(foreign)),
    )
    .unwrap();
    assert!(!launch.turn());

    assert!(launch.shared.set_active(true));
    assert!(!launch.turn());

    let refused = launch.shared.take().unwrap();
    assert_eq!(refused.failure, Some(super::Failure::ForeignRecording));
    assert_eq!(refused.seconds, shown.seconds);
}

#[test]
fn a_launch_that_left_out_a_minute_to_read_again_does_not_resume_past_it() {
    // Goal: a launch whose load left out a minute for a reason that may clear, as a loader
    // that failed to start leaves one out, reads the hour again at its next catch-up rather
    // than resume from its newest second past the hole. Method: launch on four minutes to the
    // turn that reads their App parts, record what a loader that failed to start leaves out,
    // and take turns to the first View.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    launch.until_parts();
    launch.held.left_out = Some(super::Failure::Loader(io::ErrorKind::WouldBlock));

    drop(launch.until_view());

    assert!(launch.held.startup == StartupState::Primary);
    assert!(!launch.held.resumes_from_newest);
}

#[test]
fn a_launch_that_left_out_no_minute_resumes_from_its_newest_second() {
    // Goal: the converse, a launch that read every minute goes on from its newest second at
    // its next catch-up. Method: launch on four minutes to the first View.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());

    drop(launch.until_view());

    assert!(launch.held.left_out.is_none());
    assert!(launch.held.resumes_from_newest);
}

#[test]
fn a_launch_on_minutes_sealed_without_app_parts_has_the_window_wait_for_their_apps() {
    // Goal: a launch whose minutes sealed no App parts, as the persister seals a minute of
    // more Apps than its parts hold, hands over a first View that says its Apps are still
    // loading, since the window would draw those seconds as ones whose Apps are unavailable,
    // and says they are loaded once the launch has read them. Method: launch on four minutes
    // sealed without App parts to the first View, then to the launch's end.
    let fixture = four_minutes_sealed(Fixture::seal_minute);
    let mut launch = Launching::new(&fixture.root, Held::without_recording());

    let first = launch.until_view();
    assert!(launch.held.startup == StartupState::Primary);
    assert!(!first.apps_loaded);
    drop(first);
    launch.until_complete();
    let complete = launch.until_view();

    assert!(complete.apps_loaded);
    assert!(complete.apps.seconds().all(|apps| apps.missing().is_none()));
}

#[test]
fn a_launch_on_minutes_sealed_with_app_parts_says_its_apps_are_loaded_at_its_first_view() {
    // Goal: the converse, a launch whose minutes sealed their App parts draws their Apps at
    // its first View. Method: launch on four minutes sealed with their Apps to the first View.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());

    let first = launch.until_view();

    assert!(launch.held.startup == StartupState::Primary);
    assert!(first.apps_loaded);
}

#[test]
fn a_launch_whose_budget_cannot_hold_its_app_parts_waits_and_reads_them_once_it_can() {
    // Goal: a launch whose budget cannot hold what it reads of its minutes' App parts waits for
    // room rather than fail or start again, and hands over its first View with their Apps once
    // the budget frees. Method: launch on four minutes sealed with their Apps to the turn that
    // reads their App parts, take what the budget has left, take turns until the launch waits
    // on the budget, give back what was taken, and take turns to the first View.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    launch.until_parts();
    let taken = launch.take_what_the_budget_has_left();
    launch.until_blocked();
    assert!(launch.staged.startup.reads_parts_next());
    drop(taken);

    let first = launch.until_view();

    assert_eq!(launch.restarts(), 0);
    assert!(first.apps_loaded);
    assert!(!first.apps.is_empty());
}

#[test]
fn a_fill_whose_budget_cannot_hold_its_app_rule_completes_with_its_unread_seconds_refused() {
    // Goal: a launch whose budget cannot hold the App rule's buffers when its fill starts ends
    // the fill rather than wait with no end, so it completes and a question for a second whose
    // processes it did not read hears that the budget refused them, not that they are not read
    // yet. Method: launch on four minutes sealed with their Apps to the first View, take what
    // the budget has left, take turns to the launch's end, give back what was taken, and ask
    // for the newest second, which the fill reads first.
    let fixture = four_minutes();
    let mut launch = Launching::new(&fixture.root, Held::without_recording());
    drop(launch.until_view());
    let taken = launch.take_what_the_budget_has_left();
    launch.until_complete();
    drop(taken);
    let handle = launch.shared.queries.handle(std::thread::current());
    handle.submit(follow_latest()).unwrap();

    let outcome = launch.answered(&handle);

    assert_eq!(launch.restarts(), 0);
    assert!(launch.held.startup == StartupState::Complete);
    let super::QueryOutcome::Ready(context) = outcome else {
        panic!("the Store did not answer with the reading: {outcome:?}");
    };
    assert!(matches!(
        context.selected().apps().processes(),
        Err(super::Missing::Budget)
    ));
}

/// A question that follows the newest second.
fn follow_latest() -> super::QueryRequest {
    super::QueryRequest {
        epoch: 0,
        source: None,
        selection: super::QuerySelection::FollowLatest,
    }
}

/// Two ticks in each of four minutes, each sealed with its Apps, so the launch's fill has
/// minutes left to read once its first View goes out.
fn four_minutes() -> Fixture {
    four_minutes_sealed(|fixture, minute| {
        fixture.seal_minute_derived(minute, &persistence::sealed_apps::SealedApps::default());
    })
}

/// Two ticks in each of four minutes, each sealed by `seal`.
fn four_minutes_sealed(seal: impl Fn(&Fixture, u64)) -> Fixture {
    let mut fixture = Fixture::new();
    for minute in 0..4 {
        fixture.publish_with_events(minute * 60 + 5, &[]);
        fixture.publish_with_events(minute * 60 + 6, &[]);
        seal(&fixture, minute);
        fixture.skip_run_ticks(58);
    }

    fixture
}

/// The turns a launch on a test's recording takes at most.
const TURNS_MAX: usize = recording::MINUTES_MAX * 4;

/// A launch a test takes turn by turn as `startup_staged` takes it, with what a window's Store
/// takes its Views from.
pub(super) struct Launching {
    root: PathBuf,
    pub(super) held: Held,
    ring: Ring,
    pub(super) shared: Shared,
    operation: crate::cancellation::Operation,
    staged: Staged,
}

impl Launching {
    pub(super) fn new(root: &Path, mut held: Held) -> Self {
        let ring = super::make_ring(root, &held.payload_budget);
        let shared = Shared::starting();
        let operation = Arc::clone(&shared.cancellation).operation(0).unwrap();
        held.startup = StartupState::Loading;

        Self {
            root: root.to_path_buf(),
            held,
            ring,
            shared,
            operation,
            staged: Staged::new(),
        }
    }

    /// Takes the launch's next turn, and says whether the launch has ended.
    pub(super) fn turn(&mut self) -> bool {
        // A turn that parks, as one does for a hidden window or between attempts, takes this
        // token and goes on.
        std::thread::current().unpark();
        super::startup_staged_next(
            &self.root,
            &mut self.held,
            &mut self.ring,
            &self.shared,
            &self.operation,
            &mut self.staged,
        )
        .unwrap()
    }

    /// Takes turns until the launch reads its minutes' App parts at its next turn.
    pub(super) fn until_parts(&mut self) {
        for _ in 0..TURNS_MAX {
            if self.staged.startup.reads_parts_next() {
                return;
            }
            assert!(
                !self.turn(),
                "the launch ended before it read its App parts"
            );
        }
        panic!("the launch did not reach its App parts");
    }

    /// Takes turns until the window can take a View, and takes it.
    pub(super) fn until_view(&mut self) -> Arc<View> {
        for _ in 0..TURNS_MAX {
            if let Some(view) = self.shared.take() {
                return view;
            }
            assert!(
                !self.turn(),
                "the launch ended before the window could take a View"
            );
        }
        panic!("the launch handed the window no View");
    }

    /// Takes turns until the Store answers the question `handle` asked, and takes the answer.
    pub(super) fn until_answered(&mut self, handle: &super::QueryHandle) -> super::QueryOutcome {
        for _ in 0..TURNS_MAX {
            if let Some(reply) = handle.take() {
                return reply.outcome;
            }
            assert!(!self.turn(), "the launch ended before the Store answered");
        }
        panic!("the Store did not answer");
    }

    /// The answer the Store gives the question `handle` asked once the launch has ended, served
    /// as the Store's run loop serves it.
    pub(super) fn answered(&mut self, handle: &super::QueryHandle) -> super::QueryOutcome {
        super::run_queries(&mut self.held, &mut self.ring, &self.shared.queries);
        handle
            .take()
            .expect("the Store answers at its serve")
            .outcome
    }

    /// Takes turns until the launch lets go of what it read and starts again.
    pub(super) fn until_restart(&mut self) {
        let restarts = self.restarts();
        for _ in 0..TURNS_MAX {
            assert!(!self.turn(), "the launch ended without starting again");
            if self.restarts() > restarts {
                return;
            }
        }
        panic!("the launch did not start again");
    }

    /// How many times the launch let go of what it read and started again.
    pub(super) fn restarts(&self) -> u64 {
        self.shared
            .startup_restarts
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Reserves all the launch's budget has left, which the launch has room for again once the
    /// reservation is dropped.
    pub(super) fn take_what_the_budget_has_left(&self) -> crate::byte_budget::ByteReservation {
        let budget = &self.held.payload_budget;
        budget.reserve(budget.maximum() - budget.used()).unwrap()
    }

    /// Takes turns until the launch waits for room in its budget.
    pub(super) fn until_blocked(&mut self) {
        for _ in 0..TURNS_MAX {
            assert!(
                !self.turn(),
                "the launch ended without waiting for its budget"
            );
            if self.staged.blocked.is_some() {
                return;
            }
        }
        panic!("the launch did not wait for its budget");
    }

    /// Takes turns until the launch ends.
    pub(super) fn until_complete(&mut self) {
        for _ in 0..TURNS_MAX {
            if self.turn() {
                return;
            }
        }
        panic!("the launch did not end");
    }
}
