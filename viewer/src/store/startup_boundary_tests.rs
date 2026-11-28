//! Real-source observations at the staged startup boundaries.
use super::*;
use crate::live::identity_fixture::Fixture;
use crate::store::startup_tests::{
    drive_primary, drive_selected, published_view, query_context, query_outcome, usage,
};
use crate::store::{QueryOutcome, QueryReadiness, QueryUnavailable, SampledSecond, StartupState};

#[test]
fn rollback_selection_follows_source_order_through_complete() {
    // Goal: following chooses source acceptance order when the wall clock rolls back.
    // Method: seal two minutes with later publications at smaller walls, then query both stages.
    let mut fixture = Fixture::new();
    fixture.publish_with_usage(1000, &usage(0));
    fixture.publish_with_usage(1001, &usage(1));
    fixture.seal_minute(0);
    fixture.skip_run_ticks(58);
    fixture.publish_with_usage(900, &usage(60));
    fixture.publish_with_usage(901, &usage(61));
    fixture.seal_minute(1);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut stage = GuardStage::new(&fixture, &budget);

    primary(&mut stage, &fixture, &budget);
    selected(&mut stage, &fixture, &budget);
    let selected = query_context(&mut stage.held, &mut stage.ring);
    stage.complete(&fixture, &budget);
    let complete = query_context(&mut stage.held, &mut stage.ring);

    assert_eq!(selected.readiness(), QueryReadiness::Primary);
    assert_eq!(complete.readiness(), QueryReadiness::Complete);
    assert_eq!(complete.source, selected.source);
    assert_eq!(selected.selected().observation.stamp.publication, 4);
    assert_eq!(selected.selected().observation.run_tick, 61);
    assert_eq!(
        selected.selected().observation.wall_ns,
        Some(901_000_000_000)
    );
    assert_eq!(selected.context_last_second(), 901);
    assert_eq!(
        complete.selected().observation,
        selected.selected().observation
    );
    let payload = complete
        .selected()
        .apps()
        .stored()
        .processes
        .as_ref()
        .unwrap();
    let process = payload.iter().find(|process| process.pid == 7).unwrap();
    assert_eq!(process.disk_read_bytes(), crate::apps::Amount::Known(17));
    assert_eq!(process.disk_written_bytes(), crate::apps::Amount::Known(43));
    assert_cohorts(&mut stage.held, 2);
    drop((selected, complete, stage));
    assert_eq!(budget.used(), 0);
}

#[test]
fn all_clockless_saved_ticks_complete_with_no_displayable_readings() {
    // Goal: a real source certificate cannot invent displayable clocked readings.
    // Method: save two actual ticks with absent wall clocks and complete every staged phase.
    let mut fixture = Fixture::new();
    fixture.set_next_clocks(None);
    fixture.publish_with_usage(1000, &usage(0));
    fixture.set_next_clocks(None);
    fixture.publish_with_usage(1001, &usage(1));
    fixture.seal();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut stage = GuardStage::new(&fixture, &budget);

    primary(&mut stage, &fixture, &budget);
    let generation = stage.held.source_generation;
    stage.complete(&fixture, &budget);

    assert_absent(&mut stage);
    let catalog = stage.held.checked_catalog.as_ref().unwrap();
    assert_eq!(catalog.windows, 1);
    assert_eq!(catalog.unknown_clock_ticks, Some(2));
    assert_eq!(catalog.first_known_second, None);
    assert_eq!(catalog.last_known_second, None);
    assert_eq!(stage.held.source_generation, generation);
    assert_eq!(generation, 1);
    drop(stage);
    assert_eq!(budget.used(), 0);
}

#[test]
fn an_empty_registered_source_completes_with_a_truthful_empty_certificate() {
    // Goal: an empty schedule finishes without a fabricated selection or unchecked source.
    // Method: drive a real registered empty ring through staged discovery and completion.
    let fixture = Fixture::new();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut stage = GuardStage::new(&fixture, &budget);

    primary(&mut stage, &fixture, &budget);
    stage.complete(&fixture, &budget);

    assert_absent(&mut stage);
    let catalog = stage.held.checked_catalog.as_ref().unwrap();
    assert_eq!(catalog.windows, 0);
    assert_eq!(catalog.unknown_clock_ticks, Some(0));
    assert_eq!(catalog.first_known_second, None);
    assert_eq!(catalog.last_known_second, None);
    assert_eq!(stage.held.source_generation, 1);
    drop(stage);
    assert_eq!(budget.used(), 0);
}

#[test]
fn cancellation_before_the_selected_minutes_processes_keeps_the_primary_and_accepts_none() {
    // Goal: cancellation as the launch reads the selected minute's processes, after the Primary
    // it took, keeps that Primary and accepts none of those processes.
    // Method: take the Primary, stop before the selected minute's processes, cancel, then try
    // acceptance and a View.
    let fixture = crate::store::startup_tests::primary_fixture();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let cancellation = Arc::new(crate::Cancellation::default());
    let mut stage = GuardStage::new(&fixture, &budget);
    stage.operation = Arc::clone(&cancellation).operation(0).unwrap();
    primary(&mut stage, &fixture, &budget);
    // The Primary leaves the launch before the selected minute's processes.
    assert!(stage.startup.phase == Phase::Selected);
    let accepted = stage.accepted();
    let generation = stage.held.source_generation;
    cancellation.cancel().unwrap();

    let result = stage.advance(&fixture, &budget);

    assert_cancelled(result);
    assert_eq!(stage.accepted(), accepted);
    assert_eq!(stage.held.span.len(), 6);
    assert_eq!(stage.held.span.newest().unwrap().publication, 6);
    assert!(
        stage
            .held
            .apps
            .held()
            .all(|apps| matches!(apps.processes, Err(Missing::Unread)))
    );
    assert!(stage.held.startup == StartupState::Primary);
    assert_eq!(stage.held.source_generation, generation);
    assert_eq!(generation, 1);
    assert!(stage.held.checked_catalog.is_some());
    assert!(matches!(
        query_outcome(&mut stage.held, &mut stage.ring),
        QueryOutcome::NeedsLoad(crate::store::QueryNeedsLoad::AppsPending)
    ));
    assert_no_cancelled_view(&mut stage);
    drop(stage);
    assert_eq!(budget.used(), 0);
}

#[test]
fn complete_boundary_cancellation_preserves_primary_without_publishing_complete() {
    // Goal: complete App progress cannot bypass the final cancellation/readiness boundary.
    // Method: finish real history, cancel before its final completion step, then query/publish.
    let fixture = crate::store::startup_tests::primary_fixture();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let cancellation = Arc::new(crate::Cancellation::default());
    let mut stage = GuardStage::new(&fixture, &budget);
    stage.operation = Arc::clone(&cancellation).operation(0).unwrap();
    primary(&mut stage, &fixture, &budget);
    for _ in 0..MINUTES_MAX {
        if stage.startup.phase == Phase::History {
            if stage.startup.history_index == stage.startup.selected.unwrap() {
                break;
            }
        }
        stage.advance(&fixture, &budget).unwrap();
    }
    assert!(stage.startup.phase == Phase::History);
    assert_eq!(stage.startup.history_index, stage.startup.selected.unwrap());
    assert!(stage.held.apps.held().all(|apps| apps.missing.is_none()));
    let accepted = stage.accepted();
    let generation = stage.held.source_generation;
    cancellation.cancel().unwrap();

    let result = stage.advance(&fixture, &budget);

    assert_cancelled(result);
    assert_eq!(stage.accepted(), accepted);
    assert_eq!(stage.held.source_generation, generation);
    assert_eq!(generation, 1);
    assert!(stage.held.startup == StartupState::Primary);
    let context = query_context(&mut stage.held, &mut stage.ring);
    assert_eq!(context.readiness(), QueryReadiness::Primary);
    assert_eq!(context.selected().observation.stamp.publication, 6);
    assert_no_cancelled_view(&mut stage);
    drop((context, stage));
    assert_eq!(budget.used(), 0);
}

fn primary(stage: &mut GuardStage, fixture: &Fixture, budget: &Arc<ByteBudget>) {
    drive_primary(
        &mut stage.startup,
        &Input {
            root: &fixture.root,
            budget,
            operation: &stage.operation,
        },
        &mut stage.held,
        &mut stage.ring,
    );
}

fn selected(stage: &mut GuardStage, fixture: &Fixture, budget: &Arc<ByteBudget>) {
    drive_selected(
        &mut stage.startup,
        &Input {
            root: &fixture.root,
            budget,
            operation: &stage.operation,
        },
        &mut stage.held,
        &mut stage.ring,
    );
}

fn assert_absent(stage: &mut GuardStage) {
    assert!(stage.held.startup == StartupState::Complete);
    assert!(stage.held.span.is_empty());
    assert!(stage.held.apps.is_empty());
    assert!(stage.held.newest.is_none());
    assert!(
        crate::store::coverage::checked(&stage.held, &mut stage.ring)
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        query_outcome(&mut stage.held, &mut stage.ring),
        QueryOutcome::Unavailable(QueryUnavailable::NoReadings)
    ));
}

fn assert_cancelled(result: Result<Advance, Failure>) {
    assert!(
        matches!(result, Err(Failure::Read(Refused::Decode(Error::Io(error))))
        if error.kind() == std::io::ErrorKind::Interrupted)
    );
}

fn assert_no_cancelled_view(stage: &mut GuardStage) {
    let mailbox = crate::store::Mailbox::new();
    let result = crate::store::step(
        &mut stage.held,
        &mut stage.ring,
        Ok(()),
        &mailbox,
        &stage.operation,
        crate::store::Publication::Complete,
    );
    assert!(matches!(result, Err(Error::Io(error))
        if error.kind() == std::io::ErrorKind::Interrupted));
    assert!(mailbox.take().is_none());
}

fn assert_cohorts(held: &mut Held, count: usize) {
    let view = published_view(held);
    assert!(view.apps_loaded);
    let cohorts = crate::store::tests::charted_cohorts(&view);
    assert_eq!(cohorts.seconds, count);
    assert!(!cohorts.refused);
    assert_eq!(cohorts.resident.len(), 1);
    assert_eq!(cohorts.resident[0].bytes.as_slice(), b"/Apps/Current.app");
    assert_eq!(cohorts.cpu.len(), 1);
    assert_eq!(cohorts.cpu[0].bytes.as_slice(), b"/Apps/Current.app");
    assert_eq!(cohorts.disk.len(), 1);
    assert_eq!(cohorts.disk[0].bytes.as_slice(), b"/Apps/Current.app");
}

#[test]
fn full_staged_retention_keeps_a_fixed_primary_immutable_while_the_older_seconds_are_ranked() {
    // Goal: full real retention keeps a Primary immutable while the launch reads the processes
    // of no minute older than the live span, and ranks every older second from the minutes'
    // App parts.
    // Method: seal 2375 ticks with their App tables, take a Primary, append 65 native ticks
    // during the history, finish, and count the process tables read of the 21 minutes before
    // the live span.
    let derive = persistence::sealed_apps::SealedApps::default();
    let mut fixture = large_fixture(&derive);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let trace =
        persistence::work::ingestion::Trace::new(fixture.writer.identity().unwrap().recording);
    let scope = trace.enter();
    // The launch waits for the packing thread, which packs on a thread of its own.
    let held = Held::with_packing_thread(Arc::clone(&budget));
    let mut stage = GuardStage::over(held, &fixture, &budget);
    primary(&mut stage, &fixture, &budget);
    selected(&mut stage, &fixture, &budget);
    let primary = query_context(&mut stage.held, &mut stage.ring);
    let headers = primary_headers(&primary);
    let generation = stage.held.source_generation;
    assert_large_primary(&stage.held, &primary);

    append_native(&mut fixture, &mut stage);
    stage.complete(&fixture, &budget);
    assert_eq!(process_captures_ending_by(&trace, 1261), 0);

    assert!(stage.held.startup == StartupState::Complete);
    assert_eq!(stage.held.source_generation, generation);
    assert_eq!(historical_apps(&trace), 980);
    assert_large_final(&mut stage.held);
    assert_eq!(primary_headers(&primary), headers);
    assert_eq!(primary.readiness(), QueryReadiness::Primary);
    assert_primary_selected(&primary);
    drop((primary, stage, scope));
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_launch_completes_while_a_fixed_context_holds_every_spare_buffer() {
    // Goal: a Primary context held through the launch, with every App buffer held, neither
    // stops it nor grows the store's buffers, the context goes on reading the seconds it held
    // while the span reads the installed ones, and once both are dropped nothing stays charged.
    // Method: over the fewest buffers a span of six takes, take a Primary context, hold every
    // other App buffer and check that none is free, finish the launch, compare the buffer
    // count and each of the context's seconds with the span's, then drop the store's side
    // before the context.
    let fixture = crate::store::startup_tests::primary_fixture();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut stage = GuardStage::new(&fixture, &budget);
    stage.held.span = crate::store::Span::new(
        6,
        crate::store::Buffers::new(7, crate::store::MachineSecond::default),
    );
    stage.held.apps = crate::store::block::BlockSpan::with_fewest_buffers(6);
    primary(&mut stage, &fixture, &budget);
    selected(&mut stage, &fixture, &budget);
    let context = query_context(&mut stage.held, &mut stage.ring);
    assert!(context.selected().fixed());
    let others = stage.held.apps.hold_every_free_buffer();
    assert_eq!(stage.held.apps.free_count(), 0);
    let count = stage.held.apps.buffer_count();

    stage.complete(&fixture, &budget);

    assert!(stage.held.startup == StartupState::Complete);
    assert_eq!(stage.held.apps.buffer_count(), count);
    let mut unread_count = 0;
    for (index, second) in context.seconds().iter().enumerate() {
        let installed = stage
            .held
            .apps
            .span()
            .seconds()
            .find(|apps| apps.observation() == Some(second.observation))
            .unwrap();
        assert_eq!(installed.missing(), None, "second {index}");
        assert!(installed.processes().is_ok(), "second {index}");
        if matches!(second.apps().processes(), Err(Missing::Unread)) {
            unread_count += 1;
        }
    }
    assert!(unread_count > 0);
    drop(others);
    drop(stage);
    assert!(context.bytes() > 0);
    assert!(budget.used() >= context.bytes());
    drop(context);
    assert_eq!(budget.used(), 0);
}

fn assert_large_primary(held: &Held, primary: &crate::store::QueryContext) {
    assert_eq!(held.span.len(), 1080);
    assert_eq!(held.span.get(0).unwrap().publication, 1296);
    assert_eq!(held.span.newest().unwrap().publication, 2375);
    assert_eq!(held.earlier.len(), 259);
    let sampled = &held.sampled;
    assert_eq!(sampled.len(), 259);
    assert_eq!(sampled.free(), 8);
    for index in 0..259 {
        let sample = sampled.get(index).unwrap();
        let publication = 1 + 5 * u64::try_from(index).unwrap();
        assert_eq!(sample.observation.stamp.publication, publication);
        assert_eq!(sample.observation.run_tick, publication - 1);
        assert_eq!(
            sample.observation.wall_ns,
            Some((10000 + 2 * (publication - 1)) * 1_000_000_000)
        );
        assert_eq!(sample.machine.publication, publication);
        // The launch ranks each older second from its minute's App parts before Primary.
        assert!(sample.ranks().is_ok());
    }
    assert_eq!(primary.seconds().len(), 960);
    assert_eq!(primary.seconds()[0].observation.stamp.publication, 1416);
    assert!(
        primary
            .seconds()
            .iter()
            .all(crate::store::QuerySecond::fixed)
    );
    assert_primary_selected(primary);
}

fn assert_primary_selected(primary: &crate::store::QueryContext) {
    assert_eq!(primary.selected().observation.stamp.publication, 2375);
    assert_eq!(primary.selected().observation.run_tick, 2374);
    assert_eq!(
        primary.selected().observation.wall_ns,
        Some(13_669_000_000_000)
    );
    assert_eq!(primary.selected().machine().cpu_percent, Some(50.0));
    assert_eq!(primary.context_last_second(), 13669);
    let ranks = primary.selected().apps().ranks().unwrap();
    let resident = ranks
        .metrics
        .iter()
        .find(|rank| rank.metric == crate::live_app_response::Metric::Resident)
        .unwrap();
    let app = resident
        .entries
        .iter()
        .find(|entry| entry.app.bytes.as_slice() == b"/Apps/Current.app")
        .unwrap();
    assert_eq!(app.amount, 11);
}

fn primary_headers(context: &crate::store::QueryContext) -> Vec<(Observation, u64, Option<f64>)> {
    context
        .seconds()
        .iter()
        .map(|second| {
            (
                second.observation,
                second.machine().wall_ns,
                second.machine().cpu_percent,
            )
        })
        .collect()
}

fn assert_sampled_resident(sample: &SampledSecond) {
    let ranks = sample.ranks().unwrap();
    assert_eq!(ranks.selected, sample.observation);
    let resident = ranks
        .metrics
        .iter()
        .find(|rank| rank.metric == crate::live_app_response::Metric::Resident)
        .unwrap();
    let app = resident
        .entries()
        .find(|entry| entry.app.bytes.as_slice() == b"/Apps/Current.app")
        .unwrap();
    assert_eq!(app.amount, 11);
}

fn assert_sampled_disk(sample: &SampledSecond) {
    let ranks = sample.ranks().unwrap();
    let disk = ranks
        .metrics
        .iter()
        .find(|rank| rank.metric == crate::live_app_response::Metric::Disk)
        .unwrap();
    let app = disk
        .entries()
        .find(|entry| entry.app.bytes.as_slice() == b"/Apps/Current.app")
        .unwrap();
    assert_eq!(app.amount, 60);
    assert!((app.rate.unwrap() - 60.0).abs() <= f64::EPSILON * 60.0);
}

fn append_native(fixture: &mut Fixture, stage: &mut GuardStage) {
    for run_tick in 2375..2440 {
        fixture.publish_with_usage(11295 + run_tick, &usage(run_tick));
        crate::store::native_acceptance::read_native(
            &mut stage.held,
            &mut stage.ring,
            &stage.operation,
        )
        .unwrap();
        assert_eq!(stage.held.span.newest().unwrap().publication, run_tick + 1);
        if run_tick == 2375 {
            let payload = stage
                .held
                .apps
                .newest()
                .unwrap()
                .processes
                .as_ref()
                .unwrap();
            assert_eq!(payload.previous.unwrap().publication, 2375);
            let process = payload.iter().find(|process| process.pid == 7).unwrap();
            assert_eq!(process.disk_read_bytes(), crate::apps::Amount::Known(17));
            assert_eq!(process.disk_written_bytes(), crate::apps::Amount::Known(43));
        }
    }
}

fn assert_large_final(held: &mut Held) {
    assert_eq!(held.span.len(), 1080);
    assert_eq!(held.span.get(0).unwrap().publication, 1361);
    assert_eq!(held.span.newest().unwrap().publication, 2440);
    assert_eq!(held.span.newest().unwrap().run_tick, 2439);
    assert_eq!(held.span.newest().unwrap().wall_ns, 13_734_000_000_000);
    assert!(held.apps.held().all(|apps| apps.missing.is_none()));
    let sampled = &held.sampled;
    assert_eq!(sampled.len(), 259);
    assert_eq!(sampled.get(0).unwrap().observation.stamp.publication, 36);
    assert_eq!(
        sampled.newest().unwrap().observation.stamp.publication,
        1356
    );
    for sample in sampled.held() {
        assert_sampled_resident(sample);
        assert_eq!(
            sample.machine.publication,
            sample.observation.stamp.publication
        );
    }
    assert_sampled_disk(sampled.newest().unwrap());
    assert_cohorts(held, 960);
}

/// The process tables a launch read for itself of the sealed minutes that end before
/// publication `end`.
fn process_captures_ending_by(trace: &persistence::work::ingestion::Trace, end: u64) -> usize {
    use persistence::work::ingestion::{Key, Kind, Purpose};
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();
    events
        .iter()
        .filter(|event| event.kind == Kind::ContentCapture)
        .filter(|event| event.purpose == Purpose::Ordinary)
        .filter(|event| matches!(event.table, Some("processes" | "events")))
        .filter(
            |event| matches!(event.key, Key::Minute { end: minute_end, .. } if minute_end <= end),
        )
        .count()
}

fn historical_apps(trace: &persistence::work::ingestion::Trace) -> usize {
    use persistence::work::ingestion::{Key, Kind, Purpose};
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();
    events
        .iter()
        .filter(|event| event.kind == Kind::AppDerivation)
        .filter(|event| event.purpose == Purpose::Ordinary)
        .filter(|event| {
            matches!(
                event.key,
                Key::Publication {
                    publication: 1..=2375,
                    ..
                }
            )
        })
        .count()
}

fn large_fixture(derive: &dyn persistence::worker::Derive) -> Fixture {
    // A ring that holds a whole minute, so that the persister saves every reading of each.
    let mut fixture = Fixture::new_mode(true, 7, None);
    for minute in 0..40 {
        for run_tick in minute * 60..((minute + 1) * 60).min(2375) {
            let wall = if run_tick < 1295 {
                10000 + 2 * run_tick
            } else {
                11295 + run_tick
            };
            fixture.publish_with_usage(wall, &usage(run_tick));
        }
        fixture.seal_minute_derived(minute, derive);
    }
    fixture
}
