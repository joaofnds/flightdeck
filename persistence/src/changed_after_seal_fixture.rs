//! Changed copies of a sealed minute's files, for the tests of every read of one.
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::Error;
use crate::engine::changed_after_seal;
use crate::resources::ByteBudget;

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
            // Against the original's byte, so a second change at one offset cannot restore it.
            bytes[at] = loop {
                let new = u8::try_from(self.next() & 0xFF).unwrap();
                if new != original[at] {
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
pub(crate) fn changed_after_seal_reads(
    path: &Path,
    read: impl Fn() -> io::Result<()>,
) -> Vec<String> {
    let original = std::fs::read(path).unwrap();
    let mut mutants = Mutants(mutant_seed(path));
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
pub(crate) fn io_error(error: Error) -> io::Error {
    match error {
        Error::Io(error) => error,
        error => io::Error::other(error.to_string()),
    }
}

/// The sealed objects of events among the `fragment-0` and `fragment-1` children of `objects`,
/// with their metadata, each holding at least one batch.
pub(crate) fn sealed_event_objects(
    objects: &[std::path::PathBuf],
    prefix: &str,
) -> Vec<(std::path::PathBuf, crate::canonical::CanonicalMetadata)> {
    let mut found = Vec::new();
    for object in objects {
        for child in [0, 1].map(|ordinal| object.join(format!("{prefix}-{ordinal}"))) {
            let Ok(mut file) = File::open(child.join("metadata")) else {
                continue;
            };
            let metadata = crate::canonical::CanonicalMetadata::read(&mut file).unwrap();
            let crate::canonical::metadata::Body::Events(events) = &metadata.body else {
                panic!("an object of events");
            };
            if !events.batches.is_empty() {
                found.push((child, metadata));
            }
        }
    }
    found
}

/// The seed of the mutants of the file at `path`: a constant mixed with the file's name, so a
/// sweep draws the same mutants of a file on every run, wherever its recording lies.
fn mutant_seed(path: &Path) -> u64 {
    path.file_name()
        .unwrap()
        .as_encoded_bytes()
        .iter()
        .fold(0xA5A5_5A5A_u64, |seed, byte| {
            seed.rotate_left(7) ^ u64::from(*byte)
        })
}

/// What reading mutants of each batch of the sealed object of events in `directory` misread,
/// each read through the sealed batch reader against the CRC its metadata recorded.
pub(crate) fn changed_after_seal_batch_reads(
    directory: &Path,
    metadata: &crate::canonical::CanonicalMetadata,
    budget: &Arc<ByteBudget>,
) -> Vec<String> {
    let crate::canonical::metadata::Body::Events(events) = &metadata.body else {
        panic!("an object of events");
    };
    let mut misread = Vec::new();
    for (ordinal, batch) in events.batches.iter().enumerate() {
        let path = directory.join(crate::event_recovery::batch_name(ordinal));
        let crc = events.batch_crc(ordinal).unwrap();
        misread.extend(changed_after_seal_reads(&path, || {
            let file = File::open(&path)?;
            crate::event_recovery::read::read_batch_file(
                file,
                crc,
                batch,
                metadata.captured,
                true,
                budget,
            )
            .map(drop)
            .map_err(io_error)
        }));
    }
    misread
}

#[test]
fn the_mutants_of_a_file_are_the_same_wherever_it_lies() {
    // Goal: a sweep's mutants are the same on every run, though each run's recording lies in a
    // directory named for its process.
    // Method: draw the first mutants of one file's bytes under two directories.
    let bytes: Vec<u8> = (0_u8..=200).collect();
    let mut first_run = Mutants(mutant_seed(Path::new("/tmp/run-1/data/ticks.parquet")));
    let mut second_run = Mutants(mutant_seed(Path::new("/tmp/run-2/data/ticks.parquet")));

    let first: Vec<Vec<u8>> = (0..8).map(|_| first_run.mutant(&bytes)).collect();
    let second: Vec<Vec<u8>> = (0..8).map(|_| second_run.mutant(&bytes)).collect();

    assert_eq!(first, second);
}
