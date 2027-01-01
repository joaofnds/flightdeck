//! Reads the rows of a minute's processes and coalitions with the few readings a question adds
//! up, each reading's values together. A minute's rows with every reading take about 10 MB, so
//! threads that decode them side by side spend most of their time waiting on memory.
use std::ops::Range;

use super::DecodedFile;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::minute::ids::Column;
use crate::minute::rows::{RowKind, RowsPlaced, seconds_of};
use crate::minute::status::RowStatus;
use crate::minute::{DETAIL_PREFETCH_BYTES_MAX, MinuteFile, PROCESS_FIELDS, read_together};
use crate::read_at::ReadAt;
use crate::second::{Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::summary::Measure;
use crate::{ReadError, Refusal};

/// Bytes a minute takes to decode beside its processes and their rows, about.
const MINUTE_BYTES: usize = 1_024 * 1_024;
/// Bytes a process of a minute takes beside its rows, about: its entry, its seconds and the owner
/// it counts for. The questions of the app took 68 to 130 in a day of builds.
const PROCESS_BYTES: usize = 130;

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

    fn of_kind(self, kind: RowKind) -> u32 {
        match kind {
            RowKind::Process => self.processes,
            RowKind::Coalition => self.coalitions,
        }
    }

    fn takes(self, column: Column) -> bool {
        match column {
            Column::RowValues(kind, reading) => self.of_kind(kind) & (1 << reading) != 0,
            Column::RowSeconds(kind) | Column::RowStatuses(kind) => {
                kind == RowKind::Process || self.of_kind(kind) != 0
            }
            _ => false,
        }
    }
}

/// The rows of a minute's processes and coalitions with the readings questions ask, in buffers
/// kept from one minute to the next.
#[derive(Default)]
pub(crate) struct OwnerRows {
    pub(crate) processes: ReadingRows<PROCESS_READINGS>,
    pub(crate) coalitions: ReadingRows<COALITION_READINGS>,
}

impl OwnerRows {
    /// Whether these hold every reading `measure` adds up.
    pub(crate) fn hold(&self, measure: &Measure) -> bool {
        let needed = RowReadings::of(std::iter::once(measure));
        needed.processes & !self.processes.held == 0
            && needed.coalitions & !self.coalitions.held == 0
    }

    /// Lets go of the rows and holds `wanted` of nobody, for questions that ask about none of the
    /// minute's owners.
    pub(crate) fn hold_nobody(&mut self, wanted: RowReadings) {
        self.clear();
        self.processes.held = wanted.processes;
        self.coalitions.held = wanted.coalitions;
    }

    /// Lets go of the rows, so these hold no reading.
    pub(crate) fn clear(&mut self) {
        self.processes.clear();
        self.coalitions.clear();
    }
}

/// The rows of one kind of owner, in the order the file stores them: owner by owner, each owner's
/// by its seconds.
pub(crate) struct ReadingRows<const READINGS: usize> {
    /// Where the rows of each owner start, then where the last owner's end.
    starts: Vec<u32>,
    /// Each owner's seconds and what each row withholds.
    placed: RowsPlaced,
    /// Each row's value of each reading asked, zero where the row lacks it.
    values: [Vec<i64>; READINGS],
    /// The readings asked whose columns passed their checks, a bit for each.
    held: u32,
}

impl<const READINGS: usize> Default for ReadingRows<READINGS> {
    fn default() -> Self {
        Self {
            starts: Vec::new(),
            placed: RowsPlaced::default(),
            values: std::array::from_fn(|_| Vec::new()),
            held: 0,
        }
    }
}

impl<const READINGS: usize> ReadingRows<READINGS> {
    fn clear(&mut self) {
        self.starts.clear();
        self.placed.presence.clear();
        self.placed.statuses.clear();
        self.held = 0;
    }

    /// The seconds from the first to the last that holds a row of `owner`, by index, empty where
    /// none does.
    pub(crate) fn seconds(&self, owner: u32) -> Range<usize> {
        let bitmap = self.placed.presence[usize_from_u32(owner)];
        if bitmap == 0 {
            return 0..0;
        }
        let end = u128::BITS.strict_sub(bitmap.leading_zeros());
        usize_from_u32(bitmap.trailing_zeros())..usize_from_u32(end)
    }

    /// Hands `each` the rows of `owner`, each by the index of its second, with its `readings`, the
    /// last of which is a part of the others where they are `without_last`.
    pub(crate) fn each(
        &self,
        owner: u32,
        (readings, without_last): (&[usize], bool),
        mut each: impl FnMut(usize, Row<'_, READINGS>) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.holds(readings);
        let owner = usize_from_u32(owner);
        let start = usize_from_u32(self.starts[owner]);
        for (row, second) in (start..).zip(seconds_of(self.placed.presence[owner])) {
            let status = self.placed.statuses[row];
            if status.whole() {
                let value = |reading: usize| self.values[reading][row];
                each(
                    second,
                    Row::Whole(read_together(value, (readings, without_last))?),
                )?;
                continue;
            }
            let mut usage = Usage::read([0; READINGS]);
            for &reading in readings {
                usage.values[reading] = self.values[reading][row];
            }
            let usage = withheld(usage, status, readings);
            each(second, Row::Withheld(&usage, status.attribution()))?;
        }
        Ok(())
    }

    /// What the rows of `owner` come to over the seconds of `seconds`, a bit for each, of the
    /// `readings` the last of which is a part of the others where they are `without_last`. Leaves
    /// out a row that lacks one of them, and one whose attribution `takes` does not.
    pub(crate) fn sum(
        &self,
        owner: u32,
        (readings, without_last): (&[usize], bool),
        (seconds, takes): (u128, impl Fn(Attribution) -> bool),
    ) -> Result<i64, Refusal> {
        self.holds(readings);
        let owner = usize_from_u32(owner);
        let start = usize_from_u32(self.starts[owner]);
        let mut sum = 0_i64;
        for (row, second) in (start..).zip(seconds_of(self.placed.presence[owner])) {
            let status = self.placed.statuses[row];
            let has = |&reading: &usize| status.has(reading);
            let counts =
                status.whole() || (readings.iter().all(has) && takes(status.attribution()));
            if counts && seconds & (1 << second) != 0 {
                let value = |reading: usize| self.values[reading][row];
                let read = read_together(value, (readings, without_last))?;
                sum = sum.checked_add(read).ok_or(Refusal)?;
            }
        }
        Ok(sum)
    }

    /// Checks that these hold every one of `readings`, whose values would otherwise read as zero.
    fn holds(&self, readings: &[usize]) {
        assert!((readings.iter()).all(|&reading| self.held & (1 << reading) != 0));
    }

    /// Reads the rows of the `owners` owners of `kind` with the readings `wanted`, a bit for
    /// each, with every count checked against the others. A reading whose column fails its checks
    /// costs only that reading.
    fn read(
        &mut self,
        minute: &mut MinuteFile,
        source: &(impl ReadAt + ?Sized),
        (kind, owners): (RowKind, usize),
        wanted: u32,
    ) -> Result<(), ReadError> {
        self.clear();
        minute.rows_place(source, kind, owners, &mut self.placed)?;
        let mut start = 0_u32;
        for &bitmap in &self.placed.presence {
            self.starts.push(start);
            start = start.strict_add(bitmap.count_ones());
        }
        self.starts.push(start);
        assert_eq!(start, u32_from_usize(self.placed.statuses.len()));
        for reading in (0..READINGS).filter(|&reading| wanted & (1 << reading) != 0) {
            let values = &mut self.values[reading];
            values.clear();
            values.reserve_exact(self.placed.statuses.len());
            let read = minute.rows_values(source, (kind, reading), &self.placed, |_, value| {
                values.push(value.unwrap_or(0));
            });
            match read {
                Ok(()) => self.held |= 1 << reading,
                Err(ReadError::Refused) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

/// What a row says of the readings asked of it.
pub(crate) enum Row<'a, const READINGS: usize> {
    /// It withholds nothing and counts for its App: what the readings come to.
    Whole(i64),
    Withheld(&'a Usage<READINGS>, Attribution),
}

/// `usage` without those of `readings` a row of status `status` withholds.
fn withheld<const READINGS: usize>(
    mut usage: Usage<READINGS>,
    status: RowStatus,
    readings: &[usize],
) -> Usage<READINGS> {
    for &reading in readings {
        if let Some(absence) = status.absence(reading) {
            usage.withhold(reading, absence);
        }
    }
    usage
}

impl MinuteFile {
    /// About how many bytes the processes of the file last reread take to decode, and their rows
    /// with the readings `wanted` of each.
    pub(crate) fn owner_rows_bytes(&self, wanted: RowReadings) -> usize {
        let (mut processes, mut rows) = (0, 0);
        for entry in self.columns.entries() {
            let values = usize_from_u32(entry.value_count);
            match self.column_of(entry.id) {
                Some(Column::Processes) => processes = values.div_ceil(PROCESS_FIELDS),
                // A column holds a value for each row that has the reading.
                Some(Column::RowValues(RowKind::Process, _)) => rows = rows.max(values),
                _ => {}
            }
        }
        let readings = usize_from_u32(wanted.processes.count_ones());
        let row_bytes = size_of::<RowStatus>().strict_add(readings.strict_mul(size_of::<i64>()));
        MINUTE_BYTES
            .strict_add(processes.strict_mul(PROCESS_BYTES))
            .strict_add(rows.strict_mul(row_bytes))
    }

    /// Adds to `file`, whose seconds `decode_machine` read, the file's programs, processes and
    /// coalitions, and what started each process where `starters` asks for it.
    pub(crate) fn decode_owners(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        starters: bool,
    ) -> Result<(), ReadError> {
        assert_eq!(file.tables.wall_minute, self.header.wall_minute);
        self.load_columns(source, |column| {
            matches!(
                column,
                Column::GroupNames | Column::Processes | Column::Coalitions
            ) || (starters && column == Column::Starters)
        })?;
        self.programs_read(source, &mut file.tables)?;
        self.processes_read(source, &mut file.tables)?;
        if starters {
            self.starters_read(source, &mut file.tables)?;
        }
        self.coalitions_read(source, &mut file.tables)
    }

    /// Reads into `rows` the rows of the processes and coalitions `decode_owners` added to `file`,
    /// with the readings `wanted` of each. `rows` holds those of the readings whose columns passed
    /// their checks, and none where this fails.
    pub(crate) fn decode_owner_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &DecodedFile,
        wanted: RowReadings,
        rows: &mut OwnerRows,
    ) -> Result<(), ReadError> {
        rows.clear();
        // Prefetching the columns of a dense minute together could hold most of the file beside
        // the rows it decodes into.
        if self.columns.length() <= DETAIL_PREFETCH_BYTES_MAX {
            self.load_columns(source, |column| wanted.takes(column))?;
        }
        let read = self.decode_owner_rows_readings(source, file, wanted, rows);
        if read.is_err() {
            rows.clear();
        }
        read
    }

    fn decode_owner_rows_readings(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &DecodedFile,
        wanted: RowReadings,
        OwnerRows {
            processes,
            coalitions,
        }: &mut OwnerRows,
    ) -> Result<(), ReadError> {
        let tables = &file.tables;
        let owners = (RowKind::Process, tables.processes.len());
        processes.read(self, source, owners, wanted.processes)?;
        // Most readings of a process have no total of its coalition beside them.
        if wanted.coalitions != 0 {
            let owners = (RowKind::Coalition, tables.coalitions.len());
            coalitions.read(self, source, owners, wanted.coalitions)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
