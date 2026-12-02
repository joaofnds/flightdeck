//! Reads an open file back, record by record, for recovery and for the seal. It stops at the
//! first record that fails a check, and drops the second that record belonged to, so everything
//! it gives back is whole (docs/recording-format.md, The open file, Recovery).
use std::ops::Range;

use super::{
    FORMAT_VERSION, GaugeTable, Gauges, ITEM_COALITION, ITEM_COALITION_ROW, ITEM_EVENT, ITEM_LABEL,
    ITEM_MACHINE, ITEM_PROCESS, ITEM_PROCESS_ROW, ITEM_PROGRAM, ITEM_TICK, OPEN_MAGIC, PIECE_LAST,
    RECORD_HEADER, RECORD_PIECE, STATE_ATTRIBUTION, STATE_IDLE,
};
use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, FACTS_BYTES_MAX, LABEL_TEXT_BYTES_MAX, LABELS_MAX,
    MACHINE_VALUES_PER_SECOND_MAX, NAME_BYTES_MAX, PIECE_RAW_BYTES_MAX, PIECES_MAX,
    PROCESS_ROWS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX, RECORD_FIELDS_BYTES, RECORD_HEAD_BYTES,
    RECORD_LENGTH_MAX, SECOND_COALITIONS_MAX, SECOND_EVENTS_MAX, SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::compression::Decompressor;
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};
use crate::crc::crc32c;
use crate::read_at::ReadAt;
use crate::second::{
    Absence, Attribution, COALITION_READINGS, Label, MachineValue, PROCESS_GAUGE_FIRST,
    PROCESS_GAUGES, PROCESS_READINGS, ProcessIdentity, Series, Tick, Usage,
};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

/// The most gauge changes one second can undo: a reset for each process it names first and a
/// change for each of its rows.
const GAUGE_UNDO_MAX: usize = 2 * SECOND_PROCESSES_MAX + SECOND_EVENTS_MAX;

/// The nanoseconds of a wall minute.
const MINUTE_NS: u64 = 60_000_000_000;

/// A program of a file's table: its executable's name and its bundle's path, as ranges of the
/// file's program text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileProgram {
    pub executable_name: Range<u32>,
    pub app_path: Option<Range<u32>>,
}

/// A process of a file's table, and its program, none where the program was left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileProcess {
    pub identity: ProcessIdentity,
    pub program: Option<u32>,
}

/// A second of a file, and the ranges of its rows in the file's lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedSecond {
    pub tick: Tick,
    pub machine: Range<u32>,
    pub processes: Range<u32>,
    pub coalitions: Range<u32>,
    pub events: Range<u32>,
}

/// A process row, its gauges as read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedProcess {
    pub process: u32,
    pub usage: Usage<PROCESS_READINGS>,
    pub attribution: Attribution,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedCoalition {
    pub coalition: u32,
    pub usage: Usage<COALITION_READINGS>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedEvent {
    pub number: u64,
    pub kind: u8,
    pub process: u32,
    pub coalition: u64,
    pub noticed: u8,
}

/// Everything an open file holds, in lists with room for the format's bounds, so a seal that
/// reads into it again and again allocates nothing after the first.
pub struct DecodedFile {
    pub run: [u8; 16],
    pub part: u32,
    pub wall_minute: u64,
    pub boot: u128,
    pub retention_offset_ns: i64,
    pub facts: Vec<u8>,
    pub programs: Vec<FileProgram>,
    pub program_text: Vec<u8>,
    pub processes: Vec<FileProcess>,
    pub coalitions: Vec<u64>,
    pub labels: Vec<Label>,
    pub label_text: Vec<u8>,
    pub seconds: Vec<DecodedSecond>,
    pub machine: Vec<MachineValue>,
    pub process_rows: Vec<DecodedProcess>,
    pub coalition_rows: Vec<DecodedCoalition>,
    pub events: Vec<DecodedEvent>,
    gauges: GaugeTable,
    gauges_since_mark: Vec<(u32, Gauges)>,
}

/// What a read of an open file found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recovered {
    /// Whether the header record was whole, without which the file holds nothing.
    pub header: bool,
    /// The bytes of the whole records the read kept.
    pub whole_length: u64,
    /// Whether the read stopped at a record that failed a check, rather than at the file's end.
    pub stopped_early: bool,
    /// How a read of the file failed, where it stopped there rather than at a record that
    /// failed a check, so a seal tries again later rather than cut the minute at a torn tail.
    pub unreadable: Option<std::io::ErrorKind>,
}

impl DecodedFile {
    #[must_use]
    pub fn new() -> Self {
        Self {
            run: [0; 16],
            part: 0,
            wall_minute: 0,
            boot: 0,
            retention_offset_ns: 0,
            facts: Vec::with_capacity(FACTS_BYTES_MAX),
            programs: Vec::with_capacity(PROGRAMS_MAX),
            program_text: Vec::with_capacity(PROGRAM_TEXT_BYTES_MAX),
            processes: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalitions: Vec::with_capacity(COALITION_ROWS_MAX),
            labels: Vec::with_capacity(LABELS_MAX),
            label_text: Vec::with_capacity(LABEL_TEXT_BYTES_MAX),
            seconds: Vec::with_capacity(SECONDS_MAX),
            machine: Vec::with_capacity(SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX),
            process_rows: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalition_rows: Vec::with_capacity(COALITION_ROWS_MAX),
            events: Vec::with_capacity(EVENTS_MAX),
            gauges: GaugeTable::new(PROCESS_ROWS_MAX),
            gauges_since_mark: Vec::with_capacity(GAUGE_UNDO_MAX),
        }
    }

    /// What the file's header names.
    #[must_use]
    pub fn identity(&self) -> OpenIdentity {
        OpenIdentity {
            run: self.run,
            part: self.part,
            wall_minute: self.wall_minute,
            boot: self.boot,
        }
    }

    pub fn clear(&mut self) {
        self.facts.clear();
        self.programs.clear();
        self.program_text.clear();
        self.processes.clear();
        self.coalitions.clear();
        self.labels.clear();
        self.label_text.clear();
        self.seconds.clear();
        self.machine.clear();
        self.process_rows.clear();
        self.coalition_rows.clear();
        self.events.clear();
        self.gauges_since_mark.clear();
    }

    #[must_use]
    pub fn text<'text>(text: &'text [u8], range: &Range<u32>) -> &'text [u8] {
        &text[usize_from_u32(range.start)..usize_from_u32(range.end)]
    }

    fn lengths(&self) -> Lengths {
        Lengths {
            programs: self.programs.len(),
            program_text: self.program_text.len(),
            processes: self.processes.len(),
            coalitions: self.coalitions.len(),
            labels: self.labels.len(),
            label_text: self.label_text.len(),
            seconds: self.seconds.len(),
            machine: self.machine.len(),
            process_rows: self.process_rows.len(),
            coalition_rows: self.coalition_rows.len(),
            events: self.events.len(),
        }
    }

    /// Drops what came after `lengths`, the second a failed record belonged to.
    fn truncate(&mut self, lengths: Lengths) {
        self.programs.truncate(lengths.programs);
        self.program_text.truncate(lengths.program_text);
        self.processes.truncate(lengths.processes);
        self.coalitions.truncate(lengths.coalitions);
        self.labels.truncate(lengths.labels);
        self.label_text.truncate(lengths.label_text);
        self.seconds.truncate(lengths.seconds);
        self.machine.truncate(lengths.machine);
        self.process_rows.truncate(lengths.process_rows);
        self.coalition_rows.truncate(lengths.coalition_rows);
        self.events.truncate(lengths.events);
        while let Some((process, gauges)) = self.gauges_since_mark.pop() {
            self.gauges.set(process, gauges);
        }
    }
}

impl Default for DecodedFile {
    fn default() -> Self {
        Self::new()
    }
}

/// The lengths of a decoded file's lists where a second starts.
#[derive(Clone, Copy)]
struct Lengths {
    programs: usize,
    program_text: usize,
    processes: usize,
    coalitions: usize,
    labels: usize,
    label_text: usize,
    seconds: usize,
    machine: usize,
    process_rows: usize,
    coalition_rows: usize,
    events: usize,
}

/// Pushes `item` where `list` holds fewer than `bound`, so a crafted file can grow no list past
/// the room it was given.
fn push<T>(list: &mut Vec<T>, item: T, bound: usize) -> Result<(), Refusal> {
    if list.len() < bound {
        list.push(item);
        Ok(())
    } else {
        Err(Refusal)
    }
}

/// Reads open files through buffers it takes once.
pub struct OpenFileReader {
    decompressor: Decompressor,
    record: Vec<u8>,
    piece: Vec<u8>,
}

/// Where a second stands while its pieces are read.
struct SecondState {
    lengths: Lengths,
    next_piece: usize,
    tick_seen: bool,
}

impl OpenFileReader {
    #[must_use]
    pub fn new() -> Self {
        Self {
            decompressor: Decompressor::new(),
            record: vec![0; RECORD_HEAD_BYTES + RECORD_LENGTH_MAX],
            piece: vec![0; PIECE_RAW_BYTES_MAX],
        }
    }

    /// Reads `source` into `file`, which it clears first, and keeps each second whose records are
    /// all whole, up to the first record that fails a check.
    pub fn read(&mut self, source: &(impl ReadAt + ?Sized), file: &mut DecodedFile) -> Recovered {
        file.clear();
        let mut recovered = Recovered {
            header: false,
            whole_length: 0,
            stopped_early: false,
            unreadable: None,
        };
        let length = match source.length() {
            Ok(length) => length,
            Err(error) => {
                recovered.stopped_early = true;
                recovered.unreadable = Some(error.kind());
                return recovered;
            }
        };
        let records_max = 1 + SECONDS_MAX * PIECES_MAX;
        let mut offset = 0;
        let mut state = Self::second_start(file);
        for record in 0..records_max {
            if offset == length {
                return recovered;
            }
            let (kind, piece, raw) = match self.record_read(source, offset, length) {
                Ok(record) => record,
                Err(ReadError::Refused) => break,
                Err(ReadError::Unreadable(kind)) => {
                    recovered.unreadable = Some(kind);
                    break;
                }
            };
            // A record that read is within the file, so its end is too.
            offset = offset.strict_add(u64_from_usize(
                RECORD_HEAD_BYTES.strict_add(self.record_length()),
            ));
            let read = if record == 0 {
                self.header_read(kind, raw, file)
            } else {
                self.piece_read(kind, piece, raw, file, &mut state)
            };
            match read {
                Ok(()) if record == 0 => {
                    recovered.header = true;
                    recovered.whole_length = offset;
                }
                Ok(()) if piece & PIECE_LAST != 0 => {
                    recovered.whole_length = offset;
                    state = Self::second_start(file);
                }
                Ok(()) => {}
                Err(Refusal) => break,
            }
        }
        file.truncate(state.lengths);
        recovered.stopped_early = true;
        recovered
    }

    fn second_start(file: &mut DecodedFile) -> SecondState {
        file.gauges_since_mark.clear();
        SecondState {
            lengths: file.lengths(),
            next_piece: 0,
            tick_seen: false,
        }
    }

    /// The length field of the record in the buffer.
    fn record_length(&self) -> usize {
        let field = [
            self.record[0],
            self.record[1],
            self.record[2],
            self.record[3],
        ];
        usize_from_u32(u32::from_le_bytes(field))
    }

    /// Reads the record at `offset`, checks its length and CRC, and decompresses its piece into
    /// the piece buffer. Returns its kind, its piece byte and its raw length.
    fn record_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        offset: u64,
        length: u64,
    ) -> Result<(u8, u8, usize), ReadError> {
        let head = &mut self.record[..RECORD_HEAD_BYTES];
        source
            .read_exact_at(head, offset)
            .map_err(|error| ReadError::of(&error))?;
        let body = self.record_length();
        let fields = [
            self.record[4],
            self.record[5],
            self.record[6],
            self.record[7],
        ];
        let crc = u32::from_le_bytes(fields);
        let end = offset
            .checked_add(u64_from_usize(RECORD_HEAD_BYTES.strict_add(body)))
            .ok_or(Refusal)?;
        if body <= RECORD_FIELDS_BYTES || body > RECORD_LENGTH_MAX {
            return Err(ReadError::Refused);
        }
        if end > length {
            return Err(ReadError::Refused);
        }
        let stored = &mut self.record[RECORD_HEAD_BYTES..RECORD_HEAD_BYTES.strict_add(body)];
        source
            .read_exact_at(stored, offset.checked_add(8).ok_or(Refusal)?)
            .map_err(|error| ReadError::of(&error))?;
        if crc32c(stored) != crc {
            return Err(ReadError::Refused);
        }
        let (kind, piece) = (stored[0], stored[1]);
        let raw = u32::from_le_bytes([stored[2], stored[3], stored[4], stored[5]]);
        let raw = usize::try_from(raw).map_err(|_| Refusal)?;
        if raw > PIECE_RAW_BYTES_MAX {
            return Err(ReadError::Refused);
        }
        let frame = &stored[RECORD_FIELDS_BYTES..];
        self.decompressor
            .decompress(frame, &mut self.piece[..raw])?;
        Ok((kind, piece, raw))
    }
}

/// What an open file's header names: the minute, the run and its part, and the boot the run
/// read in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenIdentity {
    pub run: [u8; 16],
    pub part: u32,
    pub wall_minute: u64,
    pub boot: u128,
}

/// An open file's header, less its facts.
struct HeaderFields {
    identity: OpenIdentity,
    retention_offset_ns: i64,
}

/// Parses the header record `piece` of kind `kind`, giving its fields and its facts.
fn header_parse(kind: u8, piece: &[u8]) -> Result<(HeaderFields, &[u8]), Refusal> {
    if kind != RECORD_HEADER {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(piece);
    if cursor.take(OPEN_MAGIC.len())? != OPEN_MAGIC {
        return Err(Refusal);
    }
    if cursor.unsigned()? != FORMAT_VERSION {
        return Err(Refusal);
    }
    let mut run = [0; 16];
    run.copy_from_slice(cursor.take(16)?);
    let part = cursor.unsigned_u32()?;
    let wall_minute = cursor.unsigned()?;
    if wall_minute.checked_mul(MINUTE_NS).is_none() {
        return Err(Refusal);
    }
    let boot = super::boot_of(cursor.take(16)?);
    let retention_offset_ns = cursor.signed()?;
    let facts_length = cursor.index(FACTS_BYTES_MAX + 1)?;
    let facts = cursor.take(facts_length)?;
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    let fields = HeaderFields {
        identity: OpenIdentity {
            run,
            part,
            wall_minute,
            boot,
        },
        retention_offset_ns,
    };
    Ok((fields, facts))
}

impl Default for OpenFileReader {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenFileReader {
    fn header_read(&self, kind: u8, raw: usize, file: &mut DecodedFile) -> Result<(), Refusal> {
        let (header, facts) = header_parse(kind, &self.piece[..raw])?;
        let OpenIdentity {
            run,
            part,
            wall_minute,
            boot,
        } = header.identity;
        file.run = run;
        file.part = part;
        file.wall_minute = wall_minute;
        file.boot = boot;
        file.retention_offset_ns = header.retention_offset_ns;
        file.facts.extend_from_slice(facts);
        Ok(())
    }

    /// Reads only the header record of `source`, which names the file and its run, so a caller
    /// that seals the file elsewhere checks its name without decoding a second of it.
    pub fn identity(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<OpenIdentity, ReadError> {
        let length = source.length().map_err(|error| ReadError::of(&error))?;
        let (kind, _, raw) = self.record_read(source, 0, length)?;
        let (header, _) = header_parse(kind, &self.piece[..raw])?;
        Ok(header.identity)
    }

    fn piece_read(
        &self,
        kind: u8,
        piece: u8,
        raw: usize,
        file: &mut DecodedFile,
        state: &mut SecondState,
    ) -> Result<(), Refusal> {
        if kind != RECORD_PIECE || usize::from(piece & !PIECE_LAST) != state.next_piece {
            return Err(Refusal);
        }
        state.next_piece = state.next_piece.strict_add(1);
        let mut cursor = Cursor::new(&self.piece[..raw]);
        for _item in 0..raw {
            if cursor.is_empty() {
                break;
            }
            let tag = cursor.byte()?;
            if tag == ITEM_TICK {
                tick_read(&mut cursor, file, state)?;
            } else if state.tick_seen {
                item_read(tag, &mut cursor, file)?;
            } else {
                return Err(Refusal);
            }
        }
        if !cursor.is_empty() {
            return Err(Refusal);
        }
        if piece & PIECE_LAST != 0 {
            second_end(file, state)?;
        }
        Ok(())
    }
}

/// Reads a second's tick, which opens the second and must come first and once.
fn tick_read(
    cursor: &mut Cursor<'_>,
    file: &mut DecodedFile,
    state: &mut SecondState,
) -> Result<(), Refusal> {
    if state.tick_seen {
        return Err(Refusal);
    }
    state.tick_seen = true;
    let tick = cursor.unsigned()?;
    let wall_ns = cursor.unsigned()?;
    let continuous_ns = cursor.unsigned()?;
    let awake_ns = cursor.unsigned()?;
    let elapsed_ns = match cursor.byte()? {
        0 => None,
        1 => Some(cursor.unsigned()?),
        _ => return Err(Refusal),
    };
    let sources = cursor.byte()?;
    if wall_ns / MINUTE_NS != file.wall_minute {
        return Err(Refusal);
    }
    if let Some(previous) = file.seconds.last() {
        if tick <= previous.tick.tick {
            return Err(Refusal);
        }
    }
    let lengths = file.lengths();
    let second = DecodedSecond {
        tick: Tick {
            tick,
            wall_ns,
            continuous_ns,
            awake_ns,
            elapsed_ns,
            sources,
        },
        machine: u32_from_usize(lengths.machine)..u32_from_usize(lengths.machine),
        processes: u32_from_usize(lengths.process_rows)..u32_from_usize(lengths.process_rows),
        coalitions: u32_from_usize(lengths.coalition_rows)..u32_from_usize(lengths.coalition_rows),
        events: u32_from_usize(lengths.events)..u32_from_usize(lengths.events),
    };
    push(&mut file.seconds, second, SECONDS_MAX)
}

/// Closes a second: its ranges end where its rows do, and each kind of row is within a
/// second's bound.
fn second_end(file: &mut DecodedFile, state: &SecondState) -> Result<(), Refusal> {
    if !state.tick_seen {
        return Err(Refusal);
    }
    let lengths = file.lengths();
    let Some(second) = file.seconds.last_mut() else {
        return Err(Refusal);
    };
    let within =
        |start: u32, end: usize, bound: usize| end.strict_sub(usize_from_u32(start)) <= bound;
    if !within(
        second.machine.start,
        lengths.machine,
        MACHINE_VALUES_PER_SECOND_MAX,
    ) || !within(
        second.processes.start,
        lengths.process_rows,
        SECOND_PROCESSES_MAX,
    ) || !within(
        second.coalitions.start,
        lengths.coalition_rows,
        SECOND_COALITIONS_MAX,
    ) || !within(second.events.start, lengths.events, SECOND_EVENTS_MAX)
    {
        return Err(Refusal);
    }
    second.machine.end = u32_from_usize(lengths.machine);
    second.processes.end = u32_from_usize(lengths.process_rows);
    second.coalitions.end = u32_from_usize(lengths.coalition_rows);
    second.events.end = u32_from_usize(lengths.events);
    Ok(())
}

/// Reads one item of a second after its tick.
fn item_read(tag: u8, cursor: &mut Cursor<'_>, file: &mut DecodedFile) -> Result<(), Refusal> {
    match tag {
        ITEM_PROGRAM => program_read(cursor, file),
        ITEM_PROCESS => process_read(cursor, file),
        ITEM_COALITION => {
            let coalition = cursor.unsigned()?;
            push(&mut file.coalitions, coalition, COALITION_ROWS_MAX)
        }
        ITEM_LABEL => {
            let series = series_read(cursor)?;
            let label_number = cursor.unsigned()?;
            let text = name_read(cursor, &mut file.label_text, LABEL_TEXT_BYTES_MAX)?;
            let label = Label {
                series,
                number: label_number,
                text,
            };
            push(&mut file.labels, label, LABELS_MAX)
        }
        ITEM_MACHINE => {
            let series = series_read(cursor)?;
            let value = cursor.signed()?;
            let bound = SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX;
            push(&mut file.machine, MachineValue { series, value }, bound)
        }
        ITEM_PROCESS_ROW => process_row_read(cursor, file),
        ITEM_COALITION_ROW => {
            let coalition = u32_from_usize(cursor.index(file.coalitions.len())?);
            let (usage, _attribution) =
                usage_read::<COALITION_READINGS>(cursor, COALITION_READINGS)?;
            let row = DecodedCoalition { coalition, usage };
            push(&mut file.coalition_rows, row, COALITION_ROWS_MAX)
        }
        ITEM_EVENT => {
            let event = DecodedEvent {
                number: cursor.unsigned()?,
                kind: cursor.byte()?,
                process: u32_from_usize(cursor.index(file.processes.len())?),
                coalition: cursor.unsigned()?,
                noticed: cursor.byte()?,
            };
            push(&mut file.events, event, EVENTS_MAX)
        }
        _ => Err(Refusal),
    }
}

fn process_read(cursor: &mut Cursor<'_>, file: &mut DecodedFile) -> Result<(), Refusal> {
    let identity = ProcessIdentity {
        pid: cursor.signed_i32()?,
        unique_id: cursor.unsigned()?,
        pid_version: cursor.signed_i32()?,
        start_awake_ns: cursor.unsigned()?,
    };
    let program = match cursor.index(file.programs.len().strict_add(1))? {
        0 => None,
        reference => Some(u32_from_usize(reference.strict_sub(1))),
    };
    let process = u32_from_usize(file.processes.len());
    push(
        &mut file.processes,
        FileProcess { identity, program },
        PROCESS_ROWS_MAX,
    )?;
    let prior = file.gauges.get(process);
    push(
        &mut file.gauges_since_mark,
        (process, prior),
        GAUGE_UNDO_MAX,
    )?;
    file.gauges.set(process, Gauges::default());
    Ok(())
}

fn program_read(cursor: &mut Cursor<'_>, file: &mut DecodedFile) -> Result<(), Refusal> {
    let executable_name = name_read(cursor, &mut file.program_text, PROGRAM_TEXT_BYTES_MAX)?;
    let app_path = match cursor.byte()? {
        0 => None,
        1 => Some(name_read(
            cursor,
            &mut file.program_text,
            PROGRAM_TEXT_BYTES_MAX,
        )?),
        _ => return Err(Refusal),
    };
    let program = FileProgram {
        executable_name,
        app_path,
    };
    push(&mut file.programs, program, PROGRAMS_MAX)
}

fn process_row_read(cursor: &mut Cursor<'_>, file: &mut DecodedFile) -> Result<(), Refusal> {
    let process = u32_from_usize(cursor.index(file.processes.len())?);
    let (mut usage, attribution) = usage_read::<PROCESS_READINGS>(cursor, PROCESS_GAUGE_FIRST)?;
    let prior = file.gauges.get(process);
    let mut next = prior;
    for gauge in 0..PROCESS_GAUGES {
        let reading = PROCESS_GAUGE_FIRST.strict_add(gauge);
        if usage.has(reading) {
            if prior.known & (1 << gauge) != 0 {
                let value = prior.values[gauge].checked_add(usage.values[reading]);
                usage.values[reading] = value.ok_or(Refusal)?;
            }
            next.values[gauge] = usage.values[reading];
            next.known |= 1 << gauge;
        }
    }
    push(
        &mut file.gauges_since_mark,
        (process, prior),
        GAUGE_UNDO_MAX,
    )?;
    file.gauges.set(process, next);
    let row = DecodedProcess {
        process,
        usage,
        attribution,
    };
    push(&mut file.process_rows, row, PROCESS_ROWS_MAX)
}

/// Reads a row's readings as `usage_encode` wrote them.
fn usage_read<const READINGS: usize>(
    cursor: &mut Cursor<'_>,
    counters_end: usize,
) -> Result<(Usage<READINGS>, Attribution), Refusal> {
    let state = cursor.byte()?;
    if state & !(STATE_IDLE | STATE_ATTRIBUTION) != 0 {
        return Err(Refusal);
    }
    let attribution = Attribution::from_code(state & STATE_ATTRIBUTION).ok_or(Refusal)?;
    let all = (1_u32 << READINGS).strict_sub(1);
    let mut usage = Usage::read([0; READINGS]);
    if state & STATE_IDLE != 0 {
        return Ok((usage, attribution));
    }
    usage.present = cursor.unsigned_u32()?;
    if usage.present & !all != 0 {
        return Err(Refusal);
    }
    for reading in 0..READINGS {
        if usage.has(reading) {
            usage.values[reading] = if reading < counters_end {
                i64::try_from(cursor.unsigned()?).map_err(|_| Refusal)?
            } else {
                cursor.signed()?
            };
        }
    }
    for reading in 0..READINGS {
        if !usage.has(reading) {
            usage.absences[reading] = Some(Absence::from_code(cursor.byte()?).ok_or(Refusal)?);
        }
    }
    Ok((usage, attribution))
}

fn series_read(cursor: &mut Cursor<'_>) -> Result<Series, Refusal> {
    let reading = u16::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
    let instance = cursor.unsigned_u32()?;
    Ok(Series { reading, instance })
}

/// Reads a name into `text`, within the name's bound and the text's, and returns its range.
fn name_read(
    cursor: &mut Cursor<'_>,
    text: &mut Vec<u8>,
    text_max: usize,
) -> Result<Range<u32>, Refusal> {
    let length = cursor.index(NAME_BYTES_MAX + 1)?;
    let start = text.len();
    if start.strict_add(length) > text_max {
        return Err(Refusal);
    }
    text.extend_from_slice(cursor.take(length)?);
    Ok(u32_from_usize(start)..u32_from_usize(text.len()))
}
