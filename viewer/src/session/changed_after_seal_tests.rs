//! What a session reads from a sealed minute whose bytes changed after it was sealed.
use std::io::Write;
use std::path::Path;

use super::Session;
use super::retention_tests::saved_seconds;

/// A mutant of the Fixture's cpus.parquet, as (offset, old byte, new byte), that panicked inside
/// Polars when read through the machine minute in the probe recorded on TASK-178.
const CPUS_PANICKING: [(usize, u8, u8); 3] = [(122, 1, 144), (292, 16, 199), (718, 1, 158)];

/// Replaces `path` with its bytes changed as `mutant` says, after checking each old byte, so a
/// change to what the encoder writes fails here instead of testing other bytes.
fn changed_after_seal_write(path: &Path, mutant: &[(usize, u8, u8)]) {
    let mut bytes = std::fs::read(path).unwrap();
    for &(offset, old, new) in mutant {
        assert_eq!(bytes[offset], old, "{} drifted at {offset}", path.display());
        bytes[offset] = new;
    }
    std::fs::remove_file(path).unwrap();
    let mut file = collector::recording::private::open_private_file(path, true).unwrap();
    file.write_all(&bytes).unwrap();
}

#[test]
fn a_sealed_table_changed_after_its_seal_refuses_its_minute() {
    // Goal: a byte changed after a minute was sealed refuses that minute instead of aborting the
    // read inside Polars or reading other readings.
    // Method: write a mutant of the sealed cpus table that panicked in the probe, then read the
    // machine minute through a fresh session.
    let fixture = saved_seconds();
    let directory = {
        let session = Session::open(&fixture.root).unwrap();
        fixture.root.join(&session.windows[0].data_directory)
    };
    changed_after_seal_write(&directory.join("cpus.parquet"), &CPUS_PANICKING);

    let session = Session::open(&fixture.root).unwrap();
    let read = session.reader().machine_minute(0);

    let error = read.unwrap_err();
    assert!(
        matches!(&error, persistence::Error::Io(error) if persistence::changed_after_seal(error)),
        "{error:?}"
    );
}

/// Changes one byte in the middle of the sealed file at `path`, in its place.
pub(crate) fn sealed_byte_flip(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x40;
    std::fs::write(path, bytes).unwrap();
}

/// The directory of the sealed window at `index` of the recording at `root`.
fn sealed_directory(root: &Path, index: usize) -> std::path::PathBuf {
    let session = Session::open(root).unwrap();
    root.join(&session.windows[index].data_directory)
}

/// Whether `error` is the refusal of a saved minute's file changed after it was sealed.
fn refuses_as_changed(error: &persistence::Error) -> bool {
    matches!(error, persistence::Error::Io(error) if persistence::changed_after_seal(error))
}

#[test]
fn selecting_a_second_beside_a_changed_minute_answers_from_the_ring_and_says_why() {
    // Goal: a second whose context holds a minute changed after its seal is selected as one
    // beside a minute that fails verification is: no saved context, and the reason beside it.
    // Method: write the panicking cpus mutant into the Fixture's sealed minute, open a live
    // session and select a second the ring holds.
    let fixture = saved_seconds();
    let directory = sealed_directory(&fixture.root, 0);
    changed_after_seal_write(&directory.join("cpus.parquet"), &CPUS_PANICKING);
    let mut live = crate::LiveSession::open(&fixture.root).unwrap();

    let selection = live.select(1005, 0).unwrap();

    assert!(selection["selected"].is_null());
    assert_eq!(selection["trends"], serde_json::json!([]));
    let catalog = live.catalog();
    let error = catalog["history_error"].as_str().unwrap();
    assert!(error.contains("changed after it was sealed"), "{error}");
}

/// The usage of each process of an App history's minutes.
fn app_history_usage() -> collector::processes::Usage {
    collector::processes::Usage {
        awake_ns_at_start: 0,
        user_ns: 100,
        system_ns: 200,
        energy_nj: 300,
        instructions: 0,
        super_instructions: 0,
        cycles: 0,
        idle_wakeups: 0,
        interrupt_wakeups: 0,
        pageins: 0,
        resident_bytes: 1024,
        footprint_bytes: 2048,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
    }
}

/// `frame` with each value of its column `name` ten times what the seal recorded.
fn ten_times(mut frame: polars::prelude::DataFrame, name: &str) -> polars::prelude::DataFrame {
    let values: Vec<Option<u64>> = frame
        .column(name)
        .unwrap()
        .u64()
        .unwrap()
        .iter()
        .map(|value| value.map(|value| value * 10))
        .collect();
    frame
        .replace(name, polars::prelude::Column::new(name.into(), values))
        .unwrap();
    frame
}

/// Rewrites the sealed table `name` of the window in `directory` through `change`, and keeps the
/// CRC its seal recorded, so every read meets readings that decode but that the seal never wrote.
fn changed_after_seal_rewrite(
    directory: &Path,
    name: &str,
    change: fn(polars::prelude::DataFrame) -> polars::prelude::DataFrame,
) {
    let proof = directory.join("metadata");
    let recorded = std::fs::read(&proof).unwrap();
    crate::recording::damage_table_file(&directory.join(name), change);
    std::fs::write(&proof, recorded).unwrap();
}

/// One test for each change of a table that a held second's App history meets.
macro_rules! an_app_history_beside_a_changed_table {
    ($($name:ident: $table:literal, $derive:expr, $change:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: an App history of a held second over a minute changed after its seal answers
            // from the live context, taking no reading from the changed table, with the reason
            // beside it, as for a saved minute that cannot be read, and never panics.
            // Method: seal two minutes of usage, change the first minute's table the case names
            // as the case says, hold a second of the second minute, whose context holds the
            // first, and ask for an App's history.
            let mut fixture = crate::live::identity_fixture::Fixture::new();
            let usage = app_history_usage();
            fixture.publish_with_usage(1001, &usage);
            fixture.publish_with_usage(1002, &usage);
            fixture.seal_minute_derived(0, $derive);
            fixture.skip_run_ticks(58);
            fixture.publish_with_usage(1061, &usage);
            fixture.publish_with_usage(1062, &usage);
            fixture.seal_minute_derived(1, $derive);
            collector::recording::Registry {
                runs: Vec::new(),
                evictions: 0,
            }
            .write(&fixture.root)
            .unwrap();
            let change: fn(&Path, &str) = $change;
            change(&sealed_directory(&fixture.root, 0), $table);
            let mut live = crate::LiveSession::open(&fixture.root).unwrap();
            live.select(1062, 0).unwrap();

            let history = live
                .app_history(crate::live_app_response::KeyKind::Bundle, b"/Apps/Current.app")
                .unwrap();

            assert!(!history["selected"].is_null(), "{history}");
            let points = history["points"].as_array().unwrap();
            let seconds: Vec<_> = points
                .iter()
                .map(|point| point["observation"]["wall_ns"].as_str().unwrap())
                .collect();
            let context = ["1001000000000", "1002000000000", "1061000000000", "1062000000000"];
            assert_eq!(seconds, context);
            // Only a rewritten table holds a footprint ten times the usage's.
            let changed = serde_json::json!(usage.footprint_bytes * 10);
            assert!(
                points
                    .iter()
                    .all(|point| point["footprint_bytes"]["known"] != changed),
                "{history}"
            );
            let error = history["restoration_error"].as_str().unwrap();
            assert!(error.contains("changed after it was sealed"), "{error}");
        }
    )*};
}

an_app_history_beside_a_changed_table! {
    an_app_history_beside_a_changed_processes_table_says_why:
        "processes.parquet",
        &crate::live::identity_fixture::Underived,
        |directory, table| {
            // Readings ten times larger, which decode, under the CRC the seal recorded.
            changed_after_seal_rewrite(directory, table, |frame| {
                ten_times(frame, "footprint_bytes")
            });
        };
    an_app_history_beside_changed_app_parts_says_why:
        "app_parts.parquet",
        &persistence::sealed_apps::SealedApps::default(),
        |directory, table| {
            changed_after_seal_rewrite(directory, table, |frame| {
                ten_times(frame, "app_footprint_bytes_known")
            });
        };
    an_app_history_beside_one_changed_byte_of_processes_says_why:
        "processes.parquet",
        &crate::live::identity_fixture::Underived,
        |directory, table| sealed_byte_flip(&directory.join(table));
    an_app_history_beside_one_changed_byte_of_app_parts_says_why:
        "app_parts.parquet",
        &persistence::sealed_apps::SealedApps::default(),
        |directory, table| sealed_byte_flip(&directory.join(table));
}

/// One test for each file of the newest minute whose change a restarted persister meets.
macro_rules! a_restart_beside_a_changed_newest_minute {
    ($($name:ident: $file:literal;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a persister restarted within one run on a recording whose newest minute
            // changed after its seal keeps running and seals the next minute, which reads back.
            // Method: seal a minute with its derived tables, change one byte of the file the case
            // names, then seal the next minute through a new persister state, which reads the
            // newest minute again as a restarted persister does, and read it.
            let mut fixture = crate::live::identity_fixture::Fixture::new();
            let derive = persistence::sealed_apps::SealedApps::default();
            fixture.publish(1001);
            fixture.seal_minute_derived(0, &derive);
            sealed_byte_flip(&sealed_directory(&fixture.root, 0).join($file));
            fixture.skip_run_ticks(59);
            fixture.publish(1061);
            let store = persistence::Store::open(&fixture.root).unwrap();
            let run = collector::recording::RegisteredRun {
                identity: fixture.writer.identity().unwrap(),
                ring_name: fixture.writer.name().to_owned(),
                collector_pid: 0,
            };

            persistence::worker::seal_held_windows(
                &store,
                &run,
                Some(1),
                &mut persistence::worker::HeldWindows::default(),
                &derive,
            )
            .unwrap();

            let session = Session::open(&fixture.root).unwrap();
            assert_eq!(session.windows.len(), 2);
            let next = session
                .windows
                .iter()
                .position(|window| window.identity.window == 1)
                .unwrap();
            let minute = session.reader().machine_minute(next).unwrap();
            assert_eq!(minute.ticks.len(), 1);
        }
    )*};
}

a_restart_beside_a_changed_newest_minute! {
    a_restart_beside_a_changed_ticks_table_seals_the_next_minute: "ticks.parquet";
    a_restart_beside_a_changed_processes_table_seals_the_next_minute: "processes.parquet";
    a_restart_beside_a_changed_event_batch_seals_the_next_minute: "events/0000.parquet";
}

/// One test for each read of a minute whose event index changed after its seal.
macro_rules! a_changed_index_refuses {
    ($($name:ident: $read:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a byte of a minute's event index changed after its seal refuses every read of
            // that minute's tables, each with the refusal of a changed file.
            // Method: change one byte of the Fixture's sealed minute's index, then read the
            // minute as the case names.
            let fixture = saved_seconds();
            sealed_byte_flip(&sealed_directory(&fixture.root, 0).join("events/index"));
            let read: fn(&Path) -> Result<(), persistence::Error> = $read;

            let error = read(&fixture.root).unwrap_err();

            assert!(refuses_as_changed(&error), "{error:?}");
        }
    )*};
}

a_changed_index_refuses! {
    a_changed_index_refuses_the_machine_tables: |root| {
        Session::open(root)?.reader().machine_minute(0).map(drop)
    };
    a_changed_index_refuses_the_ticks: |root| {
        Session::open(root)?.reader().minute_ticks(0).map(drop)
    };
    a_changed_index_refuses_the_cpus: |root| {
        Session::open(root)?.reader().minute_cpus(0).map(drop)
    };
    a_changed_index_refuses_the_processes: |root| {
        Session::open(root).unwrap().reader().source(0, "processes").map(drop)
    };
    a_changed_index_refuses_the_events: |root| {
        let manifest = Session::open(root)?.windows.remove(0);
        persistence::event_table::EventTable::open(root, &manifest).map(drop)
    };
    a_changed_index_refuses_the_commitment_every_table_read_takes: |root| {
        let manifest = Session::open(root)?.windows.remove(0);
        let marker = persistence::commitment_path(root, &manifest);
        crate::recording::SealedMinute::open(root, &marker)
            .map(drop)
            .map_err(|refused| match refused {
                crate::recording::Refused::Commitment(error) => persistence::Error::Io(error),
                refused => persistence::Error::Io(std::io::Error::other(format!("{refused:?}"))),
            })
    };
}

/// One test for each table the persister derives, read beside a minute whose event index changed.
macro_rules! a_changed_index_refuses_the_derived {
    ($($name:ident: $read:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a byte of a minute's event index changed after its seal refuses the read of
            // each table the persister derived for that minute, with the refusal of a changed
            // file.
            // Method: seal a minute of usage with its derived tables, change one byte of its
            // index, then read the table the case names through a session.
            let mut fixture = crate::live::identity_fixture::Fixture::new();
            fixture.publish_with_usage(1001, &app_history_usage());
            fixture.publish_with_usage(1002, &app_history_usage());
            fixture.seal_minute_derived(0, &persistence::sealed_apps::SealedApps::default());
            sealed_byte_flip(&sealed_directory(&fixture.root, 0).join("events/index"));
            let session = Session::open(&fixture.root).unwrap();
            let range = super::ContextRange {
                first_ns: 1000 * 1_000_000_000,
                end_ns: 1003 * 1_000_000_000,
            };
            let read: fn(&Session, super::ContextRange) -> Result<(), persistence::Error> = $read;

            let error = read(&session, range).unwrap_err();

            assert!(refuses_as_changed(&error), "{error:?}");
        }
    )*};
}

a_changed_index_refuses_the_derived! {
    a_changed_index_refuses_the_app_ranks: |session, range| {
        session.visit_sealed_ranks(range, |_ranks| Ok(()))
    };
    a_changed_index_refuses_the_app_parts: |session, range| {
        let kind = crate::live_app_response::KeyKind::Bundle;
        session.visit_sealed_parts(range, kind, b"/Apps/Current.app", |_part| Ok(()))
    };
}

#[test]
fn a_changed_event_index_refuses_the_events_relation_as_changed() {
    // Goal: an index changed after its seal, read through the events relation the session's
    // queries take, is refused with the one refusal of a changed file, not an engine error.
    // Method: select a second of the Fixture's sealed minute, change one byte of the minute's
    // index, then page the minute's events through that session.
    let fixture = saved_seconds();
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(1005, 0).unwrap();
    sealed_byte_flip(&sealed_directory(&fixture.root, 0).join("events/index"));

    let error = session.page("events", 0).unwrap_err();

    assert!(refuses_as_changed(&error), "{error:?}");
}

#[test]
fn a_changed_event_batch_refuses_the_events_relation_as_changed() {
    // Goal: a batch changed after its seal, read through the events relation the session's
    // queries take, is refused with the one refusal of a changed file, not an engine error.
    // Method: change one byte of the Fixture's sealed minute's first event batch, then page the
    // minute's events through a session that selected a second of it.
    let fixture = saved_seconds();
    sealed_byte_flip(&sealed_directory(&fixture.root, 0).join("events/0000.parquet"));
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(1005, 0).unwrap();

    let error = session.page("events", 0).unwrap_err();

    assert!(refuses_as_changed(&error), "{error:?}");
}
