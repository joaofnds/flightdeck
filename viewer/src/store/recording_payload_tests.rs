use persistence::engine::AdmittedTable;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::{Cursor, Decoder, LoadInput, load_consume};
use crate::cancellation::Cancellation;
use crate::live::identity_fixture::Fixture;
use crate::store::{AppsSecond, ByteBudget};

#[test]
fn cursor_steps_consume_one_minute_and_preserve_the_exact_terminal() {
    // Goal: preserve the exact terminal. Method: compare three real steps with a load of every
    // minute in one pass.
    let fixture = catch_up_fixture();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    let input = LoadInput {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
        capture: &AdmittedTable::from_file_budgeted,
    };
    let mut cursor = Cursor::new(found.len());
    let mut accepted = Vec::new();

    cursor_step_publications(&mut cursor, &input, &found[0..=0], &mut accepted);
    assert_eq!(accepted, [1]);
    assert_eq!(budget.used(), 0);
    cursor_step_publications(&mut cursor, &input, &found[1..=1], &mut accepted);
    assert_eq!(accepted, [1, 2, 3]);
    assert_eq!(budget.used(), 0);
    cursor_step_publications(&mut cursor, &input, &found[2..=2], &mut accepted);
    let outcome = cursor.finish(&operation).unwrap();
    let expected = one_pass_terminal(&fixture.root, &operation);

    assert_eq!(accepted, [1, 2, 3, 4]);
    assert_eq!(outcome.left_out, None);
    assert!(outcome.checked_catalog.is_none());
    assert_eq!(outcome.decoded_catalog.windows, 3);
    assert_eq!(outcome.decoded_catalog.first_known_second, Some(100));
    assert_eq!(outcome.decoded_catalog.last_known_second, Some(220));
    assert_eq!(outcome.decoded_catalog.unknown_clock_ticks, 0);
    let actual = outcome.terminal.unwrap();
    assert_eq!(actual.run, expected.run);
    assert_eq!(actual.machine, expected.machine);
    let (actual, actual_frame) = actual.process.unwrap().into_parts();
    let (expected, expected_frame) = expected.process.unwrap().into_parts();
    assert_eq!(actual.identity, expected.identity);
    assert_eq!(actual.stamp, expected.stamp);
    assert_eq!(actual.run_tick, expected.run_tick);
    assert_eq!(actual.wall_ns, expected.wall_ns);
    assert_eq!(actual.usage_refused, expected.usage_refused);
    assert_eq!(actual.usage_gone, expected.usage_gone);
    assert_eq!(actual.events_first, expected.events_first);
    assert_eq!(actual.events_end, expected.events_end);
    assert_eq!(actual_frame, expected_frame);
    assert_eq!(budget.used(), 0);
}

/// Steps `cursor` over `group`, adding the publication of each second it hands over to `accepted`.
fn cursor_step_publications(
    cursor: &mut Cursor,
    input: &LoadInput<'_>,
    group: &[super::super::Found],
    accepted: &mut Vec<u64>,
) {
    cursor
        .step(input, group, |_, second, _| {
            accepted.push(second.publication);
        })
        .unwrap();
}

#[test]
fn cursor_steps_preserve_the_first_live_successor() {
    // Goal: pausing at minute boundaries preserves the first live machine and process rates.
    // Method: seed real ring readers with a stepped cursor and with a load of every minute in one
    // pass.
    let mut fixture = catch_up_fixture();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    let input = LoadInput {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
        capture: &AdmittedTable::from_file_budgeted,
    };
    let mut cursor = Cursor::new(found.len());
    let expected = one_pass_terminal(&fixture.root, &operation);

    cursor.step(&input, &found[0..=0], |_, _, _| {}).unwrap();
    cursor.step(&input, &found[1..=1], |_, _, _| {}).unwrap();
    cursor.step(&input, &found[2..=2], |_, _, _| {}).unwrap();
    let actual = cursor.finish(&operation).unwrap().terminal.unwrap();
    fixture.publish_with_system_rows(221);
    let expected = terminal_successor(&fixture.root, expected);
    let actual = terminal_successor(&fixture.root, actual);

    assert!(expected.0.follows());
    assert_eq!(expected.0.cpu_percent, Some(50.0));
    assert_eq!(expected.1.elapsed_ns, Some(1_000_000_000));
    assert_eq!(actual, expected);
    assert_eq!(budget.used(), 0);
}

#[test]
fn cursor_refuses_a_terminal_handoff_before_all_minutes_are_consumed() {
    // Goal: a partial cursor cannot publish a terminal or catalog as a completed load.
    // Method: consume the oldest real sealed minute and attempt to finish with two still pending.
    let fixture = catch_up_fixture();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    let input = LoadInput {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
        capture: &AdmittedTable::from_file_budgeted,
    };
    let mut cursor = Cursor::new(found.len());
    cursor.step(&input, &found[0..=0], |_, _, _| {}).unwrap();

    let result = cursor.finish(&operation);

    assert!(matches!(
        result,
        Err(persistence::Error::Bound(
            "sealed payload cursor unfinished"
        ))
    ));
    assert_eq!(budget.used(), 0);
}

#[test]
fn cancellation_between_cursor_steps_releases_owners_but_preserves_a_reader() {
    // Goal: cancelling between minutes accepts no later rows and releases only unretained owners.
    // Method: retain one real payload, cancel before the next step, then drop each owner.
    let fixture = catch_up_fixture();
    let cancellation = Arc::new(Cancellation::default());
    let operation = Arc::clone(&cancellation).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    let input = LoadInput {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
        capture: &AdmittedTable::from_file_budgeted,
    };
    let mut cursor = Cursor::new(found.len());
    let mut retained = AppsSecond::with_room();
    cursor
        .step(&input, &found[0..=0], |_, _, apps| {
            retained.take(apps, None);
        })
        .unwrap();
    let reader = Arc::new(retained);
    let charge = crate::store::startup_tests::retained_app_charge(&reader);
    let mut accepted = 0;
    cancellation.cancel().unwrap();

    let result = cursor.step(&input, &found[1..=1], |_, _, _| {
        accepted += 1;
    });
    let finished = cursor.finish(&operation);

    assert_eq!(accepted, 0);
    assert!(matches!(result, Err(persistence::Error::Io(error))
        if error.kind() == std::io::ErrorKind::Interrupted));
    assert!(matches!(finished, Err(persistence::Error::Io(error))
        if error.kind() == std::io::ErrorKind::Interrupted));
    assert_eq!(budget.used(), charge);
    assert_eq!(reader.observation.unwrap().stamp.publication, 1);
    assert_eq!(reader.processes.as_ref().unwrap().len(), 2);
    drop(reader);
    assert_eq!(budget.used(), 0);
}

#[test]
fn cursor_continues_after_a_refused_minute_without_reusing_its_predecessor() {
    // Goal: a refused minute leaves a gap without discarding later valid minutes or the refusal.
    // Method: damage the middle real marker, advance each minute, and inspect the recovered tail.
    let fixture = catch_up_fixture();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    std::fs::write(&found[1].marker, b"invalid committed minute").unwrap();
    let input = LoadInput {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
        capture: &AdmittedTable::from_file_budgeted,
    };
    let mut cursor = Cursor::new(found.len());
    let mut accepted = Vec::new();

    cursor
        .step(&input, &found[0..=0], |_, second, _| {
            accepted.push((second.publication, second.follows()));
        })
        .unwrap();
    cursor
        .step(&input, &found[1..=1], |_, second, _| {
            accepted.push((second.publication, second.follows()));
        })
        .unwrap();
    assert_eq!(accepted, [(1, false)]);
    cursor
        .step(&input, &found[2..=2], |_, second, _| {
            accepted.push((second.publication, second.follows()));
        })
        .unwrap();
    let outcome = cursor.finish(&operation).unwrap();

    assert_eq!(accepted, [(1, false), (4, false)]);
    assert_eq!(outcome.left_out, Some(crate::store::Failure::Refused));
    assert_eq!(outcome.decoded_catalog.windows, 2);
    let terminal = outcome.terminal.unwrap();
    assert_eq!(terminal.machine.ticks.len(), 1);
    assert_eq!(terminal.machine.ticks[0].publication, 4);
    assert_eq!(
        terminal.process.unwrap().into_parts().0.stamp.publication,
        4
    );
    assert_eq!(budget.used(), 0);
}

#[test]
fn saved_origin_carries_the_admitted_manifests_actual_losses() {
    // Goal: saved facts distinguish window losses from live reader losses without a new scan.
    // Method: let the ring overwrite a minute's first readings and events before the persister
    // reads them, then use the complete Store loader.
    let mut fixture = Fixture::new();
    fixture.start_at_run_tick(47);
    let events: [_; 3] = std::array::from_fn(|_| collector::tracker::Event::Exec { pid: 7 });
    for second in 100..113 {
        fixture.publish_with_events(second, &events);
    }
    fixture.seal_minute(0);
    let losses = persistence::read_committed(&fixture.root, &fixture.marker(0))
        .unwrap()
        .losses;
    assert_eq!(losses.publications, 5);
    assert!(losses.events > 0);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut origins = Vec::new();

    let outcome =
        crate::store::recording::load_payload(&fixture.root, &budget, &operation, |_, _, apps| {
            let crate::store::apps::TickApps::Loaded(apps) = apps else {
                panic!("saved facts were not loaded");
            };
            origins.push(apps.metadata.origin);
        })
        .unwrap();

    assert_eq!(outcome.left_out, None);
    assert_eq!(origins, [crate::store::native::Origin::Saved(losses); 8]);
    drop(outcome);
    assert_eq!(budget.used(), 0);
}

#[test]
fn saved_computer_labels_keep_the_legacy_text_domain_through_the_store_loader() {
    // Goal: decoding complete computer facts adds no native-only limit to saved summaries.
    // Method: replace a real sealed model with 65 bytes and its chip with an empty label.
    use polars::prelude::lit;
    let fixture = crate::recording::sealed_system_minute();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let manifest = persistence::read_committed(&fixture.root, &found[0].marker).unwrap();
    let path = fixture
        .root
        .join(manifest.data_directory)
        .join("ticks.parquet");
    let model = "m".repeat(65);
    let mut changed = persistence::engine::scan(&path, persistence::engine::FileCRC::unsealed())
        .unwrap()
        .with_column(lit(model.clone()).alias("machine_model"))
        .with_column(lit("").alias("machine_chip"))
        .collect()
        .unwrap();
    let replacement = fixture.root.join("changed-ticks.parquet");
    events_loader_write(&replacement, &mut changed);
    std::fs::rename(replacement, &path).unwrap();
    persistence::canonical::ready_fixture::reseal(&path).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut summaries = Vec::new();

    let outcome = crate::store::recording::load_payload(
        &fixture.root,
        &budget,
        &operation,
        |_, second, _| summaries.push(second.complete().unwrap().summary(second)),
    )
    .unwrap();

    assert_eq!(outcome.left_out, None);
    assert_eq!(summaries.len(), 3);
    assert_eq!(summaries[1]["machine_model"], model);
    assert_eq!(summaries[1]["machine_chip"], "");
    drop(outcome);
    assert_eq!(budget.used(), 0);
}

/// The terminal a load of every minute of the recording at `root` in one pass hands over.
fn one_pass_terminal(
    root: &std::path::Path,
    operation: &crate::cancellation::Operation,
) -> super::super::Terminal {
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    super::super::load_payload(root, &budget, operation, |_, _, _| {})
        .unwrap()
        .terminal
        .unwrap()
}

fn terminal_successor(
    root: &std::path::Path,
    terminal: super::super::Terminal,
) -> (crate::store::MachineSecond, AppsSecond) {
    let mut ring = crate::store::ring::Ring::new(root.to_owned());
    ring.accept(Some(terminal));
    ring.follow().unwrap();
    let mut result = Vec::new();
    ring.read(|_, second, apps| {
        let mut owned = AppsSecond::with_room();
        owned.take(apps, None);
        result.push((second.clone(), owned));
        true
    })
    .unwrap();
    assert_eq!(result.len(), 1);

    result.remove(0)
}

#[test]
fn terminal_admission_preserves_presentation_refusal_and_recovery() {
    // Goal: an oversized presentation cannot erase its validated predecessor input.
    // Method: expand committed process tables to exceed the 8 MiB bound at each observation.
    for oversized_publication in 1..=2 {
        let fixture = terminal_bound_recording(oversized_publication);
        let mut found = Vec::new();
        super::super::find(&fixture.root, &mut found, None).unwrap();
        let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
        let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
        let mut decoder = Decoder::default();
        let full = decoder.decode(
            &fixture.root,
            &found[0],
            &budget,
            &operation,
            &AdmittedTable::from_file_budgeted,
        );

        let (endpoint, _) = decoder.predecessor.take().unwrap().into_parts();
        assert_eq!(endpoint.stamp.publication, 2);
        assert_eq!(
            full.seconds
                .last()
                .unwrap()
                .apps
                .second()
                .unwrap()
                .missing
                .is_some(),
            oversized_publication == 2
        );
    }
}

fn terminal_bound_recording(oversized_publication: u64) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let manifest = persistence::read_committed(&fixture.root, &found[0].marker).unwrap();
    let processes = fixture
        .root
        .join(manifest.data_directory)
        .join("processes.parquet");
    let mut damaged = terminal_bound_rows(&processes, oversized_publication);
    let replacement = fixture.root.join("oversized-processes.parquet");
    events_loader_write(&replacement, &mut damaged);
    std::fs::rename(replacement, &processes).unwrap();
    persistence::canonical::ready_fixture::reseal(&processes).unwrap();

    fixture
}

fn terminal_bound_rows(
    processes: &std::path::Path,
    oversized_publication: u64,
) -> polars::prelude::DataFrame {
    use polars::prelude::{IntoLazy, col, lit, when};
    let original = persistence::engine::scan(processes, persistence::engine::FileCRC::unsealed())
        .unwrap()
        .collect()
        .unwrap();
    let mut expanded = original.clone();
    for copy in 1..210 {
        let more = original
            .clone()
            .lazy()
            .with_columns([
                (col("pid") + lit(copy * 10)).alias("pid"),
                (col("process_unique_id") + lit(u64::try_from(copy * 10).unwrap()))
                    .alias("process_unique_id"),
            ])
            .collect()
            .unwrap();
        expanded.vstack_mut_owned(more).unwrap();
    }

    expanded
        .lazy()
        .with_column(
            when(col("publication").eq(lit(oversized_publication)))
                .then(lit(vec![255_u8; 4095]))
                .otherwise(col("executable_name"))
                .alias("executable_name"),
        )
        .collect()
        .unwrap()
}

#[test]
fn actual_minute_loader_reuses_capture_for_both_exact_sibling_consumers() {
    // Goal: the payload loader cannot discard admitted ticks and reopen a legacy minute.
    // Method: replace ticks inside its real capture factory, before both loader consumers.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(100);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let manifest = persistence::read_committed(&fixture.root, &found[0].marker).unwrap();
    let ticks = fixture
        .root
        .join(manifest.data_directory)
        .join("ticks.parquet");
    let replacement = prepare_changed_ticks(&crate::recording::SealedSource {
        root: &fixture.root,
        marker: &found[0].marker,
    });
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();
    let captures = AtomicU64::new(0);

    let (machine, apps) = load_minute(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &|file, crc, budget| {
            let input = AdmittedTable::from_file_budgeted(file, crc, budget)?;
            if input.contains_column("wall_ns") {
                captures.fetch_add(1, Ordering::Relaxed);
                std::fs::rename(&replacement, &ticks).unwrap();
            }
            Ok(input)
        },
    )
    .unwrap();

    assert_loader_clocks(&machine, &apps, &fixture.writer.identity().unwrap());
    assert_eq!(captures.load(Ordering::Relaxed), 1);
    assert!(replay_decoder.predecessor.is_some());
    drop(apps);
    assert_eq!(budget.used(), 0);
}

fn assert_loader_clocks(
    machine: &crate::recording::MachineMinute,
    apps: &[AppsSecond],
    identity: &collector::ring::RunIdentity,
) {
    for second in apps {
        let processes = second.processes.as_ref().unwrap();
        assert_eq!(processes.len(), 2);
        assert_eq!(processes[0].pid, 1);
        assert_eq!(processes[1].pid, 7);
        let observation = second.observation.unwrap();
        assert_eq!(observation.recording, identity.recording.0);
        assert_eq!(observation.stamp.run, identity.run.0);
        assert_eq!(observation.stamp.boot, identity.boot.0);
    }

    let machine: Vec<_> = machine
        .ticks
        .iter()
        .map(|tick| {
            (
                tick.publication,
                tick.run_tick,
                tick.wall_ns,
                tick.continuous_ns,
                tick.awake_ns,
            )
        })
        .collect();
    let processes: Vec<_> = apps
        .iter()
        .map(|apps| {
            let observation = apps.observation.unwrap();
            (
                observation.stamp.publication,
                observation.run_tick,
                observation.wall_ns,
                observation.stamp.continuous_ns,
                observation.stamp.awake_ns,
            )
        })
        .collect();
    let expected = [
        (1, 0, Some(100_000_000_000), Some(0), Some(0)),
        (
            2,
            1,
            Some(100_000_000_000),
            Some(1_000_000_000),
            Some(1_000_000_000),
        ),
    ];

    assert_eq!(machine, expected);
    assert_eq!(processes, expected);
}

fn prepare_changed_ticks(source: &crate::recording::SealedSource<'_>) -> std::path::PathBuf {
    use polars::polars_utils::compression::ZstdLevel;
    use polars::prelude::{
        IntoLazy, ParquetCompression, ParquetWriter, StatisticsOptions, col, lit,
    };
    let manifest = persistence::read_committed(source.root, source.marker).unwrap();
    let path = source
        .root
        .join(manifest.data_directory)
        .join("ticks.parquet");
    let mut frame = persistence::engine::scan(&path, persistence::engine::FileCRC::unsealed())
        .unwrap()
        .collect()
        .unwrap()
        .lazy()
        .with_columns([
            (col("wall_ns") + lit(10_000_000_000u64)).alias("wall_ns"),
            (col("continuous_ns") + lit(10_000_000_000u64)).alias("continuous_ns"),
            (col("awake_ns") + lit(10_000_000_000u64)).alias("awake_ns"),
        ])
        .collect()
        .unwrap();
    let replacement = source.root.join("changed-ticks.parquet");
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

    replacement
}

#[test]
fn payload_loader_rejects_a_consumed_nonprivate_table_with_an_unchanged_commitment() {
    // Goal: acceptance must verify consumed files, not only reread the unchanged marker.
    // Method: make ticks nonprivate in the real loader's last process-consumer callback.
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(100);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let manifest = persistence::read_committed(&fixture.root, &found[0].marker).unwrap();
    let ticks = fixture
        .root
        .join(&manifest.data_directory)
        .join("ticks.parquet");
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();
    let mut consumed = Vec::new();

    let result = load_minute_visit(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
        |endpoint, sample, _losses, _count| {
            assert!(sample.is_ok());
            consumed.push(endpoint.stamp.publication);
            if endpoint.stamp.publication == 2 {
                std::fs::set_permissions(&ticks, std::fs::Permissions::from_mode(0o644))?;
            }
            Ok(())
        },
    );

    assert_eq!(consumed, [1, 2]);
    assert_eq!(
        persistence::reread_committed(&fixture.root, &found[0].marker).unwrap(),
        manifest
    );
    assert!(matches!(
        result,
        Err(crate::recording::Refused::Commitment(_))
    ));
    assert_eq!(budget.used(), 0);
}

#[test]
fn payload_loader_refuses_shared_input_budget_without_legacy_retry() {
    // Goal: the actual opt-in loader cannot convert an input refusal into complete coverage.
    // Method: exhaust one shared budget before decoding a real sealed minute.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let budget = Arc::new(ByteBudget::new(1024));
    let charge = budget.reserve(1024).unwrap();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();

    let result = load_minute(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    );
    let mut decoder = Decoder::default();
    let batch = decoder.decode(
        &fixture.root,
        &found[0],
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    );

    assert!(matches!(
        result,
        Err(crate::recording::Refused::Input(
            persistence::engine::AdmissionRefusal::Budget
        ))
    ));
    assert_eq!(batch.left_out, Some(crate::store::Failure::Budget));
    assert!(batch.seconds.is_empty());
    assert!(decoder.predecessor.is_none());
    assert_eq!(budget.used(), charge.bytes());
}

#[test]
fn a_minute_whose_proof_names_another_boot_stops_the_load_and_seeds_no_rate() {
    // Goal: a minute whose proof disagrees with the name that links it stops the load before it
    // decodes anything, so no reading of it seeds a rate under the registry's run.
    // Method: change only its manifest boot, preserving the hard link, and overwrite its ring tick.
    let mut fixture = Fixture::new();
    fixture.start_at_run_tick(59);
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    change_committed_boot(&fixture.root, &found[0].marker);
    for second in 101..109 {
        fixture.publish_with_system_rows(second);
    }
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut accepted = Vec::new();

    let outcome = crate::store::recording::load_payload(
        &fixture.root,
        &budget,
        &operation,
        |_, second, _| accepted.push(second.publication),
    )
    .unwrap();
    let terminal_present = outcome.terminal.is_some();
    let mut ring = crate::store::ring::Ring::new(fixture.root.clone());
    ring.accept(outcome.terminal);
    ring.follow().unwrap();
    let mut successors = Vec::new();
    ring.read(|_, second, _| {
        successors.push(second.clone());
        true
    })
    .unwrap();

    assert_eq!(successors[0].publication, 2);
    assert_eq!(successors[0].cpu_percent, None);
    assert!(!successors[0].follows());
    assert!(accepted.is_empty());
    assert_eq!(
        outcome.left_out,
        Some(crate::store::Failure::Commits(
            std::io::ErrorKind::InvalidData
        ))
    );
    assert!(!terminal_present);
    assert_eq!(successors[1].cpu_percent, Some(50.0));
    assert_eq!(budget.used(), 0);
}

fn change_committed_boot(root: &std::path::Path, marker: &std::path::Path) {
    let original = persistence::read_committed(root, marker).unwrap();
    let mut bytes = std::fs::read(marker).unwrap();
    // Format 1 stores magic, schema/encoding words, then recording/run/boot identities.
    let boot = crate::store::tests::saved_manifest_start(&bytes)
        + b"FDSEAL01".len()
        + 2 * size_of::<u64>()
        + 2 * size_of::<collector::ring::Identity>();
    assert_eq!(
        &bytes[boot..boot + 8],
        &original.identity.run.boot.0[0].to_le_bytes()
    );
    bytes[boot] ^= 1;
    std::fs::write(marker, bytes).unwrap();
}

#[test]
fn frame_assembly_observes_the_callers_cancel_between_samples() {
    // Goal: frame assembly cannot continue under an unrelated uncancelled operation.
    // Method: cancel from the first of two real samples and require no second sample/baseline.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let sealed = crate::recording::SealedMinute::open(&fixture.root, &found[0].marker).unwrap();
    let cancellation = Arc::new(Cancellation::default());
    let operation = Arc::clone(&cancellation).operation(0).unwrap();
    let mut before = None;
    let mut accepted = Vec::new();

    let result =
        sealed.visit_samples_with_operation(&mut before, &operation, |endpoint, sample| {
            assert!(sample.is_ok());
            accepted.push(endpoint.stamp.publication);
            cancellation.cancel()?;
            Ok(())
        });

    assert_eq!(accepted, [1]);
    assert!(
        matches!(result, Err(crate::recording::Refused::Decode(persistence::Error::Io(error)))
        if error.kind() == std::io::ErrorKind::Interrupted)
    );
    assert!(before.is_none());
}

#[test]
fn cancellation_in_one_minute_accepts_only_its_first_observation() {
    // Goal: cancellation within a completion releases its unconsumed observations.
    // Method: cancel the direct adapter's first callback in a real two-observation minute.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.seal();
    let cancellation = Arc::new(Cancellation::default());
    let operation = Arc::clone(&cancellation).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut accepted = Vec::new();

    let result = crate::store::recording::load_payload(
        &fixture.root,
        &budget,
        &operation,
        |_, second, apps| {
            let crate::store::apps::TickApps::Loaded(apps) = apps else {
                panic!("the real minute has complete payloads");
            };
            assert!(budget.used() > apps.processes.as_ref().unwrap().bytes());
            accepted.push(second.publication);
            cancellation.cancel().unwrap();
        },
    );

    assert_eq!(accepted, [1]);
    assert!(matches!(result, Err(persistence::Error::Io(error))
        if error.kind() == std::io::ErrorKind::Interrupted));
    assert_eq!(budget.used(), 0);
}

#[test]
fn cancellation_after_decode_releases_pending_payloads_without_consuming() {
    // Goal: a decoded completion cancelled before consumption cannot become retained state.
    // Method: decode a real minute, cancel its caller operation, then pass it to the consumer.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(160);
    fixture.seal_minute(0);
    fixture.seal_minute(1);
    let cancellation = Arc::new(Cancellation::default());
    let operation = Arc::clone(&cancellation).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    let mut decoder = Decoder::default();
    let first = decoder.decode(
        &fixture.root,
        &found[0],
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    );
    let mut retained = AppsSecond::with_room();
    load_consume(first, &operation, |_, _, apps| {
        retained.take(apps, None);
    })
    .unwrap();
    let reader = Arc::new(retained);
    let charge = crate::store::startup_tests::retained_app_charge(&reader);
    let completion = decoder.decode(
        &fixture.root,
        &found[1],
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    );
    assert!(budget.used() > charge);
    let mut accepted = 0;
    cancellation.cancel().unwrap();

    let outcome = load_consume(completion, &operation, |_, _, _| accepted += 1);

    assert_eq!(accepted, 0);
    assert!(matches!(outcome, Err(persistence::Error::Io(error))
        if error.kind() == std::io::ErrorKind::Interrupted));
    drop(decoder);
    assert_eq!(budget.used(), charge);
    assert_eq!(reader.observation.unwrap().stamp.publication, 1);
    assert_eq!(reader.processes.as_ref().unwrap().len(), 2);
    drop(reader);
    assert_eq!(budget.used(), 0);
}

#[test]
fn terminal_projection_keeps_only_the_last_raw_tick_and_all_its_tables() {
    // Goal: the terminal owner contains one raw tick even when its wall clock is unavailable.
    // Method: add each optional table to a real decoded two-tick minute and project its tail.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.seal();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let mut decoder = Decoder::default();
    let (mut machine, _) = load_minute(
        &fixture.root,
        &found[0],
        &mut decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    )
    .unwrap();
    machine.ticks[1].wall_ns = None;
    for publication in 1..=2 {
        machine.gpu_states.push(crate::recording::GpuStateRow {
            publication,
            state: 0,
            active_ns: publication,
        });
        machine.core_states.push(crate::recording::CoreStateRow {
            publication,
            core: 0,
            state: 0,
            active_ns: publication,
            frequency_khz: Some(1),
        });
        machine.fans.push(crate::recording::FanRow {
            publication,
            fan: 0,
            rpm: 1.0,
        });
    }
    decoder.accept_machine(found[0].run, &machine, &super::decoded_of(&machine), None);

    let terminal = decoder.terminal().unwrap();

    assert_eq!(terminal.machine.ticks.len(), 1);
    assert_eq!(terminal.machine.ticks[0].publication, 2);
    assert_eq!(terminal.machine.ticks[0].wall_ns, None);
    assert_eq!(terminal.machine.cpus.len(), 1);
    assert_eq!(terminal.machine.cpus[0].publication, 2);
    assert_eq!(terminal.machine.memory.len(), 1);
    assert_eq!(terminal.machine.memory[0].publication, 2);
    assert_eq!(terminal.machine.interfaces.len(), 1);
    assert_eq!(terminal.machine.interfaces[0].publication, 2);
    assert_eq!(terminal.machine.gpu_states.len(), 1);
    assert_eq!(terminal.machine.gpu_states[0].publication, 2);
    assert_eq!(terminal.machine.core_states.len(), 1);
    assert_eq!(terminal.machine.core_states[0].publication, 2);
    assert_eq!(terminal.machine.fans.len(), 1);
    assert_eq!(terminal.machine.fans[0].publication, 2);
    assert_eq!(budget.used(), 0);
}
#[test]
fn actual_minute_loader_keeps_original_events_after_private_path_replacement() {
    // Goal: a complete load consumes the admitted events, including their original order.
    // Method: replace events after real admission, before the loader constructs its scan.
    let fixture = events_loader_fixture();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    assert_eq!(found.len(), 1);
    let source = crate::recording::SealedSource {
        root: &fixture.root,
        marker: &found[0].marker,
    };
    events_loader_make_ungrouped(&source);
    let manifest = persistence::read_committed(source.root, source.marker).unwrap();
    let replacement = events_loader_prepare_replacement(&source);
    let events = crate::live::saved_events(source.root, &manifest);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let expected = events_loader_expected(&source, &budget, &operation);
    let expected_captures = events_loader_consumed_inodes(&source);
    let mut replay_decoder = Decoder::default();
    let events_captures = AtomicU64::new(0);
    let captures = Mutex::new(Vec::new());

    let (machine, apps) = load_minute(
        source.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &|file, crc, budget| {
            use std::os::unix::fs::MetadataExt;
            let inode = file.metadata().unwrap().ino();
            let input = AdmittedTable::from_file_budgeted(file, crc, budget)?;
            captures.lock().unwrap().push(inode);
            if input.contains_column("event") {
                events_captures.fetch_add(1, Ordering::Relaxed);
                std::fs::rename(&replacement, &events).unwrap();
            }

            Ok(input)
        },
    )
    .unwrap();

    events_loader_assert_original(&machine, &apps, &fixture.writer.identity().unwrap());
    assert_eq!(machine, expected.0);
    assert_eq!(apps, expected.1);
    assert_eq!(events_captures.load(Ordering::Relaxed), 1);
    let mut captures = captures.into_inner().unwrap();
    captures.sort_unstable();
    assert_eq!(captures, expected_captures);
    assert!(replay_decoder.predecessor.is_some());
    assert_eq!(
        persistence::read_committed(source.root, source.marker).unwrap(),
        manifest
    );
}

fn events_loader_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    fixture.publish_with_events(
        100,
        &[
            collector::tracker::Event::Start {
                pid: 9,
                coalition: Some(3),
            },
            collector::tracker::Event::Exec { pid: 8 },
        ],
    );
    fixture.publish_with_events(100, &[events_loader_exit()]);
    fixture.seal();

    fixture
}

fn events_loader_consumed_inodes(source: &crate::recording::SealedSource<'_>) -> Vec<u64> {
    use std::os::unix::fs::MetadataExt;
    let manifest = persistence::read_committed(source.root, source.marker).unwrap();
    let events = crate::live::saved_events(source.root, &manifest);
    let directory = source.root.join(manifest.data_directory);
    let mut inodes: Vec<_> = [
        "ticks",
        "cpus",
        "memory",
        "interfaces",
        "gpu_states",
        "core_states",
        "fans",
        "processes",
    ]
    .iter()
    .map(|name| {
        std::fs::metadata(directory.join(format!("{name}.parquet")))
            .unwrap()
            .ino()
    })
    .collect();
    inodes.push(std::fs::metadata(events).unwrap().ino());
    inodes.sort_unstable();

    inodes
}

fn events_loader_exit() -> collector::tracker::Event {
    collector::tracker::Event::Exit {
        pid: 9,
        last: Ok(collector::processes::Usage {
            awake_ns_at_start: 1,
            user_ns: 2,
            system_ns: 3,
            energy_nj: 4,
            instructions: 5,
            super_instructions: 6,
            cycles: 7,
            idle_wakeups: 8,
            interrupt_wakeups: 9,
            pageins: 10,
            resident_bytes: 11,
            footprint_bytes: 12,
            disk_read_bytes: 13,
            disk_written_bytes: 14,
        }),
        noticed: collector::tracker::Noticed::OnExit,
    }
}

fn events_loader_make_ungrouped(source: &crate::recording::SealedSource<'_>) {
    use polars::prelude::{DataType, Null, col, lit, when};
    let manifest = persistence::read_committed(source.root, source.marker).unwrap();
    let path = source
        .root
        .join(manifest.data_directory)
        .join("processes.parquet");
    let mut frame = persistence::engine::scan(&path, persistence::engine::FileCRC::unsealed())
        .unwrap()
        .with_columns([
            when(col("pid").eq(lit(1_i32)))
                .then(lit(persistence::schema::identity_availability::UNSUPPORTED))
                .otherwise(col("identity_availability"))
                .alias("identity_availability"),
            when(col("pid").eq(lit(1_i32)))
                .then(lit(Null {}).cast(DataType::Binary))
                .otherwise(col("executable_name"))
                .alias("executable_name"),
            when(col("pid").eq(lit(1_i32)))
                .then(lit(Null {}).cast(DataType::Binary))
                .otherwise(col("app_path"))
                .alias("app_path"),
        ])
        .collect()
        .unwrap();
    let replacement = source.root.join("ungrouped-processes.parquet");
    events_loader_write(&replacement, &mut frame);
    std::fs::rename(replacement, &path).unwrap();
    persistence::canonical::ready_fixture::reseal(&path).unwrap();
}

fn events_loader_prepare_replacement(
    source: &crate::recording::SealedSource<'_>,
) -> std::path::PathBuf {
    use polars::prelude::{IntoLazy, UInt64Type, col, lit};
    let manifest = persistence::read_committed(source.root, source.marker).unwrap();
    let path = crate::live::saved_events(source.root, &manifest);
    let original = persistence::engine::scan(&path, persistence::engine::FileCRC::unsealed())
        .unwrap()
        .collect()
        .unwrap();
    let numbers = persistence::engine::Cells::<UInt64Type>::named(&original, "event").unwrap();
    let numbers: Vec<_> = (0..original.height())
        .map(|row| numbers.get(row).unwrap())
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    let mut changed = original
        .lazy()
        .with_columns([(col("pid") + lit(10_i32)).alias("pid")])
        .collect()
        .unwrap();
    let replacement = source.root.join("changed-events.parquet");
    events_loader_write(&replacement, &mut changed);

    replacement
}

fn events_loader_write(path: &std::path::Path, frame: &mut polars::prelude::DataFrame) {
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

fn events_loader_expected(
    source: &crate::recording::SealedSource<'_>,
    budget: &Arc<ByteBudget>,
    operation: &crate::cancellation::Operation,
) -> (crate::recording::MachineMinute, Vec<AppsSecond>) {
    let sealed = crate::recording::SealedMinute::open(source.root, source.marker).unwrap();
    let mut machine = crate::recording::MachineMinute::default();
    crate::recording::read_machine(&sealed, &mut machine).unwrap();
    let mut before = None;
    let mut apps = Vec::new();
    sealed
        .visit_samples_with_operation(&mut before, operation, |_, sample| {
            let sample = sample.unwrap();
            let mut second = super::super::sample_second(sample, apps.last(), budget);
            second.metadata.origin = crate::store::native::Origin::Saved(*sealed.losses());
            apps.push(second);

            Ok(())
        })
        .unwrap();
    sealed.revalidate_full().unwrap();

    (machine, apps)
}

fn events_loader_assert_observations(
    machine: &crate::recording::MachineMinute,
    apps: &[AppsSecond],
    identity: &collector::ring::RunIdentity,
) {
    use crate::apps::Stamp;
    use crate::live_app_response::Observation;
    assert_eq!(apps.len(), 2);
    let observations: Vec<_> = apps
        .iter()
        .map(|second| second.observation.unwrap())
        .collect();
    let expected: Vec<_> = (0..2_u64)
        .map(|run_tick| Observation {
            recording: identity.recording.0,
            stamp: Stamp {
                boot: identity.boot.0,
                run: identity.run.0,
                publication: run_tick + 1,
                continuous_ns: Some(run_tick * 1_000_000_000),
                awake_ns: Some(run_tick * 1_000_000_000),
            },
            run_tick,
            wall_ns: Some(100_000_000_000),
        })
        .collect();
    assert_eq!(observations, expected);
    let clocks: Vec<_> = machine
        .ticks
        .iter()
        .map(|tick| {
            (
                tick.publication,
                tick.run_tick,
                tick.wall_ns,
                tick.continuous_ns,
                tick.awake_ns,
            )
        })
        .collect();
    assert_eq!(
        clocks,
        [
            (1, 0, Some(100_000_000_000), Some(0), Some(0)),
            (
                2,
                1,
                Some(100_000_000_000),
                Some(1_000_000_000),
                Some(1_000_000_000)
            ),
        ]
    );
}

fn events_loader_assert_original(
    machine: &crate::recording::MachineMinute,
    apps: &[AppsSecond],
    identity: &collector::ring::RunIdentity,
) {
    use crate::apps::ProcessState;
    events_loader_assert_observations(machine, apps, identity);
    let first = apps[0].processes.as_ref().unwrap();
    let second = apps[1].processes.as_ref().unwrap();
    assert_eq!(first.iter().map(|row| row.pid).collect::<Vec<_>>(), [1, 7]);
    assert_eq!(
        second.iter().map(|row| row.pid).collect::<Vec<_>>(),
        [1, 7, 9]
    );
    assert_eq!(apps[0].ungrouped_members, 1);
    assert_eq!(apps[1].ungrouped_members, 1);
    assert_eq!(first.app_index(0), None);
    assert_eq!(second.app_index(0), None);
    assert_eq!(
        second[0].program_unavailable,
        Some(collector::ring::IdentityUnavailable::Unsupported)
    );
    assert_eq!(
        second[2].creation,
        Some(collector::ring::ProcessCreation {
            unique_id: 900,
            pid_version: -90,
        })
    );
    assert_eq!(second[2].state, ProcessState::ExitedVerified);
    assert_eq!(second[2].executable_name().unwrap().bytes, b"departed\xfd");
}

#[test]
fn events_capture_budget_denial_remains_typed_without_legacy_retry() {
    // Goal: a later table cannot bypass admission when the shared input budget is full.
    // Method: exhaust remaining capacity just before the actual events constructor.
    use std::os::unix::fs::MetadataExt;
    let fixture = events_loader_fixture();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let manifest = persistence::read_committed(&fixture.root, &found[0].marker).unwrap();
    let events = crate::live::saved_events(&fixture.root, &manifest);
    let inode = std::fs::metadata(events).unwrap().ino();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let held = Mutex::new(None);
    let attempts = AtomicU64::new(0);
    let mut replay_decoder = Decoder::default();

    let result = load_minute(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &|file, crc, budget| {
            if file.metadata().unwrap().ino() == inode {
                attempts.fetch_add(1, Ordering::Relaxed);
                *held.lock().unwrap() =
                    Some(budget.reserve(budget.maximum() - budget.used()).unwrap());
            }

            AdmittedTable::from_file_budgeted(file, crc, budget)
        },
    );

    assert!(matches!(
        result,
        Err(crate::recording::Refused::Input(
            persistence::engine::AdmissionRefusal::Budget
        ))
    ));
    assert_eq!(attempts.load(Ordering::Relaxed), 1);
    assert!(replay_decoder.predecessor.is_none());
    let held = held.into_inner().unwrap().unwrap();
    assert_eq!(budget.used(), held.bytes());
    drop(held);
    assert_eq!(budget.used(), 0);
}

#[test]
fn cancellation_after_real_events_capture_discards_the_input_and_all_results() {
    // Goal: cancelled events admission cannot seed typed results or a predecessor.
    // Method: cancel inside the forwarding factory after constructing the real owner.
    let fixture = events_loader_fixture();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let cancellation = Arc::new(Cancellation::default());
    let operation = Arc::clone(&cancellation).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();
    let captures = AtomicU64::new(0);
    let trace = persistence::work::ingestion::Trace::new(
        collector::recording::read_identity(&fixture.root).unwrap(),
    );
    let scope = trace.enter();

    let result = load_minute(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &|file, crc, budget| {
            let input = AdmittedTable::from_file_budgeted(file, crc, budget)?;
            if input.contains_column("event") {
                captures.fetch_add(1, Ordering::Relaxed);
                cancellation.cancel().unwrap();
            }

            Ok(input)
        },
    );

    assert!(matches!(result, Err(crate::recording::Refused::Decode(
        persistence::Error::Io(error))) if error.kind() == std::io::ErrorKind::Interrupted));
    assert_eq!(captures.load(Ordering::Relaxed), 1);
    assert!(replay_decoder.predecessor.is_none());
    assert_eq!(budget.used(), 0);
    drop(scope);
    let mut work = Vec::new();
    trace.snapshot(&mut work).unwrap();
    assert!(!work.iter().any(|event| {
        event.table == Some("events")
            && matches!(
                event.kind,
                persistence::work::ingestion::Kind::NativeCollect
                    | persistence::work::ingestion::Kind::ProjectionDecode
            )
    }));
}

#[test]
fn final_validation_rejects_consumed_events_made_nonprivate() {
    // Goal: immutable captured events cannot excuse a later violation of file privacy.
    // Method: make events nonprivate in the final real loader consumer with its marker intact.
    use std::os::unix::fs::PermissionsExt;
    let fixture = events_loader_fixture();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let manifest = persistence::read_committed(&fixture.root, &found[0].marker).unwrap();
    let events = crate::live::saved_events(&fixture.root, &manifest);
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();
    let mut consumed = Vec::new();

    let result = load_minute_visit(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
        |endpoint, sample, _losses, _count| {
            assert!(sample.is_ok());
            consumed.push(endpoint.stamp.publication);
            if endpoint.stamp.publication == 2 {
                std::fs::set_permissions(&events, std::fs::Permissions::from_mode(0o644))?;
            }

            Ok(())
        },
    );

    assert_eq!(consumed, [1, 2]);
    assert_eq!(
        persistence::reread_committed(&fixture.root, &found[0].marker).unwrap(),
        manifest
    );
    assert!(matches!(
        result,
        Err(crate::recording::Refused::Commitment(_))
    ));
    assert_eq!(budget.used(), 0);
}

#[test]
fn catch_up_keeps_only_unseen_minutes_and_their_predecessor_for_decoding() {
    // Goal: a show does not decode the already retained hour again.
    // Method: seal three real minutes and select new work after the second minute's endpoint.
    let fixture = catch_up_fixture();
    let newest = crate::store::Newest {
        run: fixture.writer.identity().unwrap(),
        publication: 3,
        segment: 0,
    };
    let mut found = Vec::new();

    super::super::find(&fixture.root, &mut found, Some(&newest)).unwrap();

    let endpoints: Vec<_> = found.iter().map(|minute| minute.publication_end).collect();
    assert_eq!(endpoints, [5, 4]);
}

#[test]
fn incremental_catch_up_preserves_rates_at_the_new_minute_boundary() {
    // Goal: removing old decode work cannot erase the first new observation's predecessor.
    // Method: load after publication 3 and check publication 4's real machine and process rates.
    let fixture = catch_up_fixture();

    let (machine, apps) = publication_4_loaded_after(&fixture, 3);

    assert!(machine.follows());
    assert_eq!(machine.cpu_percent, Some(50.0));
    assert_eq!(apps.elapsed_ns, Some(1_000_000_000));
    assert_eq!(
        apps.processes
            .as_ref()
            .unwrap()
            .previous
            .unwrap()
            .publication,
        3
    );
}

#[test]
fn a_continued_load_rates_a_minute_decoded_beside_the_minute_before_it() {
    // Goal: a minute a return decodes at once with the minute before it takes its first second's
    // rates from that minute's last reading, as when the two are decoded in turn.
    // Method: load after publication 1, so the two minutes after it decode at once, and check
    // publication 4's real machine and process rates against publication 3, the reading before it.
    let fixture = catch_up_fixture();

    let (machine, apps) = publication_4_loaded_after(&fixture, 1);

    assert!(machine.follows());
    assert_eq!(machine.cpu_percent, Some(50.0));
    assert_eq!(apps.elapsed_ns, Some(1_000_000_000));
    assert_eq!(
        apps.processes
            .as_ref()
            .unwrap()
            .previous
            .unwrap()
            .publication,
        3
    );
}

#[test]
fn a_continued_load_takes_no_rates_from_a_minute_that_refuses_an_earlier_reading() {
    // Goal: a minute a return decodes at once with the minute before it takes no rates from that
    // minute where it refuses a reading before its last, as when the two are decoded in turn,
    // although its last reading alone would rate it.
    // Method: name the process twice in publication 2, the first reading of the minute before
    // publication 4, load after publication 1, and check that publication 4 has no rates.
    let fixture = catch_up_fixture();
    name_one_process_twice_in_publication_2(&fixture);

    let (machine, apps) = publication_4_loaded_after(&fixture, 1);

    assert!(!machine.follows());
    assert_eq!(machine.cpu_percent, None);
    assert_eq!(apps.elapsed_ns, None);
}

#[test]
fn a_continued_load_takes_no_rates_from_a_predecessor_that_refuses_an_earlier_reading() {
    // Goal: a return that continues from a minute refusing a reading before its last gives the
    // minute after it no rates and says the minute it continues from was refused, as when the
    // minutes are decoded in turn, although that minute's last reading alone would rate it.
    // Method: seal a fourth minute, name the process twice in publication 2, load after
    // publication 3, so the two minutes after its minute decode at once, and check publication
    // 4's rates and what the load left out.
    let mut fixture = catch_up_fixture();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(280);
    fixture.seal_minute(3);
    name_one_process_twice_in_publication_2(&fixture);

    let (outcome, (machine, apps)) = loaded_after(&fixture, 3);

    assert!(!machine.follows());
    assert_eq!(machine.cpu_percent, None);
    assert_eq!(apps.elapsed_ns, None);
    assert_eq!(outcome.left_out, Some(crate::store::Failure::Refused));
}

#[test]
fn a_continued_load_takes_no_rates_from_a_predecessor_removed_while_it_is_read() {
    // Goal: a return that continues from a minute removed while the return reads it, as retention
    // may remove it, gives the minute after it no rates and says the minute it continues from was
    // refused, although what the return read of that minute would rate it.
    // Method: give publication 2 a process start, load after publication 3 and remove the ticks of
    // the minute holding it once the load has taken in that minute's events, the last file it
    // reads, then check publication 4's rates and what the load left out.
    use std::os::unix::fs::MetadataExt;
    let fixture = catch_up_fixture_starting_a_process_in_publication_2();
    let manifest = publication_2_manifest(&fixture);
    let ticks = fixture
        .root
        .join(&manifest.data_directory)
        .join("ticks.parquet");
    let events = std::fs::metadata(crate::live::saved_events(&fixture.root, &manifest))
        .unwrap()
        .ino();
    let removed = AtomicBool::new(false);
    let capture = |file: std::fs::File, crc, budget: &Arc<ByteBudget>| {
        let inode = file.metadata().unwrap().ino();
        let input = AdmittedTable::from_file_budgeted(file, crc, budget)?;
        if inode == events && !removed.swap(true, Ordering::Relaxed) {
            std::fs::remove_file(&ticks).unwrap();
        }

        Ok(input)
    };

    let (outcome, (machine, apps)) = loaded_after_using(&fixture, 3, &capture);

    assert!(removed.load(Ordering::Relaxed));
    assert!(!machine.follows());
    assert_eq!(machine.cpu_percent, None);
    assert_eq!(apps.elapsed_ns, None);
    assert_eq!(outcome.left_out, Some(crate::store::Failure::Refused));
}

#[test]
fn a_continued_load_counts_a_decoding_it_throws_away_as_discarded_work() {
    // Goal: where a return decodes a minute again because the minute before it refuses a reading
    // before its last, each publication of the minute has one ordinary App aggregation and one
    // ordinary machine reduction, as P07.1 counts them, and the thrown-away decoding's count as
    // discarded.
    // Method: name the process twice in publication 2, load after publication 1 under a trace,
    // and count publication 4's aggregations and reductions as ordinary and as discarded work.
    use persistence::work::ingestion::Purpose;
    let fixture = catch_up_fixture();
    name_one_process_twice_in_publication_2(&fixture);
    let trace = persistence::work::ingestion::Trace::new(
        collector::recording::read_identity(&fixture.root).unwrap(),
    );

    let scope = trace.enter();
    publication_4_loaded_after(&fixture, 1);
    drop(scope);

    assert_eq!(
        [Purpose::Ordinary, Purpose::Discarded]
            .map(|purpose| publication_work(&fixture, &trace, 4, purpose)),
        [[1, 1], [1, 1]]
    );
}

#[test]
fn a_grouped_minute_takes_no_rates_from_a_minute_before_it_whose_decoding_ended_without_them() {
    // Goal: a minute a return decodes at once with the minute before it takes no rates where that
    // minute's decoding ended with none, as where the budget refuses its machine readings or its
    // thread never started, although that minute's last reading alone would rate it.
    // Method: decode publication 4's minute from a seed of the last frame of the minute before it,
    // settle that decoding against the decoder a minute left out leaves, and check that
    // publication 4 has no rates.
    let fixture = catch_up_fixture();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let input = LoadInput {
        root: &fixture.root,
        budget: &budget,
        operation: &operation,
        capture: &AdmittedTable::from_file_budgeted,
    };
    let found = oldest_first(&fixture);
    let [before_read, read] = [&found[1], &found[2]].map(|minute| {
        super::read_minute(input.root, minute, &budget, &operation, input.capture)
            .map_err(|refused| super::load_refusal(&refused))
    });
    let (tentative_scope, tentative) = persistence::work::ingestion::tentative();
    let guessed = super::load_group_guess(
        &input,
        None,
        Some((&found[1], &before_read)),
        &found[2],
        &read,
    );
    drop(tentative_scope);

    let decoded = super::load_group_settled(
        &input,
        &mut Decoder::default(),
        None,
        (tentative, guessed),
        &found[2],
        &read,
    )
    .unwrap();

    let [second] = decoded.completion.seconds.as_slice() else {
        panic!("publication 4's minute holds one second");
    };
    assert_eq!(second.second.publication, 4);
    assert!(!second.second.follows());
    assert_eq!(second.second.cpu_percent, None);
}

/// The minutes of `fixture`, oldest first.
fn oldest_first(fixture: &Fixture) -> Vec<super::super::Found> {
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    found
}

/// How many App aggregations and machine reductions of `publication` of `fixture`'s run `trace`
/// holds under `purpose`.
fn publication_work(
    fixture: &Fixture,
    trace: &persistence::work::ingestion::Trace,
    publication: u64,
    purpose: persistence::work::ingestion::Purpose,
) -> [usize; 2] {
    use persistence::work::ingestion::{Key, Kind};
    let key = Key::Publication {
        run: fixture.writer.identity().unwrap(),
        publication,
    };
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();

    [Kind::AppDerivation, Kind::MachineReduction].map(|kind| {
        events
            .iter()
            .filter(|event| event.key == key)
            .filter(|event| event.purpose == purpose)
            .filter(|event| event.kind == kind)
            .count()
    })
}

/// The manifest of the minute of `catch_up_fixture` that holds publications 2 and 3.
fn publication_2_manifest(fixture: &Fixture) -> persistence::Manifest {
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let minute = found
        .iter()
        .find(|minute| minute.publication_end == 4)
        .unwrap();

    persistence::read_committed(&fixture.root, &minute.marker).unwrap()
}

/// Replaces the processes of the minute of `catch_up_fixture` that holds publication 2 with a copy
/// whose rows of publication 2 all name pid 7, which a reader refuses.
fn name_one_process_twice_in_publication_2(fixture: &Fixture) {
    use polars::prelude::{col, lit, when};
    let processes = fixture
        .root
        .join(publication_2_manifest(fixture).data_directory)
        .join("processes.parquet");
    let mut damaged =
        persistence::engine::scan(&processes, persistence::engine::FileCRC::unsealed())
            .unwrap()
            .with_column(
                when(col("publication").eq(lit(2_u64)))
                    .then(lit(7_i32))
                    .otherwise(col("pid"))
                    .alias("pid"),
            )
            .collect()
            .unwrap();
    let replacement = fixture.root.join("damaged-processes.parquet");
    events_loader_write(&replacement, &mut damaged);
    std::fs::rename(replacement, &processes).unwrap();
    persistence::canonical::ready_fixture::reseal(&processes).unwrap();
}

/// The seconds of publication 4 of `catch_up_fixture`, as a load that continues from
/// `publication` hands them over.
fn publication_4_loaded_after(
    fixture: &Fixture,
    publication: u64,
) -> (crate::store::MachineSecond, AppsSecond) {
    loaded_after(fixture, publication).1
}

/// The outcome of a load of `catch_up_fixture` that continues from `publication`, and the
/// seconds of publication 4 it hands over.
fn loaded_after(
    fixture: &Fixture,
    publication: u64,
) -> (
    super::super::Outcome,
    (crate::store::MachineSecond, AppsSecond),
) {
    loaded_after_using(fixture, publication, &AdmittedTable::from_file_budgeted)
}

/// The outcome of a load of `catch_up_fixture` that continues from `publication` and reads each
/// file through `capture`, and the seconds of publication 4 it hands over.
fn loaded_after_using(
    fixture: &Fixture,
    publication: u64,
    capture: &crate::recording::InputCapture<'_>,
) -> (
    super::super::Outcome,
    (crate::store::MachineSecond, AppsSecond),
) {
    let newest = crate::store::Newest {
        run: fixture.writer.identity().unwrap(),
        publication,
        segment: 0,
    };
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut selected = None;

    let outcome = super::super::load_payload_window_using(
        &fixture.root,
        &budget,
        &operation,
        capture,
        &super::super::LoadWindow::all(Some(&newest)),
        |_, _, second, apps| {
            if second.publication == 4 {
                let crate::store::apps::TickApps::Loaded(apps) = apps else {
                    panic!("the fixture supplies complete process payloads");
                };
                selected = Some((
                    second.clone(),
                    std::mem::replace(apps, AppsSecond::with_room()),
                ));
            }
        },
    )
    .unwrap();

    (outcome, selected.unwrap())
}

fn catch_up_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(160);
    fixture.skip_run_ticks(58);
    fixture.publish_with_system_rows(219);
    fixture.seal_minute(1);
    fixture.publish_with_system_rows(220);
    fixture.seal_minute(2);
    fixture
}

/// `catch_up_fixture` with a process start in publication 2, so the minute holding publications 2
/// and 3 saves events.
fn catch_up_fixture_starting_a_process_in_publication_2() -> Fixture {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    fixture.skip_run_ticks(59);
    fixture.publish_with_events(
        160,
        &[collector::tracker::Event::Start {
            pid: 9,
            coalition: Some(3),
        }],
    );
    fixture.skip_run_ticks(58);
    fixture.publish_with_system_rows(219);
    fixture.seal_minute(1);
    fixture.publish_with_system_rows(220);
    fixture.seal_minute(2);
    fixture
}

#[test]
fn a_sealed_name_namespace_from_another_budget_refuses_without_transferring_charge() {
    // Goal: a retained name index cannot charge one caller while supplying another.
    // Method: pass a foreign empty namespace into the real sealed sample callback.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let original = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let mut names = Some(crate::store::payload::ProcessNames::new(4, &original).unwrap());
    let original_charge = original.used();
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();
    let mut calls = 0;

    load_minute_visit(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
        |_, sample, _losses, count| {
            let mut second = AppsSecond::default();
            assert!(sample.is_ok());
            super::load_minute_rows(&sample, None, &budget, &mut second);
            assert!(second.missing.is_none());
            super::load_minute_payload(&sample, None, &budget, count, &mut names, &mut second);
            assert!(matches!(
                second.processes,
                Err(crate::store::Missing::Budget)
            ));
            calls += 1;
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(calls, 1);
    assert_eq!(names.as_ref().unwrap().observation().0, 0);
    assert_eq!(original.used(), original_charge);
    assert_eq!(budget.used(), 0);
    drop(names);
    assert_eq!(original.used(), 0);
}

#[test]
fn a_sealed_index_admission_refusal_preserves_apps_and_the_next_exact_interval() {
    // Goal: refusing the input index leaves complete App facts and predecessor eligibility intact.
    // Method: exhaust the budget after real App fill, then retry the next saved observation.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.seal();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut replay_decoder = Decoder::default();
    let mut names = None;
    let mut seconds = Vec::new();

    load_minute_visit(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
        |_, sample, _losses, count| {
            let mut second = AppsSecond::default();
            super::load_minute_rows(&sample, seconds.last(), &budget, &mut second);
            assert!(second.missing.is_none());
            assert!(!second.apps.is_empty());
            assert!(second.metadata.bytes() > 0);
            if seconds.is_empty() {
                let pressure = budget.reserve(budget.maximum() - budget.used()).unwrap();
                super::load_minute_payload(&sample, None, &budget, count, &mut names, &mut second);
                assert!(names.is_none());
                assert!(matches!(
                    second.processes,
                    Err(crate::store::Missing::Budget)
                ));
                assert_eq!(second.observation, Some(sample.as_ref().unwrap().selected));
                assert!(second.missing.is_none());
                assert!(!second.apps.is_empty());
                drop(pressure);
            } else {
                super::load_minute_payload(
                    &sample,
                    seconds.last(),
                    &budget,
                    count,
                    &mut names,
                    &mut second,
                );
                let payload = second.processes.as_ref().unwrap();
                assert_eq!(payload.selected.stamp.publication, 2);
                assert_eq!(payload.previous.unwrap().publication, 1);
                assert_eq!(
                    payload.iter().find(|row| row.pid == 7).unwrap().cpu_ns(),
                    crate::apps::Amount::Known(1)
                );
            }
            seconds.push(second);
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(seconds.len(), 2);
    assert!(names.is_some());
    assert!(replay_decoder.predecessor.is_some());
    drop((seconds, names, replay_decoder, fixture));
    assert_eq!(budget.used(), 0);
}

#[test]
fn late_full_decoder_refusal_releases_its_index_and_preserves_an_earlier_reader() {
    // Goal: a late commitment failure cannot leak an index or invalidate accepted readers.
    // Method: change consumed ticks privacy during real events admission, then restore and retry.
    use std::os::unix::fs::PermissionsExt;
    let fixture = catch_up_fixture();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let observer = Arc::new(ByteBudget::new(64 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    let mut decoder = Decoder::default();
    let mut accepted = decoder.decode(
        &fixture.root,
        &found[0],
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    );
    assert_eq!(accepted.left_out, None);
    let crate::store::recording::LoadedApps::Second(reader) = &mut accepted.seconds[0].apps else {
        panic!("the accepted minute holds its Apps at each second");
    };
    let reader = std::mem::take(reader);
    let original = reader.processes.as_ref().unwrap().selected;
    let held = budget.used();
    let manifest = persistence::read_committed(&fixture.root, &found[1].marker).unwrap();
    let ticks = fixture
        .root
        .join(manifest.data_directory)
        .join("ticks.parquet");
    let trace = crate::store::payload::NameTrace::new(4, &observer);
    let capture = |file, crc, budget: &Arc<ByteBudget>| {
        let input = AdmittedTable::from_file_budgeted(file, crc, budget)?;
        if input.contains_column("event") {
            std::fs::set_permissions(&ticks, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        Ok(input)
    };

    let refused = decoder.decode(&fixture.root, &found[1], &budget, &operation, &capture);
    let records = trace.finish();

    assert_eq!(refused.left_out, Some(crate::store::Failure::Refused));
    assert!(refused.seconds.is_empty());
    assert!(records.values().iter().any(|record| record.committed));
    assert_eq!(budget.used(), held);
    assert_eq!(reader.processes.as_ref().unwrap().selected, original);
    std::fs::set_permissions(&ticks, std::fs::Permissions::from_mode(0o600)).unwrap();
    let retry = decoder.decode(
        &fixture.root,
        &found[1],
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    );
    assert_eq!(retry.left_out, None);
    assert_eq!(retry.seconds.len(), 2);
    assert!(
        retry
            .seconds
            .iter()
            .all(|loaded| loaded.apps.second().unwrap().processes.is_ok())
    );
    assert_retry_matches_original_minute(&fixture, &found[1], &retry);
    drop((retry, refused, accepted, reader, decoder, records, fixture));
    assert_eq!(budget.used(), 0);
    assert_eq!(observer.used(), 0);
}

fn assert_retry_matches_original_minute(
    fixture: &Fixture,
    found: &crate::store::recording::Found,
    retry: &crate::store::recording::Batch,
) {
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let source = crate::recording::SealedSource {
        root: &fixture.root,
        marker: &found.marker,
    };
    let (_, expected) = events_loader_expected(&source, &budget, &operation);
    assert_eq!(retry.seconds.len(), expected.len());
    for (actual, expected) in retry.seconds.iter().zip(&expected) {
        assert_eq!(actual.apps.second().unwrap(), expected);
        assert_eq!(
            actual.second.publication,
            expected.observation.unwrap().stamp.publication
        );
    }
    drop(expected);
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_full_minute_shares_captured_names_between_its_exact_observations() {
    // Goal: ordinary minute decoding keeps one admitted name owner across its observations.
    // Method: retain both real payloads after the minute/source die and compare owner identities.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.seal();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    let mut replay_decoder = Decoder::default();

    let (machine, seconds) = load_minute(
        &fixture.root,
        &found[0],
        &mut replay_decoder,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    )
    .unwrap();
    let first = Arc::clone(seconds[0].processes.as_ref().unwrap());
    let second = Arc::clone(seconds[1].processes.as_ref().unwrap());

    assert_eq!(first.selected.stamp.publication, 1);
    assert_eq!(second.selected.stamp.publication, 2);
    assert_eq!(second.previous.unwrap().publication, 1);
    let mut name_bytes = 0;
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 2);
    for (first, second) in first.iter().zip(second.iter()) {
        assert_eq!(first.pid, second.pid);
        let first_name = first.executable_name().unwrap();
        assert!(std::ptr::eq(first_name, second.executable_name().unwrap()));
        name_bytes += first_name.reserved_bytes();
    }
    assert_eq!(
        second.iter().find(|row| row.pid == 7).unwrap().cpu_ns(),
        crate::apps::Amount::Known(1)
    );
    drop((machine, seconds, replay_decoder, found, fixture));
    assert_eq!(
        budget.used(),
        first.bytes()
            + second.bytes()
            + name_bytes
            + crate::store::startup_tests::row_bytes(&[&first, &second])
    );
    assert_eq!(first[1].executable_name().unwrap().bytes, b"current");
    drop(first);
    assert_eq!(
        budget.used(),
        second.bytes() + name_bytes + crate::store::startup_tests::row_bytes(&[&second])
    );
    assert_eq!(second[1].executable_name().unwrap().bytes, b"current");
    drop(second);
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_full_minute_keeps_a_row_its_seconds_repeat_once() {
    // Goal: seconds decoded from a sealed minute share the rows that repeat, as live seconds do.
    // Method: seal three ticks whose processes read the same from the second tick on, load the
    // minute through the real loader and compare where its second and third seconds keep each
    // row.
    let seconds = repeating_minute();

    let second = seconds[1].processes.as_ref().unwrap();
    let third = seconds[2].processes.as_ref().unwrap();
    assert_eq!(second.len(), 2);
    assert!(std::ptr::eq(&raw const second[0], &raw const third[0]));
    assert!(std::ptr::eq(&raw const second[1], &raw const third[1]));
}

#[test]
fn a_full_minute_keeps_app_details_its_seconds_repeat_once() {
    // Goal: seconds decoded from a sealed minute share the App details that repeat, as live
    // seconds do.
    // Method: seal three ticks whose processes read the same from the second tick on, load the
    // minute through the real loader and compare where its second and third seconds keep each
    // App's details.
    let seconds = repeating_minute();

    let second = seconds[1].processes.as_ref().unwrap();
    let third = seconds[2].processes.as_ref().unwrap();
    assert_eq!(second.apps().len(), 2);
    assert!(std::ptr::eq(second.own_app(0), third.own_app(0)));
    assert!(std::ptr::eq(second.own_app(1), third.own_app(1)));
}

/// The seconds the real loader makes of one sealed minute of three ticks whose processes read
/// the same from the second tick on.
fn repeating_minute() -> Vec<AppsSecond> {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    fixture.publish_with_system_rows(102);
    fixture.seal();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();

    let (_machine, seconds) = load_minute(
        &fixture.root,
        &found[0],
        &mut Decoder::default(),
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
    )
    .unwrap();

    seconds
}

#[test]
fn saved_frame_budget_denial_precedes_construction_and_preserves_retry() {
    // Goal: deny owned Frame storage before construction while preserving an exact retry.
    // Method: fill the real shared budget after preparing a saved batch with predecessor 4.
    let fixture = crate::store::startup_tests::primary_fixture();
    let root = fixture.root.clone();
    let identity = fixture.writer.identity().unwrap();
    let expected = frame_retry_observations(&identity);
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let found = frame_retry_found(&fixture);
    let mut decoder = frame_retry_seed(&fixture, &found[1], &budget, &operation);
    assert_frame_retry_before(&decoder, &expected[0]);
    let retained = budget.used();
    let (witness, batch) = frame_retry_batch(&fixture, &found[2], &budget, &operation);
    let mut target = FrameRetryTarget::new(&budget, witness.losses);
    let mut next = 0;
    let trace = persistence::work::ingestion::Trace::new(identity.recording);
    let scope = trace.enter();
    assert!(size_of::<crate::live_apps::Frame>() > 1);
    let pressure = budget
        .reserve(budget.maximum() - budget.used() - 1)
        .unwrap();
    assert_eq!(budget.maximum() - budget.used(), 1);
    let mut input = super::replay::Input {
        next: &mut next,
        operation: &operation,
        budget: Some(&budget),
    };

    let result = decoder.replay(&batch, &mut input, &mut target);

    assert!(matches!(
        result,
        Err(crate::recording::Refused::Input(
            persistence::engine::AdmissionRefusal::Budget
        ))
    ));
    assert_eq!(*input.next, 0);
    assert!(target.seconds.is_empty());
    assert!(target.names.is_none());
    assert_frame_retry_before(&decoder, &expected[0]);
    drop(batch);
    assert_eq!(budget.used(), retained + pressure.bytes());
    let denied = frame_retry_work(&trace, &expected[1]);
    eprintln!("denied publication 5 Frame attempts/captures/derivations={denied:?}");
    assert_eq!(denied, [0, 0, 0]);
    drop(pressure);
    let (current, batch) = frame_retry_batch(&fixture, &found[2], &budget, &operation);
    assert_eq!(current, witness);
    decoder.replay(&batch, &mut input, &mut target).unwrap();
    assert_eq!(*input.next, 2);
    assert_frame_retry_output(&target, &expected);
    assert_frame_retry_before(&decoder, &expected[2]);
    assert_eq!(frame_retry_work(&trace, &expected[1]), [1, 1, 1]);
    assert_eq!(frame_retry_work(&trace, &expected[2]), [1, 1, 1]);
    let reader = target.seconds.remove(0);
    drop((batch, decoder, target, found, fixture, scope, trace));

    assert_frame_retry_retained(reader, &root, &budget, &expected);
}

fn frame_retry_found(fixture: &Fixture) -> Vec<super::super::Found> {
    let mut found = Vec::new();
    super::super::find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    assert_eq!(found.len(), 3);

    found
}

fn assert_frame_retry_retained(
    reader: AppsSecond,
    root: &std::path::Path,
    budget: &Arc<ByteBudget>,
    expected: &[crate::live_app_response::Observation; 3],
) {
    assert!(!root.exists());
    assert_eq!(
        budget.used(),
        crate::store::startup_tests::retained_app_charge(&reader)
    );
    assert_frame_retry_second(
        &reader,
        &FrameRetryExpected {
            selected: expected[1],
            previous: expected[0],
        },
    );
    drop(reader);
    assert_eq!(budget.used(), 0);
}

struct FrameRetryTarget<'budget> {
    budget: &'budget Arc<ByteBudget>,
    losses: persistence::Losses,
    names: Option<crate::store::payload::ProcessNames>,
    seconds: Vec<AppsSecond>,
}

impl<'budget> FrameRetryTarget<'budget> {
    fn new(budget: &'budget Arc<ByteBudget>, losses: persistence::Losses) -> Self {
        Self {
            budget,
            losses,
            names: None,
            seconds: Vec::new(),
        }
    }
}

impl super::replay::Target for FrameRetryTarget<'_> {
    type Error = crate::recording::Refused;

    fn derives(&self, _endpoint: &crate::live_apps::committed::Endpoint) -> bool {
        true
    }

    fn consume(
        &mut self,
        captured: super::replay::Captured<'_>,
    ) -> Result<Option<crate::recording::Before>, Self::Error> {
        let sample = Ok(captured
            .sample
            .unwrap()
            .map_err(crate::live_apps::AggregateError::legacy)?);
        let mut second = AppsSecond::default();
        super::load_minute_rows(&sample, self.seconds.last(), self.budget, &mut second);
        super::load_minute_payload(
            &sample,
            self.seconds.last(),
            self.budget,
            captured.names_capacity,
            &mut self.names,
            &mut second,
        );
        if second.missing == Some(crate::store::Missing::Budget) {
            return Err(crate::recording::Refused::Input(
                persistence::engine::AdmissionRefusal::Budget,
            ));
        }
        if matches!(second.processes, Err(crate::store::Missing::Budget)) {
            return Err(crate::recording::Refused::Input(
                persistence::engine::AdmissionRefusal::Budget,
            ));
        }

        second.observation = Some(captured.endpoint.observation());
        second.metadata.origin = crate::store::native::Origin::Saved(self.losses);
        self.seconds.push(second);

        Ok(captured.before)
    }
}

fn frame_retry_batch(
    fixture: &Fixture,
    found: &super::super::Found,
    budget: &Arc<ByteBudget>,
    operation: &crate::cancellation::Operation,
) -> (
    persistence::Manifest,
    crate::recording::processes::ProcessBatch,
) {
    let sealed = super::open_minute(
        &fixture.root,
        found,
        budget,
        operation,
        &AdmittedTable::from_file_budgeted,
    )
    .unwrap();
    let endpoints = sealed.endpoints().unwrap();
    let batch =
        crate::recording::processes::read_processes_batch_with_endpoints(&sealed, endpoints)
            .unwrap();
    sealed.revalidate_full().unwrap();

    (sealed.into_manifest(), batch)
}

fn frame_retry_seed(
    fixture: &Fixture,
    found: &super::super::Found,
    budget: &Arc<ByteBudget>,
    operation: &crate::cancellation::Operation,
) -> Decoder {
    let (witness, batch) = frame_retry_batch(fixture, found, budget, operation);
    let mut decoder = Decoder::default();
    let mut target = FrameRetryTarget::new(budget, witness.losses);
    let mut next = 0;
    decoder
        .replay(
            &batch,
            &mut super::replay::Input {
                next: &mut next,
                operation,
                budget: Some(budget),
            },
            &mut target,
        )
        .unwrap();
    assert_eq!(next, 2);
    assert_eq!(target.seconds.len(), 2);
    drop((batch, target));
    assert_eq!(budget.used(), decoder.predecessor.as_ref().unwrap().bytes());

    decoder
}

fn frame_retry_observations(
    identity: &collector::ring::RunIdentity,
) -> [crate::live_app_response::Observation; 3] {
    [(4, 119, 1119), (5, 120, 1120), (6, 121, 1121)].map(|(publication, run_tick, wall_second)| {
        crate::live_app_response::Observation {
            recording: identity.recording.0,
            stamp: crate::apps::Stamp {
                boot: identity.boot.0,
                run: identity.run.0,
                publication,
                continuous_ns: Some(run_tick * 1_000_000_000),
                awake_ns: Some(run_tick * 1_000_000_000),
            },
            run_tick,
            wall_ns: Some(wall_second * 1_000_000_000),
        }
    })
}

fn assert_frame_retry_before(
    decoder: &Decoder,
    observation: &crate::live_app_response::Observation,
) {
    let before = decoder.predecessor.as_ref().unwrap();
    assert!(before.is_admitted());
    assert_eq!(before.previous().0.observation(), *observation);
    assert_eq!(before.previous().1.observation(), *observation);
}

fn frame_retry_work(
    trace: &persistence::work::ingestion::Trace,
    observation: &crate::live_app_response::Observation,
) -> [usize; 3] {
    use persistence::work::ingestion::{Key, Kind};
    let key = Key::Publication {
        run: collector::ring::RunIdentity {
            recording: collector::ring::Identity(observation.recording),
            boot: collector::ring::Identity(observation.stamp.boot),
            run: collector::ring::Identity(observation.stamp.run),
        },
        publication: observation.stamp.publication,
    };
    let mut events = Vec::new();
    trace.snapshot(&mut events).unwrap();

    [
        Kind::CommittedFrameCaptureAttempt,
        Kind::CommittedFrameCapture,
        Kind::AppDerivation,
    ]
    .map(|kind| {
        events
            .iter()
            .filter(|event| event.key == key)
            .filter(|event| event.kind == kind)
            .count()
    })
}

struct FrameRetryExpected {
    selected: crate::live_app_response::Observation,
    previous: crate::live_app_response::Observation,
}

fn assert_frame_retry_output(
    target: &FrameRetryTarget<'_>,
    observations: &[crate::live_app_response::Observation; 3],
) {
    let selected: Vec<_> = target
        .seconds
        .iter()
        .map(|second| second.observation.unwrap())
        .collect();
    assert_eq!(selected, [observations[1], observations[2]]);
    assert_frame_retry_second(
        &target.seconds[0],
        &FrameRetryExpected {
            selected: observations[1],
            previous: observations[0],
        },
    );
    assert_frame_retry_second(
        &target.seconds[1],
        &FrameRetryExpected {
            selected: observations[2],
            previous: observations[1],
        },
    );
}

fn assert_frame_retry_second(apps: &AppsSecond, expected: &FrameRetryExpected) {
    use crate::apps::Amount;
    assert_eq!(apps.observation, Some(expected.selected));
    assert_eq!(apps.missing, None);
    assert_eq!(apps.elapsed_ns, Some(1_000_000_000));
    let payload = apps.processes.as_ref().unwrap();
    assert_eq!(payload.selected, expected.selected);
    assert_eq!(payload.previous, Some(expected.previous.stamp));
    assert_eq!(
        payload.iter().map(|row| row.pid).collect::<Vec<_>>(),
        [1, 7]
    );
    let process = payload.iter().find(|row| row.pid == 7).unwrap();
    assert_eq!(
        process.creation,
        Some(collector::ring::ProcessCreation {
            unique_id: 7,
            pid_version: -7
        })
    );
    assert_eq!(process.executable_name().unwrap().bytes, b"current");
    assert_eq!(process.cpu_ns(), Amount::Known(100_000_000));
    assert_eq!(process.disk_read_bytes(), Amount::Known(17));
    assert_eq!(process.disk_written_bytes(), Amount::Known(43));
    assert_eq!(process.disk_io_bytes(), Amount::Known(60));
    assert_eq!(process.resident_bytes(), Amount::Known(11));
    assert_eq!(process.footprint_bytes(), Amount::Known(12));
    let ranks = apps.ranks().unwrap();
    assert_eq!(ranks.selected, expected.selected);
    let disk = ranks
        .metrics
        .iter()
        .find(|ranking| ranking.metric == crate::live_app_response::Metric::Disk)
        .unwrap();
    assert_eq!(disk.entries.len(), 1);
    assert_eq!(disk.entries[0].app.bytes, b"/Apps/Current.app");
    assert_eq!(disk.entries[0].amount, 60);
    assert!((disk.entries[0].rate.unwrap() - 60.0).abs() <= f64::EPSILON * 60.0);
}

#[test]
fn a_continued_load_replaces_the_stores_seconds_where_retention_let_go_of_its_predecessor() {
    // Goal: a return whose walk back by publication reaches the minute it continues from hands
    // over what the listing of the loaded hour finds, which leaves out a minute retention no
    // longer holds and so replaces the store's seconds rather than continuing them.
    // Method: seal three minutes, place the retention cutoff after the middle one, load after
    // publication 1 and list each hand-over's continuity and publication.
    use super::super::Continuity::Replace;
    let fixture = retention_cut_fixture();

    let handed = publications_loaded_after(&fixture, 1, None);

    assert_eq!(handed, [(Replace, 2), (Replace, 3)]);
}

#[test]
fn a_continued_load_counts_a_publication_once_where_the_listing_refuses_its_walk() {
    // Goal: the work a load did on the minutes of a walk the listing refused counts as
    // discarded, so a publication the load hands over counts one ordinary App aggregation.
    // Method: seal three minutes, place the retention cutoff after the middle one, load after
    // publication 1 under a trace, and count publication 3's ordinary App aggregations.
    let fixture = retention_cut_fixture();
    let trace = persistence::work::ingestion::Trace::new(
        collector::recording::read_identity(&fixture.root).unwrap(),
    );

    publications_loaded_after(&fixture, 1, Some(&trace));

    let ordinary = persistence::work::ingestion::Purpose::Ordinary;
    assert_eq!(publication_work(&fixture, &trace, 3, ordinary), [1, 1]);
}

/// Three sealed minutes, a publication each, whose retention cutoff lies after the middle one.
fn retention_cut_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    for minute in 0..3 {
        fixture.publish_with_system_rows(20_000 + minute * 60);
        fixture.seal_minute(minute);
        fixture.skip_run_ticks(59);
    }
    crate::session::retention_tests::expire_before(&fixture.root, 100 * 1_000_000_000);

    fixture
}

/// The continuity and publication of each second a load continuing from `publication` hands
/// over, in order, under `trace` where there is one.
fn publications_loaded_after(
    fixture: &Fixture,
    publication: u64,
    trace: Option<&persistence::work::ingestion::Trace>,
) -> Vec<(super::super::Continuity, u64)> {
    let newest = crate::store::Newest {
        run: fixture.writer.identity().unwrap(),
        publication,
        segment: 0,
    };
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut handed = Vec::new();
    let scope = trace.map(persistence::work::ingestion::Trace::enter);

    super::super::load_payload_since(
        &fixture.root,
        &budget,
        &operation,
        Some(&newest),
        |continuity, _, second, _| handed.push((continuity, second.publication)),
    )
    .unwrap();
    drop(scope);

    handed
}

#[test]
fn a_return_whose_hour_lets_go_of_the_stores_seconds_reads_its_minutes_beside_its_thread() {
    // Goal: a return whose loaded hour no longer holds the store's newest second, which replaces
    // the store's seconds, reads its neighbouring minutes at once, each on a reader thread of its
    // own, as a load that continues the store's seconds does.
    // Method: seal three minutes, place the retention cutoff after the middle one, load after
    // publication 1 and name the thread that reads each file.
    let fixture = retention_cut_fixture();
    let newest = crate::store::Newest {
        run: fixture.writer.identity().unwrap(),
        publication: 1,
        segment: 0,
    };

    let threads = threads_reading(&fixture, &super::super::LoadWindow::all(Some(&newest)));

    assert!(!threads.is_empty());
    assert!(threads.iter().all(|thread| thread == "flightdeck-reader"));
}

#[test]
fn a_load_after_a_launch_that_fell_back_reads_its_minutes_beside_its_thread() {
    // Goal: a load from no second the store holds, which a launch that fell back leaves to the
    // store's next catch-up, reads its neighbouring minutes at once, each on a reader thread of
    // its own.
    // Method: seal three minutes, load them from no second and name the thread that reads each
    // file.
    let fixture = catch_up_fixture();

    let threads = threads_reading(&fixture, &super::super::LoadWindow::all(None));

    assert!(!threads.is_empty());
    assert!(threads.iter().all(|thread| thread == "flightdeck-reader"));
}

#[test]
fn a_load_of_the_whole_hour_again_reads_one_minute_at_a_time_on_its_thread() {
    // Goal: the load that reads the whole hour again, the retry after a minute was left out or
    // the ring overran, reads every minute on the thread that loads, so it needs the memory of
    // one minute.
    // Method: seal three minutes, load the hour again and name the thread that reads each file.
    let fixture = catch_up_fixture();
    let loading = std::thread::current().name().unwrap().to_owned();

    let threads = threads_reading(&fixture, &super::super::LoadWindow::hour(None));

    assert!(!threads.is_empty());
    assert!(threads.iter().all(|thread| *thread == loading));
}

#[test]
fn a_load_from_no_second_hands_over_what_a_load_of_the_whole_hour_again_does() {
    // Goal: a load from no second the store holds hands over the seconds a load of the whole hour
    // again hands over, in the same order and with the same readings and Apps, checks the same
    // catalog and counts the same minutes decoded, so reading its minutes at once changes nothing
    // the store holds.
    // Method: seal one minute more than a group holds, so the load in groups carries its decoder
    // from one group into the next. Load the minutes from no second and again as the whole hour,
    // and compare what each load handed over and the catalog it checked.
    let mut fixture = Fixture::new();
    for minute in 0..=super::GROUP_MINUTES_MAX {
        let minute = u64::try_from(minute).unwrap();
        fixture.publish_with_system_rows(100 + minute * 60);
        fixture.seal_minute(minute);
        fixture.skip_run_ticks(59);
    }

    let from_none = seconds_loaded(&fixture, &super::super::LoadWindow::all(None));
    let hour = seconds_loaded(&fixture, &super::super::LoadWindow::hour(None));

    assert_eq!(from_none.seconds.len(), super::GROUP_MINUTES_MAX + 1);
    assert!(from_none.checked_catalog.is_some());
    assert_eq!(from_none, hour);
}

#[test]
fn the_first_second_of_a_load_from_no_second_has_no_rates() {
    // Goal: a load from no second the store holds, which reads its minutes at once, rates its
    // first second from nothing, since no minute comes before it.
    // Method: seal three minutes, load them from no second and look at the first second.
    let fixture = catch_up_fixture();

    let seconds = seconds_loaded(&fixture, &super::super::LoadWindow::all(None)).seconds;

    assert!(!seconds[0].0.follows());
    assert_eq!(seconds[0].1.elapsed_ns, None);
}

/// The names of the threads that read each file of `fixture` in a load of `window`, in the
/// order the reads began. The load must replace the store's seconds.
fn threads_reading(fixture: &Fixture, window: &super::super::LoadWindow<'_>) -> Vec<String> {
    let threads = Mutex::new(Vec::new());
    let capture = |file, crc, budget: &Arc<ByteBudget>| {
        let thread = std::thread::current().name().unwrap_or_default().to_owned();
        threads.lock().unwrap().push(thread);
        AdmittedTable::from_file_budgeted(file, crc, budget)
    };
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();

    let outcome = super::super::load_payload_window_using(
        &fixture.root,
        &budget,
        &operation,
        &capture,
        window,
        |continuity, _, _, _| assert_eq!(continuity, super::super::Continuity::Replace),
    )
    .unwrap();

    assert_eq!(outcome.left_out, None);
    threads.into_inner().unwrap()
}

/// What a load handed over and counted.
#[derive(Debug, PartialEq)]
struct SecondsLoaded {
    /// The seconds in the order the load handed them over, each with its Apps.
    seconds: Vec<(crate::store::MachineSecond, AppsSecond)>,
    checked_catalog: Option<super::super::CheckedCatalog>,
    /// How many minutes the load counted as decoded.
    decoded_window_count: u32,
}

/// What a load of `window` hands over from `fixture` and counts.
fn seconds_loaded(fixture: &Fixture, window: &super::super::LoadWindow<'_>) -> SecondsLoaded {
    // Readers at once reserve their scratch memory together, so a full group needs the store's
    // own budget.
    let budget = Arc::new(ByteBudget::new(crate::store::BYTES_MAX));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut seconds = Vec::new();

    let outcome = super::super::load_payload_window_using(
        &fixture.root,
        &budget,
        &operation,
        &AdmittedTable::from_file_budgeted,
        window,
        |_, _, second, apps| {
            let crate::store::apps::TickApps::Loaded(apps) = apps else {
                panic!("the fixture supplies complete process payloads");
            };
            seconds.push((
                second.clone(),
                std::mem::replace(apps, AppsSecond::with_room()),
            ));
        },
    )
    .unwrap();

    assert_eq!(outcome.left_out, None);
    SecondsLoaded {
        seconds,
        checked_catalog: outcome.checked_catalog,
        decoded_window_count: outcome.decoded_catalog.windows,
    }
}

impl Decoder {
    /// Reads `found` and decodes it, as a load of one minute at a time does.
    fn decode(
        &mut self,
        root: &std::path::Path,
        found: &super::Found,
        budget: &Arc<ByteBudget>,
        operation: &crate::cancellation::Operation,
        capture: &crate::recording::InputCapture<'_>,
    ) -> super::Batch {
        let read = super::read_minute(root, found, budget, operation, capture)
            .map_err(|refused| super::load_refusal(&refused));
        self.decode_read(found, &read, budget, operation)
    }
}

/// Reads `found` and gives its machine readings and the Apps of each of its seconds, which
/// `decoder` replays.
fn load_minute(
    root: &std::path::Path,
    found: &super::Found,
    decoder: &mut Decoder,
    budget: &Arc<ByteBudget>,
    operation: &crate::cancellation::Operation,
    capture: &crate::recording::InputCapture<'_>,
) -> Result<(super::MachineMinute, Vec<AppsSecond>), super::Refused> {
    let read = super::read_minute(root, found, budget, operation, capture)?;
    let apps = super::load_minute_apps(&read, decoder, budget, operation)?;

    Ok((read.machine, apps))
}

/// Reads `found` and replays its process frames into `decoder`, handing `consume` each second's
/// sample, and gives its machine readings.
fn load_minute_visit(
    root: &std::path::Path,
    found: &super::Found,
    decoder: &mut Decoder,
    budget: &Arc<ByteBudget>,
    operation: &crate::cancellation::Operation,
    capture: &crate::recording::InputCapture<'_>,
    consume: impl FnMut(
        &crate::live_apps::committed::Endpoint,
        persistence::Result<&crate::live_app_response::Sample>,
        &persistence::Losses,
        usize,
    ) -> persistence::Result<()>,
) -> Result<super::MachineMinute, super::Refused> {
    let read = super::read_minute(root, found, budget, operation, capture)?;
    super::load_minute_visit_read(&read, decoder, operation, consume)?;

    Ok(read.machine)
}
