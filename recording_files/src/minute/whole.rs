//! Reads a minute file back into the shape an open file's reader gives: whole, for a hold of any
//! of its seconds and for tests that compare a seal with what it sealed, or only the whole-Mac
//! columns a chart draws, for a chart's read.
use std::ops::Range;

use super::{EVENT_FIELDS, NETWORK_FIELDS, PROCESS_FIELDS, SPANS, ids, minute_offset};
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, LABEL_TEXT_BYTES_MAX, LABELS_MAX,
    MACHINE_VALUES_PER_SECOND_MAX, NAME_BYTES_MAX, PROCESS_ROWS_MAX, PROGRAM_TEXT_BYTES_MAX,
    PROGRAMS_MAX, SECONDS_MAX,
};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::minute::MinuteFile;
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, DecodedSecond, FileCoalition,
    FileProcess, FileProgram, Rows,
};
use crate::read_at::ReadAt;
use crate::second::{
    Absence, Attribution, COALITION_READINGS, Label, MachineValue, NetworkBytes, NetworkRow,
    PROCESS_GAUGE_FIRST, PROCESS_READINGS, ProcessIdentity, Series, Tick, Usage,
};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

mod owner_rows;
pub(crate) use owner_rows::RowReadings;

const MINUTE_NS: u64 = 60_000_000_000;
/// Every coalition reading, a bit for each.
const COALITION_READINGS_ALL: u32 = (1 << COALITION_READINGS) - 1;
const _: () = assert!(COALITION_READINGS < 32);
/// Every process reading, a bit for each.
const PROCESS_READINGS_ALL: u32 = (1 << PROCESS_READINGS) - 1;
const _: () = assert!(PROCESS_READINGS < 32);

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
        self.programs_read(source, file)?;
        self.processes_read(source, file)?;
        self.coalitions_read(source, file)?;
        self.labels_read(source, file)?;
        if !self.machine_read(source, file, |_| true)?.is_empty() {
            return Err(ReadError::Refused);
        }
        self.process_rows_read(source, file)?;
        self.coalition_rows_read(source, file)?;
        self.events_read(source, file)
    }

    /// Exact process detail uses no machine, coalition or summary columns.
    pub(crate) fn decode_processes(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let values = std::array::from_fn::<_, PROCESS_READINGS, _>(ids::process_values);
        let wanted = |id| {
            matches!(
                id,
                ids::SECONDS
                    | ids::PROGRAMS
                    | ids::PROCESSES
                    | ids::PROCESS_PRESENCE
                    | ids::PROCESS_ABSENCES
                    | ids::PROCESS_ATTRIBUTION
                    | ids::PROCESS_NETWORK
                    | ids::EVENTS
            ) || values.contains(&id)
        };
        // Frames have wider bounds and must be read row by row. None of the
        // columns this query uses can be a frames column.
        if self
            .columns
            .entries()
            .iter()
            .any(|entry| entry.stored == crate::column::STORED_FRAMES && wanted(entry.id))
        {
            return Err(ReadError::Refused);
        }
        // Large minutes go through the two reusable column buffers. Prefetching
        // their ranges together could retain the whole file alongside the decoder.
        if self.columns.length() <= super::DETAIL_PREFETCH_BYTES_MAX {
            self.columns.load_where(source, wanted)?;
        }
        self.header_and_seconds_read(source, file)?;
        self.programs_read(source, file)?;
        self.processes_read(source, file)?;
        self.process_rows_read(source, file)?;
        self.events_read(source, file)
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
        self.columns
            .load_where(source, |id| match ids::column_of(id) {
                Some(ids::Column::Machine(series)) => readings.contains(&series.reading),
                _ => id == ids::SECONDS,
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
        self.seconds_read(source, file)
    }

    fn seconds_read(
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

    pub(crate) fn seconds_each(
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

    fn programs_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::PROGRAMS)?;
        let count = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if count > PROGRAMS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for _program in 0..count {
            let text = &mut file.tables.program_text;
            let executable_name =
                name_read(&mut cursor, text.len(), PROGRAM_TEXT_BYTES_MAX, |name| {
                    text.extend_from_slice(name);
                })?;
            let app_path = match cursor.unsigned()? {
                0 => None,
                1 => Some(name_read(
                    &mut cursor,
                    text.len(),
                    PROGRAM_TEXT_BYTES_MAX,
                    |name| text.extend_from_slice(name),
                )?),
                _ => return Err(ReadError::Refused),
            };
            file.tables.programs.push(FileProgram {
                executable_name,
                app_path,
            });
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn processes_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let programs = file.tables.programs.len();
        let (entry, bytes) = self.column(source, ids::PROCESSES)?;
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values % PROCESS_FIELDS != 0 || values / PROCESS_FIELDS > PROCESS_ROWS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut before = ProcessIdentity {
            pid: 0,
            unique_id: 0,
            pid_version: 0,
            start_awake_ns: 0,
        };
        for _process in 0..values / PROCESS_FIELDS {
            let identity = ProcessIdentity {
                pid: changed_i32(before.pid, cursor.signed()?)?,
                unique_id: before
                    .unique_id
                    .wrapping_add(cursor.signed()?.cast_unsigned()),
                pid_version: changed_i32(before.pid_version, cursor.signed()?)?,
                start_awake_ns: before
                    .start_awake_ns
                    .wrapping_add(cursor.signed()?.cast_unsigned()),
            };
            before = identity;
            let reference = usize::try_from(cursor.signed()?).map_err(|_| Refusal)?;
            if reference > programs {
                return Err(ReadError::Refused);
            }
            let program = reference.checked_sub(1).map(u32_from_usize);
            file.tables
                .processes
                .push(FileProcess { identity, program });
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn coalitions_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::COALITIONS)?;
        let count = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if count > COALITION_ROWS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for _coalition in 0..count {
            file.tables.coalitions.push(FileCoalition {
                id: cursor.unsigned()?,
                program: None,
            });
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }

        self.coalition_programs_read(source, file)
    }

    /// Gives each coalition its program. A minute without the column counts no coalition for an
    /// App.
    fn coalition_programs_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        if self.columns.entry(ids::COALITION_PROGRAMS).is_none() {
            return Ok(());
        }

        let programs = file.tables.programs.len();
        let (entry, bytes) = self.column(source, ids::COALITION_PROGRAMS)?;
        if usize_from_u32(entry.value_count) != file.tables.coalitions.len() {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for coalition in &mut file.tables.coalitions {
            let reference = cursor.index(programs.strict_add(1))?;
            coalition.program = reference.checked_sub(1).map(u32_from_usize);
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn labels_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::LABELS)?;
        let count = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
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
            let text = name_read(
                &mut cursor,
                file.tables.label_text.len(),
                LABEL_TEXT_BYTES_MAX,
                |name| file.tables.label_text.extend_from_slice(name),
            )?;
            file.tables.labels.push(Label {
                series,
                number,
                text,
            });
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }
}

/// The value a change of `change` takes `before` to, refused where it leaves an `i32`.
fn changed_i32(before: i32, change: i64) -> Result<i32, Refusal> {
    let value = i64::from(before).checked_add(change).ok_or(Refusal)?;
    i32::try_from(value).map_err(|_| Refusal)
}

fn name_read(
    cursor: &mut Cursor<'_>,
    start: usize,
    text_max: usize,
    append: impl FnOnce(&[u8]),
) -> Result<Range<u32>, Refusal> {
    let length = cursor.index(NAME_BYTES_MAX + 1)?;
    let end = start.strict_add(length);
    if end > text_max {
        return Err(Refusal);
    }
    append(cursor.take(length)?);
    Ok(u32_from_usize(start)..u32_from_usize(end))
}

/// A decoded file's row of one kind of owner, so one reader of the owner columns fills the rows
/// of either kind.
trait OwnerRow<const READINGS: usize>: Copy {
    /// The column of each owner's presence bitmap.
    const PRESENCE: u64;
    /// The column of the rows' absent readings.
    const ABSENCES: u64;
    /// The most rows of this kind a file holds.
    const ROWS_MAX: usize;
    /// The most rows of this kind the reader accepts in a single tick.
    const SECOND_ROWS_MAX: usize;

    /// The column of `reading`'s values.
    fn values(reading: usize) -> u64;

    /// Whether `reading` is a gauge, stored as its change from the owner's row before.
    fn gauge(reading: usize) -> bool;

    /// A row of `owner` with every reading present, before the columns give it its readings.
    fn placed(owner: u32) -> Self;

    fn owner(&self) -> u32;

    fn usage(&self) -> &Usage<READINGS>;

    fn usage_mut(&mut self) -> &mut Usage<READINGS>;

    /// The file's rows of this kind, its seconds and its count of owners of this kind.
    fn of(file: &mut DecodedFile) -> (&mut Rows<Self>, &mut [DecodedSecond], usize);

    /// A second's range of the rows of this kind.
    fn range(second: &mut DecodedSecond) -> &mut Range<u32>;
}

impl OwnerRow<PROCESS_READINGS> for DecodedProcess {
    const PRESENCE: u64 = ids::PROCESS_PRESENCE;
    const ABSENCES: u64 = ids::PROCESS_ABSENCES;
    const ROWS_MAX: usize = PROCESS_ROWS_MAX;
    const SECOND_ROWS_MAX: usize = crate::bounds::SECOND_PROCESSES_MAX;

    fn values(reading: usize) -> u64 {
        ids::process_values(reading)
    }

    fn gauge(reading: usize) -> bool {
        reading >= PROCESS_GAUGE_FIRST
    }

    fn placed(owner: u32) -> Self {
        Self {
            process: owner,
            usage: Usage::read([0; PROCESS_READINGS]),
            attribution: Attribution::App,
        }
    }

    fn owner(&self) -> u32 {
        self.process
    }

    fn usage(&self) -> &Usage<PROCESS_READINGS> {
        &self.usage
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
    const PRESENCE: u64 = ids::COALITION_PRESENCE;
    const ABSENCES: u64 = ids::COALITION_ABSENCES;
    const ROWS_MAX: usize = COALITION_ROWS_MAX;
    const SECOND_ROWS_MAX: usize = crate::bounds::SECOND_COALITIONS_MAX;

    fn values(reading: usize) -> u64 {
        ids::coalition_values(reading)
    }

    fn gauge(_reading: usize) -> bool {
        false
    }

    fn placed(owner: u32) -> Self {
        Self {
            coalition: owner,
            usage: Usage::read([0; COALITION_READINGS]),
        }
    }

    fn owner(&self) -> u32 {
        self.coalition
    }

    fn usage(&self) -> &Usage<COALITION_READINGS> {
        &self.usage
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
        let mut series = std::mem::take(&mut self.placement.series);
        let mut values = std::mem::take(&mut self.placement.machine);
        let read = self.machine_read_values(source, file, &wanted, &mut series, &mut values);
        self.placement.series = series;
        self.placement.machine = values;
        read
    }

    /// Reads the values of `machine_read` through the reader's buffers `series` and `values`, and
    /// places them in `file` in second order, then series order.
    fn machine_read_values(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        wanted: impl Fn(u16) -> bool,
        series: &mut Vec<Series>,
        values: &mut Vec<(u32, MachineValue)>,
    ) -> Result<Vec<u16>, ReadError> {
        let seconds = file.seconds.len();
        // Only the ids this build makes name a series, so two ids never name the same one.
        series.clear();
        series.extend(self.columns.entries().iter().filter_map(|entry| {
            match ids::column_of(entry.id)? {
                ids::Column::Machine(series) => Some(series),
                _ => None,
            }
        }));
        // The directory is in order of id, and a series' id orders as the series does, so the
        // values below come series by series in series order.
        assert!(series.is_sorted());
        values.clear();
        let mut refused = Vec::new();
        for &series in series.iter() {
            if !wanted(series.reading) || refused.contains(&series.reading) {
                continue;
            }
            match self.machine_read_series(source, series, seconds, values) {
                Ok(()) => {}
                Err(ReadError::Refused) => refused.push(series.reading),
                Err(error) => return Err(error),
            }
            if values.len() > SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX {
                return Err(ReadError::Refused);
            }
        }
        values.retain(|(_, value)| !refused.contains(&value.series.reading));
        let mut places = [0_usize; SECONDS_MAX];
        for &(second, _) in values.iter() {
            let count = &mut places[usize_from_u32(second)];
            *count = count.strict_add(1);
        }
        let first = file.machine.len();
        by_second_ranges(&mut file.seconds, &mut places, first, |second| {
            &mut second.machine
        });
        let Some(&(_, any)) = values.first() else {
            return Ok(refused);
        };
        file.machine.resize(first.strict_add(values.len()), any);
        for &(second, value) in values.iter() {
            file.machine[by_second_next(&mut places, usize_from_u32(second))] = value;
        }
        Ok(refused)
    }

    /// Adds to `values` each value of `series` in the file's `seconds` seconds, with its
    /// second's index, some of them where the column fails its checks part way.
    fn machine_read_series(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        series: Series,
        seconds: usize,
        values: &mut Vec<(u32, MachineValue)>,
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::machine(series))?;
        let mut cursor = Cursor::new(bytes);
        let bitmap = bitmap_read(&mut cursor, seconds)?;
        if usize::try_from(entry.value_count) != Ok(bits(bitmap).strict_add(2)) {
            return Err(ReadError::Refused);
        }
        for second in 0..seconds {
            if bitmap & (1 << second) != 0 {
                let value = cursor.signed()?;
                let second = u32::try_from(second).map_err(|_| Refusal)?;
                values.push((second, MachineValue { series, value }));
            }
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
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
        let mut in_file_order = std::mem::take(&mut self.placement.rows);
        let read = self
            .owner_rows::<PROCESS_READINGS, DecodedProcess>(
                source,
                file,
                &mut in_file_order,
                PROCESS_READINGS_ALL,
            )
            .and_then(|held| {
                if held != PROCESS_READINGS_ALL {
                    return Err(ReadError::Refused);
                }
                self.attribution_read(source, &mut file.process_rows, &in_file_order)?;
                self.network_read(source, file, &in_file_order)
            });
        self.placement.rows = in_file_order;
        read
    }

    /// Reads the coalition rows into `file`, in second order, then coalition order.
    fn coalition_rows_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let mut in_file_order = std::mem::take(&mut self.placement.rows);
        let read = self.owner_rows::<COALITION_READINGS, DecodedCoalition>(
            source,
            file,
            &mut in_file_order,
            COALITION_READINGS_ALL,
        );
        self.placement.rows = in_file_order;
        if read? == COALITION_READINGS_ALL {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    /// Reads one kind of owner's rows into `file`, in second order, then owner order: the bitmaps
    /// that place them, and their absences and the values of each reading of `wanted`, a bit for
    /// each, with every count checked against the others. Returns those of the readings whose
    /// columns passed their checks, since a reading's column that fails costs only that reading,
    /// and leaves in `in_file_order`, the reader's buffer, each row's place in `file` in the order
    /// the file stores the rows, owner by owner.
    fn owner_rows<const READINGS: usize, Row: OwnerRow<READINGS>>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
        in_file_order: &mut Vec<u32>,
        wanted: u32,
    ) -> Result<u32, ReadError> {
        let (rows, seconds, owners) = Row::of(file);
        let (entry, bytes) = self.column(source, Row::PRESENCE)?;
        if usize::try_from(entry.value_count) != Ok(owners.strict_mul(2)) {
            return Err(ReadError::Refused);
        }
        let mut places = [0_usize; SECONDS_MAX];
        let mut cursor = Cursor::new(bytes);
        let mut count = 0_usize;
        for _owner in 0..owners {
            let bitmap = bitmap_read(&mut cursor, seconds.len())?;
            for second in seconds_of(bitmap) {
                places[second] = places[second].strict_add(1);
            }
            count = count.strict_add(bits(bitmap));
            if count > Row::ROWS_MAX {
                return Err(ReadError::Refused);
            }
        }
        if places[..seconds.len()]
            .iter()
            .any(|&count| count > Row::SECOND_ROWS_MAX)
        {
            return Err(ReadError::Refused);
        }
        let first = rows.len();
        by_second_ranges(seconds, &mut places, first, Row::range);
        rows.resize(first.strict_add(count), Row::placed(0));
        in_file_order.clear();
        let mut cursor = Cursor::new(bytes);
        for owner in 0..owners {
            let bitmap = bitmap_read(&mut cursor, seconds.len())?;
            for second in seconds_of(bitmap) {
                let place = by_second_next(&mut places, second);
                rows[place] = Row::placed(u32_from_usize(owner));
                in_file_order.push(u32_from_usize(place));
            }
        }
        self.absences_read::<READINGS, Row>(source, rows, in_file_order)?;
        let mut held = 0_u32;
        for reading in (0..READINGS).filter(|&reading| wanted & (1 << reading) != 0) {
            match self.reading_read::<READINGS, Row>(source, rows, in_file_order, reading) {
                Ok(()) => held |= 1 << reading,
                Err(ReadError::Refused) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(held)
    }

    /// Reads the absences of one kind of owner's rows: each row with an absent reading, its place
    /// as its gap from the place after the row before, a bitmap of its absent readings and their
    /// reasons, with every place inside the rows and every count checked.
    fn absences_read<const READINGS: usize, Row: OwnerRow<READINGS>>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [Row],
        in_file_order: &[u32],
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, Row::ABSENCES)?;
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values > in_file_order.len().strict_mul(READINGS.strict_add(2)) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut next = 0_usize;
        let mut read = 0_usize;
        for _row in 0..in_file_order.len() {
            if cursor.is_empty() {
                break;
            }
            let place = next.strict_add(cursor.index(in_file_order.len().strict_sub(next))?);
            let absent = cursor.unsigned()?;
            if absent == 0 || absent >> READINGS != 0 {
                return Err(ReadError::Refused);
            }
            let row = &mut rows[usize_from_u32(in_file_order[place])];
            for reading in (0..READINGS).filter(|&reading| absent & (1 << reading) != 0) {
                let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
                let absence = Absence::from_code(code).ok_or(Refusal)?;
                row.usage_mut().withhold(reading, absence);
            }
            read = read
                .strict_add(2)
                .strict_add(usize_from_u32(absent.count_ones()));
            next = place.strict_add(1);
        }
        if cursor.is_empty() && read == values {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn reading_read<const READINGS: usize, Row: OwnerRow<READINGS>>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [Row],
        in_file_order: &[u32],
        reading: usize,
    ) -> Result<(), ReadError> {
        let gauge = Row::gauge(reading);
        let (entry, bytes) = self.column(source, Row::values(reading))?;
        let present = rows.iter().filter(|row| row.usage().has(reading)).count();
        if usize::try_from(entry.value_count) != Ok(present) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut before = (u32::MAX, 0_i64);
        for &place in in_file_order {
            let row = &mut rows[usize_from_u32(place)];
            if !row.usage().has(reading) {
                continue;
            }
            let owner = row.owner();
            row.usage_mut().values[reading] = if gauge {
                if before.0 != owner {
                    before = (owner, 0);
                }
                let value = before.1.checked_add(cursor.signed()?).ok_or(Refusal)?;
                before.1 = value;
                value
            } else {
                i64::try_from(cursor.unsigned()?).map_err(|_| Refusal)?
            };
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    /// Reads the attributions of the process rows `owner_rows` read into `rows`, with
    /// `in_file_order` each row's place in `rows` in the order the file stores the rows.
    fn attribution_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [DecodedProcess],
        in_file_order: &[u32],
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::PROCESS_ATTRIBUTION)?;
        let pairs = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if pairs % 2 != 0 || pairs / 2 > in_file_order.len() {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut next = 0_usize;
        for _row in 0..pairs / 2 {
            let place = next.strict_add(cursor.index(in_file_order.len().strict_sub(next))?);
            next = place.strict_add(1);
            let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
            let attribution = Attribution::from_code(code).ok_or(Refusal)?;
            if attribution == Attribution::App {
                return Err(ReadError::Refused);
            }
            rows[usize_from_u32(in_file_order[place])].attribution = attribution;
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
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

    /// Reads the events into `file`, which the file stores in second order.
    fn events_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let (seconds, processes) = (file.seconds.len(), file.tables.processes.len());
        let (entry, bytes) = self.column(source, ids::EVENTS)?;
        let extended = match entry.form {
            crate::column::FORM_SIGNED => false,
            crate::column::FORM_EVENTS => true,
            _ => return Err(ReadError::Refused),
        };
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values % EVENT_FIELDS != 0 || values / EVENT_FIELDS > EVENTS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut counts = [0_usize; SECONDS_MAX];
        let first = file.events.len();
        let (mut second, mut number, mut process) = (0_i64, 0_u64, 0_i64);
        for _event in 0..values / EVENT_FIELDS {
            // A second never goes back, and stays among the file's seconds.
            let second_change = cursor.signed()?;
            if second_change < 0 {
                return Err(ReadError::Refused);
            }
            second = second.checked_add(second_change).ok_or(Refusal)?;
            number = number.wrapping_add(cursor.signed()?.cast_unsigned());
            process = process.checked_add(cursor.signed()?).ok_or(Refusal)?;
            let mut event = DecodedEvent {
                exit: None,
                number,
                process: index_in(process, processes)?,
                kind: u8::try_from(cursor.signed()?).map_err(|_| Refusal)?,
                coalition: cursor.signed()?.cast_unsigned(),
                noticed: u8::try_from(cursor.signed()?).map_err(|_| Refusal)?,
            };
            let index = usize_from_u32(index_in(second, seconds)?);
            if event.kind == super::EXIT_WITH_EVIDENCE {
                if !extended {
                    return Err(ReadError::Refused);
                }

                event.kind = 3;
                event.exit = Some(crate::exit::ExitEvidence::read(&mut cursor)?);
                event.check_exit(&file.tables, file.tables.ticks[index].tick)?;
            } else if !matches!(event.kind, 1..=3) {
                return Err(ReadError::Refused);
            }

            let count = &mut counts[index];
            if *count == crate::bounds::SECOND_EVENTS_MAX {
                return Err(ReadError::Refused);
            }

            *count = count.strict_add(1);
            file.events.push(event);
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        by_second_ranges(&mut file.seconds, &mut counts, first, |second| {
            &mut second.events
        });
        Ok(())
    }
}

/// `value` as an index below `count`, refused where it is not one.
fn index_in(value: i64, count: usize) -> Result<u32, Refusal> {
    let index = usize::try_from(value).map_err(|_| Refusal)?;
    if index < count {
        u32::try_from(index).map_err(|_| Refusal)
    } else {
        Err(Refusal)
    }
}

/// Reads a bitmap of the file's seconds, refusing a bit past them.
fn bitmap_read(cursor: &mut Cursor<'_>, seconds: usize) -> Result<u128, Refusal> {
    let low = u128::from(cursor.unsigned()?);
    let high = u128::from(cursor.unsigned()?);
    let bitmap = low | (high << 64);
    if seconds < 128 && bitmap >> seconds != 0 {
        return Err(Refusal);
    }
    Ok(bitmap)
}

fn bits(bitmap: u128) -> usize {
    usize_from_u32(bitmap.count_ones())
}

/// The seconds a bitmap of seconds holds, from the first.
fn seconds_of(bitmap: u128) -> impl Iterator<Item = usize> {
    let mut left = bitmap;
    std::iter::from_fn(move || {
        if left == 0 {
            return None;
        }
        let second = usize_from_u32(left.trailing_zeros());
        left &= left.strict_sub(1);
        Some(second)
    })
}
