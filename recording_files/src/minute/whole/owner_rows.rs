//! Reads the rows of a minute's processes and coalitions with the few readings a question adds
//! up, each reading's values together. A minute's rows with every reading take about 10 MB, so
//! threads that decode them side by side spend most of their time waiting on memory.
use super::row_columns::{ReadingValues, absences_each, attributions_each};
use super::{DecodedCoalition, DecodedFile, DecodedProcess, OwnerRow, bitmap_read, seconds_of};
use crate::bounds::SECONDS_MAX;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::minute::{DETAIL_PREFETCH_BYTES_MAX, MinuteFile, ids};
use crate::read_at::ReadAt;
use crate::second::{Absence, Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::summary::Measure;
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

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
    /// The index in the file's seconds of each row's.
    seconds: Vec<u8>,
    /// Each row's value of each reading asked, zero where the row lacks it.
    values: [Vec<i64>; READINGS],
    /// Each reading a row lacks, by row.
    absences: Vec<(u32, usize, Absence)>,
    /// What each row that does not count for its App does, by row.
    attributions: Vec<(u32, Attribution)>,
    /// The readings asked whose columns passed their checks, a bit for each.
    held: u32,
}

impl<const READINGS: usize> Default for ReadingRows<READINGS> {
    fn default() -> Self {
        Self {
            starts: Vec::new(),
            seconds: Vec::new(),
            values: std::array::from_fn(|_| Vec::new()),
            absences: Vec::new(),
            attributions: Vec::new(),
            held: 0,
        }
    }
}

impl<const READINGS: usize> ReadingRows<READINGS> {
    fn clear(&mut self) {
        self.starts.clear();
        self.seconds.clear();
        self.absences.clear();
        self.attributions.clear();
        self.held = 0;
    }

    /// Hands `each` the rows of `owner`, each by the index of its second, with its `readings`.
    /// Every other reading of the row is zero.
    pub(crate) fn each(
        &self,
        owner: u32,
        readings: &[usize],
        mut each: impl FnMut(usize, &Usage<READINGS>, Attribution) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        assert!(
            readings
                .iter()
                .all(|&reading| self.held & (1 << reading) != 0)
        );
        let owner = usize_from_u32(owner);
        let (start, end) = (self.starts[owner], self.starts[owner.strict_add(1)]);
        let first = self.absences.partition_point(|&(row, ..)| row < start);
        let mut absences = self.absences[first..].iter().peekable();
        let first = self.attributions.partition_point(|&(row, _)| row < start);
        let mut attributions = self.attributions[first..].iter().peekable();
        let mut usage = Usage::read([0; READINGS]);
        for row in start..end {
            let at = usize_from_u32(row);
            for &reading in readings {
                usage.values[reading] = self.values[reading][at];
            }
            let attribution = attributions
                .next_if(|&&(of, _)| of == row)
                .map_or(Attribution::App, |&(_, attribution)| attribution);
            let second = usize::from(self.seconds[at]);
            if absences.peek().is_none_or(|&&(of, ..)| of != row) {
                each(second, &usage, attribution)?;
                continue;
            }
            let mut partial = usage;
            while let Some(&(_, reading, absence)) = absences.next_if(|&&(of, ..)| of == row) {
                partial.withhold(reading, absence);
            }
            each(second, &partial, attribution)?;
        }
        Ok(())
    }

    /// Reads the rows of the `owners` owners of kind `Row` with the readings `wanted`, a bit for
    /// each, from a file of `seconds` seconds, with every count checked against the others. A
    /// reading whose column fails its checks costs only that reading.
    fn read<Row: OwnerRow<READINGS>>(
        &mut self,
        minute: &mut MinuteFile,
        source: &(impl ReadAt + ?Sized),
        (owners, seconds): (usize, usize),
        wanted: u32,
    ) -> Result<(), ReadError> {
        self.read_presence::<Row>(minute, source, (owners, seconds))?;
        let rows = self.seconds.len();
        let absences = &mut self.absences;
        let column = minute.column(source, Row::ABSENCES)?;
        absences_each::<READINGS>(column, rows, |place, reading, absence| {
            absences.push((u32_from_usize(place), reading, absence));
        })?;
        for reading in (0..READINGS).filter(|&reading| wanted & (1 << reading) != 0) {
            match self.read_values::<Row>(minute, source, reading) {
                Ok(()) => self.held |= 1 << reading,
                Err(ReadError::Refused) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Reads which seconds hold a row of each owner.
    fn read_presence<Row: OwnerRow<READINGS>>(
        &mut self,
        minute: &mut MinuteFile,
        source: &(impl ReadAt + ?Sized),
        (owners, seconds): (usize, usize),
    ) -> Result<(), ReadError> {
        self.clear();
        let (entry, bytes) = minute.column(source, Row::PRESENCE)?;
        if usize::try_from(entry.value_count) != Ok(owners.strict_mul(2)) {
            return Err(ReadError::Refused);
        }
        let mut counts = [0_usize; SECONDS_MAX];
        let mut cursor = Cursor::new(bytes);
        self.starts.push(0);
        for _owner in 0..owners {
            for second in seconds_of(bitmap_read(&mut cursor, seconds)?) {
                counts[second] = counts[second].strict_add(1);
                self.seconds
                    .push(u8::try_from(second).map_err(|_| Refusal)?);
            }
            if self.seconds.len() > Row::ROWS_MAX {
                return Err(ReadError::Refused);
            }
            self.starts.push(u32_from_usize(self.seconds.len()));
        }
        if counts.iter().any(|&count| count > Row::SECOND_ROWS_MAX) {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    /// Reads the values of `reading` of the rows `read_presence` placed.
    fn read_values<Row: OwnerRow<READINGS>>(
        &mut self,
        minute: &mut MinuteFile,
        source: &(impl ReadAt + ?Sized),
        reading: usize,
    ) -> Result<(), ReadError> {
        let (entry, bytes) = minute.column(source, Row::values(reading))?;
        let absent = || {
            self.absences
                .iter()
                .filter(|&&(_, absent, _)| absent == reading)
        };
        let present = self.seconds.len().strict_sub(absent().count());
        if usize::try_from(entry.value_count) != Ok(present) {
            return Err(ReadError::Refused);
        }
        let mut absent = absent().peekable();
        let mut stored = ReadingValues::new(bytes, Row::gauge(reading));
        let values = &mut self.values[reading];
        values.clear();
        for (owner, rows) in (0_u32..).zip(self.starts.windows(2)) {
            for row in rows[0]..rows[1] {
                let lacks = absent.next_if(|&&(of, ..)| of == row).is_some();
                values.push(if lacks { 0 } else { stored.next(owner)? });
            }
        }
        stored.end()
    }
}

impl MinuteFile {
    /// Adds to `file`, whose seconds `decode_machine` read, the file's programs, processes and
    /// coalitions, and reads into `rows` the rows of both with the readings `wanted` of each.
    /// `rows` holds those of the readings whose columns passed their checks, and none where this
    /// fails.
    pub(crate) fn decode_owner_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        wanted: RowReadings,
        rows: &mut OwnerRows,
    ) -> Result<(), ReadError> {
        assert_eq!(file.tables.wall_minute, self.header.wall_minute);
        rows.clear();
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
        let (tables, seconds) = (&file.tables, file.seconds.len());
        let owners = (tables.processes.len(), seconds);
        processes.read::<DecodedProcess>(self, source, owners, wanted.processes)?;
        let column = self.column(source, ids::PROCESS_ATTRIBUTION)?;
        attributions_each(column, processes.seconds.len(), |place, attribution| {
            (processes.attributions).push((u32_from_usize(place), attribution));
        })?;
        // Most readings of a process have no total of its coalition beside them.
        if wanted.coalitions != 0 {
            let owners = (tables.coalitions.len(), seconds);
            coalitions.read::<DecodedCoalition>(self, source, owners, wanted.coalitions)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
