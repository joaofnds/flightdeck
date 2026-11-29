use std::fs::File;
use std::sync::Arc;

use persistence::engine::{AdmissionRefusal, AdmittedReadRefusal, AdmittedTable, FileCrc};
use persistence::resources::ByteBudget;
use polars::prelude::DataFrame;

use super::{
    Refused, ScopedSealedMinute as SealedMinute, SealedSource, SealedTable, holds_columns,
    require_columns,
};
use crate::cancellation::Operation;

/// What a capture of a sealed table gives.
type Captured = Result<AdmittedTable, AdmissionRefusal>;

pub(super) struct TicksInput {
    table: AdmittedTable,
    operation: Operation,
}

pub(super) struct TicksTable<'minute> {
    legacy: Option<SealedTable<'minute>>,
    admitted: Option<&'minute TicksInput>,
    manifest: &'minute persistence::Manifest,
}

impl<'input> SealedMinute<'input> {
    /// Reopens process tables against the exact machine-pass commitment, without ticks input.
    pub(crate) fn open_processes_using(
        source: &SealedSource<'_>,
        witness: &persistence::Manifest,
        budget: &'input Arc<ByteBudget>,
        operation: &'input Operation,
        capture: &'input super::InputCapture<'input>,
    ) -> Result<Self, Refused> {
        operation.check()?;
        let mut minute = Self::open(source.root, source.marker)?;
        if minute.manifest != *witness {
            return Err(Refused::Commitment(std::io::ErrorKind::InvalidData.into()));
        }

        minute.inputs = Some(super::TableInputs {
            budget,
            operation,
            capture,
        });
        Ok(minute)
    }

    pub(crate) fn open_with_inputs_using(
        source: &SealedSource<'_>,
        budget: &'input Arc<ByteBudget>,
        operation: &'input Operation,
        capture: &'input super::InputCapture<'input>,
    ) -> Result<Self, Refused> {
        let mut minute = Self::open_with_ticks_using(source, budget, operation, capture)?;
        minute.inputs = Some(super::TableInputs {
            budget,
            operation,
            capture,
        });

        Ok(minute)
    }

    /// A minute of the commitment `witness` whose files its caller verified, which keeps one
    /// verifier of a session's windows, read through admission.
    pub(crate) fn committed_using(
        source: &SealedSource<'_>,
        witness: &persistence::Manifest,
        budget: &'input Arc<ByteBudget>,
        operation: &'input Operation,
        capture: &'input super::InputCapture<'input>,
    ) -> Result<Self, Refused> {
        operation.check()?;
        let mut minute = Self {
            root: source.root.to_owned(),
            marker: source.marker.to_owned(),
            manifest: witness.clone(),
            ticks: None,
            inputs: None,
        }
        .with_ticks(budget, operation, capture)?;
        minute.inputs = Some(super::TableInputs {
            budget,
            operation,
            capture,
        });

        Ok(minute)
    }

    #[cfg(test)]
    pub(super) fn open_with_ticks(
        source: &SealedSource<'_>,
        budget: &Arc<ByteBudget>,
        operation: &Operation,
    ) -> Result<Self, Refused> {
        Self::open_with_ticks_using(source, budget, operation, AdmittedTable::from_file_budgeted)
    }

    pub(crate) fn open_with_ticks_using(
        source: &SealedSource<'_>,
        budget: &Arc<ByteBudget>,
        operation: &Operation,
        capture: impl FnOnce(File, FileCrc, &Arc<ByteBudget>) -> Captured,
    ) -> Result<Self, Refused> {
        operation.check()?;

        Self::open(source.root, source.marker)?.with_ticks(budget, operation, capture)
    }

    fn with_ticks(
        mut self,
        budget: &Arc<ByteBudget>,
        operation: &Operation,
        capture: impl FnOnce(File, FileCrc, &Arc<ByteBudget>) -> Captured,
    ) -> Result<Self, Refused> {
        let _observation =
            persistence::work::ingestion::minute_source(&self.manifest, Some("ticks"));
        let path = self
            .root
            .join(&self.manifest.data_directory)
            .join("ticks.parquet");

        let file = collector::recording::private::open_private_file(&path, false)
            .map_err(Refused::Commitment)?;

        let crc = self
            .manifest
            .table_crc("ticks")
            .ok_or_else(|| Refused::Commitment(std::io::ErrorKind::NotFound.into()))?;
        operation.check()?;
        let table = capture(file, crc, budget).map_err(Refused::Input)?;
        operation.check()?;
        self.ticks = Some(TicksInput {
            table,
            operation: operation.begin(operation.epoch())?,
        });

        Ok(self)
    }

    pub(super) fn ticks(&self) -> Result<TicksTable<'_>, Refused> {
        if let Some(ticks) = &self.ticks {
            ticks.operation.check()?;

            let current = persistence::reread_committed(&self.root, &self.marker)
                .map_err(Refused::Commitment)?;

            if current != self.manifest {
                return Err(Refused::Commitment(std::io::ErrorKind::InvalidData.into()));
            }

            Ok(TicksTable {
                legacy: None,
                admitted: Some(ticks),
                manifest: &self.manifest,
            })
        } else {
            Ok(TicksTable {
                legacy: Some(self.table(persistence::schema::Table::Ticks)?),
                admitted: None,
                manifest: &self.manifest,
            })
        }
    }
}

impl TicksTable<'_> {
    pub(super) fn row_count(&self) -> Option<u64> {
        self.admitted.map(|input| input.table.row_count())
    }

    pub(super) fn holds(&self, group: &[&str]) -> Result<bool, Refused> {
        match (&self.legacy, self.admitted) {
            (Some(table), None) => table.holds(group),
            (None, Some(input)) => {
                input.operation.check()?;
                holds_columns(group, |name| input.table.contains_column(name))
            }
            _ => unreachable!("ticks adapter must select exactly one input"),
        }
    }

    pub(super) fn collect(
        self,
        columns: &[&str],
        row_limit: Option<u32>,
    ) -> Result<DataFrame, Refused> {
        match (self.legacy, self.admitted) {
            (Some(mut table), None) => {
                if let Some(limit) = row_limit {
                    table.plan = table.plan.limit(limit);
                }
                table.collect(columns)
            }
            (None, Some(input)) => {
                input.operation.check()?;
                require_columns(columns, |name| input.table.contains_column(name))?;
                let _observation =
                    persistence::work::ingestion::minute_source(self.manifest, Some("ticks"));
                persistence::work::record(|counts| counts.saved_tables += 1);
                let result = input.table.read_metadata_budgeted(columns, row_limit);
                input.operation.check()?;
                result.map_err(|refusal| match refusal {
                    AdmittedReadRefusal::Admission(refusal) => Refused::Input(refusal),
                    AdmittedReadRefusal::Decode(error) => Refused::Decode(error),
                })
            }
            _ => unreachable!("ticks adapter must select exactly one input"),
        }
    }
}
