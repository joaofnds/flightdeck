//! Reads an open file back, record by record, for recovery and for the seal. It stops at the
//! first record that fails a check, and drops the second that record belonged to, so everything
//! it gives back is whole (docs/recording-format.md, The open file, Recovery). It hands each item
//! to a visitor in the file's order: a decoded file keeps them all, a file's tables keep its
//! header, tables and ticks, and a seal takes what one pass over the file needs.
use std::ops::Range;

use super::{
    FORMAT_VERSION, FORMAT_VERSION_NO_FASTEST, FORMAT_VERSION_NO_FOOTPRINTS,
    FORMAT_VERSION_NO_NETWORK, FORMAT_VERSION_NO_STARTERS, GaugeTable, Gauges, ITEM_COALITION,
    ITEM_COALITION_NAMED, ITEM_COALITION_ROW, ITEM_EVENT, ITEM_EXIT, ITEM_LABEL, ITEM_MACHINE,
    ITEM_NETWORK, ITEM_PROCESS, ITEM_PROCESS_ROW, ITEM_PROGRAM, ITEM_STARTER, ITEM_TICK,
    OPEN_MAGIC, OpenHeader, PIECE_LAST, RECORD_HEADER, RECORD_PIECE, Rows, STATE_ATTRIBUTION,
    STATE_IDLE,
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
    Absence, Attribution, COALITION_CPU_NS, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES,
    COALITION_NETWORK_RECEIVED_BYTES, COALITION_READINGS, FASTEST_NS, Label, MachineValue,
    NetworkBytes, NetworkRow, PROCESS_GAUGE_FIRST, PROCESS_GAUGES, PROCESS_READINGS,
    PROCESS_READINGS_NO_NETWORK, ProcessIdentity, SYSTEM_NS, Series, Tick, USER_NS, Usage,
    coalition_gauge, process_gauge,
};
use crate::varint::Cursor;
use crate::{ReadError, Refusal};

/// The nanoseconds of a wall minute.
pub(super) const MINUTE_NS: u64 = 60_000_000_000;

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

/// The program that started a process, each by its number in the file. A later one of a process
/// takes the place of an earlier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStarter {
    pub process: u32,
    pub program: u32,
}

/// A coalition of a file's table, and the program whose App its totals count for, none where
/// they count for no App.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileCoalition {
    pub id: u64,
    pub program: Option<u32>,
}

/// The ranges of a second's rows in a decoded file's lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedSecond {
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
    /// None for exits without evidence and for all starts and execs.
    pub exit: Option<crate::exit::ExitEvidence>,
    pub number: u64,
    pub kind: u8,
    pub process: u32,
    pub coalition: u64,
    pub noticed: u8,
}

impl DecodedEvent {
    pub(crate) fn check_exit(&self, tables: &OpenTables, tick: u64) -> Result<(), Refusal> {
        let Some(exit) = &self.exit else {
            return Ok(());
        };

        if self.kind != 3 || self.coalition != 0 {
            return Err(Refusal);
        }

        let process = tables
            .processes
            .get(usize_from_u32(self.process))
            .ok_or(Refusal)?;
        exit.check_event(
            &process.identity,
            process.program.is_some(),
            tick,
            self.noticed,
        )
    }
}

/// An open file's header, its tables and the tick of each whole second, in lists with room for
/// the format's bounds: what a seal reads whole before it reads the seconds' rows in passes, and
/// holds no row.
pub struct OpenTables {
    pub run: [u8; 16],
    pub part: u32,
    pub wall_minute: u64,
    pub boot: u128,
    pub retention_offset_ns: i64,
    pub facts: Vec<u8>,
    pub programs: Vec<FileProgram>,
    pub program_text: Rows<u8>,
    pub processes: Rows<FileProcess>,
    pub starters: Rows<FileStarter>,
    pub coalitions: Vec<FileCoalition>,
    pub labels: Vec<Label>,
    pub label_text: Vec<u8>,
    pub ticks: Vec<Tick>,
    /// The bytes of the whole records the read that filled the tables kept, which the seal's
    /// passes read again.
    pub(crate) whole_length: u64,
    /// The lengths of the lists where the last whole second ended, which a read that stops at a
    /// record that failed a check cuts the lists back to.
    whole: TableLengths,
}

/// Everything an open file holds: its tables, and each whole second's rows, in lists with room
/// for the format's bounds, so a read into it again and again allocates nothing after the first.
/// The seconds are the tables' ticks, one for one.
pub struct DecodedFile {
    pub tables: OpenTables,
    pub seconds: Vec<DecodedSecond>,
    pub machine: Vec<MachineValue>,
    pub process_rows: Rows<DecodedProcess>,
    pub network: Vec<NetworkRow>,
    pub coalition_rows: Rows<DecodedCoalition>,
    pub events: Rows<DecodedEvent>,
    keep_events: bool,
    /// The lengths of the row lists where the last whole second ended, as the tables keep theirs.
    whole: RowLengths,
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

impl OpenTables {
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(std::convert::identity)
    }

    pub(crate) fn for_sealing() -> std::io::Result<Self> {
        Ok(Self::with_rows(
            std::convert::identity,
            Rows::mapped(PROGRAM_TEXT_BYTES_MAX)?,
            Rows::mapped(PROCESS_ROWS_MAX)?,
            Rows::mapped(PROCESS_ROWS_MAX)?,
        ))
    }

    pub(crate) fn release(&mut self) -> [std::io::Result<()>; 3] {
        self.clear();
        [
            self.program_text.release(),
            self.processes.release(),
            self.starters.release(),
        ]
    }

    fn with_capacity(capacity: fn(usize) -> usize) -> Self {
        Self::with_rows(
            capacity,
            Rows::with_capacity(capacity(PROGRAM_TEXT_BYTES_MAX)),
            Rows::with_capacity(capacity(PROCESS_ROWS_MAX)),
            // Grown as a file names them, since a chart holds the tables of several files.
            Rows::new(),
        )
    }

    fn with_rows(
        capacity: fn(usize) -> usize,
        program_text: Rows<u8>,
        processes: Rows<FileProcess>,
        starters: Rows<FileStarter>,
    ) -> Self {
        Self {
            run: [0; 16],
            part: 0,
            wall_minute: 0,
            boot: 0,
            retention_offset_ns: 0,
            facts: Vec::with_capacity(capacity(FACTS_BYTES_MAX)),
            programs: Vec::with_capacity(capacity(PROGRAMS_MAX)),
            program_text,
            processes,
            starters,
            coalitions: Vec::with_capacity(capacity(COALITION_ROWS_MAX)),
            labels: Vec::with_capacity(capacity(LABELS_MAX)),
            label_text: Vec::with_capacity(capacity(LABEL_TEXT_BYTES_MAX)),
            ticks: Vec::with_capacity(capacity(SECONDS_MAX)),
            whole_length: 0,
            whole: TableLengths::default(),
        }
    }

    pub fn clear(&mut self) {
        self.facts.clear();
        self.programs.clear();
        self.program_text.clear();
        self.processes.clear();
        self.starters.clear();
        self.coalitions.clear();
        self.labels.clear();
        self.label_text.clear();
        self.ticks.clear();
        self.whole_length = 0;
        self.whole = TableLengths::default();
    }

    fn lengths(&self) -> TableLengths {
        TableLengths {
            programs: self.programs.len(),
            program_text: self.program_text.len(),
            processes: self.processes.len(),
            starters: self.starters.len(),
            coalitions: self.coalitions.len(),
            labels: self.labels.len(),
            label_text: self.label_text.len(),
            ticks: self.ticks.len(),
        }
    }

    /// Drops what came after the last whole second, the second a failed record belonged to.
    fn whole_keep(&mut self) {
        let lengths = self.whole;
        self.programs.truncate(lengths.programs);
        self.program_text.truncate(lengths.program_text);
        self.processes.truncate(lengths.processes);
        self.starters.truncate(lengths.starters);
        self.coalitions.truncate(lengths.coalitions);
        self.labels.truncate(lengths.labels);
        self.label_text.truncate(lengths.label_text);
        self.ticks.truncate(lengths.ticks);
    }
}

impl Default for OpenTables {
    fn default() -> Self {
        Self::new()
    }
}

impl DecodedFile {
    /// The payload of the three fixed row mappings for one file.
    pub(crate) const RECOVERY_ROW_BYTES: usize = PROCESS_ROWS_MAX * size_of::<DecodedProcess>()
        + COALITION_ROWS_MAX * size_of::<DecodedCoalition>()
        + EVENTS_MAX * size_of::<DecodedEvent>();

    #[must_use]
    pub fn new() -> Self {
        Self {
            network: Vec::with_capacity(PROCESS_ROWS_MAX),
            events: Rows::with_capacity(EVENTS_MAX),
            keep_events: true,
            ..Self::for_readings()
        }
    }

    /// A detail query keeps a decoder across pages. Grow its lists on demand up
    /// to the same checked bounds, leaving the collector's preallocation intact.
    pub(crate) fn for_detail() -> Self {
        Self {
            tables: OpenTables::with_capacity(|_| 0),
            seconds: Vec::new(),
            machine: Vec::new(),
            process_rows: Rows::new(),
            coalition_rows: Rows::new(),
            network: Vec::new(),
            events: Rows::new(),
            keep_events: true,
            whole: RowLengths::default(),
        }
    }

    /// Startup may hold the open prefix and one minute together. Reserve the row limits
    /// without touching unused pages and return the mappings as each file drops.
    pub(crate) fn for_recovery() -> std::io::Result<Self> {
        const { assert!(2 * Self::RECOVERY_ROW_BYTES <= 118 * 1_024 * 1_024) };
        Ok(Self {
            process_rows: Rows::mapped(PROCESS_ROWS_MAX)?,
            coalition_rows: Rows::mapped(COALITION_ROWS_MAX)?,
            events: Rows::mapped(EVENTS_MAX)?,
            ..Self::for_detail()
        })
    }

    /// Charts check the entire tick but never inspect individual events.
    pub(crate) fn for_readings() -> Self {
        Self {
            tables: OpenTables::new(),
            seconds: Vec::with_capacity(SECONDS_MAX),
            machine: Vec::with_capacity(SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX),
            process_rows: Rows::with_capacity(PROCESS_ROWS_MAX),
            coalition_rows: Rows::with_capacity(COALITION_ROWS_MAX),
            network: Vec::new(),
            events: Rows::new(),
            keep_events: false,
            whole: RowLengths::default(),
        }
    }

    pub fn clear(&mut self) {
        self.tables.clear();
        self.seconds.clear();
        self.machine.clear();
        self.process_rows.clear();
        self.network.clear();
        self.coalition_rows.clear();
        self.events.clear();
        self.whole = RowLengths::default();
    }

    pub(crate) fn push_network(&mut self, row: &NetworkRow) {
        if self.keep_events {
            assert!(self.network.len() < PROCESS_ROWS_MAX);
            self.network.push(*row);
        }
    }

    #[must_use]
    pub fn text<'text>(text: &'text [u8], range: &Range<u32>) -> &'text [u8] {
        &text[usize_from_u32(range.start)..usize_from_u32(range.end)]
    }

    fn lengths(&self) -> RowLengths {
        RowLengths {
            seconds: self.seconds.len(),
            machine: self.machine.len(),
            process_rows: self.process_rows.len(),
            network: self.network.len(),
            coalition_rows: self.coalition_rows.len(),
            events: self.events.len(),
        }
    }

    /// Drops what came after the last whole second, the second a failed record belonged to.
    fn whole_keep(&mut self) {
        self.tables.whole_keep();
        let lengths = self.whole;
        self.seconds.truncate(lengths.seconds);
        self.machine.truncate(lengths.machine);
        self.process_rows.truncate(lengths.process_rows);
        self.network.truncate(lengths.network);
        self.coalition_rows.truncate(lengths.coalition_rows);
        self.events.truncate(lengths.events);
    }

    /// Sorts the whole-Mac values of each second `seconds` by series, the order a line reads them
    /// in, and keeps the first of a series a second holds twice, as a minute file's columns give
    /// them. An open file holds them in the order the collector filled them. Each second keeps
    /// its values where the file put them, so the seconds sorted before stay as they were and the
    /// lengths stay those of what the read counted.
    fn machine_sort(&mut self, seconds: Range<usize>) {
        for second in &mut self.seconds[seconds] {
            let start = usize_from_u32(second.machine.start);
            let values = &mut self.machine[start..usize_from_u32(second.machine.end)];
            // A stable sort keeps a series' values in the file's order, so the first stays first.
            values.sort_by_key(|value| value.series);
            let mut kept = 0_usize;
            for index in 0..values.len() {
                if kept > 0 && values[kept.strict_sub(1)].series == values[index].series {
                    continue;
                }
                values[kept] = values[index];
                kept = kept.strict_add(1);
            }
            second.machine.end = u32_from_usize(start.strict_add(kept));
        }
    }
}

impl Default for DecodedFile {
    fn default() -> Self {
        Self::new()
    }
}

/// The lengths of a file's table lists and ticks.
#[derive(Clone, Copy, Default)]
struct TableLengths {
    programs: usize,
    program_text: usize,
    processes: usize,
    starters: usize,
    coalitions: usize,
    labels: usize,
    label_text: usize,
    ticks: usize,
}

/// The lengths of a decoded file's row lists.
#[derive(Clone, Copy, Default)]
struct RowLengths {
    seconds: usize,
    machine: usize,
    process_rows: usize,
    network: usize,
    coalition_rows: usize,
    events: usize,
}

/// The lengths of a file's lists, as a read counts them.
#[derive(Clone, Copy, Default)]
struct Lengths {
    programs: usize,
    program_text: usize,
    processes: usize,
    starters: usize,
    coalitions: usize,
    labels: usize,
    label_text: usize,
    seconds: usize,
    machine: usize,
    process_rows: usize,
    coalition_rows: usize,
    events: usize,
}

/// What a read hands out, item by item, in the file's order. Every count and index an item names
/// is checked against the format's bounds before it is handed out, but for the bounds on a
/// second's rows of each kind, which are checked as the second ends, and each item follows the
/// identities it names, so a visitor takes only what it keeps, and passes over the rest. A
/// visitor refuses an item for a bound of its own, or where it does not fit what an earlier read
/// of the file found.
pub(crate) trait Visit {
    /// The file's header record.
    fn header(&mut self, _header: &OpenHeader<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    /// A second's tick, which opens it.
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        Ok(())
    }
    /// The file's next program.
    fn program(
        &mut self,
        _executable_name: &[u8],
        _app_path: Option<&[u8]>,
    ) -> Result<(), ReadError> {
        Ok(())
    }
    /// The file's next process, numbered from zero in the order the file names them.
    fn process(&mut self, _process: FileProcess) -> Result<(), ReadError> {
        Ok(())
    }
    /// The program that started a process the file already named.
    fn starter(&mut self, _starter: FileStarter) -> Result<(), ReadError> {
        Ok(())
    }
    /// The file's next coalition.
    fn coalition(&mut self, _coalition: FileCoalition) -> Result<(), Refusal> {
        Ok(())
    }
    /// The file's next label.
    fn label(&mut self, _series: Series, _number: u64, _text: &[u8]) -> Result<(), Refusal> {
        Ok(())
    }
    fn machine(&mut self, _value: MachineValue) -> Result<(), Refusal> {
        Ok(())
    }
    /// A process row, its gauges as read.
    fn process_row(&mut self, _row: &DecodedProcess) -> Result<(), Refusal> {
        Ok(())
    }
    /// A sparse reading indexed by the process row within this second.
    fn network(&mut self, _row: &NetworkRow) -> Result<(), Refusal> {
        Ok(())
    }
    fn coalition_row(&mut self, _row: &DecodedCoalition) -> Result<(), Refusal> {
        Ok(())
    }
    fn event(&mut self, _event: &DecodedEvent) -> Result<(), Refusal> {
        Ok(())
    }
    /// The end of a whole second.
    fn second_end(&mut self) -> Result<(), Refusal> {
        Ok(())
    }
}

/// A file's tables keep its header, tables and ticks, and pass over its rows.
impl Visit for OpenTables {
    fn header(&mut self, header: &OpenHeader<'_>) -> Result<(), Refusal> {
        self.run = header.run;
        self.part = header.part;
        self.wall_minute = header.wall_minute;
        self.boot = header.boot;
        self.retention_offset_ns = header.retention_offset_ns;
        self.facts.extend_from_slice(header.facts);
        self.whole = self.lengths();
        Ok(())
    }

    fn second(&mut self, tick: Tick) -> Result<(), Refusal> {
        self.ticks.push(tick);
        Ok(())
    }

    fn program(
        &mut self,
        executable_name: &[u8],
        app_path: Option<&[u8]>,
    ) -> Result<(), ReadError> {
        let text = &mut self.program_text;
        let bytes = executable_name
            .len()
            .strict_add(app_path.map_or(0, <[u8]>::len));
        text.prepare(text.len().strict_add(bytes))
            .map_err(|error| ReadError::Unreadable(error.kind()))?;

        let mut kept = |name: &[u8]| {
            let start = u32_from_usize(text.len());
            text.extend_from_slice(name);
            start..u32_from_usize(text.len())
        };
        let executable_name = kept(executable_name);
        let app_path = app_path.map(kept);
        self.programs.push(FileProgram {
            executable_name,
            app_path,
        });
        Ok(())
    }

    fn process(&mut self, process: FileProcess) -> Result<(), ReadError> {
        self.processes
            .prepare(self.processes.len().strict_add(1))
            .map_err(|error| ReadError::Unreadable(error.kind()))?;
        self.processes.push(process);
        Ok(())
    }

    fn starter(&mut self, starter: FileStarter) -> Result<(), ReadError> {
        self.starters
            .prepare(self.starters.len().strict_add(1))
            .map_err(|error| ReadError::Unreadable(error.kind()))?;
        self.starters.push(starter);
        Ok(())
    }

    fn coalition(&mut self, coalition: FileCoalition) -> Result<(), Refusal> {
        self.coalitions.push(coalition);
        Ok(())
    }

    fn label(&mut self, series: Series, number: u64, text: &[u8]) -> Result<(), Refusal> {
        let start = u32_from_usize(self.label_text.len());
        self.label_text.extend_from_slice(text);
        self.labels.push(Label {
            series,
            number,
            text: start..u32_from_usize(self.label_text.len()),
        });
        Ok(())
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        event.check_exit(self, self.ticks.last().ok_or(Refusal)?.tick)
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        self.whole = self.lengths();
        Ok(())
    }
}

/// A decoded file keeps every item: the header, tables and ticks in its tables, and the rows in
/// its own lists.
impl Visit for DecodedFile {
    fn header(&mut self, header: &OpenHeader<'_>) -> Result<(), Refusal> {
        self.tables.header(header)
    }

    fn second(&mut self, tick: Tick) -> Result<(), Refusal> {
        let lengths = self.lengths();
        let at = |length: usize| u32_from_usize(length)..u32_from_usize(length);
        self.seconds.push(DecodedSecond {
            machine: at(lengths.machine),
            processes: at(lengths.process_rows),
            coalitions: at(lengths.coalition_rows),
            events: at(lengths.events),
        });
        self.tables.second(tick)
    }

    fn program(
        &mut self,
        executable_name: &[u8],
        app_path: Option<&[u8]>,
    ) -> Result<(), ReadError> {
        self.tables.program(executable_name, app_path)
    }

    fn process(&mut self, process: FileProcess) -> Result<(), ReadError> {
        self.tables.process(process)
    }

    fn starter(&mut self, starter: FileStarter) -> Result<(), ReadError> {
        self.tables.starter(starter)
    }

    fn coalition(&mut self, coalition: FileCoalition) -> Result<(), Refusal> {
        self.tables.coalition(coalition)
    }

    fn label(&mut self, series: Series, number: u64, text: &[u8]) -> Result<(), Refusal> {
        self.tables.label(series, number, text)
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        self.machine.push(value);
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        self.process_rows.push(*row);
        Ok(())
    }

    fn network(&mut self, row: &NetworkRow) -> Result<(), Refusal> {
        let start = self.seconds.last().ok_or(Refusal)?.processes.start;
        self.push_network(&NetworkRow {
            row: start.strict_add(row.row),
            bytes: row.bytes,
        });
        Ok(())
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        self.coalition_rows.push(*row);
        Ok(())
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        self.tables.event(event)?;
        if self.keep_events {
            self.events.push(*event);
        }
        Ok(())
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        let lengths = self.lengths();
        let Some(second) = self.seconds.last_mut() else {
            unreachable!("a read ends only a second it opened");
        };
        second.machine.end = u32_from_usize(lengths.machine);
        second.processes.end = u32_from_usize(lengths.process_rows);
        second.coalitions.end = u32_from_usize(lengths.coalition_rows);
        second.events.end = u32_from_usize(lengths.events);
        self.whole = lengths;
        self.tables.second_end()
    }
}

/// Reads open files through buffers it takes once: a record, its piece decompressed, and the
/// place of a read in a file.
pub struct OpenFileReader {
    records: RecordReader,
    /// The place of each read from a file's start.
    place: ReadPlace,
}

/// An open file read up to the end of its last whole second, each second's whole-Mac values in
/// series order, and the place its read stopped, from which a read of the file once the
/// collector appended to it goes on.
pub(crate) struct OpenRead {
    file: DecodedFile,
    place: ReadPlace,
}

impl OpenRead {
    pub(crate) fn new() -> Self {
        Self {
            file: DecodedFile::for_readings(),
            place: ReadPlace::new(ReadGauges::Direct(GaugeTable::new(PROCESS_ROWS_MAX))),
        }
    }

    /// Makes the next read start from a file's start, so it can read another file into the
    /// buffers this one took.
    pub(crate) fn restart(&mut self) {
        self.place.restart();
    }

    /// The file up to the end of its last whole second.
    pub(crate) fn file(&self) -> &DecodedFile {
        &self.file
    }
}

/// Reads an open file's records through buffers it takes once: a record, and its piece
/// decompressed.
struct RecordReader {
    decompressor: Decompressor,
    record: Vec<u8>,
    piece: Vec<u8>,
}

/// A seal can meet a full table of event identities with very few measured gauges.
/// Only a process with a gauge needs space for its prior values. Other readers keep
/// their direct lookup and have no extra slot table.
enum ReadGauges {
    Direct(GaugeTable),
    Packed {
        /// One plus the position in `values`, or zero before the first gauge.
        slots: Vec<u32>,
        values: Rows<Gauges>,
    },
}

impl ReadGauges {
    fn begin(&mut self, process: u32) {
        match self {
            Self::Direct(table) => table.set(process, Gauges::default()),
            Self::Packed { slots, .. } => slots[usize_from_u32(process)] = 0,
        }
    }

    fn get(&self, process: u32) -> Gauges {
        match self {
            Self::Direct(table) => table.get(process),
            Self::Packed { slots, values } => match slots[usize_from_u32(process)] {
                0 => Gauges::default(),
                slot => values[usize_from_u32(slot.strict_sub(1))],
            },
        }
    }

    fn set(&mut self, process: u32, gauges: Gauges) -> Result<(), ReadError> {
        match self {
            Self::Direct(table) => table.set(process, gauges),
            Self::Packed { slots, values } => {
                let slot = &mut slots[usize_from_u32(process)];
                if *slot != 0 {
                    values[usize_from_u32(slot.strict_sub(1))] = gauges;
                } else if gauges.known != 0 {
                    values
                        .prepare(values.len().strict_add(1))
                        .map_err(|error| ReadError::Unreadable(error.kind()))?;
                    values.push(gauges);
                    *slot = u32_from_usize(values.len());
                }
            }
        }
        Ok(())
    }
}

/// The place of a read in an open file: past the records it read, with what it counted and each
/// process's gauges as the file last held them, which a row's gauge changes add to.
struct ReadPlace {
    offset: u64,
    /// The records read, within the most a file holds.
    record_count: usize,
    counts: Counts,
    gauges: ReadGauges,
    network: NetworkTargets,
}

/// Even a visitor that skips every row must reject a network reading for an
/// unverified process. The process table spans the file, the row table one tick.
struct NetworkTargets {
    has_interval: bool,
    processes: Vec<bool>,
    rows: Vec<bool>,
}

impl ReadPlace {
    fn new(gauges: ReadGauges) -> Self {
        Self {
            offset: 0,
            record_count: 0,
            counts: Counts::new(),
            gauges,
            network: NetworkTargets {
                has_interval: false,
                processes: vec![false; PROCESS_ROWS_MAX],
                rows: vec![false; SECOND_PROCESSES_MAX],
            },
        }
    }

    /// Puts the place where a read whose last record ended at `offset`, the end of the
    /// `record_count` first records where it is the end of a whole second, stopped.
    fn stopped(&mut self, offset: u64, record_count: usize, recovered: &Recovered) {
        if offset == recovered.whole_length {
            self.offset = offset;
            self.record_count = record_count;
        } else {
            // The read took in part of a second it found no end to, whose items changed the counts
            // and the gauges, so the next read starts from the file's start.
            self.restart();
        }
    }

    /// Puts the place at a file's start. Each process the file names sets its gauges before a row
    /// reads them, so the gauges of another file are never read.
    fn restart(&mut self) {
        self.offset = 0;
        self.record_count = 0;
        self.counts = Counts::new();
        if let ReadGauges::Packed { values, .. } = &mut self.gauges {
            values.clear();
        }
    }
}

/// What a read has counted, checked against the format's bounds as each item comes.
struct Counts {
    journal: bool,
    lengths: Lengths,
    /// The lengths where the second under way started.
    second_start: Lengths,
    next_piece: usize,
    network_first: usize,
    tick_seen: bool,
    tick_last: Option<u64>,
    wall_minute: u64,
    /// The file's format version, one of those a reader knows.
    version: u64,
}

impl Counts {
    fn new() -> Self {
        Self {
            journal: false,
            lengths: Lengths::default(),
            second_start: Lengths::default(),
            next_piece: 0,
            network_first: 0,
            tick_seen: false,
            tick_last: None,
            wall_minute: 0,
            version: FORMAT_VERSION,
        }
    }

    fn second_start(&mut self) {
        self.second_start = self.lengths;
        self.next_piece = 0;
        self.network_first = 0;
        self.tick_seen = false;
    }
}

/// Counts one more of a list of `count`, within `bound`, so a crafted file can name no more than
/// the room a reader of the whole file has.
fn counted(count: &mut usize, bound: usize) -> Result<(), Refusal> {
    if *count < bound {
        *count = count.strict_add(1);
        Ok(())
    } else {
        Err(Refusal)
    }
}

impl OpenFileReader {
    #[must_use]
    pub fn new() -> Self {
        Self::with_gauges(ReadGauges::Direct(GaugeTable::new(PROCESS_ROWS_MAX)))
    }

    pub(crate) fn for_sealing() -> std::io::Result<Self> {
        Ok(Self::with_gauges(ReadGauges::Packed {
            slots: vec![0; PROCESS_ROWS_MAX],
            values: Rows::mapped(PROCESS_ROWS_MAX)?,
        }))
    }

    pub(crate) fn release(&mut self) -> std::io::Result<()> {
        self.place.restart();
        match &mut self.place.gauges {
            ReadGauges::Packed { values, .. } => values.release(),
            ReadGauges::Direct(_) => Ok(()),
        }
    }

    fn with_gauges(gauges: ReadGauges) -> Self {
        Self {
            records: RecordReader {
                decompressor: Decompressor::new(),
                record: vec![0; RECORD_HEAD_BYTES + RECORD_LENGTH_MAX],
                piece: vec![0; PIECE_RAW_BYTES_MAX],
            },
            place: ReadPlace::new(gauges),
        }
    }

    /// Reads `source` into `file`, which it clears first, and keeps each second whose records are
    /// all whole, up to the first record that fails a check.
    pub fn read(&mut self, source: &(impl ReadAt + ?Sized), file: &mut DecodedFile) -> Recovered {
        self.read_first(source, u64::MAX, file)
    }

    /// Only journal pages can use packed event runs.
    pub fn read_journal(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        file: &mut DecodedFile,
    ) -> Recovered {
        file.clear();
        self.place.restart();
        self.place.counts.journal = true;
        let recovered = self.records.visit(source, u64::MAX, &mut self.place, file);
        file.whole_keep();
        recovered
    }

    /// Reads the first `length` bytes of `source` into `file`, as `read` reads all of them.
    pub(crate) fn read_first(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        length: u64,
        file: &mut DecodedFile,
    ) -> Recovered {
        file.clear();
        let recovered = self.visit(source, length, file);
        file.whole_keep();
        recovered
    }

    /// Reads into `open` the seconds of `source` past those it holds, as `read` reads a file's,
    /// each second's whole-Mac values in series order, where `source` is the file `open` holds
    /// the start of, which the collector appended to since. A read the disk fails still sorts the
    /// seconds it took in, since the next read goes on past them.
    pub(crate) fn read_on(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        open: &mut OpenRead,
    ) -> Recovered {
        if open.place.offset == 0 {
            open.file.clear();
        }
        let seconds_kept = open.file.seconds.len();
        let recovered = self
            .records
            .visit(source, u64::MAX, &mut open.place, &mut open.file);
        open.file.whole_keep();
        assert!(seconds_kept <= open.file.seconds.len());
        open.file
            .machine_sort(seconds_kept..open.file.seconds.len());
        recovered
    }

    /// Reads `source`'s header, tables and ticks into `tables`, which it clears first, as
    /// `read` does, and leaves out its rows, whole-Mac values and events, which a seal reads in
    /// passes over the same bytes.
    pub fn read_tables(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        tables: &mut OpenTables,
    ) -> Recovered {
        tables.clear();
        let recovered = self.visit(source, u64::MAX, tables);
        tables.whole_keep();
        tables.whole_length = recovered.whole_length;
        recovered
    }

    /// Reads `source`'s header into `tables`, which it clears first, as `read_tables` does, and
    /// none of its seconds. Whether the header record was whole, without which the file holds
    /// nothing.
    ///
    /// # Errors
    ///
    /// Where a read of the header failed, rather than its record failing a check, as
    /// `Recovered::unreadable` gives it.
    pub fn read_header(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        tables: &mut OpenTables,
    ) -> Result<bool, std::io::ErrorKind> {
        tables.clear();
        let length = source.length().map_err(|error| error.kind())?;
        let (kind, _, raw) = match self.records.record_read(source, 0, length) {
            Ok(record) => record,
            Err(ReadError::Refused) => return Ok(false),
            Err(ReadError::Unreadable(kind)) => return Err(kind),
        };

        match self
            .records
            .header_read(kind, raw, &mut Counts::new(), tables)
        {
            Ok(()) => Ok(true),
            Err(Refusal) => Ok(false),
        }
    }

    /// Hands each item of `source` to `visit`, up to its first `length` bytes and to the first
    /// record that fails a check. A visitor that keeps items keeps only those of the seconds
    /// before `Recovered::whole_length`, the last it saw end.
    pub(crate) fn visit(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        length: u64,
        visit: &mut impl Visit,
    ) -> Recovered {
        self.place.restart();
        self.records.visit(source, length, &mut self.place, visit)
    }

    /// Hands each item of the first `whole_length` bytes of `source` to `visit`, bytes an
    /// earlier read found whole, so a read that stops before them is an error: the file changed,
    /// or the disk failed.
    pub(crate) fn replay(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        whole_length: u64,
        visit: &mut impl Visit,
    ) -> std::io::Result<()> {
        let recovered = self.visit(source, whole_length, visit);
        if let Some(kind) = recovered.unreadable {
            return Err(kind.into());
        }
        if recovered.stopped_early || recovered.whole_length != whole_length {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

impl Default for OpenFileReader {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordReader {
    /// Hands each item of `source` past `place` to `visit`, up to its first `length` bytes and
    /// to the first record that fails a check.
    fn visit(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        length: u64,
        place: &mut ReadPlace,
        visit: &mut impl Visit,
    ) -> Recovered {
        let mut recovered = Recovered {
            header: place.record_count > 0,
            whole_length: place.offset,
            stopped_early: true,
            unreadable: None,
        };
        let length = match source.length() {
            Ok(file_length) => file_length.min(length),
            Err(error) => {
                recovered.unreadable = Some(error.kind());
                return recovered;
            }
        };
        let records_max = 1 + SECONDS_MAX * PIECES_MAX;
        let mut offset = place.offset;
        let mut records_whole = place.record_count;
        for record in place.record_count..records_max {
            if offset == length {
                recovered.stopped_early = false;
                break;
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
                self.header_read(kind, raw, &mut place.counts, visit)
                    .map_err(ReadError::from)
            } else {
                self.piece_read(kind, piece, raw, place, visit)
            };
            match read {
                Ok(()) if record == 0 => {
                    recovered.header = true;
                    recovered.whole_length = offset;
                    records_whole = record.strict_add(1);
                }
                Ok(()) if piece & PIECE_LAST != 0 => {
                    recovered.whole_length = offset;
                    records_whole = record.strict_add(1);
                    place.counts.second_start();
                }
                Ok(()) => {}
                Err(ReadError::Refused) => break,
                Err(ReadError::Unreadable(kind)) => {
                    recovered.unreadable = Some(kind);
                    break;
                }
            }
        }
        place.stopped(offset, records_whole, &recovered);
        recovered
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

    fn header_read(
        &self,
        kind: u8,
        raw: usize,
        counts: &mut Counts,
        visit: &mut impl Visit,
    ) -> Result<(), Refusal> {
        if kind != RECORD_HEADER {
            return Err(Refusal);
        }
        let mut cursor = Cursor::new(&self.piece[..raw]);
        if cursor.take(OPEN_MAGIC.len())? != OPEN_MAGIC {
            return Err(Refusal);
        }
        counts.version = match cursor.unsigned()? {
            version @ (FORMAT_VERSION
            | FORMAT_VERSION_NO_NETWORK
            | FORMAT_VERSION_NO_STARTERS
            | FORMAT_VERSION_NO_FOOTPRINTS
            | FORMAT_VERSION_NO_FASTEST) => version,
            _ => return Err(Refusal),
        };
        let mut run = [0; 16];
        run.copy_from_slice(cursor.take(16)?);
        let part = cursor.unsigned_u32()?;
        let wall_minute = cursor.unsigned()?;
        if wall_minute.checked_mul(MINUTE_NS).is_none() {
            return Err(Refusal);
        }
        let boot = super::boot_of(cursor.take(16)?);
        let retention_offset_ns = cursor.signed()?;
        let facts = cursor.index(FACTS_BYTES_MAX + 1)?;
        let facts = cursor.take(facts)?;
        if !cursor.is_empty() {
            return Err(Refusal);
        }
        counts.wall_minute = wall_minute;
        visit.header(&OpenHeader {
            run,
            part,
            wall_minute,
            boot,
            retention_offset_ns,
            facts,
        })
    }

    fn piece_read(
        &mut self,
        kind: u8,
        piece: u8,
        raw: usize,
        place: &mut ReadPlace,
        visit: &mut impl Visit,
    ) -> Result<(), ReadError> {
        let counts = &mut place.counts;
        if kind != RECORD_PIECE || usize::from(piece & !PIECE_LAST) != counts.next_piece {
            return Err(ReadError::Refused);
        }
        counts.next_piece = counts.next_piece.strict_add(1);
        let mut cursor = Cursor::new(&self.piece[..raw]);
        let mut items = Items {
            counts,
            gauges: &mut place.gauges,
            network: &mut place.network,
            visit,
        };
        for _item in 0..raw {
            if cursor.is_empty() {
                break;
            }
            let tag = cursor.byte()?;
            if tag == ITEM_TICK {
                items.tick_read(&mut cursor)?;
            } else if items.counts.tick_seen {
                items.item_read(tag, &mut cursor)?;
            } else {
                return Err(ReadError::Refused);
            }
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        if piece & PIECE_LAST != 0 {
            items.second_end()?;
        }
        Ok(())
    }
}

/// A piece's items as they are read: what the read has counted, each process's gauges, and the
/// visitor they go to.
struct Items<'read, V: Visit> {
    counts: &'read mut Counts,
    gauges: &'read mut ReadGauges,
    network: &'read mut NetworkTargets,
    visit: &'read mut V,
}

impl<V: Visit> Items<'_, V> {
    /// Reads a second's tick, which opens the second and must come first and once.
    fn tick_read(&mut self, cursor: &mut Cursor<'_>) -> Result<(), Refusal> {
        if self.counts.tick_seen {
            return Err(Refusal);
        }
        self.counts.tick_seen = true;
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
        if wall_ns / MINUTE_NS != self.counts.wall_minute {
            return Err(Refusal);
        }
        if self.counts.tick_last.is_some_and(|last| tick <= last) {
            return Err(Refusal);
        }
        self.counts.tick_last = Some(tick);
        counted(&mut self.counts.lengths.seconds, SECONDS_MAX)?;
        let tick = Tick {
            tick,
            wall_ns,
            continuous_ns,
            awake_ns,
            elapsed_ns,
            sources,
        };
        self.network.has_interval = tick.has_network_interval();
        self.visit.second(tick)
    }

    /// Closes a second, whose rows of each kind must be within a second's bound.
    fn second_end(&mut self) -> Result<(), Refusal> {
        if !self.counts.tick_seen {
            return Err(Refusal);
        }
        let (start, end) = (self.counts.second_start, self.counts.lengths);
        let within = |start: usize, end: usize, bound: usize| end.strict_sub(start) <= bound;
        if !within(start.machine, end.machine, MACHINE_VALUES_PER_SECOND_MAX)
            || !within(start.process_rows, end.process_rows, SECOND_PROCESSES_MAX)
            || !within(
                start.coalition_rows,
                end.coalition_rows,
                SECOND_COALITIONS_MAX,
            )
            || !within(start.events, end.events, SECOND_EVENTS_MAX)
        {
            return Err(Refusal);
        }
        self.visit.second_end()
    }

    /// Reads one item of a second after its tick.
    fn item_read(&mut self, tag: u8, cursor: &mut Cursor<'_>) -> Result<(), ReadError> {
        let version = self.counts.version;
        let lengths = &mut self.counts.lengths;
        match tag {
            super::journal::ITEM_RUN if self.counts.journal => return self.read_run(cursor),
            ITEM_PROGRAM => return self.program_read(cursor),
            ITEM_PROCESS => return self.process_read(cursor),
            ITEM_STARTER if version > FORMAT_VERSION_NO_STARTERS => {
                return self.starter_read(cursor);
            }
            ITEM_COALITION | ITEM_COALITION_NAMED => {
                let id = cursor.unsigned()?;
                let program = if tag == ITEM_COALITION_NAMED {
                    Some(u32_from_usize(cursor.index(lengths.programs)?))
                } else {
                    None
                };
                counted(&mut lengths.coalitions, COALITION_ROWS_MAX)?;
                self.visit.coalition(FileCoalition { id, program })
            }
            ITEM_LABEL => {
                let series = series_read(cursor)?;
                let label_number = cursor.unsigned()?;
                let text = name_read(cursor, &mut lengths.label_text, LABEL_TEXT_BYTES_MAX)?;
                counted(&mut lengths.labels, LABELS_MAX)?;
                self.visit.label(series, label_number, text)
            }
            ITEM_MACHINE => {
                let series = series_read(cursor)?;
                let value = cursor.signed()?;
                counted(
                    &mut lengths.machine,
                    SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX,
                )?;
                self.visit.machine(MachineValue { series, value })
            }
            ITEM_PROCESS_ROW => return self.process_row_read(cursor),
            ITEM_NETWORK => self.network_read(cursor),
            ITEM_COALITION_ROW => {
                let coalition = u32_from_usize(cursor.index(lengths.coalitions)?);
                let usage = coalition_usage_read(cursor, version)?;
                counted(&mut lengths.coalition_rows, COALITION_ROWS_MAX)?;
                self.visit
                    .coalition_row(&DecodedCoalition { coalition, usage })
            }
            ITEM_EVENT | ITEM_EXIT => {
                let event = DecodedEvent {
                    number: cursor.unsigned()?,
                    kind: cursor.byte()?,
                    process: u32_from_usize(cursor.index(lengths.processes)?),
                    coalition: cursor.unsigned()?,
                    noticed: cursor.byte()?,
                    exit: (tag == ITEM_EXIT)
                        .then(|| crate::exit::ExitEvidence::read(cursor))
                        .transpose()?,
                };
                if !matches!(event.kind, 1..=3) {
                    return Err(ReadError::Refused);
                }
                counted(&mut lengths.events, EVENTS_MAX)?;
                self.visit.event(&event)
            }
            _ => Err(Refusal),
        }
        .map_err(ReadError::from)
    }

    fn starter_read(&mut self, cursor: &mut Cursor<'_>) -> Result<(), ReadError> {
        let lengths = &mut self.counts.lengths;
        let starter = FileStarter {
            process: u32_from_usize(cursor.index(lengths.processes)?),
            program: u32_from_usize(cursor.index(lengths.programs)?),
        };
        counted(&mut lengths.starters, PROCESS_ROWS_MAX)?;
        self.visit.starter(starter)
    }

    fn network_read(&mut self, cursor: &mut Cursor<'_>) -> Result<(), Refusal> {
        let rows = self
            .counts
            .lengths
            .process_rows
            .strict_sub(self.counts.second_start.process_rows);
        let index = cursor.index(rows)?;
        if !self.network.has_interval
            || index < self.counts.network_first
            || !self.network.rows[index]
        {
            return Err(Refusal);
        }

        self.counts.network_first = index.strict_add(1);
        self.visit.network(&NetworkRow {
            row: u32_from_usize(index),
            bytes: NetworkBytes::read(cursor)?,
        })
    }

    fn process_read(&mut self, cursor: &mut Cursor<'_>) -> Result<(), ReadError> {
        let identity = ProcessIdentity {
            pid: cursor.signed_i32()?,
            unique_id: cursor.unsigned()?,
            pid_version: cursor.signed_i32()?,
            start_awake_ns: cursor.unsigned()?,
        };
        self.process_named(&identity, cursor)
    }

    fn process_named(
        &mut self,
        identity: &ProcessIdentity,
        cursor: &mut Cursor<'_>,
    ) -> Result<(), ReadError> {
        let lengths = &mut self.counts.lengths;
        let program = match cursor.index(lengths.programs.strict_add(1))? {
            0 => None,
            reference => Some(u32_from_usize(reference.strict_sub(1))),
        };
        let process = u32_from_usize(lengths.processes);
        counted(&mut lengths.processes, PROCESS_ROWS_MAX)?;
        self.network.processes[usize_from_u32(process)] = identity.can_attribute_network();
        self.gauges.begin(process);
        self.visit.process(FileProcess {
            identity: *identity,
            program,
        })
    }

    fn read_run(&mut self, cursor: &mut Cursor<'_>) -> Result<(), ReadError> {
        use super::journal::{BASE, EVIDENCE, RUN_MAX};
        use crate::bounds::EVENT_PAGE_EVENTS;

        let count = cursor.index(RUN_MAX + 1)?;
        let first = cursor.unsigned()?;
        let lengths = &self.counts.lengths;
        if count == 0 || first == 0 || lengths.events.strict_add(count) > EVENT_PAGE_EVENTS {
            return Err(ReadError::Refused);
        }

        let mut previous = BASE;
        for index in 0..count {
            let number = first.checked_add(u64_from_usize(index)).ok_or(Refusal)?;
            let identity = ProcessIdentity {
                pid: previous.pid.wrapping_add(cursor.signed_i32()?),
                unique_id: previous.unique_id.wrapping_add_signed(cursor.signed()?),
                pid_version: cursor.signed_i32()?,
                start_awake_ns: previous
                    .start_awake_ns
                    .wrapping_add_signed(cursor.signed()?),
            };
            previous = identity;
            let process = u32_from_usize(self.counts.lengths.processes);
            self.process_named(&identity, cursor)?;

            let tag = cursor.byte()?;
            let (kind, coalition, noticed) = match tag {
                1 => (1, cursor.unsigned()?, 0),
                2 => (2, 0, 0),
                3 | 11 => (3, 0, 1),
                4 | 12 => (3, 0, 2),
                _ => return Err(ReadError::Refused),
            };
            let exit = (tag & EVIDENCE != 0)
                .then(|| crate::exit::ExitEvidence::read(cursor))
                .transpose()?;
            counted(&mut self.counts.lengths.events, EVENTS_MAX)?;
            self.visit.event(&DecodedEvent {
                exit,
                number,
                kind,
                process,
                coalition,
                noticed,
            })?;
        }

        Ok(())
    }

    fn program_read(&mut self, cursor: &mut Cursor<'_>) -> Result<(), ReadError> {
        let lengths = &mut self.counts.lengths;
        let executable_name = name_read(cursor, &mut lengths.program_text, PROGRAM_TEXT_BYTES_MAX)?;
        let app_path = match cursor.byte()? {
            0 => None,
            1 => Some(name_read(
                cursor,
                &mut lengths.program_text,
                PROGRAM_TEXT_BYTES_MAX,
            )?),
            _ => return Err(ReadError::Refused),
        };
        counted(&mut lengths.programs, PROGRAMS_MAX)?;
        self.visit.program(executable_name, app_path)
    }

    fn process_row_read(&mut self, cursor: &mut Cursor<'_>) -> Result<(), ReadError> {
        let lengths = &mut self.counts.lengths;
        let row = lengths
            .process_rows
            .strict_sub(self.counts.second_start.process_rows);
        if self.counts.network_first != 0 || row >= SECOND_PROCESSES_MAX {
            return Err(ReadError::Refused);
        }
        let process = u32_from_usize(cursor.index(lengths.processes)?);
        self.network.rows[row] = self.network.processes[usize_from_u32(process)];
        let (mut usage, attribution) = process_usage_read(cursor, self.counts.version)?;
        let prior = self.gauges.get(process);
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
        counted(&mut lengths.process_rows, PROCESS_ROWS_MAX)?;
        self.gauges.set(process, next)?;
        self.visit
            .process_row(&DecodedProcess {
                process,
                usage,
                attribution,
            })
            .map_err(ReadError::from)
    }
}

/// Reads a row's readings as `usage_encode` wrote them.
fn usage_read<const READINGS: usize>(
    cursor: &mut Cursor<'_>,
    gauge: impl Fn(usize) -> bool,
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
            usage.values[reading] = if gauge(reading) {
                cursor.signed()?
            } else {
                i64::try_from(cursor.unsigned()?).map_err(|_| Refusal)?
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

/// Reads a process's readings as a file of `version` holds them.
fn process_usage_read(
    cursor: &mut Cursor<'_>,
    version: u64,
) -> Result<(Usage<PROCESS_READINGS>, Attribution), Refusal> {
    if version > FORMAT_VERSION_NO_NETWORK {
        return usage_read(cursor, process_gauge);
    }
    let (mut usage, attribution) =
        usage_older_read::<PROCESS_READINGS_NO_NETWORK, _>(cursor, process_gauge)?;
    if version == FORMAT_VERSION_NO_FASTEST {
        let cpu = [USER_NS, SYSTEM_NS].map(|reading| usage.absences[reading]);
        usage.withhold(FASTEST_NS, Absence::of_part(cpu));
    }
    Ok((usage, attribution))
}

/// Reads a coalition's readings as a file of `version` holds them.
fn coalition_usage_read(
    cursor: &mut Cursor<'_>,
    version: u64,
) -> Result<Usage<COALITION_READINGS>, Refusal> {
    let gauge = coalition_gauge;
    let (usage, _attribution) = match version {
        FORMAT_VERSION_NO_FASTEST => {
            let (mut usage, attribution) =
                usage_older_read::<COALITION_FASTEST_NS, _>(cursor, gauge)?;
            let cpu = [usage.absences[COALITION_CPU_NS]];
            usage.withhold(COALITION_FASTEST_NS, Absence::of_part(cpu));
            (usage, attribution)
        }
        FORMAT_VERSION_NO_FOOTPRINTS => {
            usage_older_read::<COALITION_FOOTPRINT_BYTES, _>(cursor, gauge)?
        }
        FORMAT_VERSION_NO_STARTERS | FORMAT_VERSION_NO_NETWORK => {
            usage_older_read::<COALITION_NETWORK_RECEIVED_BYTES, _>(cursor, gauge)?
        }
        _ => usage_read(cursor, gauge)?,
    };
    Ok(usage)
}

/// Reads a row of a version that held only the first `OLDER` of today's readings.
fn usage_older_read<const OLDER: usize, const READINGS: usize>(
    cursor: &mut Cursor<'_>,
    gauge: impl Fn(usize) -> bool,
) -> Result<(Usage<READINGS>, Attribution), Refusal> {
    const { assert!(OLDER < READINGS) };
    let (read, attribution) = usage_read::<OLDER>(cursor, gauge)?;
    let mut usage = Usage::read([0; READINGS]);
    usage.values[..OLDER].copy_from_slice(&read.values);
    for (reading, absence) in read.absences.iter().enumerate() {
        if let Some(absence) = absence {
            usage.withhold(reading, *absence);
        }
    }
    for reading in OLDER..READINGS {
        usage.withhold(reading, Absence::NoBaseline);
    }
    Ok((usage, attribution))
}

fn series_read(cursor: &mut Cursor<'_>) -> Result<Series, Refusal> {
    let reading = u16::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
    let instance = cursor.unsigned_u32()?;
    Ok(Series { reading, instance })
}

/// Reads a name within the name's bound and counts its bytes into `text`, within `text_max`.
fn name_read<'piece>(
    cursor: &mut Cursor<'piece>,
    text: &mut usize,
    text_max: usize,
) -> Result<&'piece [u8], Refusal> {
    let length = cursor.index(NAME_BYTES_MAX + 1)?;
    if text.strict_add(length) > text_max {
        return Err(Refusal);
    }
    let name = cursor.take(length)?;
    *text = text.strict_add(length);
    Ok(name)
}
