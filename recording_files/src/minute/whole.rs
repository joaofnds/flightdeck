//! Reads a whole minute file back into the shape an open file's reader gives, for a hold of any
//! of its seconds and for tests that compare a seal with what it sealed.
use super::{EVENT_FIELDS, PROCESS_FIELDS, SPANS, ids, minute_offset};
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, LABEL_TEXT_BYTES_MAX, LABELS_MAX,
    MACHINE_VALUES_PER_SECOND_MAX, NAME_BYTES_MAX, PROCESS_ROWS_MAX, PROGRAM_TEXT_BYTES_MAX,
    PROGRAMS_MAX, SECONDS_MAX,
};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::minute::MinuteFile;
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, DecodedSecond, FileProcess,
    FileProgram,
};
use crate::read_at::ReadAt;
use crate::second::{
    Absence, Attribution, COALITION_READINGS, Label, MachineValue, PROCESS_GAUGE_FIRST,
    PROCESS_READINGS, ProcessIdentity, Series, Tick, Usage,
};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

const MINUTE_NS: u64 = 60_000_000_000;

impl MinuteFile {
    /// Reads every column of the file into `file`, which it clears first.
    pub fn decode_whole(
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
        let process_rows = self.owner_rows::<PROCESS_READINGS>(source, file, false)?;
        let coalition_rows = self.owner_rows::<COALITION_READINGS>(source, file, true)?;
        let events = self.events_read(source, file)?;
        rows_into_seconds(file, process_rows, coalition_rows, &events).map_err(ReadError::from)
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
            let later = file
                .tables
                .ticks
                .last()
                .is_none_or(|last| tick.tick > last.tick && tick.wall_ns >= last.wall_ns);
            if !in_minute || !later || offset != minute_offset(tick.wall_ns) {
                return Err(ReadError::Refused);
            }
            let span = &mut spans[usize::try_from(offset / 10).map_err(|_| Refusal)?];
            *span = span.strict_add(1);
            file.tables.ticks.push(tick);
            file.seconds.push(DecodedSecond {
                machine: 0..0,
                processes: 0..0,
                coalitions: 0..0,
                events: 0..0,
            });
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
            let executable_name = name_read(
                &mut cursor,
                &mut file.tables.program_text,
                PROGRAM_TEXT_BYTES_MAX,
            )?;
            let app_path = match cursor.unsigned()? {
                0 => None,
                1 => Some(name_read(
                    &mut cursor,
                    &mut file.tables.program_text,
                    PROGRAM_TEXT_BYTES_MAX,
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
            file.tables.coalitions.push(cursor.unsigned()?);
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
                &mut file.tables.label_text,
                LABEL_TEXT_BYTES_MAX,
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
    text: &mut Vec<u8>,
    text_max: usize,
) -> Result<std::ops::Range<u32>, Refusal> {
    let length = cursor.index(NAME_BYTES_MAX + 1)?;
    let start = text.len();
    if start.strict_add(length) > text_max {
        return Err(Refusal);
    }
    text.extend_from_slice(cursor.take(length)?);
    Ok(u32_from_usize(start)..u32_from_usize(text.len()))
}

/// A row read from an owner's columns: its second, its owner, its readings and, for a process,
/// its attribution.
struct OwnerRow<const READINGS: usize> {
    second: u32,
    owner: u32,
    usage: Usage<READINGS>,
    attribution: Attribution,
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
        let seconds = file.seconds.len();
        // Only the ids this build makes name a series, so two ids never name the same one.
        let entries: Vec<Series> = self
            .columns
            .entries()
            .iter()
            .filter_map(|entry| match ids::column_of(entry.id)? {
                ids::Column::Machine(series) => Some(series),
                _ => None,
            })
            .collect();
        let mut values = Vec::new();
        let mut refused = Vec::new();
        for series in entries {
            if !wanted(series.reading) || refused.contains(&series.reading) {
                continue;
            }
            match self.machine_read_series(source, series, seconds, &mut values) {
                Ok(()) => {}
                Err(ReadError::Refused) => refused.push(series.reading),
                Err(error) => return Err(error),
            }
            if values.len() > SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX {
                return Err(ReadError::Refused);
            }
        }
        values.retain(|(_, value)| !refused.contains(&value.series.reading));
        values.sort_by_key(|(second, value)| (*second, value.series));
        let mut next = 0;
        for (second, decoded) in file.seconds.iter_mut().enumerate() {
            let start = file.machine.len();
            while next < values.len() && usize_from_u32(values[next].0) == second {
                file.machine.push(values[next].1);
                next = next.strict_add(1);
            }
            decoded.machine = u32_from_usize(start)..u32_from_usize(file.machine.len());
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

    /// Reads one kind of owner's rows: the bitmaps that place them, each reading's absences and
    /// values, and the attributions, with every count checked against the others.
    fn owner_rows<const READINGS: usize>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &DecodedFile,
        coalitions: bool,
    ) -> Result<Vec<OwnerRow<READINGS>>, ReadError> {
        let seconds = file.seconds.len();
        let (owners, presence, bound) = if coalitions {
            (
                file.tables.coalitions.len(),
                ids::COALITION_PRESENCE,
                COALITION_ROWS_MAX,
            )
        } else {
            (
                file.tables.processes.len(),
                ids::PROCESS_PRESENCE,
                PROCESS_ROWS_MAX,
            )
        };
        let (entry, bytes) = self.column(source, presence)?;
        if usize::try_from(entry.value_count) != Ok(owners.strict_mul(2)) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut rows = Vec::new();
        for owner in 0..owners {
            let bitmap = bitmap_read(&mut cursor, seconds)?;
            for second in 0..seconds {
                if bitmap & (1 << second) != 0 {
                    if rows.len() == bound {
                        return Err(ReadError::Refused);
                    }
                    rows.push(OwnerRow {
                        second: u32::try_from(second).map_err(|_| Refusal)?,
                        owner: u32::try_from(owner).map_err(|_| Refusal)?,
                        usage: Usage::read([0; READINGS]),
                        attribution: Attribution::App,
                    });
                }
            }
        }
        self.absences_read(source, &mut rows, coalitions)?;
        for reading in 0..READINGS {
            self.reading_read(source, &mut rows, reading, coalitions)?;
        }
        if !coalitions {
            self.attribution_read(source, &mut rows)?;
        }
        Ok(rows)
    }

    /// Reads the absences of one kind of owner's rows: each row with an absent reading, its place
    /// as its gap from the place after the row before, a bitmap of its absent readings and their
    /// reasons, with every place inside the rows and every count checked.
    fn absences_read<const READINGS: usize>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [OwnerRow<READINGS>],
        coalitions: bool,
    ) -> Result<(), ReadError> {
        let id = if coalitions {
            ids::COALITION_ABSENCES
        } else {
            ids::PROCESS_ABSENCES
        };
        let (entry, bytes) = self.column(source, id)?;
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values > rows.len().strict_mul(READINGS.strict_add(2)) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut next = 0_usize;
        let mut read = 0_usize;
        for _row in 0..rows.len() {
            if cursor.is_empty() {
                break;
            }
            let place = next.strict_add(cursor.index(rows.len().strict_sub(next))?);
            let absent = cursor.unsigned()?;
            if absent == 0 || absent >> READINGS != 0 {
                return Err(ReadError::Refused);
            }
            for reading in (0..READINGS).filter(|&reading| absent & (1 << reading) != 0) {
                let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
                let absence = Absence::from_code(code).ok_or(Refusal)?;
                rows[place].usage.withhold(reading, absence);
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

    fn reading_read<const READINGS: usize>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [OwnerRow<READINGS>],
        reading: usize,
        coalitions: bool,
    ) -> Result<(), ReadError> {
        let values = if coalitions {
            ids::coalition_values(reading)
        } else {
            ids::process_values(reading)
        };
        let gauge = !coalitions && reading >= PROCESS_GAUGE_FIRST;
        let (entry, bytes) = self.column(source, values)?;
        let present = rows.iter().filter(|row| row.usage.has(reading)).count();
        if usize::try_from(entry.value_count) != Ok(present) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut before = (u32::MAX, 0_i64);
        for row in rows.iter_mut().filter(|row| row.usage.has(reading)) {
            row.usage.values[reading] = if gauge {
                if before.0 != row.owner {
                    before = (row.owner, 0);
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

    fn attribution_read<const READINGS: usize>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [OwnerRow<READINGS>],
    ) -> Result<(), ReadError> {
        let (entry, bytes) = self.column(source, ids::PROCESS_ATTRIBUTION)?;
        let pairs = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if pairs % 2 != 0 || pairs / 2 > rows.len() {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut next = 0_usize;
        for _row in 0..pairs / 2 {
            let place = next.strict_add(cursor.index(rows.len().strict_sub(next))?);
            next = place.strict_add(1);
            let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
            let attribution = Attribution::from_code(code).ok_or(Refusal)?;
            if attribution == Attribution::App {
                return Err(ReadError::Refused);
            }
            rows[place].attribution = attribution;
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn events_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &DecodedFile,
    ) -> Result<Vec<(u32, DecodedEvent)>, ReadError> {
        let (seconds, processes) = (file.seconds.len(), file.tables.processes.len());
        let (entry, bytes) = self.column(source, ids::EVENTS)?;
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values % EVENT_FIELDS != 0 || values / EVENT_FIELDS > EVENTS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut events: Vec<(u32, DecodedEvent)> = Vec::with_capacity(values / EVENT_FIELDS);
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
            let event = DecodedEvent {
                number,
                process: index_in(process, processes)?,
                kind: u8::try_from(cursor.signed()?).map_err(|_| Refusal)?,
                coalition: cursor.signed()?.cast_unsigned(),
                noticed: u8::try_from(cursor.signed()?).map_err(|_| Refusal)?,
            };
            events.push((index_in(second, seconds)?, event));
        }
        if cursor.is_empty() {
            Ok(events)
        } else {
            Err(ReadError::Refused)
        }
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

/// Puts each kind of row in second order, then owner order, and gives each second its ranges.
fn rows_into_seconds(
    file: &mut DecodedFile,
    mut processes: Vec<OwnerRow<PROCESS_READINGS>>,
    mut coalitions: Vec<OwnerRow<COALITION_READINGS>>,
    events: &[(u32, DecodedEvent)],
) -> Result<(), Refusal> {
    processes.sort_by_key(|row| (row.second, row.owner));
    coalitions.sort_by_key(|row| (row.second, row.owner));
    for (second, decoded) in &mut file.seconds.iter_mut().enumerate() {
        let processes_start = u32_from_usize(file.process_rows.len());
        let coalitions_start = u32_from_usize(file.coalition_rows.len());
        let events_start = u32_from_usize(file.events.len());
        let second = u32::try_from(second).map_err(|_| Refusal)?;
        for row in processes.iter().filter(|row| row.second == second) {
            file.process_rows.push(DecodedProcess {
                process: row.owner,
                usage: row.usage,
                attribution: row.attribution,
            });
        }
        for row in coalitions.iter().filter(|row| row.second == second) {
            file.coalition_rows.push(DecodedCoalition {
                coalition: row.owner,
                usage: row.usage,
            });
        }
        for (_, event) in events
            .iter()
            .filter(|(event_second, _)| *event_second == second)
        {
            file.events.push(*event);
        }
        decoded.processes = processes_start..u32_from_usize(file.process_rows.len());
        decoded.coalitions = coalitions_start..u32_from_usize(file.coalition_rows.len());
        decoded.events = events_start..u32_from_usize(file.events.len());
    }
    Ok(())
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
