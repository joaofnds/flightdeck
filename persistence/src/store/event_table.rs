use std::fs;
use std::io;
use std::path::Path;

use collector::recording::private;

use crate::Manifest;
use crate::event_recovery::{batch_name, metadata::BATCHES_MAX};
use crate::metadata::invalid;

pub(super) fn validate(path: &Path, manifest: &Manifest) -> io::Result<()> {
    private::verify_directory(path)?;
    // A changed index refuses as every changed file of the minute does. Every other failure of
    // the index is damage, the InvalidData read_committed reports, which a mapping of I/O
    // errors as they come would change for the readers that tell damage from a failed read.
    let index =
        crate::event_table::index::Index::read(&path.join("index"), manifest).map_err(|error| {
            match error {
                crate::Error::Io(error) if crate::engine::changed_after_seal(&error) => error,
                error => invalid(error),
            }
        })?;
    let expected = index.batches.len() + 1;
    let mut entries = fs::read_dir(path)?;
    for count in 0..=expected {
        let Some(entry) = entries.next() else {
            return if count == expected {
                Ok(())
            } else {
                Err(invalid("missing event part"))
            };
        };
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| invalid("event part name"))?;
        if name != "index" {
            let part = part_number(name)?;
            if part >= index.batches.len() {
                return Err(invalid("unexpected event part"));
            }
        }
        private::verify_file(&entry.path())?;
    }
    Err(invalid("extra event part"))
}

fn part_number(name: &str) -> io::Result<usize> {
    let number = name
        .strip_suffix(".parquet")
        .ok_or_else(|| invalid("event part suffix"))?
        .parse::<usize>()
        .map_err(invalid)?;
    if number >= BATCHES_MAX || name != batch_name(number) {
        return Err(invalid("event part number"));
    }
    Ok(number)
}
