//! Reads the rows of a minute's processes and coalitions with the few readings a question adds
//! up, rather than all of them.
use super::{DecodedCoalition, DecodedFile, DecodedProcess};
use crate::ReadError;
use crate::minute::{DETAIL_PREFETCH_BYTES_MAX, MinuteFile, ids};
use crate::read_at::ReadAt;
use crate::second::{COALITION_READINGS, PROCESS_READINGS};
use crate::summary::Measure;

/// Readings of a process and of a coalition, a bit for each.
#[derive(Clone, Copy, Default)]
pub(crate) struct RowReadings {
    processes: u32,
    coalitions: u32,
}

impl RowReadings {
    /// The readings `measures` add up.
    pub(crate) fn of<'a>(measures: impl Iterator<Item = &'a Measure>) -> Self {
        let mut readings = Self::default();
        for measure in measures {
            for &reading in measure.readings {
                readings.processes |= 1 << reading;
            }
            for &reading in measure.coalition_readings {
                readings.coalitions |= 1 << reading;
            }
        }
        readings
    }

    /// Whether these hold every reading `measure` adds up.
    pub(crate) fn hold(self, measure: &Measure) -> bool {
        let needed = Self::of(std::iter::once(measure));
        needed.processes & !self.processes == 0 && needed.coalitions & !self.coalitions == 0
    }

    fn takes(self, column: ids::Column) -> bool {
        match column {
            ids::Column::Programs
            | ids::Column::Processes
            | ids::Column::Coalitions
            | ids::Column::CoalitionPrograms
            | ids::Column::ProcessPresence
            | ids::Column::ProcessAbsences
            | ids::Column::ProcessAttribution => true,
            ids::Column::ProcessValues(reading) => self.processes & (1 << reading) != 0,
            ids::Column::CoalitionValues(reading) => self.coalitions & (1 << reading) != 0,
            ids::Column::CoalitionPresence | ids::Column::CoalitionAbsences => self.coalitions != 0,
            _ => false,
        }
    }
}

impl MinuteFile {
    /// Adds to `file`, whose seconds `decode_machine` read, the file's programs, processes and
    /// coalitions, and the rows of both with the readings `wanted` of each. Returns those of the
    /// readings whose columns passed their checks. A row holds zero for every other reading, so
    /// the caller asks these before it takes one.
    pub(crate) fn decode_owner_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        wanted: RowReadings,
    ) -> Result<RowReadings, ReadError> {
        assert_eq!(file.tables.wall_minute, self.header.wall_minute);
        assert!(file.process_rows.is_empty());
        assert!(file.coalition_rows.is_empty());
        // Prefetching the columns of a dense minute together could hold most of the file beside
        // the rows it decodes into.
        if self.columns.length() <= DETAIL_PREFETCH_BYTES_MAX {
            self.columns.load_where(source, |id| {
                ids::column_of(id).is_some_and(|column| wanted.takes(column))
            })?;
        }
        self.programs_read(source, file)?;
        self.processes_read(source, file)?;
        self.coalitions_read(source, file)?;

        let mut in_file_order = std::mem::take(&mut self.placement.rows);
        let held = self.decode_owner_rows_held(source, file, wanted, &mut in_file_order);
        self.placement.rows = in_file_order;
        held
    }

    /// Reads the rows of `decode_owner_rows` through the reader's buffer `in_file_order`.
    fn decode_owner_rows_held(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        wanted: RowReadings,
        in_file_order: &mut Vec<u32>,
    ) -> Result<RowReadings, ReadError> {
        let processes = self.owner_rows::<PROCESS_READINGS, DecodedProcess>(
            source,
            file,
            in_file_order,
            wanted.processes,
        )?;
        self.attribution_read(source, &mut file.process_rows, in_file_order)?;
        // Most readings of a process have no total of its coalition beside them.
        let coalitions = if wanted.coalitions == 0 {
            0
        } else {
            self.owner_rows::<COALITION_READINGS, DecodedCoalition>(
                source,
                file,
                in_file_order,
                wanted.coalitions,
            )?
        };
        Ok(RowReadings {
            processes,
            coalitions,
        })
    }
}
