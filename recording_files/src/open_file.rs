//! The open file (docs/recording-format.md, The open file): a header record, then each second as
//! one or more records, each a piece of at most 256 KiB raw in its own zstd frame. A piece is a
//! run of items, and no item straddles two pieces, so a reader decodes one piece at a time.
use std::io::{self, Write};

use model::programs::Program;

use crate::bounds::{
    COALITION_ROWS_MAX, EVENTS_MAX, FACTS_BYTES_MAX, LABELS_MAX, MACHINE_SERIES_MAX,
    NAME_BYTES_MAX, PIECE_FRAME_BYTES_MAX, PIECE_RAW_BYTES_MAX, PIECES_MAX, PROCESS_ROWS_MAX,
    PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX, RECORD_FIELDS_BYTES, RECORD_HEAD_BYTES, RUN_PROGRAMS_MAX,
    SECOND_COALITIONS_MAX, SECOND_EVENTS_MAX, SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::compression::Compressor;
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};
use crate::crc::crc32c;
use crate::interner::{Interned, Interner, InternerRoom, Key};
use crate::second::{
    PROCESS_GAUGE_FIRST, PROCESS_GAUGES, PROCESS_READINGS, PROGRAM_UNREAD, ProcessIdentity, Second,
    SecondCoalition, SecondEvent, SecondProcess, Series, Usage, coalition_gauge, process_gauge,
};
use crate::varint::Writer;

mod journal;
pub use journal::JournalPageWriter;
mod reader;
mod rows;
#[cfg(test)]
mod tests;

pub use reader::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, DecodedSecond, FileCoalition,
    FileProcess, FileProgram, FileStarter, OpenFileReader, OpenTables, Recovered,
};
pub(crate) use reader::{OpenRead, Visit};
pub use rows::Rows;
#[cfg(test)]
pub(crate) use rows::{FAIL_MAP, fail_next_release, fail_next_reuse, peak_mappings_in};

/// The magic an open file's header starts with.
pub const OPEN_MAGIC: [u8; 8] = *b"FDOPEN03";
pub const FORMAT_VERSION: u64 = 5;
/// The version Flightdeck 0.8.23 to 0.8.33 wrote, whose rows of processes say nothing of the
/// network.
pub const FORMAT_VERSION_NO_NETWORK: u64 = 4;
/// The version Flightdeck 0.8.21 and 0.8.22 wrote, which says of no process what started it.
pub const FORMAT_VERSION_NO_STARTERS: u64 = 3;
/// The version Flightdeck 0.8.20 wrote, whose rows of coalitions end before their memory.
pub const FORMAT_VERSION_NO_FOOTPRINTS: u64 = 2;
/// The version Flightdeck 0.8.19 and before wrote. Where a process's row holds its time on the
/// fastest cores now, theirs holds the instructions it ran there, and a coalition's row ends before
/// that time.
pub const FORMAT_VERSION_NO_FASTEST: u64 = 1;

/// The kinds of record.
const RECORD_HEADER: u8 = 1;
const RECORD_PIECE: u8 = 2;
/// The bit of a record's piece byte that marks a second's last piece.
const PIECE_LAST: u8 = 0x80;

/// The kinds of item in a piece.
const ITEM_TICK: u8 = 1;
const ITEM_PROGRAM: u8 = 2;
const ITEM_PROCESS: u8 = 3;
/// A coalition whose totals count for no App.
const ITEM_COALITION: u8 = 4;
const ITEM_LABEL: u8 = 5;
const ITEM_MACHINE: u8 = 6;
const ITEM_PROCESS_ROW: u8 = 7;
const ITEM_COALITION_ROW: u8 = 8;
const ITEM_EVENT: u8 = 9;
const ITEM_EXIT: u8 = 10;
const ITEM_NETWORK: u8 = 11;
/// A coalition whose totals count for the App of a program the file already named.
const ITEM_COALITION_NAMED: u8 = 12;
/// The program that started a process, where the file learns it or learns another.
const ITEM_STARTER: u8 = 13;
const _: () = assert!(8 * crate::varint::VARINT_BYTES_MAX < ITEM_BYTES_MAX);
const _: () = assert!(
    3 + 3 * crate::varint::VARINT_BYTES_MAX + crate::exit::EXIT_BYTES_MAX <= ITEM_BYTES_MAX
);

/// The bit of a row's state byte that says every reading is present and none moved, so the row
/// holds nothing more. Its low bits hold the process's attribution.
const STATE_IDLE: u8 = 0x08;
const STATE_ATTRIBUTION: u8 = 0x07;

/// The most bytes an item takes: a program with a name and a path of the longest.
const ITEM_BYTES_MAX: usize = 1 + 2 * (2 + NAME_BYTES_MAX) + 1;

const _: () = assert!(ITEM_BYTES_MAX * 4 < PIECE_RAW_BYTES_MAX);

/// The most programs a second names: each process's own and the one that started it, each event's
/// and each coalition's.
const SECOND_PROGRAMS_MAX: usize =
    2 * SECOND_PROCESSES_MAX + SECOND_EVENTS_MAX + SECOND_COALITIONS_MAX;

/// An open file's header: whose file it is and where its seconds stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenHeader<'facts> {
    pub run: [u8; 16],
    pub part: u32,
    /// The wall minute of the file's seconds, in minutes since the Unix epoch, UTC.
    pub wall_minute: u64,
    /// The boot the run read in, as the 128 bits of its session UUID.
    pub boot: u128,
    /// The retention clock less the continuous clock as the run started, in nanoseconds.
    pub retention_offset_ns: i64,
    /// The machine's facts, as the collector encodes them.
    pub facts: &'facts [u8],
}

/// What an append did.
#[derive(Debug)]
pub enum Appended {
    /// The second is in the file.
    Written,
    /// The second would pass one of the file's bounds, so the writer wrote nothing, and the
    /// caller opens a new file with the next part and appends it there.
    NewPartNeeded,
}

/// The counts a file's bounds hold.
#[derive(Clone, Copy, Default)]
struct Counts {
    seconds: usize,
    processes: usize,
    process_rows: usize,
    coalition_rows: usize,
    events: usize,
    programs: usize,
    program_text_bytes: usize,
}

/// A process's gauges as the file last held them, for the change the next second stores.
#[derive(Clone, Copy, Default)]
struct Gauges {
    values: [i64; PROCESS_GAUGES],
    known: u8,
}

/// The writer indexes gauges by verified key, the direct reader by file number.
/// macOS backs the zeroed memory only as the table is used.
struct GaugeTable {
    values: Vec<[i64; PROCESS_GAUGES]>,
    known: Vec<u8>,
}

impl GaugeTable {
    fn new(rows: usize) -> Self {
        Self {
            values: vec![[0; PROCESS_GAUGES]; rows],
            known: vec![0; rows],
        }
    }

    fn get(&self, process: u32) -> Gauges {
        let row = usize_from_u32(process);
        Gauges {
            values: self.values[row],
            known: self.known[row],
        }
    }

    fn set(&mut self, process: u32, gauges: Gauges) {
        let row = usize_from_u32(process);
        self.values[row] = gauges.values;
        self.known[row] = gauges.known;
    }
}

/// Appends seconds to an open file through buffers and tables taken when it is made, so an
/// append allocates nothing (coding-style.md, Memory).
pub struct OpenFileWriter {
    records: RecordWriter,
    processes: Interner<ProcessKey>,
    /// File number for each verified key. Unknown observations have a number but no key.
    process_numbers: Vec<u32>,
    coalitions: Interner<CoalitionKey>,
    series: Interner<u64>,
    labels: Interner<u64>,
    programs: ProgramIndex,
    gauges: GaugeTable,
    gauges_since_mark: Vec<(u32, Gauges)>,
    /// The file's number of the program that started each verified key, `PROGRAM_LEFT_OUT` where
    /// the file names none.
    starters: Vec<u32>,
    starters_since_mark: Vec<(u32, u32)>,
    counts: Counts,
    counts_at_mark: Counts,
    /// The bytes of the file's whole records, where a failed write truncates the file back to.
    whole_length: u64,
}

/// A file entry fixes the program as well as the creation. A later successful lookup
/// cannot name an earlier row whose lookup failed.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ProcessKey {
    identity: ProcessIdentity,
    program: u32,
}

const _: () = assert!(size_of::<ProcessKey>() == 32);
const _: () = assert!(SECOND_PROCESSES_MAX + SECOND_EVENTS_MAX <= PROCESS_ROWS_MAX);

impl Key for ProcessKey {
    fn hash(&self) -> u64 {
        let version = u64::from(self.identity.pid_version.cast_unsigned());
        let program = u64::from(self.program);
        (self.identity.unique_id ^ version.rotate_left(40) ^ program.rotate_left(17)).hash()
    }
}

/// A coalition counts for an App in the seconds that name its program and for none in the
/// others, so each of the two takes an entry of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CoalitionKey {
    id: u64,
    program: u32,
}

impl Key for CoalitionKey {
    fn hash(&self) -> u64 {
        (self.id ^ u64::from(self.program).rotate_left(40)).hash()
    }
}

/// A program that did not fit the file's table, whose processes count as ungrouped and whose
/// coalitions count for no App.
const PROGRAM_LEFT_OUT: u32 = u32::MAX;

/// The identity items a row needs ahead of it, where the file names its program or its process
/// for the first time.
#[derive(Clone, Copy)]
struct NewIdentity {
    /// The run's entry. Borrow the name only while encoding, after any disk write.
    program: Option<u32>,
    process: Option<(ProcessIdentity, u32)>,
}

/// Names stay at the same entries throughout one append. The recorder can keep discovering
/// other names during I/O because it lends each program only for the in-memory operation.
pub trait Programs {
    fn with_program<T>(&self, entry: u32, read: impl FnOnce(Program<'_>) -> T) -> T;
}

impl<'names, F: Fn(u32) -> Program<'names>> Programs for F {
    fn with_program<T>(&self, entry: u32, read: impl FnOnce(Program<'_>) -> T) -> T {
        read(self(entry))
    }
}

impl OpenFileWriter {
    #[must_use]
    pub fn new() -> Self {
        let per_second = SECOND_PROCESSES_MAX + SECOND_EVENTS_MAX;
        Self {
            records: RecordWriter::new(),
            processes: Interner::new(InternerRoom {
                count_max: PROCESS_ROWS_MAX,
                marked_max: per_second,
            }),
            process_numbers: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalitions: Interner::new(InternerRoom {
                count_max: COALITION_ROWS_MAX,
                marked_max: SECOND_COALITIONS_MAX,
            }),
            series: Interner::new(InternerRoom {
                count_max: MACHINE_SERIES_MAX,
                marked_max: MACHINE_SERIES_MAX,
            }),
            labels: Interner::new(InternerRoom {
                count_max: LABELS_MAX,
                marked_max: LABELS_MAX,
            }),
            programs: ProgramIndex::new(SECOND_PROGRAMS_MAX),
            gauges: GaugeTable::new(PROCESS_ROWS_MAX),
            // New slots disappear on undo. Only process rows can change existing gauges.
            gauges_since_mark: Vec::with_capacity(SECOND_PROCESSES_MAX),
            starters: Vec::with_capacity(PROCESS_ROWS_MAX),
            starters_since_mark: Vec::with_capacity(SECOND_PROCESSES_MAX),
            counts: Counts::default(),
            counts_at_mark: Counts::default(),
            whole_length: 0,
        }
    }

    /// The bytes of the file's whole seconds, the length a caller truncates the file back to
    /// after a failed write.
    #[must_use]
    pub fn whole_length(&self) -> u64 {
        self.whole_length
    }

    /// The seconds the file holds.
    #[must_use]
    pub fn seconds(&self) -> usize {
        self.counts.seconds
    }

    /// Starts a new file: forgets every table and writes its header record to `sink`.
    pub fn begin(&mut self, header: &OpenHeader<'_>, sink: &mut impl Write) -> io::Result<()> {
        assert!(header.facts.len() <= FACTS_BYTES_MAX);
        self.processes.clear();
        self.process_numbers.clear();
        self.starters.clear();
        self.coalitions.clear();
        self.series.clear();
        self.labels.clear();
        self.programs.entries.fill(0);
        self.counts = Counts::default();
        self.whole_length = 0;
        self.whole_length = self.records.header(header, sink)?;
        Ok(())
    }

    /// Appends `second`, whose processes name their programs by the run's dictionary entries,
    /// which `programs` gives. A failed write leaves the writer as it was before the second, and
    /// the caller truncates the file back to `whole_length`.
    pub fn append<'names>(
        &mut self,
        second: &Second,
        programs: impl Fn(u32) -> Program<'names>,
        sink: &mut impl Write,
    ) -> io::Result<Appended> {
        self.append_from(second, &programs, sink)
    }

    /// Append from a dictionary that lends one name at a time.
    pub fn append_from(
        &mut self,
        second: &Second,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<Appended> {
        // A tick holds at most these, so a file's first second, which `fits` always takes,
        // stays within the file's tables.
        assert!(second.processes.len() <= SECOND_PROCESSES_MAX);
        if !second.starters.is_empty() {
            assert_eq!(second.starters.len(), second.processes.len());
        }
        assert!(second.coalitions.len() <= SECOND_COALITIONS_MAX);
        assert!(second.events.len() <= SECOND_EVENTS_MAX);
        assert!(second.machine.len() <= MACHINE_SERIES_MAX);
        assert!(second.labels.len() <= LABELS_MAX);
        if !self.fits(second, programs) {
            return Ok(Appended::NewPartNeeded);
        }
        self.mark();
        match self.append_items(second, programs, sink) {
            Ok(written) => {
                self.whole_length = self.whole_length.strict_add(written);
                self.counts.seconds = self.counts.seconds.strict_add(1);
                Ok(Appended::Written)
            }
            Err(error) => {
                self.undo();
                Err(error)
            }
        }
    }

    /// Whether `second` fits the file's bounds. A file with no second yet takes any second,
    /// since each of a second's bounds is within a file's, and programs past its table are left
    /// out.
    fn fits(&self, second: &Second, programs: &impl Programs) -> bool {
        let counts = self.counts;
        if counts.seconds == 0 {
            return true;
        }
        let (program_count, program_bytes) = self.fits_programs(second, programs);
        let processes = counts
            .processes
            .strict_add(second.processes.len())
            .strict_add(second.events.len());
        counts.seconds < SECONDS_MAX
            && counts.process_rows.strict_add(second.processes.len()) <= PROCESS_ROWS_MAX
            && counts.coalition_rows.strict_add(second.coalitions.len()) <= COALITION_ROWS_MAX
            && counts.events.strict_add(second.events.len()) <= EVENTS_MAX
            && processes <= PROCESS_ROWS_MAX
            && self.coalitions.count().strict_add(second.coalitions.len()) <= COALITION_ROWS_MAX
            && self.series.count().strict_add(second.machine.len()) <= MACHINE_SERIES_MAX
            && self.labels.count().strict_add(second.labels.len()) <= LABELS_MAX
            && counts.programs.strict_add(program_count) <= PROGRAMS_MAX
            && counts.program_text_bytes.strict_add(program_bytes) <= PROGRAM_TEXT_BYTES_MAX
    }

    /// The programs `second` names that the file has not, and their names' bytes, counting a
    /// program once for each row that names it, which can only overstate them.
    fn fits_programs(&self, second: &Second, programs: &impl Programs) -> (usize, usize) {
        let entries = second.processes.iter().map(|process| process.program);
        let entries = entries.chain(second.events.iter().map(|event| event.program));
        let entries = entries.chain(second.coalitions.iter().map(|coalition| coalition.program));
        let entries = entries.chain(second.starters.iter().copied());
        let mut count = 0_usize;
        let mut bytes = 0_usize;
        for entry in entries.filter(|&entry| entry != PROGRAM_UNREAD) {
            if self.programs.entries[entry_index(entry)] == 0 {
                count = count.strict_add(1);
                bytes = bytes.strict_add(programs.with_program(entry, program_bytes));
            }
        }
        (count, bytes)
    }

    fn mark(&mut self) {
        self.processes.mark();
        self.coalitions.mark();
        self.series.mark();
        self.labels.mark();
        self.programs.since_mark.clear();
        self.gauges_since_mark.clear();
        self.starters_since_mark.clear();
        self.counts_at_mark = self.counts;
        self.records.piece_length = 0;
        self.records.piece_number = 0;
    }

    fn undo(&mut self) {
        self.processes.undo();
        self.process_numbers.truncate(self.processes.count());
        self.coalitions.undo();
        self.series.undo();
        self.labels.undo();
        self.programs.undo();
        while let Some((process, gauges)) = self.gauges_since_mark.pop() {
            self.gauges.set(process, gauges);
        }
        while let Some((process, starter)) = self.starters_since_mark.pop() {
            self.starters[usize_from_u32(process)] = starter;
        }
        self.starters.truncate(self.processes.count());
        self.counts = self.counts_at_mark;
    }

    /// Writes the items of `second` and returns the bytes written.
    fn append_items(
        &mut self,
        second: &Second,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<u64> {
        let mut written = self
            .records
            .item(sink, |writer| tick_encode(second, writer))?;
        for label in &second.labels {
            let key = series_key(label.series);
            let interned = self.labels.intern(key);
            assert_ne!(
                interned,
                Interned::Full,
                "`fits` keeps the labels within their bound"
            );
            if let Interned::New(_) = interned {
                let text = second.label_text(label);
                written = written.strict_add(self.records.item(sink, |writer| {
                    writer.byte(ITEM_LABEL)?;
                    series_encode(label.series, writer)?;
                    writer.unsigned(label.number)?;
                    name_encode(text, writer)
                })?);
            }
        }
        for value in &second.machine {
            let interned = self.series.intern(series_key(value.series));
            assert_ne!(interned, Interned::Full);
            written = written.strict_add(self.records.item(sink, |writer| {
                writer.byte(ITEM_MACHINE)?;
                series_encode(value.series, writer)?;
                writer.signed(value.value)
            })?);
        }
        let starters = second.starters.iter().copied();
        let starters = starters.chain(std::iter::repeat(PROGRAM_UNREAD));
        for (process, starter) in second.processes.iter().zip(starters) {
            written = written.strict_add(self.process_row(process, starter, programs, sink)?);
        }
        written = written.strict_add(self.append_items_network(second, sink)?);
        for coalition in &second.coalitions {
            written = written.strict_add(self.coalition_row(coalition, programs, sink)?);
        }
        for event in &second.events {
            if let Some(exit) = &event.exit {
                exit.check_event(
                    &event.identity,
                    event.program != PROGRAM_UNREAD,
                    second.tick.tick,
                    event.kind.noticed_code(),
                )?;
            }

            let (number, _, item) = self.process_number(event.identity, event.program, programs);
            written = written.strict_add(self.identity_items(item, programs, sink)?);
            written = written.strict_add(
                self.records
                    .item(sink, |writer| event_encode(event, number, writer))?,
            );
        }
        self.counts.events = self.counts.events.strict_add(second.events.len());
        Ok(written.strict_add(self.records.flush_piece(PIECE_LAST, sink)?))
    }

    fn append_items_network(&mut self, second: &Second, sink: &mut impl Write) -> io::Result<u64> {
        if !second.network.is_empty() && !second.tick.has_network_interval() {
            return Err(crate::Refusal.into());
        }

        let mut written = 0_u64;
        let mut network_first = 0;
        for row in &second.network {
            let index = usize_from_u32(row.row);
            let process = second.processes.get(index).ok_or(crate::Refusal)?;
            if index < network_first || !process.identity.can_attribute_network() {
                return Err(crate::Refusal.into());
            }
            network_first = index.strict_add(1);
            written = written.strict_add(self.records.item(sink, |writer| {
                writer.byte(ITEM_NETWORK)?;
                writer.unsigned(u64::from(row.row))?;
                row.bytes.write(writer)
            })?);
        }

        Ok(written)
    }

    /// The file number, the gauge slot for a verified key, and the items the row needs.
    fn process_number(
        &mut self,
        identity: ProcessIdentity,
        entry: u32,
        programs: &impl Programs,
    ) -> (u32, Option<u32>, NewIdentity) {
        let (program_number, program) = self.programs.number(&mut self.counts, entry, programs);
        let number = u32_from_usize(self.counts.processes);
        let slot = if identity.unique_id == 0 {
            // Even the next observation of this pid needs a new number. Never look it up.
            None
        } else {
            let key = ProcessKey {
                identity,
                program: program_number,
            };
            match self.processes.intern(key) {
                Interned::Known(slot) => {
                    let prior = self.process_numbers[usize_from_u32(slot)];
                    return (
                        prior,
                        Some(slot),
                        NewIdentity {
                            program,
                            process: None,
                        },
                    );
                }
                Interned::New(slot) => {
                    assert_eq!(usize_from_u32(slot), self.process_numbers.len());
                    self.process_numbers.push(number);
                    self.starters.push(PROGRAM_LEFT_OUT);
                    self.gauges.set(slot, Gauges::default());
                    Some(slot)
                }
                Interned::Full => unreachable!("`fits` keeps the process table within its bound"),
            }
        };
        self.counts.processes = self.counts.processes.strict_add(1);
        let process = Some((identity, program_number));
        (number, slot, NewIdentity { program, process })
    }

    fn identity_items(
        &mut self,
        identity: NewIdentity,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<u64> {
        let mut written = 0_u64;
        if let Some(entry) = identity.program {
            written = written.strict_add(self.records.program_item(entry, programs, sink)?);
        }
        if let Some((process, program)) = identity.process {
            written = written.strict_add(self.records.item(sink, |writer| {
                writer.byte(ITEM_PROCESS)?;
                writer.signed(i64::from(process.pid))?;
                writer.unsigned(process.unique_id)?;
                writer.signed(i64::from(process.pid_version))?;
                writer.unsigned(process.start_awake_ns)?;
                writer.unsigned(program_reference(program))
            })?);
        }
        Ok(written)
    }

    fn process_row(
        &mut self,
        process: &SecondProcess,
        starter: u32,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<u64> {
        let (number, slot, identity) =
            self.process_number(process.identity, process.program, programs);
        let mut written = self.identity_items(identity, programs, sink)?;

        let stored = if let Some(slot) = slot {
            let prior = self.gauges.get(slot);
            let (stored, next) = gauges_stored(&process.usage, prior);
            self.gauges_since_mark.push((slot, prior));
            self.gauges.set(slot, next);
            stored
        } else {
            process.usage
        };
        let attribution = process.attribution.code();
        written = written.strict_add(self.records.item(sink, |writer| {
            writer.byte(ITEM_PROCESS_ROW)?;
            writer.unsigned(u64::from(number))?;
            usage_encode(&stored, process_gauge, attribution, writer)
        })?);
        self.counts.process_rows = self.counts.process_rows.strict_add(1);
        if let Some(slot) = slot {
            written = written.strict_add(self.process_starter(
                (slot, number),
                starter,
                programs,
                sink,
            )?);
        }
        Ok(written)
    }

    /// Names the program of run entry `entry` as the one that started the process of file number
    /// `number` and gauge slot `slot`, where the file does not say so already. One that is not
    /// known leaves what the file says.
    fn process_starter(
        &mut self,
        (slot, number): (u32, u32),
        entry: u32,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<u64> {
        let (program, new_program) = self.programs.number(&mut self.counts, entry, programs);
        let prior = self.starters[usize_from_u32(slot)];
        if program == PROGRAM_LEFT_OUT || program == prior {
            assert!(new_program.is_none());
            return Ok(0);
        }

        let mut written = 0_u64;
        if let Some(entry) = new_program {
            written = written.strict_add(self.records.program_item(entry, programs, sink)?);
        }
        self.starters_since_mark.push((slot, prior));
        self.starters[usize_from_u32(slot)] = program;
        written = written.strict_add(self.records.item(sink, |writer| {
            writer.byte(ITEM_STARTER)?;
            writer.unsigned(u64::from(number))?;
            writer.unsigned(u64::from(program))
        })?);
        Ok(written)
    }

    fn coalition_row(
        &mut self,
        coalition: &SecondCoalition,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<u64> {
        let (program, new_program) =
            self.programs
                .number(&mut self.counts, coalition.program, programs);
        let mut written = 0_u64;
        if let Some(entry) = new_program {
            written = written.strict_add(self.records.program_item(entry, programs, sink)?);
        }

        let key = CoalitionKey {
            id: coalition.coalition,
            program,
        };
        let number = match self.coalitions.intern(key) {
            Interned::Known(number) => number,
            Interned::New(number) => {
                written = written.strict_add(
                    self.records
                        .item(sink, |writer| coalition_encode(key, writer))?,
                );
                number
            }
            Interned::Full => unreachable!("`fits` keeps the coalition table within its bound"),
        };
        written = written.strict_add(self.records.item(sink, |writer| {
            writer.byte(ITEM_COALITION_ROW)?;
            writer.unsigned(u64::from(number))?;
            usage_encode(&coalition.usage, coalition_gauge, 0, writer)
        })?);
        self.counts.coalition_rows = self.counts.coalition_rows.strict_add(1);
        Ok(written)
    }
}

struct ProgramIndex {
    /// Each run dictionary entry's number in the file's program table plus one, zero where the
    /// file has not named it, and `PROGRAM_LEFT_OUT` where its name did not fit.
    entries: Vec<u32>,
    since_mark: Vec<u32>,
}

impl ProgramIndex {
    fn new(capacity: usize) -> Self {
        Self {
            entries: vec![0; RUN_PROGRAMS_MAX],
            since_mark: Vec::with_capacity(capacity),
        }
    }

    fn undo(&mut self) {
        for entry in self.since_mark.drain(..) {
            self.entries[entry_index(entry)] = 0;
        }
    }

    /// The file's number of the program of run dictionary entry `entry`, and the program where
    /// the file names it for the first time. A program whose name does not fit the file's
    /// table is left out.
    fn number(
        &mut self,
        counts: &mut Counts,
        entry: u32,
        programs: &impl Programs,
    ) -> (u32, Option<u32>) {
        if entry == PROGRAM_UNREAD {
            return (PROGRAM_LEFT_OUT, None);
        }
        let slot = self.entries[entry_index(entry)];
        if slot == PROGRAM_LEFT_OUT {
            return (PROGRAM_LEFT_OUT, None);
        }
        if slot > 0 {
            return (slot.strict_sub(1), None);
        }
        let bytes = programs.with_program(entry, program_bytes);
        self.since_mark.push(entry);
        if counts.programs < PROGRAMS_MAX
            && counts.program_text_bytes.strict_add(bytes) <= PROGRAM_TEXT_BYTES_MAX
        {
            let number = u32_from_usize(counts.programs);
            self.entries[entry_index(entry)] = number.strict_add(1);
            counts.programs = counts.programs.strict_add(1);
            counts.program_text_bytes = counts.program_text_bytes.strict_add(bytes);
            (number, Some(entry))
        } else {
            self.entries[entry_index(entry)] = PROGRAM_LEFT_OUT;
            (PROGRAM_LEFT_OUT, None)
        }
    }
}

struct RecordWriter {
    compressor: Compressor,
    piece: Vec<u8>,
    piece_length: usize,
    piece_number: usize,
    record: Vec<u8>,
}

impl RecordWriter {
    fn new() -> Self {
        Self {
            compressor: Compressor::new(1, PIECE_RAW_BYTES_MAX),
            piece: vec![0; PIECE_RAW_BYTES_MAX],
            piece_length: 0,
            piece_number: 0,
            record: vec![0; RECORD_HEAD_BYTES + RECORD_FIELDS_BYTES + PIECE_FRAME_BYTES_MAX],
        }
    }

    fn header(&mut self, header: &OpenHeader<'_>, sink: &mut impl Write) -> io::Result<u64> {
        self.piece_number = 0;
        self.piece_length = 0;

        let mut writer = Writer::new(&mut self.piece);
        header_encode(header, &mut writer).unwrap_or_else(|_| unreachable!());
        let length = writer.length();
        let record = self.record_fill(RECORD_HEADER, PIECE_LAST, length)?;
        sink.write_all(&self.record[..record])?;
        Ok(u64_from_usize(record))
    }

    fn program_item(
        &mut self,
        entry: u32,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<u64> {
        self.item(sink, |writer| {
            programs.with_program(entry, |program| {
                writer.byte(ITEM_PROGRAM)?;
                name_encode(program.executable_name, writer)?;
                match program.app_path {
                    Some(path) => {
                        writer.byte(1)?;
                        name_encode(path, writer)
                    }
                    None => writer.byte(0),
                }
            })
        })
    }

    /// Encodes one item into the piece, after writing the piece out as a record where the item
    /// might not fit, and returns the bytes written out.
    fn item(
        &mut self,
        sink: &mut impl Write,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<(), crate::Refusal>,
    ) -> io::Result<u64> {
        self.bounded_item::<ITEM_BYTES_MAX>(sink, encode)
    }

    fn bounded_item<const MAX: usize>(
        &mut self,
        sink: &mut impl Write,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<(), crate::Refusal>,
    ) -> io::Result<u64> {
        const { assert!(MAX <= PIECE_RAW_BYTES_MAX) };
        let mut written = 0_u64;
        if self.piece_length.strict_add(MAX) > PIECE_RAW_BYTES_MAX {
            written = self.flush_piece(0, sink)?;
        }
        let mut writer = Writer::new(&mut self.piece[self.piece_length..]);
        encode(&mut writer)?;
        assert!(writer.length() <= MAX);
        self.piece_length = self.piece_length.strict_add(writer.length());
        Ok(written)
    }

    /// Writes the piece out as a record, marked last with `PIECE_LAST`, and returns its bytes.
    fn flush_piece(&mut self, last: u8, sink: &mut impl Write) -> io::Result<u64> {
        assert!(self.piece_number < PIECES_MAX);
        let number = match u8::try_from(self.piece_number) {
            Ok(number) => number,
            Err(error) => unreachable!("a piece's number is under PIECES_MAX: {error}"),
        };
        let record = self.record_fill(RECORD_PIECE, number | last, self.piece_length)?;
        sink.write_all(&self.record[..record])?;
        self.piece_number = self.piece_number.strict_add(1);
        self.piece_length = 0;
        Ok(u64_from_usize(record))
    }

    /// Fills the record buffer with the first `raw_length` bytes of the piece, compressed, and
    /// returns the record's length.
    fn record_fill(&mut self, kind: u8, piece: u8, raw_length: usize) -> io::Result<usize> {
        let frame_start = RECORD_HEAD_BYTES + RECORD_FIELDS_BYTES;
        let frame = self
            .compressor
            .compress(&self.piece[..raw_length], &mut self.record[frame_start..])
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let length = RECORD_FIELDS_BYTES.strict_add(frame);
        let raw = u32_from_usize(raw_length);
        self.record[8] = kind;
        self.record[9] = piece;
        self.record[10..14].copy_from_slice(&raw.to_le_bytes());
        let end = RECORD_HEAD_BYTES.strict_add(length);
        let crc = crc32c(&self.record[RECORD_HEAD_BYTES..end]);
        let length_field = u32_from_usize(length);
        self.record[0..4].copy_from_slice(&length_field.to_le_bytes());
        self.record[4..8].copy_from_slice(&crc.to_le_bytes());
        Ok(end)
    }
}

impl Default for OpenFileWriter {
    fn default() -> Self {
        Self::new()
    }
}

/// The boot of a header's 16 bytes, which a writer gives as the session UUID's big-endian bits.
pub(crate) fn boot_of(bytes: &[u8]) -> u128 {
    let mut boot = [0_u8; 16];
    boot.copy_from_slice(bytes);
    u128::from_be_bytes(boot)
}

fn header_encode(header: &OpenHeader<'_>, writer: &mut Writer<'_>) -> Result<(), crate::Refusal> {
    writer.bytes(&OPEN_MAGIC)?;
    writer.unsigned(FORMAT_VERSION)?;
    writer.bytes(&header.run)?;
    writer.unsigned(u64::from(header.part))?;
    writer.unsigned(header.wall_minute)?;
    writer.bytes(&header.boot.to_be_bytes())?;
    writer.signed(header.retention_offset_ns)?;
    writer.unsigned(u64_from_usize(header.facts.len()))?;
    writer.bytes(header.facts)
}

/// A process's readings as the file stores them, gauges as their change since the file last
/// held them, and the gauges the file holds after this second. An absent gauge leaves the held
/// value as it was.
fn gauges_stored(
    usage: &Usage<PROCESS_READINGS>,
    prior: Gauges,
) -> (Usage<PROCESS_READINGS>, Gauges) {
    let mut stored = *usage;
    let mut next = prior;
    for gauge in 0..PROCESS_GAUGES {
        let reading = PROCESS_GAUGE_FIRST.strict_add(gauge);
        if usage.has(reading) {
            let value = usage.values[reading];
            if prior.known & (1 << gauge) != 0 {
                stored.values[reading] = value.wrapping_sub(prior.values[gauge]);
            }
            next.values[gauge] = value;
            next.known |= 1 << gauge;
        }
    }
    (stored, next)
}

/// Encodes a row's readings: the state byte, then, unless every reading is present and zero,
/// the presence bits, each present value, signed where `gauge` says it is a level and unsigned
/// where it is a counter, and each absent reading's reason.
fn usage_encode<const READINGS: usize>(
    usage: &Usage<READINGS>,
    gauge: impl Fn(usize) -> bool,
    attribution: u8,
    writer: &mut Writer<'_>,
) -> Result<(), crate::Refusal> {
    assert!(attribution <= STATE_ATTRIBUTION);
    let all = (1_u32 << READINGS).strict_sub(1);
    if usage.present == all && usage.values.iter().all(|&value| value == 0) {
        return writer.byte(attribution | STATE_IDLE);
    }
    writer.byte(attribution)?;
    writer.unsigned(u64::from(usage.present))?;
    for reading in 0..READINGS {
        if usage.has(reading) {
            let value = usage.values[reading];
            if gauge(reading) {
                writer.signed(value)?;
            } else {
                assert!(value >= 0, "a counter's change is never negative");
                writer.unsigned(value.cast_unsigned())?;
            }
        }
    }
    for reading in 0..READINGS {
        if !usage.has(reading) {
            let absence = usage.absences[reading];
            assert!(absence.is_some(), "an absent reading has its reason");
            writer.byte(absence.map_or(0, crate::second::Absence::code))?;
        }
    }
    Ok(())
}

fn coalition_encode(key: CoalitionKey, writer: &mut Writer<'_>) -> Result<(), crate::Refusal> {
    if key.program == PROGRAM_LEFT_OUT {
        writer.byte(ITEM_COALITION)?;
        writer.unsigned(key.id)
    } else {
        writer.byte(ITEM_COALITION_NAMED)?;
        writer.unsigned(key.id)?;
        writer.unsigned(u64::from(key.program))
    }
}

fn event_encode(
    event: &SecondEvent,
    number: u32,
    writer: &mut Writer<'_>,
) -> Result<(), crate::Refusal> {
    let tag = if event.exit.is_some() {
        ITEM_EXIT
    } else {
        ITEM_EVENT
    };
    writer.byte(tag)?;
    writer.unsigned(event.number)?;
    writer.byte(event.kind.code())?;
    writer.unsigned(u64::from(number))?;
    writer.unsigned(event.kind.coalition())?;
    writer.byte(event.kind.noticed_code())?;
    if let Some(exit) = &event.exit {
        exit.write(writer)?;
    }

    Ok(())
}

fn tick_encode(second: &Second, writer: &mut Writer<'_>) -> Result<(), crate::Refusal> {
    let tick = second.tick;
    writer.byte(ITEM_TICK)?;
    writer.unsigned(tick.tick)?;
    writer.unsigned(tick.wall_ns)?;
    writer.unsigned(tick.continuous_ns)?;
    writer.unsigned(tick.awake_ns)?;
    match tick.elapsed_ns {
        Some(elapsed) => {
            writer.byte(1)?;
            writer.unsigned(elapsed)?;
        }
        None => writer.byte(0)?,
    }
    writer.byte(tick.sources)
}

fn series_encode(series: Series, writer: &mut Writer<'_>) -> Result<(), crate::Refusal> {
    writer.unsigned(u64::from(series.reading))?;
    writer.unsigned(u64::from(series.instance))
}

fn name_encode(name: &[u8], writer: &mut Writer<'_>) -> Result<(), crate::Refusal> {
    if name.len() > NAME_BYTES_MAX {
        return Err(crate::Refusal);
    }
    writer.unsigned(u64_from_usize(name.len()))?;
    writer.bytes(name)
}

fn series_key(series: Series) -> u64 {
    (u64::from(series.reading) << 32) | u64::from(series.instance)
}

/// A program's reference in a process item: zero for a program left out, else its number plus
/// one.
fn program_reference(program: u32) -> u64 {
    if program == PROGRAM_LEFT_OUT {
        0
    } else {
        u64::from(program).strict_add(1)
    }
}

fn program_bytes(program: Program<'_>) -> usize {
    program
        .executable_name
        .len()
        .strict_add(program.app_path.map_or(0, <[u8]>::len))
}

fn entry_index(entry: u32) -> usize {
    let index = usize_from_u32(entry);
    assert!(
        index < RUN_PROGRAMS_MAX,
        "a run dictionary entry is within its bound"
    );
    index
}
