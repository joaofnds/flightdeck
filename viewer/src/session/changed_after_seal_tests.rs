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
