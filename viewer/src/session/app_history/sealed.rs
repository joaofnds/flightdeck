//! What the readers of the tables a window derives as it seals share: the windows of a range
//! that hold a table, and the codes their rows give an App's kind.
use std::ops::Range;
use std::path::Path;

use super::{ContextRange, Session};
use crate::live_app_response::Observation;
use collector::ring::RunIdentity;
use persistence::Result;

pub(super) use crate::recording::apps::{kind_code, kind_of};

/// A sealed window's derived table, and what its seal recorded of it.
pub(super) struct Kept<'manifest> {
    pub path: &'manifest Path,
    /// What the seal recorded of the table at `path`.
    pub crc: persistence::engine::FileCrc,
    pub run: &'manifest RunIdentity,
    pub publications: Range<u64>,
    pub rows: u64,
}

impl Session {
    /// Gives `read` each window of `range` the persister sealed with the derived table `name`,
    /// and `consume` what `read` takes from it, with the window's index, once the window's
    /// commitment still holds, so a window replaced during the read gives nothing.
    pub(super) fn visit_derived<T>(
        &self,
        range: ContextRange,
        name: &str,
        mut read: impl FnMut(&Kept<'_>) -> Result<T>,
        mut consume: impl FnMut(usize, T) -> Result<()>,
    ) -> Result<()> {
        self.operation.attach(&self.connection)?;
        self.span_check(range)?;
        assert!(self.windows.len() <= super::super::WINDOWS_MAX);
        let retained = self.reader().retained();
        for (window, manifest) in self.windows.iter().enumerate() {
            self.operation.check()?;
            if !super::window_overlaps(manifest, &range) {
                continue;
            }
            // A derived table adds up a whole window, so one with an expired reading is read from
            // its readings instead, as a window sealed without the table is.
            if !retained.holds_every(manifest.identity.run.boot, manifest.continuous_ns) {
                continue;
            }
            let Some(table) = manifest.tables.iter().find(|table| table.name == name) else {
                continue;
            };

            let _observation = self.source_scope(window, Some(name));
            self.validate_commitment(window)?;
            let crc = manifest
                .table_crc(name)
                .ok_or(persistence::Error::Bound("derived table CRC"))?;
            let value = read(&Kept {
                path: &self
                    .root
                    .join(&manifest.data_directory)
                    .join(format!("{name}.parquet")),
                crc,
                run: &manifest.identity.run,
                publications: manifest.publication_first..manifest.publication_end,
                rows: table.rows,
            })?;
            self.validate_commitment(window)?;

            consume(window, value)?;
        }

        self.operation.check()
    }
}

/// Whether the observation's wall clock lies in `range`.
pub(super) fn observed_in(range: ContextRange, observation: &Observation) -> bool {
    observation
        .wall_ns
        .is_some_and(|wall| (range.first_ns..range.end_ns).contains(&wall))
}

#[cfg(test)]
#[path = "sealed_fixture.rs"]
pub(super) mod fixture;
