//! The parts of a recording's minute files, open and sealed, so a test of a stop can tell
//! whether the run sealed its last file. A stop seals that file alone and leaves any other
//! closed file in `open/` to the next start's recovery, so `open/` need not be empty after it.

use std::ffi::OsString;
use std::io;
use std::path::Path;

use crate::Refusal;
use crate::names::{FileName, name_parse};

/// The most entries `Parts::listed` reads in the recording and in each of its directories, far
/// above what a test's recording of a few minutes holds.
const LISTED_ENTRIES_MAX: usize = 1 << 12;

/// The run and part of each of a recording's open files and of its sealed minute files.
#[derive(Debug, Default)]
pub struct Parts {
    open: Vec<([u8; 16], u32)>,
    sealed: Vec<([u8; 16], u32)>,
}

impl Parts {
    /// Lists the minute files of `recording`, in `open/` and in each day's directory, and
    /// refuses any other name there, a seal's or a build's temporary included, since a stop
    /// deletes those.
    pub fn listed(recording: &Path) -> io::Result<Self> {
        let mut parts = Self::default();
        for (index, directory) in std::fs::read_dir(recording)?.enumerate() {
            if index == LISTED_ENTRIES_MAX {
                return Err(listed_past_bound(recording));
            }
            let directory = directory?;
            if !directory.file_type()?.is_dir() {
                continue;
            }
            let directory_name = listed_name(directory.file_name())?;
            for (index, file) in std::fs::read_dir(directory.path())?.enumerate() {
                if index == LISTED_ENTRIES_MAX {
                    return Err(listed_past_bound(&directory.path()));
                }
                let file = listed_name(file?.file_name())?;
                match name_parse(&directory_name, &file) {
                    Ok(FileName::Open { run, part, .. }) => parts.open.push((run, part)),
                    Ok(FileName::Minute { run, part, .. }) => parts.sealed.push((run, part)),
                    Ok(FileName::Hour { .. } | FileName::Day { .. }) => {}
                    Err(Refusal) => {
                        return Err(io::Error::other(format!(
                            "{directory_name}/{file} is no file a stopped run leaves"
                        )));
                    }
                }
            }
        }
        Ok(parts)
    }

    /// Whether the recording holds one run's files and that run's newest part is sealed, every
    /// open part being older than the newest sealed one. A recording of several runs gives
    /// false, since their parts each count from 0, and so does one with no sealed minute.
    #[must_use]
    pub fn last_sealed(&self) -> bool {
        let mut runs = self.open.iter().chain(&self.sealed).map(|(run, _)| run);
        let one_run = runs
            .next()
            .is_some_and(|first| runs.all(|run| run == first));
        let newest_open = self.open.iter().map(|(_, part)| part).max();
        let newest_sealed = self.sealed.iter().map(|(_, part)| part).max();
        one_run && newest_open < newest_sealed
    }
}

/// A file name as text, refusing one that is not UTF-8, which no run writes.
fn listed_name(name: OsString) -> io::Result<String> {
    name.into_string().map_err(|name| {
        io::Error::other(format!(
            "{} is no file a stopped run leaves",
            name.display()
        ))
    })
}

fn listed_past_bound(directory: &Path) -> io::Error {
    io::Error::other(format!(
        "{} holds more than {LISTED_ENTRIES_MAX} entries",
        directory.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::Parts;

    const RUN: [u8; 16] = [1; 16];
    const OTHER_RUN: [u8; 16] = [2; 16];

    macro_rules! last_sealed_cases {
        ($($name:ident: $open:expr, $sealed:expr => $sealed_last:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: a stop's test reads whether the run sealed its last file.
                    // Method: ask the parts of a recording's files.
                    let parts = Parts {
                        open: $open,
                        sealed: $sealed,
                    };
                    assert_eq!(parts.last_sealed(), $sealed_last);
                }
            )*
        };
    }

    last_sealed_cases! {
        a_sealed_last_part_beside_an_older_open_one_is_sealed:
            vec![(RUN, 0)], vec![(RUN, 1)] => true;
        an_open_last_part_is_not_sealed: vec![(RUN, 1)], vec![(RUN, 0)] => false;
        a_recording_without_a_sealed_part_has_not_sealed_its_last:
            vec![(RUN, 0)], vec![] => false;
        another_run_s_newer_part_does_not_stand_for_this_run_s:
            vec![(RUN, 0)], vec![(OTHER_RUN, 3)] => false;
    }
}
