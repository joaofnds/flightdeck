//! What every read of a sealed minute's files returns once their bytes change after the seal.
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::{Recording, recording_with_withheld_events};
use crate::canonical::ReadWork;
use crate::canonical::catalog::Catalog;
use crate::engine::{AdmittedTable, changed_after_seal};
use crate::event_table::EventTable;
use crate::resources::ByteBudget;
use crate::worker::RunState;
use crate::{Error, Manifest, Store};

/// The mutants of each file, each of one to four changed bytes.
const MUTANTS: usize = 1500;

/// A fixed sequence of numbers for the mutants, so every run changes the same bytes.
struct Mutants(u64);

impl Mutants {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn below(&mut self, count: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(count).unwrap()).unwrap()
    }

    /// `original` with one to four of its bytes changed, each to a byte other than its own.
    fn mutant(&mut self, original: &[u8]) -> Vec<u8> {
        let mut bytes = original.to_vec();
        for _change in 0..=self.below(4) {
            let at = self.below(bytes.len());
            let old = bytes[at];
            bytes[at] = loop {
                let new = u8::try_from(self.next() & 0xFF).unwrap();
                if new != old {
                    break new;
                }
            };
        }
        assert_ne!(bytes, original);
        bytes
    }
}

/// Writes each mutant of the file at `path` in its place, reads it through `read`, and returns
/// a description of each read that did not refuse it as changed after its seal.
fn changed_after_seal_reads(path: &Path, read: impl Fn() -> io::Result<()>) -> Vec<String> {
    let original = std::fs::read(path).unwrap();
    let seed = path
        .to_string_lossy()
        .bytes()
        .fold(0xA5A5_5A5A_u64, |seed, byte| {
            seed.rotate_left(7) ^ u64::from(byte)
        });
    let mut mutants = Mutants(seed);
    let mut misread = Vec::new();
    for mutant in 0..MUTANTS {
        std::fs::write(path, mutants.mutant(&original)).unwrap();
        match read() {
            Err(error) if changed_after_seal(&error) => {}
            outcome => misread.push(format!("{} mutant {mutant}: {outcome:?}", path.display())),
        }
    }
    std::fs::write(path, &original).unwrap();
    read().unwrap();
    misread
}

/// The error a persistence read returned, as the `io::Error` a refusal of changed bytes is.
fn io_error(error: Error) -> io::Error {
    match error {
        Error::Io(error) => error,
        error => io::Error::other(error.to_string()),
    }
}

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
    // Method: seal minutes with events and derived tables, then write mutants of each file of
    // one, each in its place, and read each through the read its route takes: a table through
    // admission, the index through the minute's commitment, a batch through the event table.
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
    assert!(
        manifest
            .tables
            .iter()
            .any(|table| crate::schema::DERIVED_TABLES.contains(&table.name))
    );
    let mut misread = Vec::new();

    for table in manifest
        .tables
        .iter()
        .filter(|table| table.name != "events")
    {
        let path = directory.join(format!("{}.parquet", table.name));
        let crc = manifest.table_crc(table.name).unwrap();
        misread.extend(changed_after_seal_reads(&path, || {
            AdmittedTable::from_file_budgeted(File::open(&path)?, crc, &budget)
                .map(drop)
                .map_err(crate::canonical::rows::admission_error)
        }));
    }
    let marker = crate::commitment_path(&root, &manifest);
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

#[test]
fn every_batch_of_a_terminal_changed_after_its_seal_is_refused() {
    // Goal: a byte changed after the seal in a terminal's event batch refuses the terminal's
    // paging read with no panic.
    // Method: save a terminal, then write mutants of each of its batches in place and page
    // through the terminal for each.
    let recording = recording_with_withheld_events();
    let store = Store::open(&recording.root).unwrap();
    recording.persist(&store, &mut RunState::default());
    drop(store);
    let mut objects = std::fs::read_dir(recording.root.join("recovery-data")).unwrap();
    let ready = objects.next().unwrap().unwrap().path().join("ready");
    let crate::canonical::metadata::Body::Events(events) = recording.saved_terminal().body else {
        panic!("a terminal holds events");
    };
    assert!(!events.batches.is_empty());
    let mut misread = Vec::new();

    for part in 0..events.batches.len() {
        let path = ready.join(crate::event_recovery::batch_name(part));
        misread.extend(changed_after_seal_reads(&path, || {
            let pages = crate::event_recovery::read::Pages::open(&recording.root, &recording.run)
                .map_err(io_error)?;
            pages
                .read(events.recovery.events_first, 1)
                .map(drop)
                .map_err(io_error)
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
