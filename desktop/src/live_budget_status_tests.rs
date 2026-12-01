//! What a page reads while the live Store's byte budget refuses what it must read next.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;
use viewer::store::{ByteBudget, ByteReservation, Store};

use super::{LiveDashboard, PointsKeeping, Snapshot, Update};
use crate::live_dashboard::input_tests::source_mode::LiveRecording;
use crate::live_source::{BUDGET_REFUSED, Worker};

/// A Store over a recording of one second whose budget is too small for its launch, and a
/// recording it reads, kept until the Store stops.
struct Refused {
    store: Store,
    recording: LiveRecording,
}

impl Refused {
    fn new() -> Self {
        let mut recording = LiveRecording::new();
        recording.publish();
        let store = Store::start_with_budget(&recording.root, Arc::new(ByteBudget::new(64 * 1024)))
            .unwrap();
        until(
            || store.budget_refused(),
            "the Store's budget never refused it",
        );

        Self { store, recording }
    }

    /// A page of `route` whose reader reads this Store.
    fn page(&self, route: &str) -> LiveDashboard {
        let worker =
            Worker::start_from_store(self.recording.root.clone(), self.store.query_handle())
                .unwrap();
        LiveDashboard::new(worker, route.into(), None)
    }
}

/// Waits a bounded time for `holds`, which a Store's thread makes true.
fn until(holds: impl Fn() -> bool, failure: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !holds() {
        assert!(Instant::now() < deadline, "{failure}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A reading of the live Mac whose newest second is `last_second`.
fn snapshot(page: &LiveDashboard, last_second: u64) -> Box<Snapshot> {
    Box::new(Snapshot {
        generation: page.generation,
        catalog: json!({"first_second": last_second - 2, "last_second": last_second}),
        selection: crate::live_source::Presentation::Legacy(viewer::Selection::from_json(
            json!({"second": last_second, "context_last_second": last_second,
                "selected": {"publication": 1}, "summary": {"memory_total_bytes": 4096},
                "trends": []}),
        )),
        apps: None,
        detail: None,
        history: None,
        cpu_detail: None,
        cpu_history: None,
        resident_history: None,
        app_attribution_history: None,
        overview_app_histories: None,
        histories_pending: false,
        points_keeping: PointsKeeping::Kept,
        app_chart_source: crate::live_source::AppChartSource::Reading,
        process_history: None,
        rankings: None,
        app_ranks: None,
        app_parts: None,
        read_ms: 0.0,
    })
}

fn at(second: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(second)
}

/// The colour of the dot beside the page's source pill.
fn dot(page: &LiveDashboard) -> u32 {
    let follows = page.request.second.is_none() && page.snapshot.is_some();
    crate::live_views::chrome::source_pill_dot(&page.status(), follows)
}

#[test]
fn every_page_names_the_budget_while_the_launch_is_refused() {
    // Goal: a launch the budget refuses before it hands over a View shows the pages why, on
    // Overview, Computer and Self, which read "No live readings", "System snapshot" and the
    // reader's state otherwise, with an orange dot.
    let refused = Refused::new();

    for route in ["overview", "computer", "self"] {
        let page = refused.page(route);

        assert_eq!(page.status(), BUDGET_REFUSED, "{route}");
        assert_eq!(dot(&page), crate::charts::ORANGE, "{route}");
    }
}

#[test]
fn a_page_that_fell_to_the_saved_minutes_names_the_budget() {
    // Goal: a page whose reader fell back to the saved minutes while the Store stayed refused
    // names the budget with an orange dot, where it read "Waiting" with a green dot.
    let refused = Refused::new();
    let mut page = refused.page("overview");
    page.snapshot = Some(snapshot(&page, 1_000));

    let status = page.status_at(at(1_010));

    assert_eq!(status, BUDGET_REFUSED);
    assert_eq!(dot(&page), crate::charts::ORANGE);
}

#[test]
fn a_page_keeping_up_with_the_clock_reads_live_while_the_budget_refuses() {
    // Goal: a refusal that clears within three seconds never shows on a page that has a second.
    let refused = Refused::new();
    let mut page = refused.page("overview");
    page.snapshot = Some(snapshot(&page, 1_000));

    assert_eq!(page.status_at(at(1_002)), "Live");
    assert_eq!(page.status_at(at(1_004)), BUDGET_REFUSED);
}

#[test]
fn a_page_whose_clock_changed_says_so_while_the_budget_refuses() {
    let refused = Refused::new();
    let mut page = refused.page("overview");
    page.snapshot = Some(snapshot(&page, 1_000));

    assert_eq!(page.status_at(at(990)), "Clock changed");
}

#[test]
fn a_held_page_names_the_budget() {
    // Goal: a page holding a second names the refusal, since letting go of the hold may end it.
    let refused = Refused::new();
    let mut page = refused.page("overview");
    page.snapshot = Some(snapshot(&page, 1_000));
    page.request.second = Some(999);

    assert_eq!(page.status_at(at(1_001)), BUDGET_REFUSED);
}

#[test]
fn a_page_whose_collector_stopped_names_the_budget() {
    // Goal: while a new run's ring is refused, a page that saw the old run end names the budget
    // rather than a stopped collector, since a collector runs.
    let refused = Refused::new();
    let mut page = refused.page("overview");
    let mut stopped = snapshot(&page, 1_000);
    stopped.catalog["collector_completed"] = json!(true);
    page.snapshot = Some(stopped);

    assert_eq!(page.status_at(at(1_001)), BUDGET_REFUSED);
}

#[test]
fn a_question_the_budget_refused_names_the_budget() {
    // Goal: a page whose own question the budget refused names the budget in its status and its
    // notice, whether or not the Store is refused.
    let mut recording = LiveRecording::new();
    recording.publish();
    let store = recording.start_store();
    let mut page = LiveDashboard::new(
        Worker::start_from_store(recording.root.clone(), store.query_handle()).unwrap(),
        "overview".into(),
        None,
    );
    let generation = page.generation;

    assert!(page.receive(Update::Failed {
        generation,
        message: BUDGET_REFUSED.into(),
    }));

    assert_eq!(page.status(), BUDGET_REFUSED);
    assert_eq!(page.error.as_deref(), Some(BUDGET_REFUSED));
    drop(page);
    drop(store);
}

#[test]
fn another_failure_keeps_its_own_notice_while_the_budget_refuses() {
    let refused = Refused::new();
    let mut page = refused.page("overview");
    let generation = page.generation;

    assert!(page.receive(Update::Failed {
        generation,
        message: "Recording read failed".into(),
    }));

    assert_eq!(page.status(), "Reading unavailable");
}

#[test]
fn a_page_reads_live_again_once_the_refused_bytes_come_free() {
    // Goal: once the bytes a refused read asked for come free, the page that named the budget
    // reads Live again with the dot it has when nothing was refused.
    // Method: lease a started Store's whole budget before its next second, then free it.
    let mut recording = LiveRecording::new();
    recording.publish();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&recording.root, Arc::clone(&budget)).unwrap();
    until(|| store.take().is_some(), "the Store handed over no View");
    let lease: ByteReservation = budget.reserve(budget.maximum() - budget.used()).unwrap();
    recording.publish();
    until(
        || store.budget_refused(),
        "the Store's read was never refused",
    );
    let mut page = LiveDashboard::new(
        Worker::start_from_store(recording.root.clone(), store.query_handle()).unwrap(),
        "overview".into(),
        None,
    );
    page.snapshot = Some(snapshot(&page, 1_000));
    let refused = page.status_at(at(1_010));

    drop(lease);
    until(
        || !store.budget_refused(),
        "the Store never took the second in",
    );

    assert_eq!(refused, BUDGET_REFUSED);
    assert_eq!(page.status_at(at(1_001)), "Live");
    assert_eq!(dot(&page), crate::charts::GREEN);
}

#[test]
fn a_window_shown_again_names_the_budget_its_store_still_refuses() {
    // Goal: a Store whose read the budget refused while the window was hidden still names the
    // budget on the page by the first look after the show, where the page read its kept
    // snapshot's "Waiting".
    // Method: lease a started Store's whole budget before its next second, hide and show it.
    let mut recording = LiveRecording::new();
    recording.publish();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&recording.root, Arc::clone(&budget)).unwrap();
    until(|| store.take().is_some(), "the Store handed over no View");
    let lease = budget.reserve(budget.maximum() - budget.used()).unwrap();
    recording.publish();
    until(
        || store.budget_refused(),
        "the Store's read was never refused",
    );
    let mut page = LiveDashboard::new(
        Worker::start_from_store(recording.root.clone(), store.query_handle()).unwrap(),
        "overview".into(),
        None,
    );
    page.snapshot = Some(snapshot(&page, 1_000));
    store.set_active(false);
    until(|| store.is_paused(), "the Store never parked");

    store.set_active(true);
    until(|| !store.is_paused(), "the Store never woke");

    // The show's catch-up cannot end while the refused second waits, so no View reaches the page.
    assert!(store.pending());
    assert!(store.budget_refused());
    assert_eq!(page.status_at(at(1_010)), BUDGET_REFUSED);
    drop(lease);
}
