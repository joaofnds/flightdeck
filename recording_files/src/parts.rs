//! The parts of a recording's minute files, open and sealed, so a test of a stop can tell
//! whether the run sealed its last file. A stop seals that file alone and leaves any other
//! closed file in `open/` to the next start's recovery, so `open/` need not be empty after it.

use std::ffi::OsString;
use std::io;
use std::path::Path;

use crate::Refusal;
use crate::names::{FileName, name_parse};

/// The parts of a recording's open files and of its sealed minute files.
#[derive(Debug, Default)]
pub struct Parts {
    pub open: Vec<u32>,
    pub sealed: Vec<u32>,
}

impl Parts {
    /// Lists the minute files of `recording`, in `open/` and in each day's directory, and
    /// refuses a name there that no run writes.
    pub fn listed(recording: &Path) -> io::Result<Self> {
        let mut parts = Self::default();
        for directory in std::fs::read_dir(recording)? {
            let directory = directory?;
            if !directory.file_type()?.is_dir() {
                continue;
            }
            let directory_name = name_of(directory.file_name())?;
            for file in std::fs::read_dir(directory.path())? {
                let file = name_of(file?.file_name())?;
                match name_parse(&directory_name, &file) {
                    Ok(FileName::Open { part, .. }) => parts.open.push(part),
                    Ok(FileName::Minute { part, .. }) => parts.sealed.push(part),
                    Ok(FileName::Hour { .. } | FileName::Day { .. }) => {}
                    Err(Refusal) => {
                        return Err(io::Error::other(format!(
                            "{directory_name}/{file} is no name a run writes"
                        )));
                    }
                }
            }
        }
        Ok(parts)
    }

    /// Whether the run's newest part is sealed, every open part being older than the newest
    /// sealed one. A recording with no sealed minute has not sealed its last part.
    #[must_use]
    pub fn last_sealed(&self) -> bool {
        self.open.iter().max() < self.sealed.iter().max()
    }
}

/// A file name as text, refusing one that is not UTF-8, which no run writes.
fn name_of(name: OsString) -> io::Result<String> {
    name.into_string()
        .map_err(|name| io::Error::other(format!("{} is no name a run writes", name.display())))
}
