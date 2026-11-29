use super::*;
use crate::recording::read_machine;

#[path = "startup_boundary_tests.rs"]
mod boundaries;

#[path = "startup_turn_tests.rs"]
mod turn;

#[test]
fn staged_machine_work_classes_a_refused_projection_apart_from_its_reduction() {
    // Goal: each second counts one reduction, and a complete state refused beside it counts apart.
    // Method: decode a real saved NaN/null load triple and count each class per tick.
    let fixture = crate::recording::sealed_system_minute();
    refuse_saved_load(&fixture);
    let (found, machine) = machine_source(&fixture);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let trace = persistence::work::ingestion::Trace::new(found.run.recording);
    let scope = trace.enter();

    let mut seconds = Vec::new();
    payload::project_machine(&found, &machine, None, &budget, |second| {
        seconds.push(second);
    })
    .unwrap();

    assert_eq!(seconds.len(), 3);
    assert!(seconds.iter().all(|second| matches!(
        second.complete,
        crate::store::CompleteMachineState::Refused(_)
    )));
    assert_eq!(seconds.last().unwrap().cpu_percent, Some(75.0));
    assert_eq!(machine_work(&trace), 3);
    assert_eq!(refused_projections(&trace), 3);
    drop(scope);
}

#[test]
fn staged_machine_work_counts_an_admission_refused_attempt_without_accepting_it() {
    // Goal: budget denial cannot hide attempted machine work from the source trace.
    // Method: pass real decoded sealed rows through the existing zero-byte machine admission.
    let fixture = crate::recording::sealed_system_minute();
    let (found, machine) = machine_source(&fixture);
    let budget = Arc::new(ByteBudget::new(0));
    let trace = persistence::work::ingestion::Trace::new(found.run.recording);
    let scope = trace.enter();

    let result =
        payload::project_machine(&found, &machine, None, &budget, |_| {}).map_err(machine_failure);

    assert!(matches!(result, Err(Failure::Blocked)));
    assert_eq!(machine_work(&trace), 1);
    assert_eq!(budget.used(), 0);
    drop(scope);
}

fn machine_work(trace: &persistence::work::ingestion::Trace) -> usize {
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();
    events
        .iter()
        .filter(|event| event.kind == persistence::work::ingestion::Kind::MachineReduction)
        .count()
}

fn refused_projections(trace: &persistence::work::ingestion::Trace) -> usize {
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();
    events
        .iter()
        .filter(|event| event.kind == persistence::work::ingestion::Kind::MachineProjectionRefused)
        .count()
}

fn machine_source(fixture: &crate::live::identity_fixture::Fixture) -> (Found, MachineMinute) {
    let marker = fixture.marker(0);
    let manifest = persistence::read_committed(&fixture.root, &marker).unwrap();
    let sealed = ScopedSealedMinute::open(&fixture.root, &marker).unwrap();
    let mut machine = MachineMinute::default();
    read_machine(&sealed, &mut machine).unwrap();
    (
        Found {
            run: manifest.identity.run,
            marker,
            wall_ns_max: manifest.wall_ns.map(|wall| wall.max),
            publication_end: manifest.publication_end,
            previous_source: None,
        },
        machine,
    )
}

fn refuse_saved_load(fixture: &crate::live::identity_fixture::Fixture) {
    use polars::polars_utils::compression::ZstdLevel;
    use polars::prelude::{
        DataType, Null, ParquetCompression, ParquetWriter, StatisticsOptions, lit,
    };
    let marker = fixture.marker(0);
    let manifest = persistence::read_committed(&fixture.root, &marker).unwrap();
    let path = fixture
        .root
        .join(manifest.data_directory)
        .join("ticks.parquet");
    let mut frame = persistence::engine::scan(&path, persistence::engine::FileCrc::unsealed())
        .unwrap()
        .with_column(lit(f64::NAN).alias("load_average_1"))
        .with_column(lit(Null {}).cast(DataType::Float64).alias("load_average_5"))
        .with_column(lit(1.0).alias("load_average_15"))
        .collect()
        .unwrap();
    let replacement = fixture.root.join("changed_ticks.parquet");
    let file = collector::recording::private::open_private_file(&replacement, true).unwrap();
    ParquetWriter::new(file)
        .with_compression(ParquetCompression::Zstd(Some(
            ZstdLevel::try_new(3).unwrap(),
        )))
        .with_statistics(StatisticsOptions {
            min_value: true,
            max_value: true,
            distinct_count: false,
            null_count: true,
            binary_statistics_truncate_length: None,
        })
        .with_row_group_size(Some(16_384))
        .with_data_page_size(None)
        .set_parallel(false)
        .with_key_value_metadata(None)
        .with_context_info(None)
        .finish(&mut frame)
        .unwrap();
    std::fs::rename(replacement, &path).unwrap();
    persistence::canonical::ready_fixture::reseal(&path).unwrap();
}

#[test]
fn a_changed_manifest_after_machine_loading_refuses_the_process_upgrade() {
    // Goal: admitted machine headers cannot certify App parts or process input from another
    // commitment. Method: seal three minutes with their App parts, alter the loss word of a
    // minute the launch did not select after the machine pass and before the launch reads the
    // App parts, and take the launch's turns until one refuses.
    let derive = persistence::sealed_apps::SealedApps::default();
    let fixture = crate::store::startup_tests::primary_fixture_derived(&derive);
    let operation = Arc::new(crate::Cancellation::default())
        .operation(0)
        .unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    held.startup = crate::store::StartupState::Loading;
    let mut ring = crate::store::native_acceptance::make_ring(&fixture.root, &budget);
    let mut startup = Startup::new();
    let input = Input {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
    };
    for _ in 0..MINUTES_MAX {
        startup.advance(&input, &mut held, &mut ring).unwrap();
        if startup.phase == Phase::Parts {
            break;
        }
    }
    assert!(startup.phase == Phase::Parts);
    let selected = startup.selected.unwrap();
    assert!(0 < selected);
    let marker = &startup.minutes[0].found.marker;
    crate::store::tests::change_saved_manifest(&fixture.root, marker);
    startup.advance(&input, &mut held, &mut ring).unwrap();
    assert!(startup.phase == Phase::Terminal);

    let result = startup.advance(&input, &mut held, &mut ring);

    assert!(
        matches!(result, Err(Failure::Read(Refused::Commitment(error)))
        if error.kind() == std::io::ErrorKind::InvalidData)
    );
    assert!(held.startup == crate::store::StartupState::Loading);
    drop((startup, held, ring));
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_changed_witness_is_refused_before_the_history_completes() {
    // Goal: a seal that changes while the history is blocked cannot certify the launch.
    // Method: over a live span that reaches into the minute before the selected one, hold every
    // byte the budget has left once the launch has read the selected minute, and so holds the
    // App rule, change that minute's seal, then let go of the bytes and go on.
    let fixture = crate::store::startup_tests::primary_fixture();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut stage = GuardStage::new(&fixture, &budget);
    stage.held.span = crate::store::Span::new(
        3,
        crate::store::Buffers::new(4, crate::store::MachineSecond::default),
    );
    stage.held.apps = crate::store::block::BlockSpan::with_fewest_buffers(3);
    stage.primary(&fixture, &budget);
    stage.select(&fixture, &budget);
    let lease = budget.reserve(budget.maximum() - budget.used()).unwrap();
    stage.block(&fixture, &budget);
    let accepted = stage.accepted();
    let source_generation = stage.held.source_generation;
    let marker = fixture.marker(1);
    crate::store::tests::change_saved_manifest(&fixture.root, &marker);
    drop(lease);

    let result = stage.advance(&fixture, &budget);

    assert!(
        matches!(result, Err(Failure::Read(Refused::Commitment(error)))
        if error.kind() == std::io::ErrorKind::InvalidData)
    );
    assert_eq!(stage.accepted(), accepted);
    assert_eq!(
        stage.held.apps.get(0).unwrap().missing,
        Some(Missing::Unread)
    );
    assert_eq!(stage.held.source_generation, source_generation);
    assert!(stage.held.startup == crate::store::StartupState::Primary);
    drop(stage);
    assert_eq!(budget.used(), 0);
}

struct GuardStage {
    operation: Operation,
    startup: Startup,
    held: Held,
    ring: crate::store::Ring,
}

impl GuardStage {
    fn new(fixture: &crate::live::identity_fixture::Fixture, budget: &Arc<ByteBudget>) -> Self {
        Self::over(
            Held::without_recording_with_payload(Arc::clone(budget)),
            fixture,
            budget,
        )
    }

    /// A stage of `held`, loading the recording of `fixture` under `budget`.
    fn over(
        mut held: Held,
        fixture: &crate::live::identity_fixture::Fixture,
        budget: &Arc<ByteBudget>,
    ) -> Self {
        held.startup = crate::store::StartupState::Loading;
        Self {
            operation: Arc::new(crate::Cancellation::default())
                .operation(0)
                .unwrap(),
            startup: Startup::new(),
            held,
            ring: crate::store::native_acceptance::make_ring(&fixture.root, budget),
        }
    }

    fn advance(
        &mut self,
        fixture: &crate::live::identity_fixture::Fixture,
        budget: &Arc<ByteBudget>,
    ) -> Result<Advance, Failure> {
        self.startup.advance(
            &Input {
                root: &fixture.root,
                budget,
                operation: &self.operation,
            },
            &mut self.held,
            &mut self.ring,
        )
    }

    fn primary(
        &mut self,
        fixture: &crate::live::identity_fixture::Fixture,
        budget: &Arc<ByteBudget>,
    ) {
        crate::store::startup_tests::drive_primary(
            &mut self.startup,
            &Input {
                root: &fixture.root,
                budget,
                operation: &self.operation,
            },
            &mut self.held,
            &mut self.ring,
        );
    }

    /// Advances until the launch has read the processes of the selected minute.
    fn select(
        &mut self,
        fixture: &crate::live::identity_fixture::Fixture,
        budget: &Arc<ByteBudget>,
    ) {
        for _ in 0..MINUTES_MAX * 2 {
            if self.startup.selected_loaded() {
                return;
            }
            assert!(matches!(
                self.advance(fixture, budget).unwrap(),
                Advance::Progress
            ));
        }
        panic!("the launch did not read the selected minute");
    }

    /// Advances until the launch is blocked.
    fn block(
        &mut self,
        fixture: &crate::live::identity_fixture::Fixture,
        budget: &Arc<ByteBudget>,
    ) {
        for _ in 0..MINUTES_MAX * 2 {
            if matches!(self.advance(fixture, budget).unwrap(), Advance::Blocked) {
                return;
            }
        }
        panic!("the launch was not blocked");
    }

    fn complete(
        &mut self,
        fixture: &crate::live::identity_fixture::Fixture,
        budget: &Arc<ByteBudget>,
    ) {
        crate::store::startup_tests::drive_complete(
            &mut self.startup,
            &Input {
                root: &fixture.root,
                budget,
                operation: &self.operation,
            },
            &mut self.held,
            &mut self.ring,
        );
    }

    fn accepted(&self) -> Vec<(Option<Observation>, Option<Missing>)> {
        self.held
            .apps
            .held()
            .map(|apps| (apps.observation, apps.missing.clone()))
            .collect()
    }
}

#[test]
fn endpoint_stage_accepts_the_legal_61_endpoint_control() {
    // Goal: early header validation admits the full legal boundary.
    // Method: supply 61 ordered saved ticks with otherwise valid machine and header columns.
    let fixture = endpoint_fixture(61, false);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut stage = GuardStage::new(&fixture, &budget);
    stage.advance(&fixture, &budget).unwrap();

    assert!(matches!(
        stage.advance(&fixture, &budget).unwrap(),
        Advance::Progress
    ));

    assert_eq!(stage.held.span.len(), 61);
    assert_eq!(stage.held.apps.len(), 61);
    assert_eq!(stage.held.span.newest().unwrap().publication, 61);
    drop(stage);
    assert_eq!(budget.used(), 0);
}

#[test]
fn endpoint_stage_refuses_the_62nd_sentinel_before_accepting_machine_state() {
    // Goal: the sentinel header cannot become accepted machine or App state.
    // Method: save 62 otherwise legal ordered endpoints and drive discovery and machine loading.
    assert_endpoint_refusal(62, false, "committed App batch endpoints", 0);
}

#[test]
fn endpoint_stage_refuses_a_reversed_event_range_before_accepting_machine_state() {
    // Goal: process header integrity is checked before machine or source acceptance.
    // Method: reverse one saved event range while preserving every other valid input field.
    assert_endpoint_refusal(1, true, "committed App event range", 1);
}

fn assert_endpoint_refusal(
    count: u64,
    reversed: bool,
    reason: &'static str,
    native_ticks_decodes: usize,
) {
    let fixture = endpoint_fixture(count, reversed);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let trace =
        persistence::work::ingestion::Trace::new(fixture.writer.identity().unwrap().recording);
    let scope = trace.enter();
    let mut stage = GuardStage::new(&fixture, &budget);
    stage.advance(&fixture, &budget).unwrap();

    let result = stage.advance(&fixture, &budget);

    assert!(
        matches!(result, Err(Failure::Read(Refused::Decode(Error::Bound(value))))
        if value == reason)
    );
    assert!(stage.held.span.is_empty());
    assert!(stage.held.apps.is_empty());
    assert!(stage.held.checked_catalog.is_none());
    assert_eq!(stage.held.source_generation, 0);
    assert!(stage.held.startup == crate::store::StartupState::Loading);
    assert_eq!(machine_work(&trace), 0);
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == persistence::work::ingestion::Kind::ProjectionDecode)
            .filter(|event| event.table == Some("ticks"))
            .count(),
        native_ticks_decodes
    );
    drop((stage, scope));
    assert_eq!(budget.used(), 0);
}

fn endpoint_fixture(count: u64, reversed: bool) -> crate::live::identity_fixture::Fixture {
    use polars::prelude::{Column, DataType, IntoLazy, lit};
    let mut fixture = crate::live::identity_fixture::Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.seal();
    let marker = fixture.marker(0);
    let manifest = persistence::read_committed(&fixture.root, &marker).unwrap();
    let path = fixture
        .root
        .join(manifest.data_directory)
        .join("ticks.parquet");
    let row = persistence::engine::scan(&path, persistence::engine::FileCrc::unsealed())
        .unwrap()
        .collect()
        .unwrap();
    let mut frame = row.clone();
    for _ in 1..count {
        frame.vstack_mut(&row).unwrap();
    }
    frame
        .with_column(Column::new(
            "publication".into(),
            (1..=count).collect::<Vec<_>>(),
        ))
        .unwrap();
    frame
        .with_column(Column::new(
            "run_tick".into(),
            (0..count).collect::<Vec<_>>(),
        ))
        .unwrap();
    let mut frame = frame
        .lazy()
        .with_column(
            lit(u64::from(reversed))
                .cast(DataType::UInt64)
                .alias("events_first"),
        )
        .with_column(lit(0_u64).cast(DataType::UInt64).alias("events_end"))
        .collect()
        .unwrap();
    let replacement = fixture.root.join("changed_ticks.parquet");
    write_ticks(&replacement, &mut frame);
    std::fs::rename(replacement, &path).unwrap();
    persistence::canonical::ready_fixture::reseal(&path).unwrap();
    fixture
}

fn write_ticks(path: &Path, frame: &mut polars::prelude::DataFrame) {
    use polars::polars_utils::compression::ZstdLevel;
    use polars::prelude::{ParquetCompression, ParquetWriter, StatisticsOptions};
    let file = collector::recording::private::open_private_file(path, true).unwrap();
    ParquetWriter::new(file)
        .with_compression(ParquetCompression::Zstd(Some(
            ZstdLevel::try_new(3).unwrap(),
        )))
        .with_statistics(StatisticsOptions {
            min_value: true,
            max_value: true,
            distinct_count: false,
            null_count: true,
            binary_statistics_truncate_length: None,
        })
        .with_row_group_size(Some(16_384))
        .with_data_page_size(None)
        .set_parallel(false)
        .with_key_value_metadata(None)
        .with_context_info(None)
        .finish(frame)
        .unwrap();
}

#[test]
fn selected_startup_payloads_share_one_input_name_owner_after_startup_retires() {
    // Goal: the staged startup caller uses the same bounded ownership rule as full loading.
    // Method: retain both selected-minute payloads, inspect per-capture work, and retire startup.
    let fixture = crate::store::startup_tests::primary_fixture();
    let operation = Arc::new(crate::Cancellation::default())
        .operation(0)
        .unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let observer = Arc::new(ByteBudget::new(64 * 1024));
    let trace = crate::store::payload::NameTrace::new(4, &observer);
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    held.startup = crate::store::StartupState::Loading;
    let mut ring = crate::store::native_acceptance::make_ring(&fixture.root, &budget);
    let mut startup = Startup::new();
    let input = Input {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
    };

    crate::store::startup_tests::drive_primary(&mut startup, &input, &mut held, &mut ring);
    crate::store::startup_tests::drive_selected(&mut startup, &input, &mut held, &mut ring);
    let first = Arc::clone(held.apps.get(4).unwrap().processes.as_ref().unwrap());
    let second = Arc::clone(held.apps.get(5).unwrap().processes.as_ref().unwrap());
    let records = trace.finish();

    assert_eq!(first.selected.stamp.publication, 5);
    assert_eq!(second.selected.stamp.publication, 6);
    assert_eq!(first.selected.run_tick, 120);
    assert_eq!(second.selected.run_tick, 121);
    assert_selected_payload_identity(&first, &fixture.writer.identity().unwrap());
    assert_selected_payload_identity(&second, &fixture.writer.identity().unwrap());
    assert_eq!(first.previous.unwrap().publication, 4);
    assert_eq!(second.previous.unwrap().publication, 5);
    assert_eq!(records.values().len(), 2);
    // The minute's rows and the processes of the tick before it bound the names it holds.
    assert_eq!(records.values()[0].index_capacity, 8);
    assert_eq!(records.values()[1].index_capacity, 8);
    assert_eq!(records.values()[0].work.new_names, 2);
    assert_eq!(records.values()[1].work.new_names, 0);
    let mut name_bytes = 0;
    for (first, second) in first.iter().zip(second.iter()) {
        assert_eq!(first.pid, second.pid);
        let first_name = first.executable_name().unwrap();
        assert!(std::ptr::eq(first_name, second.executable_name().unwrap()));
        name_bytes += first_name.reserved_bytes();
    }
    println!("startup_name_work={:?}", records.values());
    drop((startup, held, ring, fixture));
    assert_eq!(
        budget.used(),
        first.bytes()
            + second.bytes()
            + name_bytes
            + crate::store::startup_tests::row_bytes(&[&first, &second])
    );
    drop((first, second, records));
    assert_eq!(budget.used(), 0);
    assert_eq!(observer.used(), 0);
}

#[test]
fn selected_startup_payloads_keep_a_row_their_seconds_repeat_once() {
    // Goal: the seconds a launch loads share the rows that repeat, as live seconds do.
    // Method: load the selected minute through the staged startup and compare where its last
    // two seconds, whose processes read the same, keep each row.
    let fixture = crate::store::startup_tests::primary_fixture();

    let held = loaded_primary(&fixture);

    let earlier = held.apps.get(4).unwrap().processes.as_ref().unwrap();
    let later = held.apps.get(5).unwrap().processes.as_ref().unwrap();
    assert_eq!(earlier.len(), 2);
    assert!(std::ptr::eq(&raw const earlier[0], &raw const later[0]));
    assert!(std::ptr::eq(&raw const earlier[1], &raw const later[1]));
}

#[test]
fn selected_startup_payloads_keep_app_details_their_seconds_repeat_once() {
    // Goal: the seconds a launch loads share the App details that repeat, as live seconds do.
    // Method: load the selected minute through the staged startup and compare where its last
    // two seconds, whose processes read the same, keep each App's details.
    let fixture = crate::store::startup_tests::primary_fixture();

    let held = loaded_primary(&fixture);

    let earlier = held.apps.get(4).unwrap().processes.as_ref().unwrap();
    let later = held.apps.get(5).unwrap().processes.as_ref().unwrap();
    assert_eq!(earlier.apps().len(), 2);
    assert!(std::ptr::eq(earlier.own_app(0), later.own_app(0)));
    assert!(std::ptr::eq(earlier.own_app(1), later.own_app(1)));
}

/// What the staged startup holds once it has loaded the processes of the selected minute of
/// `fixture`.
fn loaded_primary(fixture: &crate::live::identity_fixture::Fixture) -> Held {
    let operation = Arc::new(crate::Cancellation::default())
        .operation(0)
        .unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut held = Held::without_recording_with_payload(Arc::clone(&budget));
    held.startup = crate::store::StartupState::Loading;
    let mut ring = crate::store::native_acceptance::make_ring(&fixture.root, &budget);
    let input = Input {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
    };
    let mut startup = Startup::new();

    crate::store::startup_tests::drive_primary(&mut startup, &input, &mut held, &mut ring);
    crate::store::startup_tests::drive_selected(&mut startup, &input, &mut held, &mut ring);

    held
}

fn assert_selected_payload_identity(
    payload: &crate::store::Payload,
    identity: &collector::ring::RunIdentity,
) {
    assert_eq!(payload.selected.recording, identity.recording.0);
    assert_eq!(payload.selected.stamp.run, identity.run.0);
    assert_eq!(payload.selected.stamp.boot, identity.boot.0);
    let continuous_ns = payload.selected.run_tick * 1_000_000_000;
    assert_eq!(payload.selected.stamp.continuous_ns, Some(continuous_ns));
    assert_eq!(payload.selected.stamp.awake_ns, Some(continuous_ns));
    assert_eq!(
        payload.selected.wall_ns,
        Some((1000 + payload.selected.run_tick) * 1_000_000_000)
    );
    assert_eq!(payload.len(), 2);
    for (row, (pid, name)) in payload
        .iter()
        .zip([(1, &b"refused\xff"[..]), (7, &b"current"[..])])
    {
        assert_eq!(row.pid, pid);
        assert_eq!(
            row.creation,
            Some(collector::ring::ProcessCreation {
                unique_id: u64::try_from(pid).unwrap(),
                pid_version: -pid,
            })
        );
        assert_eq!(row.executable_name().unwrap().bytes, name);
    }
}

#[test]
fn the_fills_rule_charges_the_budget_with_what_its_buffers_took_or_refuses() {
    // Goal: the App rule the fill derives minutes with charges the store's budget with all its
    // buffers took, gives it back when it is dropped, and refuses where the budget
    // cannot hold it, so the budget bounds the fill's memory as it bounds decoded work. Method:
    // make the rule under a budget with room for it, then under one a byte short of it.
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let rule = Rule::new(&budget).unwrap();
    let bytes = rule.heap_bytes();
    assert!(bytes > model::usize_from_u32(PROGRAMS_CAPACITY.program_bytes));
    assert_eq!(budget.used(), bytes);
    drop(rule);
    assert_eq!(budget.used(), 0);

    let short = Arc::new(ByteBudget::new(bytes - 1));
    assert!(matches!(Rule::new(&short), Err(Failure::RuleRefused)));
    assert_eq!(short.used(), 0);
}
