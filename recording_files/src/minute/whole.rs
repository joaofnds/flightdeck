//! Reads a whole minute file back into the shape an open file's reader gives, for a hold of any
//! of its seconds and for tests that compare a seal with what it sealed.
use super::{PROCESS_FIELDS, SPANS, ids, minute_offset};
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
        file.clear();
        file.run = self.header.run;
        file.part = self.header.part;
        file.wall_minute = self.header.wall_minute;
        file.boot = self.header.boot;
        file.retention_offset_ns = self.header.retention_offset_ns;
        file.facts.extend_from_slice(&self.header.facts);
        self.seconds_read(source, file)?;
        self.programs_read(source, file)?;
        self.processes_read(source, file)?;
        self.coalitions_and_labels_read(source, file)?;
        self.machine_read(source, file)?;
        let process_rows = self.owner_rows::<PROCESS_READINGS>(source, file, false)?;
        let coalition_rows = self.owner_rows::<COALITION_READINGS>(source, file, true)?;
        let events = self.events_read(source, file)?;
        rows_into_seconds(file, process_rows, coalition_rows, &events).map_err(ReadError::from)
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
                .seconds
                .last()
                .is_none_or(|last| tick.tick > last.tick.tick && tick.wall_ns >= last.tick.wall_ns);
            if !in_minute || !later || offset != minute_offset(tick.wall_ns) {
                return Err(ReadError::Refused);
            }
            let span = &mut spans[usize::try_from(offset / 10).map_err(|_| Refusal)?];
            *span = span.strict_add(1);
            file.seconds.push(DecodedSecond {
                tick,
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
            let executable_name =
                name_read(&mut cursor, &mut file.program_text, PROGRAM_TEXT_BYTES_MAX)?;
            let app_path = match cursor.unsigned()? {
                0 => None,
                1 => Some(name_read(
                    &mut cursor,
                    &mut file.program_text,
                    PROGRAM_TEXT_BYTES_MAX,
                )?),
                _ => return Err(ReadError::Refused),
            };
            file.programs.push(FileProgram {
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
        let programs = file.programs.len();
        let (entry, bytes) = self.column(source, ids::PROCESSES)?;
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values % PROCESS_FIELDS != 0 || values / PROCESS_FIELDS > PROCESS_ROWS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for _process in 0..values / PROCESS_FIELDS {
            let identity = ProcessIdentity {
                pid: cursor.signed_i32()?,
                unique_id: cursor.signed()?.cast_unsigned(),
                pid_version: cursor.signed_i32()?,
                start_awake_ns: cursor.signed()?.cast_unsigned(),
            };
            let reference = usize::try_from(cursor.signed()?).map_err(|_| Refusal)?;
            if reference > programs {
                return Err(ReadError::Refused);
            }
            let program = reference.checked_sub(1).map(u32_from_usize);
            file.processes.push(FileProcess { identity, program });
        }
        if cursor.is_empty() {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn coalitions_and_labels_read(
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
            file.coalitions.push(cursor.unsigned()?);
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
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
            let text = name_read(&mut cursor, &mut file.label_text, LABEL_TEXT_BYTES_MAX)?;
            file.labels.push(Label {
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
    fn machine_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        let seconds = file.seconds.len();
        let entries: Vec<u64> = self
            .columns
            .entries()
            .iter()
            .map(|entry| entry.id)
            .filter(|id| id >> 56 == ids::MACHINE >> 56)
            .collect();
        let mut values = Vec::new();
        for id in entries {
            let series = Series {
                reading: u16::try_from((id >> 32) & 0xFFFF).map_err(|_| Refusal)?,
                instance: u32::try_from(id & 0xFFFF_FFFF).map_err(|_| Refusal)?,
            };
            let (entry, bytes) = self.column(source, id)?;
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
            if !cursor.is_empty() || values.len() > SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX {
                return Err(ReadError::Refused);
            }
        }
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
        Ok(())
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
                file.coalitions.len(),
                ids::COALITION_PRESENCE,
                COALITION_ROWS_MAX,
            )
        } else {
            (
                file.processes.len(),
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
        for reading in 0..READINGS {
            self.reading_read(source, &mut rows, reading, coalitions)?;
        }
        if !coalitions {
            self.attribution_read(source, &mut rows)?;
        }
        Ok(rows)
    }

    fn reading_read<const READINGS: usize>(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        rows: &mut [OwnerRow<READINGS>],
        reading: usize,
        coalitions: bool,
    ) -> Result<(), ReadError> {
        let (absences, values) = if coalitions {
            (
                ids::coalition_absences(reading),
                ids::coalition_values(reading),
            )
        } else {
            (ids::process_absences(reading), ids::process_values(reading))
        };
        let (entry, bytes) = self.column(source, absences)?;
        let mut cursor = Cursor::new(bytes);
        let pairs = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if pairs % 2 != 0 || pairs / 2 > rows.len() {
            return Err(ReadError::Refused);
        }
        let mut last = None;
        for _absence in 0..pairs / 2 {
            let place = cursor.index(rows.len())?;
            if last.is_some_and(|last| place <= last) {
                return Err(ReadError::Refused);
            }
            last = Some(place);
            let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
            let absence = Absence::from_code(code).ok_or(Refusal)?;
            rows[place].usage.withhold(reading, absence);
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        let gauge = !coalitions && reading >= PROCESS_GAUGE_FIRST;
        let (entry, bytes) = self.column(source, values)?;
        let present = rows.len().checked_sub(pairs / 2).ok_or(Refusal)?;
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
        let mut last = None;
        for _row in 0..pairs / 2 {
            let place = cursor.index(rows.len())?;
            if last.is_some_and(|last| place <= last) {
                return Err(ReadError::Refused);
            }
            last = Some(place);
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
        let (seconds, processes) = (file.seconds.len(), file.processes.len());
        let (entry, bytes) = self.column(source, ids::EVENTS)?;
        let values = usize::try_from(entry.value_count).map_err(|_| Refusal)?;
        if values % 6 != 0 || values / 6 > EVENTS_MAX {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut events = Vec::with_capacity(values / 6);
        for _event in 0..values / 6 {
            let second = u32::try_from(cursor.index(seconds)?).map_err(|_| Refusal)?;
            if events.last().is_some_and(|(last, _)| second < *last) {
                return Err(ReadError::Refused);
            }
            let event = DecodedEvent {
                number: cursor.unsigned()?,
                kind: u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?,
                process: u32::try_from(cursor.index(processes)?).map_err(|_| Refusal)?,
                coalition: cursor.unsigned()?,
                noticed: u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?,
            };
            events.push((second, event));
        }
        if cursor.is_empty() {
            Ok(events)
        } else {
            Err(ReadError::Refused)
        }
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
