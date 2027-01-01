//! Reads a minute file back into the shape an open file's reader gives: whole, for a hold of any
//! of its seconds and for tests that compare a seal with what it sealed, or only the whole-Mac
//! columns a chart draws, for a chart's read.
use std::ops::Range;

use super::change::Before;
use super::decode::PlacementBuffers;
use super::events::{ProcessEvent, events_read, numbers_read};
use super::ids::{self, Column};
use super::machine::machine_read;
use super::processes::table_read;
use super::rows::{RowKind, seconds_of};
use super::status::RowStatus;
use super::{Format, NETWORK_FIELDS, PROCESS_FIELDS, SPANS, minute_offset, older};
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, LABEL_TEXT_BYTES_MAX, LABELS_MAX,
    MACHINE_VALUES_PER_SECOND_MAX, NAME_BYTES_MAX, PROCESS_ROWS_MAX, SECOND_EVENTS_MAX,
    SECONDS_MAX,
};
use crate::column::FORM_NAMES;
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};
use crate::exit::ExitEvidence;
use crate::minute::MinuteFile;
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, DecodedSecond, FileCoalition,
    FileStarter, OpenTables, Rows,
};
use crate::read_at::ReadAt;
use crate::second::{
    COALITION_READINGS, Label, MachineValue, NetworkBytes, NetworkRow, PROCESS_READINGS, Series,
    Tick, Usage,
};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

mod owner_rows;
pub(crate) use owner_rows::{OwnerRows, Row, RowReadings};

const MINUTE_NS: u64 = 60_000_000_000;

impl MinuteFile {
    /// Reads every column of the file into `file`, which it clears first.
    pub fn decode_whole(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        self.columns.load_where(source, |_| true)?;
        self.decode_rows(source, file)
    }

    /// During recovery read a column at a time rather than also caching the entire input.
    pub(crate) fn decode_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        self.header_and_seconds_read(source, file)?;
        self.programs_read(source, &mut file.tables)?;
        self.processes_read(source, &mut file.tables)?;
        self.starters_read(source, &mut file.tables)?;
        self.coalitions_read(source, &mut file.tables)?;
        self.labels_read(source, file)?;
        if !self.machine_read(source, file, |_| true)?.is_empty() {
            return Err(ReadError::Refused);
        }
        self.process_rows_read(source, file)?;
        self.coalition_rows_read(source, file)?;
        self.events_read(source, file)
    }

    /// Only a full event prefix needs the machine counters for omitted events.
    pub(crate) fn decode_processes(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        // Large minutes go through the two reusable column buffers. Prefetching
        // their ranges together could retain the whole file alongside the decoder.
        if self.columns.length() <= super::DETAIL_PREFETCH_BYTES_MAX {
            self.load_columns(source, |column| {
                matches!(
                    column,
                    Column::Seconds
                        | Column::GroupNames
                        | Column::Processes
                        | Column::RowSeconds(RowKind::Process)
                        | Column::RowStatuses(RowKind::Process)
                        | Column::RowValues(RowKind::Process, _)
                        | Column::ProcessNetwork
                        | Column::Events
                        | Column::Exits
                )
            })?;
        }
        self.header_and_seconds_read(source, file)?;
        self.programs_read(source, &mut file.tables)?;
        self.processes_read(source, &mut file.tables)?;
        self.process_rows_read(source, file)?;
        self.events_read(source, file)?;
        if file
            .seconds
            .iter()
            .any(|second| second.events.len() == SECOND_EVENTS_MAX)
            && !self
                .machine_read(source, file, |code| {
                    crate::machine::EVENT_OMISSIONS.contains(&code)
                })?
                .is_empty()
        {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    /// Reads the file's header and seconds, and the whole-Mac values of `readings` in each
    /// second, into `file`, which it clears first, for a chart that draws only those readings.
    /// Returns the readings of `readings` a column of which failed its checks. `file` holds no
    /// value of those, since a line that adds up a reading's series would be wrong without one.
    pub fn decode_machine(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        readings: &[u16],
    ) -> Result<Vec<u16>, ReadError> {
        self.decode_machine_beside(source, file, readings, |_| false)
    }

    /// As `decode_machine`, loading the columns `beside` takes in the same reads, for a chart that
    /// decodes them next.
    pub(crate) fn decode_machine_beside(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        readings: &[u16],
        beside: impl Fn(Column) -> bool,
    ) -> Result<Vec<u16>, ReadError> {
        self.load_columns(source, |column| match column {
            Column::Machine(reading) => readings.contains(&reading),
            _ => column == Column::Seconds || beside(column),
        })?;
        self.header_and_seconds_read(source, file)?;
        self.machine_read(source, file, |reading| readings.contains(&reading))
    }

    /// Adds the file's labels to `file`, which `decode_machine` filled, for a line that reads
    /// them, as a level's clock reads each frequency state's. `file` holds no label where the
    /// labels column fails its checks.
    pub fn decode_labels(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        assert!(file.tables.labels.is_empty());
        let read = self.labels_read(source, file);
        if read.is_err() {
            file.tables.labels.clear();
            file.tables.label_text.clear();
        }
        read
    }

    /// Clears `file` and reads the file's header and seconds into it.
    fn header_and_seconds_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        file.clear();
        file.tables.run = self.header.run;
        file.tables.part = self.header.part;
        file.tables.wall_minute = self.header.wall_minute;
        file.tables.boot = self.header.boot;
        file.tables.retention_offset_ns = self.header.retention_offset_ns;
        file.tables.facts.extend_from_slice(&self.header.facts);
        self.file_seconds_read(source, file)
    }

    /// Adds the file's seconds to `file`.
    fn file_seconds_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        self.seconds_each(source, |tick| {
            file.tables.ticks.push(tick);
            file.seconds.push(DecodedSecond {
                machine: 0..0,
                processes: 0..0,
                coalitions: 0..0,
                events: 0..0,
            });
        })
    }

    /// A sleep and a wall clock correction can put distant samples in one wall minute.
    /// Check the entire tick column without allocating space for processes or machines.
    pub(crate) fn oldest_stamp(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<u64, ReadError> {
        let mut first = u64::MAX;
        let mut last = None;
        self.seconds_each(source, |tick| {
            first = first.min(tick.continuous_ns);
            last = Some(tick.continuous_ns);
        })?;
        let offset = crate::retention::sealed_offset_ns(
            self.header.retention_offset_ns,
            last.ok_or(Refusal)?,
            self.header.stamp,
        )?;
        Ok(crate::retention::stamp_of(offset, first))
    }

    /// Hands `each` the file's ticks, once they have all passed their checks.
    pub(crate) fn seconds_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        each: impl FnMut(Tick),
    ) -> Result<(), ReadError> {
        self.ticks_hold(source)?;
        self.ticks.iter().copied().for_each(each);
        Ok(())
    }

    /// Hands `each` the file's ticks as it decodes each.
    pub(super) fn seconds_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(Tick),
    ) -> Result<(), ReadError> {
        let mut previous: Option<Tick> = None;
        let seconds = self.header.seconds;
        let wall_minute = self.header.wall_minute;
        let stated = self.header.spans.map(|span| span.seconds);
        let (entry, bytes) = self.column(source, ids::SECONDS)?;
        if usize::try_from(entry.value_count) != Ok(seconds.strict_mul(7)) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut spans = [0_u64; SPANS];
        for _second in 0..seconds {
            let offset = cursor.unsigned_u32()?;
            let tick = Tick {
                tick: cursor.unsigned()?,
                wall_ns: cursor.unsigned()?,
                continuous_ns: cursor.unsigned()?,
                awake_ns: cursor.unsigned()?,
                elapsed_ns: cursor.unsigned()?.checked_sub(1),
                sources: u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?,
            };
            let in_minute = tick.wall_ns / MINUTE_NS == wall_minute;
            // The appender splits on a backwards wall second. A correction inside
            // that second leaves both readings in tick order in the same part.
            let later = previous
                .as_ref()
                .is_none_or(|last| tick.tick > last.tick && offset >= minute_offset(last.wall_ns));
            if !in_minute || !later || offset != minute_offset(tick.wall_ns) {
                return Err(ReadError::Refused);
            }
            let span = &mut spans[usize::try_from(offset / 10).map_err(|_| Refusal)?];
            *span = span.strict_add(1);
            previous = Some(tick);
            each(tick);
        }
        if !cursor.is_empty() || spans[..] != stated[..SPANS] {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    fn processes_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        tables: &mut OpenTables,
    ) -> Result<(), ReadError> {
        let programs = tables.programs.len();
        if self.format == Format::Older {
            let column = self.column(source, older::ids::PROCESSES)?;
            return Ok(older::processes_decode(
                column,
                programs,
                &mut tables.processes,
            )?);
        }
        let count = self.table_rows(ids::PROCESSES, PROCESS_FIELDS, PROCESS_ROWS_MAX)?;
        let mut codes = self.codes(source, ids::PROCESSES)?;
        table_read(&mut codes, count, programs, &mut tables.processes)?;
        Ok(codes.end()?)
    }

    /// Adds the program that started each process of `tables` that the file names one for, once
    /// its programs and processes are read. A file of an earlier version names none.
    pub(super) fn starters_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        tables: &mut OpenTables,
    ) -> Result<(), ReadError> {
        if self.format == Format::Older || self.columns.entry(ids::STARTERS).is_none() {
            return Ok(());
        }
        let count = self.table_rows(ids::STARTERS, 1, PROCESS_ROWS_MAX)?;
        if count != tables.processes.len() {
            return Err(ReadError::Refused);
        }
        let mut codes = self.codes(source, ids::STARTERS)?;
        for process in 0..u32_from_usize(count) {
            let reference = usize::try_from(codes.next()?).map_err(|_| Refusal)?;
            if reference > tables.programs.len() {
                return Err(ReadError::Refused);
            }
            if let Some(program) = reference.checked_sub(1) {
                tables.starters.push(FileStarter {
                    process,
                    program: u32_from_usize(program),
                });
            }
        }
        Ok(codes.end()?)
    }

    /// How many rows of `fields` fields the table column `id` holds, refused past `rows_max`.
    fn table_rows(&self, id: u64, fields: usize, rows_max: usize) -> Result<usize, Refusal> {
        let entry = self.columns.entry(id).ok_or(Refusal)?;
        let values = usize_from_u32(entry.value_count);
        let rows = values.strict_div(fields);
        if values.is_multiple_of(fields) && rows <= rows_max {
            Ok(rows)
        } else {
            Err(Refusal)
        }
    }

    fn coalitions_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        tables: &mut OpenTables,
    ) -> Result<(), ReadError> {
        let (programs, coalitions) = (tables.programs.len(), &mut tables.coalitions);
        if self.format == Format::Older {
            use older::ids;
            older::coalitions_decode(self.column(source, ids::COALITIONS)?, coalitions)?;
            // A minute without the column counts no coalition for an App.
            if self.columns.entry(ids::COALITION_PROGRAMS).is_some() {
                let column = self.column(source, ids::COALITION_PROGRAMS)?;
                older::coalition_programs_decode(column, programs, coalitions)?;
            }
            return Ok(());
        }
        let count = self.table_rows(ids::COALITIONS, 2, COALITION_ROWS_MAX)?;
        let mut codes = self.codes(source, ids::COALITIONS)?;
        let mut before = Before::default();
        for _ in 0..count {
            coalitions.push(FileCoalition {
                id: before.value(codes.next()?, 0),
                program: None,
            });
        }
        for coalition in coalitions {
            let reference = usize::try_from(codes.next()?).map_err(|_| Refusal)?;
            if reference > programs {
                return Err(ReadError::Refused);
            }
            coalition.program = reference.checked_sub(1).map(u32_from_usize);
        }
        Ok(codes.end()?)
    }

    fn labels_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let (labels, texts) = (&mut file.tables.labels, &mut file.tables.label_text);
        self.labels_each(source, |series, number, text| {
            let start = texts.len();
            let end = start.strict_add(text.len());
            if end > LABEL_TEXT_BYTES_MAX {
                return Err(Refusal);
            }
            texts.extend_from_slice(text);
            labels.push(Label {
                series,
                number,
                text: u32_from_usize(start)..u32_from_usize(end),
            });
            Ok(())
        })
    }

    /// Hands `each` the file's labels: the whole-Mac series each names, its number and its text.
    /// A column that fails its checks part way has handed out some of them.
    pub(super) fn labels_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(Series, u64, &[u8]) -> Result<(), Refusal>,
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::LABELS)?;
        let count = usize_from_u32(entry.value_count);
        if count > LABELS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for _label in 0..count {
            let series = Series {
                reading: u16::try_from(cursor.unsigned()?).map_err(|_| Refusal)?,
                instance: cursor.unsigned_u32()?,
            };
            let number = cursor.unsigned()?;
            let length = cursor.index(NAME_BYTES_MAX + 1)?;
            each(series, number, cursor.take(length)?)?;
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }
}

/// A decoded file's row of one kind of owner, so one reader of the owner columns fills the rows
/// of either kind.
trait OwnerRow<const READINGS: usize>: Copy {
    const KIND: RowKind;

    /// A row of `owner` that withholds what `status` says, before the columns give it its values.
    fn placed(owner: u32, status: RowStatus) -> Self;

    fn usage_mut(&mut self) -> &mut Usage<READINGS>;

    /// The file's rows of this kind, its seconds and its count of owners of this kind.
    fn of(file: &mut DecodedFile) -> (&mut Rows<Self>, &mut [DecodedSecond], usize);

    /// A second's range of the rows of this kind.
    fn range(second: &mut DecodedSecond) -> &mut Range<u32>;
}

/// A row's readings, every one it holds zero.
fn usage_of<const READINGS: usize>(status: RowStatus) -> Usage<READINGS> {
    let mut usage = Usage::read([0; READINGS]);
    if !status.whole() {
        for reading in 0..READINGS {
            if let Some(absence) = status.absence(reading) {
                usage.withhold(reading, absence);
            }
        }
    }
    usage
}

impl OwnerRow<PROCESS_READINGS> for DecodedProcess {
    const KIND: RowKind = RowKind::Process;

    fn placed(owner: u32, status: RowStatus) -> Self {
        Self {
            process: owner,
            usage: usage_of(status),
            attribution: status.attribution(),
        }
    }

    fn usage_mut(&mut self) -> &mut Usage<PROCESS_READINGS> {
        &mut self.usage
    }

    fn of(file: &mut DecodedFile) -> (&mut Rows<Self>, &mut [DecodedSecond], usize) {
        let owners = file.tables.processes.len();
        (&mut file.process_rows, &mut file.seconds, owners)
    }

    fn range(second: &mut DecodedSecond) -> &mut Range<u32> {
        &mut second.processes
    }
}

impl OwnerRow<COALITION_READINGS> for DecodedCoalition {
    const KIND: RowKind = RowKind::Coalition;

    fn placed(owner: u32, status: RowStatus) -> Self {
        Self {
            coalition: owner,
            usage: usage_of(status),
        }
    }

    fn usage_mut(&mut self) -> &mut Usage<COALITION_READINGS> {
        &mut self.usage
    }

    fn of(file: &mut DecodedFile) -> (&mut Rows<Self>, &mut [DecodedSecond], usize) {
        let owners = file.tables.coalitions.len();
        (&mut file.coalition_rows, &mut file.seconds, owners)
    }

    fn range(second: &mut DecodedSecond) -> &mut Range<u32> {
        &mut second.coalitions
    }
}

/// Gives each of `seconds` its range of `counts[second]` items of a list whose items before them
/// number `first`, through `range`, and leaves in `counts` each second's first place, so a pass
/// over items in any order of seconds places each second's items in the order it meets them.
fn by_second_ranges(
    seconds: &mut [DecodedSecond],
    counts: &mut [usize; SECONDS_MAX],
    first: usize,
    range: fn(&mut DecodedSecond) -> &mut Range<u32>,
) {
    assert!(seconds.len() <= SECONDS_MAX);
    let mut start = first;
    for (second, decoded) in seconds.iter_mut().enumerate() {
        let end = start.strict_add(counts[second]);
        *range(decoded) = u32_from_usize(start)..u32_from_usize(end);
        counts[second] = start;
        start = end;
    }
}

/// The place of the next item of `second`, which it then moves past.
fn by_second_next(places: &mut [usize; SECONDS_MAX], second: usize) -> usize {
    let place = places[second];
    places[second] = place.strict_add(1);
    place
}

impl MinuteFile {
    /// Reads the whole-Mac values of each reading `wanted` keeps into `file`'s seconds, and
    /// returns the readings a column of which failed its checks, which `file` holds no value of.
    fn machine_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        wanted: impl Fn(u16) -> bool,
    ) -> Result<Vec<u16>, ReadError> {
        let mut values = std::mem::take(&mut self.placement.machine);
        values.clear();
        let mut taken = Ok(());
        let mut refused = Vec::new();
        let read =
            self.machine_values_each(source, wanted, &mut refused, |series, second, value| {
                // A file holds at most as many values as its seconds may, so a column that hands
                // out more was made to fill the memory.
                if values.len() < SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX {
                    values.push((u32_from_usize(second), MachineValue { series, value }));
                } else {
                    taken = Err(Refusal);
                }
            });
        let placed = read.and_then(|()| {
            taken?;
            values.retain(|(_, value)| !refused.contains(&value.series.reading));
            machine_place(file, &values);
            Ok(refused)
        });
        self.placement.machine = values;
        placed
    }

    /// Hands `each` the values of each whole-Mac reading `wanted` keeps, by series in rising order
    /// and then by second, each with its second's place in the file, and adds to `refused` the
    /// readings a column of which failed its checks, some of whose values it has handed out.
    pub(super) fn machine_values_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        wanted: impl Fn(u16) -> bool,
        refused: &mut Vec<u16>,
        mut each: impl FnMut(Series, usize, i64),
    ) -> Result<(), ReadError> {
        let (format, seconds) = (self.format, self.header.seconds);
        let mut readings = std::mem::take(&mut self.placement.readings);
        readings.clear();
        // The directory is in the order of the ids, and theirs is that of the series.
        readings.extend(self.columns.entries().iter().filter_map(|entry| {
            match format.column_of(entry.id)? {
                Column::Machine(reading) if wanted(reading) => Some((entry.id, reading)),
                _ => None,
            }
        }));
        let mut unread = None;
        for &(id, reading) in &readings {
            if refused.contains(&reading) {
                continue;
            }
            let read = match older::ids::machine_of(id) {
                Some(series) => self.column(source, id).and_then(|column| {
                    Ok(older::machine_decode(column, seconds, |second, value| {
                        each(series, second, value);
                    })?)
                }),
                None => (self.codes(source, id))
                    .and_then(|codes| Ok(machine_read(codes, reading, seconds, &mut each)?)),
            };
            match read {
                Ok(()) => {}
                Err(ReadError::Refused) => refused.push(reading),
                Err(error) => {
                    unread = Some(error);
                    break;
                }
            }
        }
        self.placement.readings = readings;
        match unread {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Reads the process rows into `file`, in second order, then process order, with their
    /// attributions and the values of each process reading. Refuses a file whose column of any
    /// process reading fails its checks, since a row without a reading reads it as a zero.
    fn process_rows_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let mut placement = std::mem::take(&mut self.placement);
        let read = self
            .rows_read::<PROCESS_READINGS, DecodedProcess>(source, file, &mut placement)
            .and_then(|()| self.network_read(source, file, &placement.rows));
        self.placement = placement;
        read
    }

    /// Reads the coalition rows into `file`, in second order, then coalition order.
    fn coalition_rows_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let mut placement = std::mem::take(&mut self.placement);
        let read =
            self.rows_read::<COALITION_READINGS, DecodedCoalition>(source, file, &mut placement);
        self.placement = placement;
        read
    }

    /// Reads one kind of owner's rows into `file`, in second order, then owner order, with what
    /// each withholds and the values of each reading. Leaves in `placement.rows` each row's place
    /// in `file` in the order the minute stores the rows, owner by owner.
    fn rows_read<const READINGS: usize, Row: OwnerRow<READINGS>>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        placement: &mut PlacementBuffers,
    ) -> Result<(), ReadError> {
        let (rows, seconds, owners) = Row::of(file);
        let PlacementBuffers {
            placed,
            rows: in_file_order,
            ..
        } = placement;
        self.rows_place(source, Row::KIND, owners, placed)?;
        let mut places = [0_usize; SECONDS_MAX];
        for second in placed.presence.iter().copied().flat_map(seconds_of) {
            places[second] = places[second].strict_add(1);
        }
        let first = rows.len();
        by_second_ranges(seconds, &mut places, first, Row::range);
        let count = placed.statuses.len();
        rows.resize(
            first.strict_add(count),
            Row::placed(0, RowStatus::default()),
        );
        in_file_order.clear();
        let mut statuses = placed.statuses.iter();
        for (owner, &bitmap) in (0_u32..).zip(&placed.presence) {
            for (second, &status) in seconds_of(bitmap).zip(statuses.by_ref()) {
                let place = by_second_next(&mut places, second);
                rows[place] = Row::placed(owner, status);
                in_file_order.push(u32_from_usize(place));
            }
        }
        assert_eq!(in_file_order.len(), count);
        for reading in 0..READINGS {
            let read = (Row::KIND, reading);
            self.rows_values(source, read, placed, |row, value| {
                if let Some(value) = value {
                    let place = usize_from_u32(in_file_order[row]);
                    rows[place].usage_mut().values[reading] = value;
                }
            })?;
        }
        Ok(())
    }

    fn network_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        in_file_order: &[u32],
    ) -> Result<(), ReadError> {
        if self.columns.entry(ids::PROCESS_NETWORK).is_none() {
            return Ok(());
        }

        let (entry, bytes) = self.column(source, ids::PROCESS_NETWORK)?;
        let values = usize_from_u32(entry.value_count);
        if entry.form != crate::column::FORM_UNSIGNED
            || values == 0
            || !values.is_multiple_of(NETWORK_FIELDS)
            || values / NETWORK_FIELDS > in_file_order.len()
        {
            return Err(ReadError::Refused);
        }

        let mut cursor = Cursor::new(bytes);
        let mut next = 0_usize;
        for _row in 0..values / NETWORK_FIELDS {
            let place = next.strict_add(cursor.index(in_file_order.len().strict_sub(next))?);
            next = place.strict_add(1);
            let row = in_file_order[place];
            let owner = file.process_rows[usize_from_u32(row)].process;
            let identity = &file.tables.processes[usize_from_u32(owner)].identity;
            let second = file
                .seconds
                .partition_point(|tick| tick.processes.end <= row);
            let tick = file.tables.ticks.get(second).ok_or(Refusal)?;
            if !identity.can_attribute_network() || !tick.has_network_interval() {
                return Err(ReadError::Refused);
            }

            file.push_network(&NetworkRow {
                row,
                bytes: NetworkBytes::read(&mut cursor)?,
            });
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }

        file.network.sort_unstable_by_key(|row| row.row);
        Ok(())
    }

    /// Reads the events into `file`, in second order.
    fn events_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let (seconds, processes) = (file.seconds.len(), file.tables.processes.len());
        let first = file.events.len();
        let mut counts = [0_usize; SECONDS_MAX];
        if self.format == Format::Older {
            let column = self.column(source, older::ids::EVENTS)?;
            older::events_decode(column, processes, seconds, |second, event| {
                event.check_exit(&file.tables, file.tables.ticks[second].tick)?;
                counts[second] = counts[second].strict_add(1);
                if counts[second] > SECOND_EVENTS_MAX {
                    return Err(Refusal);
                }
                file.events.push(event);
                Ok(())
            })?;
            by_second_ranges(&mut file.seconds, &mut counts, first, |second| {
                &mut second.events
            });
            return Ok(());
        }
        let mut events = std::mem::take(&mut self.placement.events);
        let read = self.events_place(source, file, &mut events);
        self.placement.events = events;
        read?;
        self.exits_read(source, file)
    }

    /// Reads the events of a file of this version into `file` through `events`, a buffer.
    fn events_place(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        events: &mut Vec<ProcessEvent>,
    ) -> Result<(), ReadError> {
        let (seconds, processes) = (file.seconds.len(), file.tables.processes.len());
        let first = file.events.len();
        let mut counts = [0_usize; SECONDS_MAX];
        let mut codes = self.codes(source, ids::EVENTS)?;
        events_read(&mut codes, processes, seconds, events)?;
        for event in &*events {
            let count = &mut counts[usize::from(event.second)];
            *count = count.strict_add(1);
        }
        let mut numbers = [0; SECONDS_MAX];
        numbers_read(&mut codes, &counts[..seconds], &mut numbers)?;
        codes.end()?;
        by_second_ranges(&mut file.seconds, &mut counts, first, |second| {
            &mut second.events
        });
        // Events of one second are numbered in the order of their processes, since the file does
        // not keep which of two came first.
        let blank = DecodedEvent {
            exit: None,
            number: 0,
            kind: 0,
            process: 0,
            coalition: 0,
            noticed: 0,
        };
        file.events.resize(first.strict_add(events.len()), blank);
        for event in events {
            let second = usize::from(event.second);
            let place = by_second_next(&mut counts, second);
            let start = usize_from_u32(file.seconds[second].events.start);
            let after = u64_from_usize(place.strict_sub(start));
            file.events[place] = DecodedEvent {
                exit: None,
                number: numbers[second].wrapping_add(after),
                kind: event.kind,
                process: event.process,
                coalition: event.coalition,
                noticed: event.noticed,
            };
        }
        Ok(())
    }

    /// Gives the exits of `file` that have evidence theirs.
    fn exits_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        if self.columns.entry(ids::EXITS).is_none() {
            return Ok(());
        }
        let (entry, bytes) = self.column(source, ids::EXITS)?;
        let count = usize_from_u32(entry.value_count);
        if entry.form != FORM_NAMES || count > EVENTS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut before = Before::default();
        for _ in 0..count {
            let process = before.index(cursor.unsigned()?, file.tables.processes.len())?;
            let second = cursor.index(file.seconds.len())?;
            let evidence = ExitEvidence::read(&mut cursor)?;
            let range = &file.seconds[second].events;
            let events = &mut file.events[usize_from_u32(range.start)..usize_from_u32(range.end)];
            let process = u32_from_usize(process);
            let own = events.partition_point(|event| event.process < process);
            let exit = events[own..]
                .iter_mut()
                .take_while(|event| event.process == process)
                .find(|event| event.kind == 3 && event.exit.is_none())
                .ok_or(Refusal)?;
            exit.exit = Some(evidence);
            exit.check_exit(&file.tables, file.tables.ticks[second].tick)?;
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }
}

/// Places `values`, each with its second's place in the file, in `file` in second order, and in
/// their own order within one second.
fn machine_place(file: &mut DecodedFile, values: &[(u32, MachineValue)]) {
    let mut places = [0_usize; SECONDS_MAX];
    for &(second, _) in values {
        let count = &mut places[usize_from_u32(second)];
        *count = count.strict_add(1);
    }
    let first = file.machine.len();
    by_second_ranges(&mut file.seconds, &mut places, first, |second| {
        &mut second.machine
    });
    let Some(&(_, any)) = values.first() else {
        return;
    };
    file.machine.resize(first.strict_add(values.len()), any);
    for &(second, value) in values {
        file.machine[by_second_next(&mut places, usize_from_u32(second))] = value;
    }
}
