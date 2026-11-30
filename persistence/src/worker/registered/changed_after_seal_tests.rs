//! What every read of a sealed minute's files returns once their bytes change after the seal.
use std::fs::File;
use std::sync::Arc;

use super::{Recording, recording_with_withheld_events};
use crate::canonical::ReadWork;
use crate::canonical::catalog::Catalog;
use crate::changed_after_seal_fixture::{
    changed_after_seal_batch_reads, changed_after_seal_reads, io_error, sealed_event_objects,
};
use crate::engine::AdmittedTable;
use crate::event_table::EventTable;
use crate::resources::ByteBudget;
use crate::worker::RunState;
use crate::{Error, Manifest, Store};

/// The sealed windows of `recording`'s run that hold event batches.
fn sealed_windows(recording: &Recording) -> Vec<Manifest> {
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let windows = Catalog::open(&recording.root, &budget)
        .unwrap()
        .windows_of(&recording.run, &mut ReadWork::default())
        .unwrap();
    windows
        .into_iter()
        .filter(|window| window.event_batches > 0)
        .collect()
}

#[test]
fn every_file_of_an_ordinary_minute_changed_after_its_seal_is_refused() {
    // Goal: a byte changed after the seal, in any table, derived table, the event index or an
    // event batch of a sealed minute, refuses the read with no panic and no other reading.
    // Method: seal minutes with events and every derived table, then write mutants of each file
    // of one, each in its place, and read each through every read its routes take: a table
    // through admission's capture, a derived table, the processes and the ticks also through the
    // mapped scan the app and its App history take, the processes also through the stream the
    // next seal's predecessor takes, the index through the minute's commitment, a batch through
    // the event table.
    let mut recording = Recording::new();
    for minute in 0..3 {
        recording.publish_events_in_minute(minute, 2);
    }
    let store = Store::open(&recording.root).unwrap();
    recording.persist(&store, &mut RunState::default());
    drop(store);
    let manifest = sealed_windows(&recording).remove(0);
    let root = recording.root.clone();
    let directory = root.join(&manifest.data_directory);
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let derived = manifest
        .tables
        .iter()
        .filter(|table| crate::schema::DERIVED_TABLES.contains(&table.name));
    assert_eq!(derived.count(), crate::schema::DERIVED_TABLES.len());
    assert!(manifest.event_batches > 0);
    let marker = crate::commitment_path(&root, &manifest);

    let mut misread = changed_after_seal_table_reads(&directory, &manifest, &budget);
    misread.extend(changed_after_seal_reads(
        &directory.join("events/index"),
        || crate::read_committed(&root, &marker).map(drop),
    ));
    for part in 0..collector::usize_from_u32(manifest.event_batches) {
        let path = directory
            .join("events")
            .join(crate::event_recovery::batch_name(part));
        misread.extend(changed_after_seal_reads(&path, || {
            let table = EventTable::open(&root, &manifest).map_err(io_error)?;
            let batch = table
                .part(part)
                .map_err(|error| io_error(read_error(error)))?;
            batch
                .read_slice(0, u32::try_from(batch.rows()).unwrap(), &budget)
                .map(drop)
                .map_err(|error| io_error(read_error(error)))
        }));
    }

    assert!(
        misread.is_empty(),
        "{} misread:\n{}",
        misread.len(),
        misread.join("\n")
    );
}

/// What reading mutants of each table of the sealed minute `manifest` names misread, each read
/// through every read its routes take: admission's capture, the mapped scan the app takes of a
/// derived table and its App history of the processes and the ticks, and the stream the next
/// seal's predecessor takes of the processes.
fn changed_after_seal_table_reads(
    directory: &std::path::Path,
    manifest: &Manifest,
    budget: &Arc<ByteBudget>,
) -> Vec<String> {
    let mut misread = Vec::new();
    for table in manifest
        .tables
        .iter()
        .filter(|table| table.name != "events")
    {
        let path = directory.join(format!("{}.parquet", table.name));
        let (_, crc) = manifest.listed_table(table.name).unwrap();
        misread.extend(changed_after_seal_reads(&path, || {
            AdmittedTable::from_file_budgeted(File::open(&path)?, crc, budget)
                .map(drop)
                .map_err(crate::canonical::rows::admission_error)
        }));
        let scanned = crate::schema::DERIVED_TABLES.contains(&table.name)
            || ["processes", "ticks"].contains(&table.name);
        if scanned {
            misread.extend(changed_after_seal_reads(&path, || {
                crate::engine::scan(&path, crc)
                    .and_then(|frame| Ok(frame.collect()?))
                    .map(drop)
                    .map_err(io_error)
            }));
        }
        if table.name == "processes" {
            misread.extend(changed_after_seal_reads(&path, || {
                AdmittedTable::from_file_streaming(File::open(&path)?, crc, budget)
                    .map(drop)
                    .map_err(crate::canonical::rows::admission_error)
            }));
        }
    }
    misread
}

#[test]
fn every_batch_of_a_terminal_changed_after_its_seal_is_refused() {
    // Goal: a byte changed after the seal in a terminal's event batch refuses the terminal's
    // paging read with no panic.
    // Method: save a terminal, then write mutants of each of its batches in place and page
    // through the terminal from that batch's first event, so each read reaches the batch.
    let recording = recording_with_withheld_events();
    let store = Store::open(&recording.root).unwrap();
    recording.persist(&store, &mut RunState::default());
    drop(store);
    let terminal = recording.saved_terminal();
    let ready = recording
        .root
        .join("recovery-data")
        .join(collector::recording::identity_text(terminal.transaction).to_string())
        .join("ready");
    let crate::canonical::metadata::Body::Events(events) = terminal.body else {
        panic!("a terminal holds events");
    };
    assert!(!events.batches.is_empty());
    let mut misread = Vec::new();

    for (part, batch) in events.batches.iter().enumerate() {
        let path = ready.join(crate::event_recovery::batch_name(part));
        misread.extend(changed_after_seal_reads(&path, || {
            let pages = crate::event_recovery::read::Pages::open(&recording.root, &recording.run)
                .map_err(io_error)?;
            pages.read(batch.first, 1).map(drop).map_err(io_error)
        }));
    }

    assert!(
        misread.is_empty(),
        "{} misread:\n{}",
        misread.len(),
        misread.join("\n")
    );
}

/// The error a read of an event part returned, as persistence reports it.
fn read_error(error: crate::engine::AdmittedReadRefusal) -> Error {
    crate::event_table::query::ordinary_error(error)
}

#[test]
fn every_batch_of_a_fragment_changed_after_its_seal_is_refused() {
    // Goal: a byte changed after the seal in a fragment's event batch refuses the read of that
    // batch with no panic. No route pages a fragment, so the read is the one that reads every
    // sealed batch of an object of events, checked against the CRC the fragment recorded.
    // Method: keep a minute's rows as a fragment by interrupting its seal before its index, save
    // on, then write mutants of each of the fragment's batches in place and read each.
    let mut recording = Recording::new();
    super::publish_three_minutes(&mut recording);
    let first = Store::open(&recording.root).unwrap();
    recording.interrupted_seal(&first, super::Interruption::EventIndexAbsent);
    drop(first);
    recording.publish_minutes(3..13);
    let restarted = Store::open(&recording.root).unwrap();
    recording.persist(&restarted, &mut RunState::default());
    drop(restarted);
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let objects = sealed_event_objects(&recording.saved_windows(), "fragment");
    assert!(!objects.is_empty());
    let mut misread = Vec::new();

    for (directory, metadata) in &objects {
        misread.extend(changed_after_seal_batch_reads(directory, metadata, &budget));
    }

    assert!(
        misread.is_empty(),
        "{} misread:\n{}",
        misread.len(),
        misread.join("\n")
    );
}

#[test]
fn a_batch_that_decodes_and_fails_validation_counts_its_decoded_bytes() {
    // Goal: a batch read counts the bytes it decoded even where its rows then fail validation,
    // so a caller's ledger, which it updates before it looks at the result, holds them.
    // Method: read a terminal's sealed batch against a description whose rows it does not hold.
    let recording = recording_with_withheld_events();
    let store = Store::open(&recording.root).unwrap();
    recording.persist(&store, &mut RunState::default());
    drop(store);
    let crate::canonical::metadata::Body::Events(events) = recording.saved_terminal().body else {
        panic!("a terminal holds events");
    };
    let mut objects = std::fs::read_dir(recording.root.join("recovery-data")).unwrap();
    let ready = objects.next().unwrap().unwrap().path().join("ready");
    let mut described = events.batches[0];
    described.rows += 1;
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let mut decoded_bytes = 0;

    let read = crate::event_recovery::read::read_batch_file_counted(
        File::open(ready.join(crate::event_recovery::batch_name(0))).unwrap(),
        events.batch_crc(0),
        &described,
        events.identities,
        false,
        &budget,
        &mut decoded_bytes,
    );

    assert!(read.is_err());
    assert!(decoded_bytes > 0);
}

/// A recording whose terminal's proof names another recording under the same run and boot, as a
/// proof copied from that recording would.
fn recording_with_terminal_of_another_recording() -> Recording {
    let recording = recording_with_withheld_events();
    let store = Store::open(&recording.root).unwrap();
    recording.persist(&store, &mut RunState::default());
    drop(store);
    let mut forged = recording.saved_terminal();
    let proof = recording
        .root
        .join("recovery-data")
        .join(collector::recording::identity_text(forged.transaction).to_string())
        .join("ready/metadata");
    forged.run.recording.0[0] ^= 1;
    let crate::canonical::metadata::Body::Events(events) = &mut forged.body else {
        panic!("a terminal holds events");
    };
    events.recovery.run = forged.run;
    let mut bytes = Vec::new();
    forged.write(&mut bytes).unwrap();
    std::fs::write(proof, bytes).unwrap();
    recording
}

#[test]
fn a_terminal_whose_proof_names_another_recording_is_refused() {
    // Goal: a terminal's proof binds it to the recording it lies in, as a window's proof does, so
    // a proof that names another recording is refused rather than read.
    // Method: save a terminal, rewrite its proof to name another recording, and look the terminal
    // up through the catalog.
    let recording = recording_with_terminal_of_another_recording();
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let catalog = Catalog::open(&recording.root, &budget).unwrap();

    let found = catalog.terminal_of(&recording.run, &mut ReadWork::default());

    let refused = found.map(|found| found.map(|(manifest, _)| manifest.recovery.run.recording));
    assert!(
        matches!(&refused, Err(error) if error.kind() == std::io::ErrorKind::InvalidData),
        "{refused:?}"
    );
}

#[test]
fn a_terminal_of_a_run_of_another_recording_is_refused() {
    // Goal: a lookup by a run of another recording is refused before any proof is read, so a proof
    // copied in from that recording, which names that run, is never read as this one's.
    // Method: save a terminal, rewrite its proof to name another recording, and look the terminal
    // up by that recording's run.
    let recording = recording_with_terminal_of_another_recording();
    let mut foreign = recording.run;
    foreign.recording.0[0] ^= 1;
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let catalog = Catalog::open(&recording.root, &budget).unwrap();

    let found = catalog.terminal_of(&foreign, &mut ReadWork::default());

    let refused = found.map(|found| found.map(|(manifest, _)| manifest.recovery.run.recording));
    assert!(
        matches!(&refused, Err(error) if error.kind() == std::io::ErrorKind::InvalidData),
        "{refused:?}"
    );
}

#[test]
fn an_event_object_whose_proof_names_another_recording_is_refused() {
    // Goal: a page of event objects binds each to the recording it lies in, so a proof that names
    // another recording is refused rather than listed.
    // Method: save a terminal, rewrite its proof to name another recording, and list the first
    // page of event objects.
    let recording = recording_with_terminal_of_another_recording();
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let catalog = Catalog::open(&recording.root, &budget).unwrap();

    let page = catalog.event_objects_page(None, 1, &mut ReadWork::default());

    let refused = page.map(|page| page.objects.len());
    assert!(
        matches!(&refused, Err(error) if error.kind() == std::io::ErrorKind::InvalidData),
        "{refused:?}"
    );
}
