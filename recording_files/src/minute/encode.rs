//! The seal (docs/recording-format.md, Sealing, How a seal transposes): it writes a minute file
//! from an open file without holding the minute. The open file's tables, its programs,
//! processes, coalitions and labels, are read whole first. Its seconds are then read in passes:
//! one counts each process's and coalition's seconds, lists the whole-Mac series and measures the
//! events column; one or more stage what a group of columns needs in buffers taken at startup,
//! each sized for a chunk of the minute; and the last writes the events as it reads them. Each
//! column is measured, then written a segment at a time through a chunk compressed as it fills.
use std::io;

use super::{
    APP_SUMMARY_COLUMNS, EVENT_FIELDS, FIXED_COLUMNS, MINUTE_MAGIC, NETWORK_FIELDS, PROCESS_FIELDS,
    SPANS, SpanTotals, coalition_add, ids, member_add, members, minute_offset,
};
use crate::ReadError;
use crate::Refusal;
use crate::apps::{AppGrouping, slice};
use crate::bounds::{
    COALITION_ROWS_MAX, MACHINE_SERIES_MAX, MACHINE_VALUES_PER_SECOND_MAX, MINUTE_SUM_MAX,
    NAME_BYTES_MAX, PROCESS_ROWS_MAX, PROGRAMS_MAX, SECOND_COALITIONS_MAX, SECOND_EVENTS_MAX,
    SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::column::{
    FORM_NAMES, FORM_SIGNED, FORM_UNSIGNED, Measured, Segments, StreamedColumnWriter, WriteAt,
};
use crate::convert::{
    u16_from_usize, u32_from_usize, u64_from_usize, usize_from_u32, usize_from_u64,
};
use crate::facts::facts_decode;
use crate::machine::{Kind, machine_reading};
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedFile, DecodedProcess, FileCoalition, FileProcess,
    OpenFileReader, OpenHeader, OpenTables, Rows, Visit,
};
use crate::read_at::ReadAt;
use crate::second::{
    Absence, Attribution, COALITION_READINGS, MachineValue, NetworkBytes, NetworkRow,
    PROCESS_GAUGE_FIRST, PROCESS_READINGS, Series, Tick,
};
use crate::summary::{
    APP_SUMMARY_VALUES_MAX, AppSecond, AppSummary, MEASURES, Name, Named, Reading,
    SERIES_SUMMARY_VALUES_MAX, SeriesSummary, app_summary_encode, series_summary_encode,
};
use crate::varint::{VARINT_BYTES_MAX, Writer};
use group_seconds::{GroupSecondsStaging, group_seconds_segments};
use lines::{LinesRoom, line_columns, line_summaries_segments};

mod group_seconds;
mod lines;

/// The values a seal stages in one pass for the process and coalition readings' columns: 4 MiB,
/// so a minute of the most rows a file holds, 131,072, stages four readings a pass. Each pass
/// costs a read of the open file, and each value staged a page the process keeps touched. With
/// this room the highest peak measured was 55.2 MB, 11.9 MB under the cap
/// (docs/recording-research.md, Where the recording process's memory goes).
const STAGED_VALUES_MAX: usize = 1 << 19;
/// The App and process group summaries one pass gathers: one column of the most Apps a file
/// names, or more columns of fewer.
const STAGED_OWNERS_MAX: usize = PROGRAMS_MAX + 1;
/// The whole-Mac values a file holds at most, all of which one pass stages.
const STAGED_MACHINE_MAX: usize = SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX;

// A staged whole-Mac value's key holds its place in the file in 25 bits and its second in 7.
const _: () = assert!(STAGED_MACHINE_MAX < 1 << 25);
const _: () = assert!(SECONDS_MAX < 1 << 7);
// One reading of the most rows a file holds fits the staging, so every pass stages one at least.
const _: () = assert!(PROCESS_ROWS_MAX <= STAGED_VALUES_MAX);
const _: () = assert!(COALITION_ROWS_MAX <= STAGED_VALUES_MAX);

/// Where a seal reads a minute's seconds from, a pass at a time: each second's tick, whole-Mac
/// values, rows and events, in the order the open file holds them.
pub(crate) trait MinuteRows {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()>;
}

/// A decoded file hands out its seconds from memory, for tests and tools that hold a minute.
pub(crate) struct DecodedRows<'file>(pub(crate) &'file DecodedFile);

impl MinuteRows for DecodedRows<'_> {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()> {
        let file = self.0;
        assert_eq!(file.seconds.len(), file.tables.ticks.len());
        let of =
            |range: &std::ops::Range<u32>| usize_from_u32(range.start)..usize_from_u32(range.end);
        let mut network = file.network.as_slice();
        for (second, &tick) in file.seconds.iter().zip(&file.tables.ticks) {
            visit.second(tick)?;
            for &value in &file.machine[of(&second.machine)] {
                visit.machine(value)?;
            }
            for row in &file.process_rows[of(&second.processes)] {
                visit.process_row(row)?;
            }
            while let Some((row, rest)) = network.split_first() {
                if row.row >= second.processes.end {
                    break;
                }

                visit.network(&NetworkRow {
                    row: row.row.checked_sub(second.processes.start).ok_or(Refusal)?,
                    bytes: row.bytes,
                })?;
                network = rest;
            }
            for row in &file.coalition_rows[of(&second.coalitions)] {
                visit.coalition_row(row)?;
            }
            for event in &file.events[of(&second.events)] {
                visit.event(event)?;
            }
            visit.second_end()?;
        }
        if !network.is_empty() {
            return Err(Refusal.into());
        }

        Ok(())
    }
}

/// An open file hands out its seconds by reading its first `whole_length` bytes again, which
/// the read of its tables found whole, each pass.
struct OpenFileRows<'pass, Source: ReadAt + ?Sized> {
    reader: &'pass mut OpenFileReader,
    source: &'pass Source,
    whole_length: u64,
}

impl<Source: ReadAt + ?Sized> MinuteRows for OpenFileRows<'_, Source> {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()> {
        self.reader.replay(self.source, self.whole_length, visit)
    }
}

/// Rows whose every pass must hand out the seconds of `ticks`, in their order, and no other, so
/// a file that changed between the read of its tables and a pass fails the seal.
struct TicksChecked<'pass, Rows: MinuteRows> {
    rows: &'pass mut Rows,
    tables: &'pass OpenTables,
    network: NetworkStaged,
    census: bool,
}

impl<Rows: MinuteRows> MinuteRows for TicksChecked<'_, Rows> {
    fn pass(&mut self, visit: &mut impl Visit) -> io::Result<()> {
        let mut checked = TickCheck {
            tables: self.tables,
            seconds: 0,
            network: &mut self.network,
            census: self.census,
            readings: 0,
            visit,
        };
        self.rows.pass(&mut checked)?;
        if checked.seconds != self.tables.ticks.len()
            || checked.readings != checked.network.rows.len()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }

        self.census = false;
        Ok(())
    }
}

/// A pass's visitor that refuses a second the tables do not hold in its place, and hands every
/// item on to `visit`.
struct TickCheck<'pass, Visitor: Visit> {
    tables: &'pass OpenTables,
    /// The seconds the pass has handed out.
    seconds: usize,
    network: &'pass mut NetworkStaged,
    census: bool,
    readings: usize,
    visit: &'pass mut Visitor,
}

impl<Visitor: Visit> Visit for TickCheck<'_, Visitor> {
    fn header(&mut self, header: &OpenHeader<'_>) -> Result<(), Refusal> {
        self.visit.header(header)
    }

    fn second(&mut self, tick: Tick) -> Result<(), Refusal> {
        if self.tables.ticks.get(self.seconds) != Some(&tick) {
            return Err(Refusal);
        }
        self.seconds = self.seconds.strict_add(1);
        self.network.owners.clear();
        self.visit.second(tick)
    }

    fn program(
        &mut self,
        executable_name: &[u8],
        app_path: Option<&[u8]>,
    ) -> Result<(), ReadError> {
        self.visit.program(executable_name, app_path)
    }

    fn process(&mut self, process: FileProcess) -> Result<(), ReadError> {
        self.visit.process(process)
    }

    fn coalition(&mut self, coalition: FileCoalition) -> Result<(), Refusal> {
        self.visit.coalition(coalition)
    }

    fn label(&mut self, series: Series, number: u64, text: &[u8]) -> Result<(), Refusal> {
        self.visit.label(series, number, text)
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        self.visit.machine(value)
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        if self.census || !self.network.rows.is_empty() {
            if self.network.owners.len() == SECOND_PROCESSES_MAX {
                return Err(Refusal);
            }

            self.network.owners.push(row.process);
        }

        self.visit.process_row(row)
    }

    fn network(&mut self, row: &NetworkRow) -> Result<(), Refusal> {
        let second = self.seconds.checked_sub(1).ok_or(Refusal)?;
        let index = usize_from_u32(row.row);
        let owner = *self.network.owners.get(index).ok_or(Refusal)?;
        let process = self
            .tables
            .processes
            .get(usize_from_u32(owner))
            .ok_or(Refusal)?;
        if !self.tables.ticks[second].has_network_interval()
            || !process.identity.can_attribute_network()
            || self.readings == PROCESS_ROWS_MAX
        {
            return Err(Refusal);
        }

        let reading = NetworkReading {
            second: u16_from_usize(second),
            row: u16_from_usize(index),
            owner,
            bytes: row.bytes,
        };
        if self.census {
            self.network.rows.push(reading);
        } else if self.network.rows.get(self.readings) != Some(&reading) {
            return Err(Refusal);
        }

        self.readings = self.readings.strict_add(1);
        Ok(())
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        self.visit.coalition_row(row)
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        let index = self.seconds.checked_sub(1).ok_or(Refusal)?;
        event.check_exit(self.tables, self.tables.ticks[index].tick)?;
        self.visit.event(event)
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        self.visit.second_end()
    }
}

/// Writes a column measured first and then written, from the same segments, which `$body` gives
/// to `$segments`.
macro_rules! column_streamed {
    ($writer:expr, $out:expr, $id:expr, $form:expr, |$segments:ident| $body:expr) => {{
        let measured = $writer.measure(|$segments| $body)?;
        $writer.column($out, $id, $form, measured, |$segments| $body)?;
    }};
}

/// An App's or a group's summaries over a minute's spans, and in which spans it had a member.
#[derive(Clone, Copy, Default)]
struct AppSpans {
    summaries: [AppSummary; SPANS],
    present: [bool; SPANS],
}

/// A staged whole-Mac value: its series' place in the list, its place in the file and its
/// second, as one key that sorts by series and then by the file's order, and its value.
#[derive(Clone, Copy, Default)]
struct MachineStaged {
    key: u64,
    value: i64,
}

impl MachineStaged {
    fn series(self) -> usize {
        usize_from_u64(self.key >> 32)
    }

    fn second(self) -> usize {
        usize_from_u64(self.key & 0x7F)
    }
}

/// The rows of one kind, process or coalition, by owner: each owner's bitmap of the seconds it
/// has a row in, and where its rows start in the owner order, with one more for the end.
struct Owners {
    presence: Rows<u128>,
    starts: Vec<u32>,
}

impl Owners {
    fn with_room(presence: Rows<u128>) -> Self {
        let owners_max = presence.capacity();
        Self {
            presence,
            starts: Vec::with_capacity(owners_max.strict_add(1)),
        }
    }

    fn clear(&mut self, owners: usize) {
        self.presence.clear();
        self.presence.resize(owners, 0);
        self.starts.clear();
    }

    /// Counts `owner`'s row of `second`, or refuses an owner the tables do not name.
    fn row_add(&mut self, owner: u32, second: usize) -> Result<(), Refusal> {
        let bit = 1_u128.strict_shl(u32_from_usize(second));
        let presence = self
            .presence
            .get_mut(usize_from_u32(owner))
            .ok_or(Refusal)?;
        *presence |= bit;
        Ok(())
    }

    /// Numbers each owner's rows from where the owner before it ends.
    fn starts_count(&mut self) {
        let mut start = 0_u32;
        self.starts.push(0);
        for &bitmap in &self.presence {
            start = start.strict_add(bitmap.count_ones());
            self.starts.push(start);
        }
    }

    /// The rows the census counted, which `starts_count` numbered.
    fn rows(&self) -> usize {
        let Some(&end) = self.starts.last() else {
            unreachable!("the census numbers the rows before any pass places one");
        };
        usize_from_u32(end)
    }

    /// The place of `owner`'s row of `second` in the owner order, or a refusal where the census
    /// counted no such row.
    fn place(&self, owner: u32, second: usize) -> Result<usize, Refusal> {
        let owner = usize_from_u32(owner);
        let bit = 1_u128.strict_shl(u32_from_usize(second));
        let presence = *self.presence.get(owner).ok_or(Refusal)?;
        if presence & bit == 0 {
            return Err(Refusal);
        }
        let before = presence & bit.strict_sub(1);
        Ok(usize_from_u32(
            self.starts[owner].strict_add(before.count_ones()),
        ))
    }

    /// The places of `owner`'s rows.
    fn places(&self, owner: usize) -> std::ops::Range<usize> {
        usize_from_u32(self.starts[owner])..usize_from_u32(self.starts[owner.strict_add(1)])
    }
}

/// The rows' readings a pass stages: those from `first` to `end`, each as the values of `rows`
/// rows by place, from `at` in the staging.
#[derive(Clone, Copy, Default)]
struct ReadingsStaged {
    first: usize,
    end: usize,
    rows: usize,
    at: usize,
}

/// What a staging pass has room for: the readings from `first` of `readings` of `rows` rows, in
/// `room` values of the staging from `at`.
#[derive(Clone, Copy)]
struct StagingRoom {
    first: usize,
    readings: usize,
    rows: usize,
    at: usize,
    room: usize,
}

impl ReadingsStaged {
    /// The readings that fit `staging`'s room.
    fn fitting(staging: StagingRoom) -> Self {
        let StagingRoom {
            first,
            readings,
            rows,
            at,
            room,
        } = staging;
        let fitting = room.checked_div(rows).unwrap_or(readings);
        Self {
            first,
            end: first.strict_add(fitting).min(readings),
            rows,
            at,
        }
    }

    fn holds(self, reading: usize) -> bool {
        (self.first..self.end).contains(&reading)
    }

    /// Where `reading`'s values lie in the staging.
    fn values_of(self, reading: usize) -> std::ops::Range<usize> {
        assert!(self.holds(reading));
        let start = self
            .at
            .strict_add(reading.strict_sub(self.first).strict_mul(self.rows));
        start..start.strict_add(self.rows)
    }

    /// Where the staged readings end in the staging.
    fn end_at(self) -> usize {
        self.at
            .strict_add(self.end.strict_sub(self.first).strict_mul(self.rows))
    }

    /// Stages the readings of the row at `place`, whose values are `row`.
    fn stage(self, place: usize, row: &[i64], values: &mut [i64]) {
        for (offset, &value) in row[self.first..self.end].iter().enumerate() {
            let at = self.at.strict_add(offset.strict_mul(self.rows));
            values[at.strict_add(place)] = value;
        }
    }
}

/// Seals open files into minute files through buffers taken once (coding-style.md, Memory).
pub struct MinuteEncoder {
    writer: StreamedColumnWriter,
    grouping: AppGrouping,
    series: Vec<Series>,
    processes: Owners,
    network: NetworkStaged,
    coalitions: Owners,
    events: Measured,
    extended_events: bool,
    app_spans: Rows<AppSpans>,
    owners_per_pass: usize,
    app_seconds: Vec<AppSecond>,
    machine: Vec<MachineStaged>,
    lines: LinesRoom,
    values: Vec<i64>,
    process_present: Vec<u32>,
    process_absences: Vec<[Option<Absence>; PROCESS_READINGS]>,
    process_attributions: Vec<Attribution>,
    coalition_present: Vec<u32>,
    coalition_absences: Vec<[Option<Absence>; COALITION_READINGS]>,
}

impl MinuteEncoder {
    #[must_use]
    pub fn new() -> Self {
        Self::with_scratch(
            Rows::with_capacity(PROCESS_ROWS_MAX),
            Rows::with_capacity(STAGED_OWNERS_MAX),
            STAGED_OWNERS_MAX,
        )
    }

    pub(crate) fn for_sealing() -> io::Result<Self> {
        // Stage about 1.7 MiB of summaries at a time in the recorder. A single wider
        // column still fits in full, even at the format limit.
        Ok(Self::with_scratch(
            Rows::mapped(PROCESS_ROWS_MAX)?,
            Rows::mapped(STAGED_OWNERS_MAX)?,
            4096,
        ))
    }

    pub(crate) fn release(&mut self) -> [io::Result<()>; 2] {
        [self.processes.presence.release(), self.app_spans.release()]
    }

    fn with_scratch(
        presence: Rows<u128>,
        app_spans: Rows<AppSpans>,
        owners_per_pass: usize,
    ) -> Self {
        Self {
            writer: StreamedColumnWriter::new(3),
            grouping: AppGrouping::new(),
            series: Vec::with_capacity(MACHINE_SERIES_MAX + MACHINE_VALUES_PER_SECOND_MAX),
            processes: Owners::with_room(presence),
            network: NetworkStaged {
                owners: Vec::with_capacity(SECOND_PROCESSES_MAX),
                rows: Vec::with_capacity(PROCESS_ROWS_MAX),
            },
            coalitions: Owners::with_room(Rows::with_capacity(COALITION_ROWS_MAX)),
            events: Measured::default(),
            extended_events: false,
            app_spans,
            owners_per_pass,
            app_seconds: Vec::with_capacity(STAGED_OWNERS_MAX),
            machine: Vec::with_capacity(STAGED_MACHINE_MAX),
            lines: LinesRoom::new(),
            values: Vec::with_capacity(STAGED_VALUES_MAX),
            process_present: Vec::with_capacity(PROCESS_ROWS_MAX),
            process_absences: Vec::with_capacity(PROCESS_ROWS_MAX),
            process_attributions: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalition_present: Vec::with_capacity(COALITION_ROWS_MAX),
            coalition_absences: Vec::with_capacity(COALITION_ROWS_MAX),
        }
    }

    /// Writes the minute file of `file`, a whole decoded minute, retained at `stamp`, to `out`,
    /// and returns its length.
    pub fn encode(
        &mut self,
        file: &DecodedFile,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        // A caller can regroup decoded rows without going through the open file's tick checks.
        for second in &file.seconds {
            if second.processes.len() > SECOND_PROCESSES_MAX
                || second.coalitions.len() > SECOND_COALITIONS_MAX
                || second.events.len() > SECOND_EVENTS_MAX
            {
                return Err(Refusal.into());
            }
        }
        if file.network.len() > file.process_rows.len()
            || !file
                .network
                .is_sorted_by(|left, right| left.row < right.row)
        {
            return Err(Refusal.into());
        }

        self.encode_passes(&file.tables, &mut DecodedRows(file), stamp, out)
    }

    /// Writes the minute file of the open file `source`, whose header, tables and ticks
    /// `read_tables` read into `tables`, retained at `stamp`, to `out`, and returns its length.
    /// It reads the file's seconds again in passes, through `reader`, so it never holds them.
    pub fn encode_open(
        &mut self,
        tables: &OpenTables,
        reader: &mut OpenFileReader,
        source: &(impl ReadAt + ?Sized),
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        let mut rows = OpenFileRows {
            reader,
            source,
            whole_length: tables.whole_length,
        };
        self.encode_passes(tables, &mut rows, stamp, out)
    }

    /// Writes the minute file whose header, tables and ticks `tables` holds and whose seconds
    /// `rows` hands out a pass at a time, retained at `stamp`, to `out`, and returns its length.
    /// A pass whose seconds are not the tables' ticks fails it.
    pub(crate) fn encode_passes(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        assert!(!tables.ticks.is_empty(), "an empty minute is not saved");
        assert!(tables.ticks.len() <= SECONDS_MAX);
        self.network.rows.clear();
        let mut checked = TicksChecked {
            rows,
            tables,
            network: std::mem::take(&mut self.network),
            census: true,
        };
        let result = self.encode_passes_checked(tables, &mut checked, stamp, out);
        self.network = checked.network;

        result
    }

    fn encode_passes_checked(
        &mut self,
        tables: &OpenTables,
        rows: &mut TicksChecked<'_, impl MinuteRows>,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        let facts = facts_decode(&tables.facts)?;
        let levels = facts
            .levels
            .map(|levels| levels.map(|level| level.logical_cpus));
        self.grouping.group(tables);
        self.encode_passes_census(tables, rows)?;
        let mut plan = self.encode_passes_stage_first(tables, rows)?;
        self.lines
            .summarize(tables, levels, &self.series, &self.machine)?;
        let readings = summary_readings(&self.series);
        let column_count = FIXED_COLUMNS
            .strict_add(usize::from(!rows.network.rows.is_empty()))
            .strict_add(usize::from(coalitions_named(tables)))
            .strict_add(self.series.len())
            .strict_add(readings)
            .strict_add(self.lines.columns_count());
        let spans = span_totals(tables)?;
        self.writer.begin(column_count, |fields| {
            header_encode(tables, stamp, &spans, fields)
        })?;
        self.encode_passes_columns_app_tables(tables, out)?;
        self.encode_passes_columns_app_summaries(tables, rows, out)?;
        self.encode_passes_columns_members(tables, out)?;
        self.encode_passes_columns_machine_summaries(tables, out)?;
        self.encode_passes_columns_line_summaries(out)?;
        column_streamed!(self.writer, out, ids::LINE_COUNTS, FORM_NAMES, |segments| {
            self.lines.counts.segments(segments)
        });
        self.encode_passes_columns_seconds(tables, rows, &mut plan, out)?;
        self.encode_passes_columns_tables(tables, out)?;
        self.encode_passes_columns_machine(tables, out)?;
        self.encode_passes_columns_processes(tables, rows, &mut plan, out)?;
        self.encode_passes_columns_coalitions(tables, rows, &mut plan, out)?;
        self.encode_passes_events(rows, out)?;
        self.writer.finish(out, MINUTE_MAGIC)
    }

    /// The first pass: each process's and coalition's seconds, the whole-Mac series, sorted, and
    /// the events column's measure. Refuses a minute that names more series than a file holds.
    fn encode_passes_census(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
    ) -> io::Result<()> {
        self.processes.presence.prepare(tables.processes.len())?;
        self.processes.clear(tables.processes.len());
        self.coalitions.clear(tables.coalitions.len());
        self.series.clear();
        let Self {
            writer,
            series,
            processes,
            coalitions,
            ..
        } = self;
        self.extended_events = false;
        self.events = writer.measure(|events| {
            let mut census = Census {
                second: None,
                series,
                processes,
                coalitions,
                events,
                event_before: EventBefore::default(),
                extended: &mut self.extended_events,
            };
            rows.pass(&mut census)
        })?;
        self.processes.starts_count();
        self.coalitions.starts_count();
        Ok(())
    }
}

impl Default for MinuteEncoder {
    fn default() -> Self {
        Self::new()
    }
}

/// The event before the one being encoded: its second, number and process.
#[derive(Clone, Copy, Default)]
struct EventBefore {
    second: usize,
    number: u64,
    process: u32,
}

/// Writes one event, as its second, number and process as their change from the event before
/// it, then its kind, coalition and how it was noticed.
fn event_segment(
    second: usize,
    event: &DecodedEvent,
    before: &mut EventBefore,
    segments: &mut impl Segments,
) -> io::Result<()> {
    let previous = *before;
    *before = EventBefore {
        second,
        number: event.number,
        process: event.process,
    };
    let kind = if event.exit.is_some() {
        super::EXIT_WITH_EVIDENCE
    } else {
        event.kind
    };
    let bound = if event.exit.is_some() {
        super::EVENT_BYTES_MAX
    } else {
        EVENT_FIELDS * VARINT_BYTES_MAX
    };

    segments.segment(bound, |values| {
        values.signed(i64::try_from(second.strict_sub(previous.second)).map_err(|_| Refusal)?)?;
        values.signed(event.number.wrapping_sub(previous.number).cast_signed())?;
        values.signed(i64::from(event.process).strict_sub(i64::from(previous.process)))?;
        values.signed(i64::from(kind))?;
        values.signed(event.coalition.cast_signed())?;
        values.signed(i64::from(event.noticed))?;
        if let Some(exit) = &event.exit {
            exit.write(values)?;
        }

        Ok(EVENT_FIELDS)
    })
}

/// The first pass's visitor.
struct Census<'pass, Events: Segments> {
    second: Option<usize>,
    series: &'pass mut Vec<Series>,
    processes: &'pass mut Owners,
    coalitions: &'pass mut Owners,
    events: &'pass mut Events,
    extended: &'pass mut bool,
    event_before: EventBefore,
}

impl<Events: Segments> Visit for Census<'_, Events> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        Ok(())
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        // The list holds a file's series and a second's values, which a read checks as the
        // second ends, so only a file that changed since that read fills it.
        if self.series.len() == self.series.capacity() {
            return Err(Refusal);
        }
        self.series.push(value.series);
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        self.processes.row_add(row.process, second_of(self.second))
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        self.coalitions
            .row_add(row.coalition, second_of(self.second))
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        let second = second_of(self.second);
        *self.extended |= event.exit.is_some();
        event_segment(second, event, &mut self.event_before, self.events).map_err(|_| Refusal)
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        self.series.sort_unstable();
        self.series.dedup();
        if self.series.len() > MACHINE_SERIES_MAX {
            return Err(Refusal);
        }
        Ok(())
    }
}

/// The second a pass is in once the next opens, from `second`, the one it was in, or none.
fn second_next(second: Option<usize>) -> usize {
    second.map_or(0, |second| second.strict_add(1))
}

/// The second a pass is in, which a row comes only after.
fn second_of(second: Option<usize>) -> usize {
    match second {
        Some(second) => second,
        None => unreachable!("a pass hands out a row only inside a second"),
    }
}

/// The count of readings of `series` whose kind this build knows, which take a summary column
/// each.
fn summary_readings(series: &[Series]) -> usize {
    let mut readings = 0_usize;
    let mut last = None;
    for one in series {
        if last != Some(one.reading) && machine_reading(one.reading).is_some() {
            readings = readings.strict_add(1);
        }
        last = Some(one.reading);
    }
    readings
}

/// Which staging pass a pass is: the first stages what the minute's other passes keep, the
/// whole-Mac values and each row's presence, absences and attribution.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StagePass {
    First,
    Again,
}

/// What the staging holds of the process and coalition readings.
#[derive(Clone, Copy, Default)]
struct Plan {
    processes: ReadingsStaged,
    coalitions: ReadingsStaged,
}

/// A staging pass's visitor: the App summaries of columns `apps` of the App column list, the
/// whole-Mac values where `machine`, and the process and coalition readings `plan` names, with
/// each row's presence, absences and attribution where `rows_first`.
struct Stage<'pass> {
    second: Option<usize>,
    tick: Option<Tick>,
    part: u32,
    apps: std::ops::Range<usize>,
    app_owners: [usize; 2],
    grouping: &'pass AppGrouping,
    app_spans: &'pass mut [AppSpans],
    app_seconds: &'pass mut [AppSecond],
    machine: Option<(&'pass [Series], &'pass mut Vec<MachineStaged>)>,
    plan: Plan,
    rows_first: bool,
    processes: &'pass Owners,
    coalitions: &'pass Owners,
    values: &'pass mut [i64],
    process_present: &'pass mut [u32],
    process_absences: &'pass mut [[Option<Absence>; PROCESS_READINGS]],
    process_attributions: &'pass mut [Attribution],
    coalition_present: &'pass mut [u32],
    coalition_absences: &'pass mut [[Option<Absence>; COALITION_READINGS]],
}

/// The App summary column `column` of the list: whether it is a group's, and its measure.
fn app_column(column: usize) -> (bool, usize) {
    (column >= MEASURES.len(), column.strict_rem(MEASURES.len()))
}

impl Stage<'_> {
    /// Where column `column`'s owners start in the staged summaries, and how many it has.
    fn app_range(&self, column: usize) -> std::ops::Range<usize> {
        let mut start = 0_usize;
        for before in self.apps.start..column {
            start = start.strict_add(self.app_owners[usize::from(app_column(before).0)]);
        }
        start..start.strict_add(self.app_owners[usize::from(app_column(column).0)])
    }

    /// The staged second of owner `owner` of column `column`.
    fn app_second(&mut self, column: usize, owner: u32) -> &mut AppSecond {
        let at = self
            .app_range(column)
            .start
            .strict_add(usize_from_u32(owner));
        &mut self.app_seconds[at]
    }
}

impl Visit for Stage<'_> {
    fn second(&mut self, tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        self.tick = Some(tick);
        self.app_seconds.fill(AppSecond::default());
        Ok(())
    }

    fn machine(&mut self, value: MachineValue) -> Result<(), Refusal> {
        let Some((series, staged)) = &mut self.machine else {
            return Ok(());
        };
        // The census listed every series of the minute, and a file holds at most the values
        // the staging does, so a pass that meets another series or more values read a file
        // that changed since.
        let index = series.binary_search(&value.series).map_err(|_| Refusal)?;
        if staged.len() == staged.capacity() {
            return Err(Refusal);
        }
        let place = u64_from_usize(staged.len());
        let second = u64_from_usize(second_of(self.second));
        staged.push(MachineStaged {
            key: (u64_from_usize(index) << 32) | (place << 7) | second,
            value: value.value,
        });
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        // The census counted the row, so its process is one the tables and the grouping name.
        let place = self.processes.place(row.process, second_of(self.second))?;
        for column in self.apps.clone() {
            let (groups, measure) = app_column(column);
            let owner = if groups {
                self.grouping.process_group[usize_from_u32(row.process)]
            } else {
                self.grouping.process_app[usize_from_u32(row.process)]
            };
            member_add(
                self.app_second(column, owner),
                &row.usage,
                row.attribution,
                MEASURES[measure],
            )?;
        }
        self.plan
            .processes
            .stage(place, &row.usage.values, self.values);
        if self.rows_first {
            self.process_present[place] = row.usage.present;
            self.process_absences[place] = row.usage.absences;
            self.process_attributions[place] = row.attribution;
        }
        Ok(())
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        let place = self
            .coalitions
            .place(row.coalition, second_of(self.second))?;
        for column in self.apps.clone() {
            let (groups, measure) = app_column(column);
            let owner = if groups {
                self.grouping.coalition_group[usize_from_u32(row.coalition)]
            } else {
                self.grouping.coalition_app[usize_from_u32(row.coalition)]
            };
            if let Some(owner) = owner {
                coalition_add(
                    self.app_second(column, owner),
                    &row.usage,
                    &MEASURES[measure],
                )?;
            }
        }
        self.plan
            .coalitions
            .stage(place, &row.usage.values, self.values);
        if self.rows_first {
            self.coalition_present[place] = row.usage.present;
            self.coalition_absences[place] = row.usage.absences;
        }
        Ok(())
    }

    fn second_end(&mut self) -> Result<(), Refusal> {
        let Some(tick) = self.tick else {
            unreachable!("a second ends only after its tick");
        };
        let offset = minute_offset(tick.wall_ns);
        let name = Name {
            offset,
            run: 0,
            part: self.part,
            tick: tick.tick,
        };
        let span = usize_from_u32(offset / 10);
        for column in self.apps.clone() {
            let kind = MEASURES[app_column(column).1].kind;
            let owners = self.app_range(column);
            let spans = &mut self.app_spans[owners.clone()];
            for (spans, one) in spans.iter_mut().zip(&self.app_seconds[owners]) {
                if one.known.strict_add(one.unknown) > 0 {
                    spans.summaries[span].add(kind, *one, tick.elapsed_ns, name)?;
                    spans.present[span] = true;
                }
            }
        }
        Ok(())
    }
}

impl MinuteEncoder {
    /// The App summary columns from `first` that fit the staging together.
    fn apps_fitting(&self, first: usize) -> std::ops::Range<usize> {
        let owners = [self.grouping.apps.len(), self.grouping.groups.len()];
        let mut staged = 0_usize;
        let mut end = first;
        while end < APP_SUMMARY_COLUMNS {
            let more = owners[usize::from(app_column(end).0)];
            if end > first && staged.strict_add(more) > self.owners_per_pass {
                break;
            }
            staged = staged.strict_add(more);
            end = end.strict_add(1);
        }
        assert!(
            end > first,
            "one column of the most owners fits the staging"
        );
        first..end
    }

    /// The first staging pass: the App summary columns that fit, every whole-Mac value, and as
    /// many process and then coalition readings as fit, with every row's presence, absences and
    /// attribution.
    fn encode_passes_stage_first(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
    ) -> io::Result<Plan> {
        let process_rows = self.processes.rows();
        let coalition_rows = self.coalitions.rows();
        let processes = ReadingsStaged::fitting(StagingRoom {
            first: 0,
            readings: PROCESS_READINGS,
            rows: process_rows,
            at: 0,
            room: STAGED_VALUES_MAX,
        });
        let at = processes.end_at();
        let coalitions = ReadingsStaged::fitting(StagingRoom {
            first: 0,
            readings: COALITION_READINGS,
            rows: coalition_rows,
            at,
            room: STAGED_VALUES_MAX.strict_sub(at),
        });
        let plan = Plan {
            processes,
            coalitions,
        };
        self.process_present.clear();
        self.process_present.resize(process_rows, 0);
        self.process_absences.clear();
        self.process_absences
            .resize(process_rows, [None; PROCESS_READINGS]);
        self.process_attributions.clear();
        self.process_attributions
            .resize(process_rows, Attribution::App);
        self.coalition_present.clear();
        self.coalition_present.resize(coalition_rows, 0);
        self.coalition_absences.clear();
        self.coalition_absences
            .resize(coalition_rows, [None; COALITION_READINGS]);
        self.machine.clear();
        let apps = self.apps_fitting(0);
        self.stage(tables, rows, apps, plan, StagePass::First)?;
        self.machine.sort_unstable_by_key(|staged| staged.key);
        Ok(plan)
    }

    /// A staging pass of the App summary columns `apps` and the readings `plan` names, and in
    /// the first, of every whole-Mac value and each row's presence, absences and attribution.
    fn stage(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        apps: std::ops::Range<usize>,
        plan: Plan,
        pass: StagePass,
    ) -> io::Result<()> {
        let first = pass == StagePass::First;
        let app_owners = [self.grouping.apps.len(), self.grouping.groups.len()];
        let staged_owners = apps
            .clone()
            .map(|column| app_owners[usize::from(app_column(column).0)])
            .sum();
        self.app_spans.clear();
        self.app_spans.prepare(staged_owners)?;
        self.app_spans.resize(staged_owners, AppSpans::default());
        self.app_seconds.clear();
        self.app_seconds.resize(staged_owners, AppSecond::default());
        let staged_values = plan.end_at();
        if staged_values > 0 {
            // A pass of App summaries alone keeps the readings an earlier pass staged.
            self.values.clear();
            self.values.resize(staged_values, 0);
        }
        let mut stage = Stage {
            second: None,
            tick: None,
            part: tables.part,
            apps,
            app_owners,
            grouping: &self.grouping,
            app_spans: &mut self.app_spans,
            app_seconds: &mut self.app_seconds,
            machine: first.then_some((self.series.as_slice(), &mut self.machine)),
            plan,
            rows_first: first,
            processes: &self.processes,
            coalitions: &self.coalitions,
            values: &mut self.values,
            process_present: &mut self.process_present,
            process_absences: &mut self.process_absences,
            process_attributions: &mut self.process_attributions,
            coalition_present: &mut self.coalition_present,
            coalition_absences: &mut self.coalition_absences,
        };
        rows.pass(&mut stage)
    }

    fn encode_passes_columns_app_tables(
        &mut self,
        tables: &OpenTables,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let (writer, grouping) = (&mut self.writer, &self.grouping);
        let text = &tables.program_text;
        column_streamed!(writer, out, ids::APPS, FORM_NAMES, |segments| {
            for app in &grouping.apps {
                segments.segment(NAME_SEGMENT_BYTES, |values| {
                    values.unsigned(u64::from(app.kind.code()))?;
                    name_encode(slice(text, &app.key), values)?;
                    Ok(1)
                })?;
            }
            Ok(())
        });
        column_streamed!(writer, out, ids::GROUPS, FORM_NAMES, |segments| {
            for group in &grouping.groups {
                segments.segment(NAME_SEGMENT_BYTES, |values| {
                    values.unsigned(u64::from(group.app))?;
                    name_encode(slice(text, &group.name), values)?;
                    Ok(1)
                })?;
            }
            Ok(())
        });
        Ok(())
    }

    /// The App and process group summary columns, those the first pass did not stage staged by
    /// passes of their own.
    fn encode_passes_columns_app_summaries(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let mut apps = self.apps_fitting(0);
        loop {
            let mut start = 0_usize;
            for column in apps.clone() {
                let (groups, measure) = app_column(column);
                let owners = if groups {
                    self.grouping.groups.len()
                } else {
                    self.grouping.apps.len()
                };
                let id = if groups {
                    ids::group_summary(measure)
                } else {
                    ids::app_summary(measure)
                };
                let spans = &self.app_spans[start..start.strict_add(owners)];
                start = start.strict_add(owners);
                let writer = &mut self.writer;
                column_streamed!(writer, out, id, FORM_SIGNED, |segments| {
                    app_summaries_segments(spans, segments)
                });
            }
            if apps.end == APP_SUMMARY_COLUMNS {
                return Ok(());
            }
            apps = self.apps_fitting(apps.end);
            self.stage(
                tables,
                rows,
                apps.clone(),
                Plan::default(),
                StagePass::Again,
            )?;
        }
    }

    /// One availability column shared by Apps, process groups and all their measures.
    fn encode_passes_columns_members(
        &mut self,
        tables: &OpenTables,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let grouping = &self.grouping;
        let (processes, coalitions) = (&self.processes, &self.coalitions);
        let attributions = &self.process_attributions;
        let process_absences = &self.process_absences;
        let coalition_absences = &self.coalition_absences;
        column_streamed!(self.writer, out, ids::MEMBERS, FORM_NAMES, |segments| {
            for process in 0..processes.presence.len() {
                let owners = [
                    grouping.process_app[process],
                    grouping.process_group[process],
                ];
                members_segment(
                    &tables.ticks,
                    (processes, process),
                    owners,
                    segments,
                    |row, span, baseline| {
                        members::process_status(
                            span,
                            &process_absences[row],
                            attributions[row],
                            baseline,
                        )
                    },
                )?;
            }
            for coalition in 0..coalitions.presence.len() {
                let (Some(app), Some(group)) = (
                    grouping.coalition_app[coalition],
                    grouping.coalition_group[coalition],
                ) else {
                    continue;
                };
                members_segment(
                    &tables.ticks,
                    (coalitions, coalition),
                    [app, group],
                    segments,
                    |row, span, baseline| {
                        members::coalition_status(span, &coalition_absences[row], baseline)
                    },
                )?;
            }
            Ok(())
        });
        Ok(())
    }

    /// One column a whole-Mac reading of its summaries: for each of its instances, the
    /// instance and its six spans.
    fn encode_passes_columns_machine_summaries(
        &mut self,
        tables: &OpenTables,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let (writer, series, machine) = (&mut self.writer, &self.series, &self.machine);
        let mut start = 0_usize;
        let mut staged = 0_usize;
        while start < series.len() {
            let code = series[start].reading;
            let end = start.strict_add(
                series[start..]
                    .iter()
                    .take_while(|one| one.reading == code)
                    .count(),
            );
            let staged_end = staged.strict_add(
                machine[staged..]
                    .iter()
                    .take_while(|value| value.series() < end)
                    .count(),
            );
            if let Some(reading) = machine_reading(code) {
                let values = &machine[staged..staged_end];
                let id = ids::machine_summary(code);
                let instances = &series[start..end];
                column_streamed!(writer, out, id, FORM_SIGNED, |segments| {
                    machine_summaries_segments(
                        tables,
                        reading.kind,
                        start,
                        instances,
                        values,
                        segments,
                    )
                });
            }
            start = end;
            staged = staged_end;
        }
        Ok(())
    }

    /// One column a line of its summaries, which `summarize` gathered: for each of its
    /// instances, the instance and its six spans.
    fn encode_passes_columns_line_summaries(&mut self, out: &mut impl WriteAt) -> io::Result<()> {
        let (writer, lines) = (&mut self.writer, &self.lines.lines);
        for code_lines in line_columns(lines) {
            let id = ids::line_summary(code_lines[0].line.code());
            column_streamed!(writer, out, id, FORM_SIGNED, |segments| {
                line_summaries_segments(code_lines, segments)
            });
        }
        Ok(())
    }

    /// The seconds, then a column of each process group's seconds under each measure, staged
    /// after what `plan` holds where they fit there.
    fn encode_passes_columns_seconds(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        plan: &mut Plan,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let writer = &mut self.writer;
        column_streamed!(writer, out, ids::SECONDS, FORM_UNSIGNED, |segments| {
            for &tick in &tables.ticks {
                segments.segment(7 * VARINT_BYTES_MAX, |values| second_encode(tick, values))?;
            }
            Ok(())
        });
        let groups = self.grouping.groups.len();
        let mut staging = GroupSecondsStaging {
            rows,
            plan,
            staged: ReadingsStaged::default(),
            values: &mut self.values,
            processes: &self.processes,
            coalitions: &self.coalitions,
            grouping: &self.grouping,
            groups,
            seconds: tables.ticks.len(),
        };
        for measure in 0..MEASURES.len() {
            let units = measure.strict_mul(groups)..measure.strict_add(1).strict_mul(groups);
            column_streamed!(
                writer,
                out,
                ids::group_seconds(measure),
                FORM_SIGNED,
                |segments| { group_seconds_segments(&mut staging, units.clone(), segments) }
            );
        }
        Ok(())
    }

    fn encode_passes_columns_tables(
        &mut self,
        tables: &OpenTables,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let writer = &mut self.writer;
        let text = &tables.program_text;
        column_streamed!(writer, out, ids::PROGRAMS, FORM_NAMES, |segments| {
            for program in &tables.programs {
                segments.segment(2 * NAME_SEGMENT_BYTES, |values| {
                    name_encode(slice(text, &program.executable_name), values)?;
                    match &program.app_path {
                        Some(path) => {
                            values.unsigned(1)?;
                            name_encode(slice(text, path), values)?;
                        }
                        None => values.unsigned(0)?,
                    }
                    Ok(1)
                })?;
            }
            Ok(())
        });
        column_streamed!(writer, out, ids::PROCESSES, FORM_SIGNED, |segments| {
            processes_segments(&tables.processes, segments)
        });
        column_streamed!(writer, out, ids::COALITIONS, FORM_UNSIGNED, |segments| {
            for coalition in &tables.coalitions {
                segments.segment(VARINT_BYTES_MAX, |values| {
                    values.unsigned(coalition.id)?;
                    Ok(1)
                })?;
            }
            Ok(())
        });
        column_streamed!(writer, out, ids::LABELS, FORM_NAMES, |segments| {
            for label in &tables.labels {
                segments.segment(3 * VARINT_BYTES_MAX + NAME_SEGMENT_BYTES, |values| {
                    values.unsigned(u64::from(label.series.reading))?;
                    values.unsigned(u64::from(label.series.instance))?;
                    values.unsigned(label.number)?;
                    name_encode(DecodedFile::text(&tables.label_text, &label.text), values)?;
                    Ok(1)
                })?;
            }
            Ok(())
        });
        if coalitions_named(tables) {
            let id = ids::COALITION_PROGRAMS;
            column_streamed!(writer, out, id, FORM_UNSIGNED, |segments| {
                for coalition in &tables.coalitions {
                    segments.segment(VARINT_BYTES_MAX, |values| {
                        values.unsigned(program_reference(coalition.program))?;
                        Ok(1)
                    })?;
                }
                Ok(())
            });
        }
        Ok(())
    }

    /// One column a whole-Mac series: a bitmap of the file's seconds that hold it, then its
    /// value in each of them, the first where a second holds two.
    fn encode_passes_columns_machine(
        &mut self,
        tables: &OpenTables,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let (writer, series, machine) = (&mut self.writer, &self.series, &self.machine);
        let seconds = tables.ticks.len();
        let mut staged = 0_usize;
        for (index, &one) in series.iter().enumerate() {
            let end = staged.strict_add(
                machine[staged..]
                    .iter()
                    .take_while(|value| value.series() == index)
                    .count(),
            );
            let values = &machine[staged..end];
            column_streamed!(writer, out, ids::machine(one), FORM_SIGNED, |segments| {
                segments.segment(
                    seconds.strict_add(2).strict_mul(VARINT_BYTES_MAX),
                    |writer| machine_column_encode(values, writer),
                )
            });
            staged = end;
        }
        Ok(())
    }

    /// The process columns: each process's bitmap of seconds, then a column a reading of the
    /// values present, sorted by process and second, gauges as their change from the process's
    /// value before, then the absences, then the rows whose App takes none of their changes.
    fn encode_passes_columns_processes(
        &mut self,
        tables: &OpenTables,
        rows: &mut TicksChecked<'_, impl MinuteRows>,
        plan: &mut Plan,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let (writer, owners) = (&mut self.writer, &self.processes);
        column_streamed!(
            writer,
            out,
            ids::PROCESS_PRESENCE,
            FORM_UNSIGNED,
            |segments| { bitmaps_segments(owners, segments) }
        );
        self.columns_readings(tables, rows, plan, out, RowKind::Process)?;
        let (writer, present) = (&mut self.writer, &mut self.process_present);
        let absences = &self.process_absences;
        column_streamed!(
            writer,
            out,
            ids::PROCESS_ABSENCES,
            FORM_UNSIGNED,
            |segments| { absences_segments(present, absences, segments) }
        );
        let attributions = &self.process_attributions;
        column_streamed!(
            writer,
            out,
            ids::PROCESS_ATTRIBUTION,
            FORM_UNSIGNED,
            |segments| { attributions_segments(attributions, segments) }
        );
        let traffic = &rows.network.rows;
        if !traffic.is_empty() {
            // Presence has been written. Reuse its room for the column order, leaving the
            // readings in census order for the remaining passes to check.
            let order = present.get_mut(..traffic.len()).ok_or(Refusal)?;
            for (index, place) in order.iter_mut().enumerate() {
                *place = u32_from_usize(index);
            }
            order.sort_unstable_by_key(|&index| {
                let reading = &traffic[usize_from_u32(index)];
                (reading.owner, reading.second)
            });
            column_streamed!(
                writer,
                out,
                ids::PROCESS_NETWORK,
                FORM_UNSIGNED,
                |segments| { network_segments(traffic, order, &self.processes, segments) }
            );
        }
        Ok(())
    }

    fn encode_passes_columns_coalitions(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        plan: &mut Plan,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let (writer, owners) = (&mut self.writer, &self.coalitions);
        column_streamed!(
            writer,
            out,
            ids::COALITION_PRESENCE,
            FORM_UNSIGNED,
            |segments| { bitmaps_segments(owners, segments) }
        );
        self.columns_readings(tables, rows, plan, out, RowKind::Coalition)?;
        let (writer, present) = (&mut self.writer, &self.coalition_present);
        let absences = &self.coalition_absences;
        column_streamed!(
            writer,
            out,
            ids::COALITION_ABSENCES,
            FORM_UNSIGNED,
            |segments| { absences_segments(present, absences, segments) }
        );
        Ok(())
    }

    /// A column for each reading of rows of `kind`, each staged where an earlier pass did not
    /// stage it, by a pass of as many readings as fit.
    fn columns_readings(
        &mut self,
        tables: &OpenTables,
        rows: &mut impl MinuteRows,
        plan: &mut Plan,
        out: &mut impl WriteAt,
        kind: RowKind,
    ) -> io::Result<()> {
        let readings = kind.readings();
        for reading in 0..readings {
            if !plan.of(kind).holds(reading) {
                *plan = Plan::default();
                *plan.of_mut(kind) = ReadingsStaged::fitting(StagingRoom {
                    first: reading,
                    readings,
                    rows: self.owners(kind).rows(),
                    at: 0,
                    room: STAGED_VALUES_MAX,
                });
                self.stage(tables, rows, 0..0, *plan, StagePass::Again)?;
            }
            let (owners, present) = match kind {
                RowKind::Process => (&self.processes, &self.process_present),
                RowKind::Coalition => (&self.coalitions, &self.coalition_present),
            };
            let values = &self.values[plan.of(kind).values_of(reading)];
            let gauge = kind == RowKind::Process && reading >= PROCESS_GAUGE_FIRST;
            let form = if gauge { FORM_SIGNED } else { FORM_UNSIGNED };
            let writer = &mut self.writer;
            column_streamed!(writer, out, kind.values_id(reading), form, |segments| {
                values_segments(owners, values, present, reading, gauge, segments)
            });
        }
        Ok(())
    }

    fn owners(&self, kind: RowKind) -> &Owners {
        match kind {
            RowKind::Process => &self.processes,
            RowKind::Coalition => &self.coalitions,
        }
    }

    /// The events column, written as a last pass reads them, which must hold what the first
    /// pass measured.
    fn encode_passes_events(
        &mut self,
        rows: &mut impl MinuteRows,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let measured = self.events;
        let form = if self.extended_events {
            crate::column::FORM_EVENTS
        } else {
            FORM_SIGNED
        };

        self.writer
            .column(out, ids::EVENTS, form, measured, |segments| {
                let mut write = EventsWrite {
                    extended: false,
                    second: None,
                    before: EventBefore::default(),
                    segments,
                    failed: None,
                };
                let passed = rows.pass(&mut write);
                // A write that failed refused the pass, which the reader reports as a file
                // that no longer reads, so the write's own error goes up in its place.
                match write.failed {
                    Some(error) => Err(error),
                    None if write.extended != self.extended_events => {
                        Err(io::ErrorKind::InvalidData.into())
                    }
                    None => passed,
                }
            })
    }
}

/// The census keeps the sparse readings in input order. Later passes must agree on both
/// the row within the tick and the process that row names.
#[derive(Default)]
struct NetworkStaged {
    owners: Vec<u32>,
    rows: Vec<NetworkReading>,
}

#[derive(PartialEq, Eq)]
struct NetworkReading {
    owner: u32,
    second: u16,
    row: u16,
    bytes: NetworkBytes,
}

const _: () = {
    assert!(SECOND_PROCESSES_MAX <= 1 << 16);
    assert!(SECONDS_MAX <= 1 << 16);
    assert!(size_of::<NetworkReading>() == size_of::<NetworkRow>());
};

fn network_segments(
    rows: &[NetworkReading],
    order: &[u32],
    owners: &Owners,
    segments: &mut impl Segments,
) -> io::Result<()> {
    let mut next = 0_usize;
    for &index in order {
        let row = &rows[usize_from_u32(index)];
        let place = owners.place(row.owner, usize::from(row.second))?;
        let gap = place.checked_sub(next).ok_or(Refusal)?;
        next = place.strict_add(1);

        segments.segment(NETWORK_FIELDS * VARINT_BYTES_MAX, |values| {
            values.unsigned(u64_from_usize(gap))?;
            row.bytes.write(values)?;
            Ok(NETWORK_FIELDS)
        })?;
    }

    Ok(())
}

/// The rows a minute holds per owner: a process's or a coalition's.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Process,
    Coalition,
}

impl RowKind {
    fn readings(self) -> usize {
        match self {
            Self::Process => PROCESS_READINGS,
            Self::Coalition => COALITION_READINGS,
        }
    }

    fn values_id(self, reading: usize) -> u64 {
        match self {
            Self::Process => ids::process_values(reading),
            Self::Coalition => ids::coalition_values(reading),
        }
    }
}

impl Plan {
    /// Where the staged readings end in the staging.
    fn end_at(self) -> usize {
        self.processes.end_at().max(self.coalitions.end_at())
    }

    fn of(self, kind: RowKind) -> ReadingsStaged {
        match kind {
            RowKind::Process => self.processes,
            RowKind::Coalition => self.coalitions,
        }
    }

    fn of_mut(&mut self, kind: RowKind) -> &mut ReadingsStaged {
        match kind {
            RowKind::Process => &mut self.processes,
            RowKind::Coalition => &mut self.coalitions,
        }
    }
}

/// The rows whose App takes none of their changes, each as its place's gap from the place after
/// the row before it and its attribution.
fn attributions_segments(
    attributions: &[Attribution],
    segments: &mut impl Segments,
) -> io::Result<()> {
    let mut next = 0_usize;
    for (place, &attribution) in attributions.iter().enumerate() {
        if attribution != Attribution::App {
            segments.segment(2 * VARINT_BYTES_MAX, |values| {
                values.unsigned(u64_from_usize(place.strict_sub(next)))?;
                values.unsigned(u64::from(attribution.code()))?;
                Ok(2)
            })?;
            next = place.strict_add(1);
        }
    }
    Ok(())
}

/// The last pass's visitor, which writes each event as it comes, and keeps the error of a write
/// that failed.
struct EventsWrite<'pass, Events: Segments> {
    extended: bool,
    second: Option<usize>,
    before: EventBefore,
    segments: &'pass mut Events,
    failed: Option<io::Error>,
}

impl<Events: Segments> Visit for EventsWrite<'_, Events> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        Ok(())
    }

    fn event(&mut self, event: &DecodedEvent) -> Result<(), Refusal> {
        let second = second_of(self.second);
        self.extended |= event.exit.is_some();
        event_segment(second, event, &mut self.before, self.segments).map_err(|error| {
            self.failed = Some(error);
            Refusal
        })
    }
}

/// The most bytes a name and its length take.
const NAME_SEGMENT_BYTES: usize = VARINT_BYTES_MAX + NAME_BYTES_MAX + VARINT_BYTES_MAX;

fn name_encode(name: &[u8], values: &mut Writer<'_>) -> Result<(), Refusal> {
    values.unsigned(u64_from_usize(name.len()))?;
    values.bytes(name)
}

fn second_encode(tick: Tick, values: &mut Writer<'_>) -> Result<usize, Refusal> {
    values.unsigned(u64::from(minute_offset(tick.wall_ns)))?;
    values.unsigned(tick.tick)?;
    values.unsigned(tick.wall_ns)?;
    values.unsigned(tick.continuous_ns)?;
    values.unsigned(tick.awake_ns)?;
    let elapsed = match tick.elapsed_ns {
        Some(elapsed) => elapsed.checked_add(1).ok_or(Refusal)?,
        None => 0,
    };
    values.unsigned(elapsed)?;
    values.unsigned(u64::from(tick.sources))?;
    Ok(7)
}

/// A bitmap of at most 128 seconds, as two words.
fn bitmap_encode(bitmap: u128, values: &mut Writer<'_>) -> Result<(), Refusal> {
    let [low, high] =
        [bitmap, bitmap >> 64].map(|word| match u64::try_from(word & u128::from(u64::MAX)) {
            Ok(low) => low,
            Err(error) => unreachable!("the low 64 bits fit a u64: {error}"),
        });
    values.unsigned(low)?;
    values.unsigned(high)
}

fn bitmaps_segments(owners: &Owners, segments: &mut impl Segments) -> io::Result<()> {
    for &bitmap in &owners.presence {
        segments.segment(2 * VARINT_BYTES_MAX, |values| {
            bitmap_encode(bitmap, values)?;
            Ok(2)
        })?;
    }
    Ok(())
}

/// Writes the seconds of owner `owner` of `rows` as a member of the App and process group
/// `apps`: its App, group and count of seconds, then each second and what `status` gives for the
/// row's place, its span and whether its tick had none before it. Nothing where it has no second.
fn members_segment(
    ticks: &[Tick],
    (rows, owner): (&Owners, usize),
    apps: [u32; 2],
    segments: &mut impl Segments,
    status: impl Fn(usize, u32, bool) -> u64,
) -> io::Result<()> {
    let places = rows.places(owner);
    if places.is_empty() {
        return Ok(());
    }
    let bytes = places
        .len()
        .strict_mul(2)
        .strict_add(3)
        .strict_mul(VARINT_BYTES_MAX);
    segments.segment(bytes, |values| {
        for app in apps {
            values.unsigned(u64::from(app))?;
        }
        values.unsigned(u64_from_usize(places.len()))?;
        let mut left = rows.presence[owner];
        for place in places.clone() {
            let index = left.trailing_zeros();
            left &= left.strict_sub(1);
            let tick = &ticks[usize_from_u32(index)];
            let span = minute_offset(tick.wall_ns) / 10;
            values.unsigned(u64::from(index))?;
            values.unsigned(status(place, span, tick.elapsed_ns.is_none()))?;
        }
        Ok(places.len())
    })
}

/// The present values of one reading, by owner and place, a gauge as its change from the
/// owner's value before it in the column.
fn values_segments(
    owners: &Owners,
    values: &[i64],
    present: &[u32],
    reading: usize,
    gauge: bool,
    segments: &mut impl Segments,
) -> io::Result<()> {
    for owner in 0..owners.presence.len() {
        let places = owners.places(owner);
        segments.segment(places.len().strict_mul(VARINT_BYTES_MAX), |writer| {
            let mut before = 0_i64;
            let mut written = 0_usize;
            for place in places {
                if present[place] & (1 << reading) != 0 {
                    let value = values[place];
                    if gauge {
                        writer.signed(value.wrapping_sub(before))?;
                        before = value;
                    } else {
                        writer.unsigned(value.cast_unsigned())?;
                    }
                    written = written.strict_add(1);
                }
            }
            Ok(written)
        })?;
    }
    Ok(())
}

/// Each row with an absent reading, in the owner order: its place as its gap from the place
/// after the row before it, a bitmap of its absent readings, then each absent reading's reason.
/// A row's readings are mostly absent together for one reason, as every counter of a process
/// first read or gone is, so the row's place is written once and not once for each reading.
fn absences_segments<const READINGS: usize>(
    present: &[u32],
    absences: &[[Option<Absence>; READINGS]],
    segments: &mut impl Segments,
) -> io::Result<()> {
    let all = (1_u32 << READINGS).strict_sub(1);
    let mut next = 0_usize;
    for (place, (&present, reasons)) in present.iter().zip(absences).enumerate() {
        let absent = !present & all;
        if absent == 0 {
            continue;
        }
        segments.segment(
            READINGS.strict_add(2).strict_mul(VARINT_BYTES_MAX),
            |values| {
                values.unsigned(u64_from_usize(place.strict_sub(next)))?;
                values.unsigned(u64::from(absent))?;
                let mut written = 2_usize;
                for reading in (0..READINGS).filter(|&reading| absent & (1 << reading) != 0) {
                    let reason = reasons[reading].map_or(0, Absence::code);
                    values.unsigned(u64::from(reason))?;
                    written = written.strict_add(1);
                }
                Ok(written)
            },
        )?;
        next = place.strict_add(1);
    }
    Ok(())
}

/// The process table, each process's pid, unique id, pid version and start as its change from
/// the process before it, and its program's number plus one, or zero for none. The table lists
/// processes as the file first names them, so most of them started one after the other, and
/// their changes are small where their values are not.
fn processes_segments(processes: &[FileProcess], segments: &mut impl Segments) -> io::Result<()> {
    let mut before = crate::second::ProcessIdentity {
        pid: 0,
        unique_id: 0,
        pid_version: 0,
        start_awake_ns: 0,
    };
    for process in processes {
        let identity = process.identity;
        segments.segment(PROCESS_FIELDS * VARINT_BYTES_MAX, |values| {
            values.signed(i64::from(identity.pid).strict_sub(i64::from(before.pid)))?;
            values.signed(
                identity
                    .unique_id
                    .wrapping_sub(before.unique_id)
                    .cast_signed(),
            )?;
            values.signed(
                i64::from(identity.pid_version).strict_sub(i64::from(before.pid_version)),
            )?;
            values.signed(
                identity
                    .start_awake_ns
                    .wrapping_sub(before.start_awake_ns)
                    .cast_signed(),
            )?;
            values.signed(program_reference(process.program).cast_signed())?;
            Ok(PROCESS_FIELDS)
        })?;
        before = identity;
    }
    Ok(())
}

/// Whether any coalition's totals count for an App, which a minute file keeps in a column of
/// its own.
fn coalitions_named(tables: &OpenTables) -> bool {
    tables
        .coalitions
        .iter()
        .any(|coalition| coalition.program.is_some())
}

/// A program's reference in a table's column: its number plus one, or zero for none.
fn program_reference(program: Option<u32>) -> u64 {
    program.map_or(0, |program| u64::from(program).strict_add(1))
}

/// The summaries of one column's owners: for each, in table order, each span's flag and, where
/// it had a member, its summary.
fn app_summaries_segments(spans: &[AppSpans], segments: &mut impl Segments) -> io::Result<()> {
    for owner in spans {
        segments.segment(
            SPANS * (1 + APP_SUMMARY_VALUES_MAX) * VARINT_BYTES_MAX,
            |values| {
                let mut written = 0_usize;
                for (summary, &present) in owner.summaries.iter().zip(&owner.present) {
                    values.unsigned(u64::from(present))?;
                    written = written.strict_add(1);
                    if present {
                        summary.check(MINUTE_SUM_MAX)?;
                        written = written.strict_add(app_summary_encode(summary, values)?);
                    }
                }
                Ok(written)
            },
        )?;
    }
    Ok(())
}

/// The summaries of the instances of one whole-Mac reading of kind `kind`, the series
/// `instances` from place `first` of the list, from their staged `values`: each instance, then
/// its six spans.
fn machine_summaries_segments(
    tables: &OpenTables,
    kind: Kind,
    first: usize,
    instances: &[Series],
    values: &[MachineStaged],
    segments: &mut impl Segments,
) -> io::Result<()> {
    let mut staged = 0_usize;
    for (index, one) in (first..).zip(instances) {
        let end = staged.strict_add(
            values[staged..]
                .iter()
                .take_while(|value| value.series() == index)
                .count(),
        );
        let mut spans = [SeriesSummary::default(); SPANS];
        for value in &values[staged..end] {
            let tick = tables.ticks[value.second()];
            let offset = minute_offset(tick.wall_ns);
            let elapsed = match kind {
                Kind::Counter => tick.elapsed_ns.unwrap_or(0),
                Kind::Gauge | Kind::Float => 1,
            };
            let named = Named {
                reading: Reading {
                    value: value.value,
                    elapsed,
                },
                name: Name {
                    offset,
                    run: 0,
                    part: tables.part,
                    tick: tick.tick,
                },
            };
            spans[usize_from_u32(offset / 10)].add(kind, named);
        }
        instance_spans_segment(one.instance, &spans, segments)?;
        staged = end;
    }
    Ok(())
}

/// One instance's summaries as a segment of its column: the instance, then its six spans.
fn instance_spans_segment(
    instance: u32,
    spans: &[SeriesSummary; SPANS],
    segments: &mut impl Segments,
) -> io::Result<()> {
    segments.segment(
        (1 + SPANS * SERIES_SUMMARY_VALUES_MAX) * VARINT_BYTES_MAX,
        |writer| {
            let mut written = 1_usize;
            writer.unsigned(u64::from(instance))?;
            for span in spans {
                written = written.strict_add(series_summary_encode(span, writer)?);
            }
            Ok(written)
        },
    )
}

/// A whole-Mac series' column from its staged `values`: a bitmap of the seconds that hold it,
/// then its value in each, the first where a second holds two.
fn machine_column_encode(
    values: &[MachineStaged],
    writer: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut bitmap = 0_u128;
    for value in values {
        bitmap |= 1_u128.strict_shl(u32_from_usize(value.second()));
    }
    bitmap_encode(bitmap, writer)?;
    let mut written = 2_usize;
    let mut last = None;
    for value in values {
        if last != Some(value.second()) {
            writer.signed(value.value)?;
            written = written.strict_add(1);
            last = Some(value.second());
        }
    }
    Ok(written)
}

/// The second count and elapsed sum of each ten-second span and of the minute. Refuses a file
/// whose elapsed times pass a minute file's sum bound, which only a hand or a fault makes.
fn span_totals(tables: &OpenTables) -> Result<[SpanTotals; SPANS + 1], Refusal> {
    let mut spans = [SpanTotals::default(); SPANS + 1];
    for tick in &tables.ticks {
        let span = usize_from_u32(minute_offset(tick.wall_ns) / 10);
        let elapsed_ns = tick.elapsed_ns.unwrap_or(0);
        for index in [span, SPANS] {
            spans[index].seconds = spans[index].seconds.strict_add(1);
            let elapsed_sum = spans[index].elapsed_ns.checked_add(elapsed_ns);
            spans[index].elapsed_ns = elapsed_sum
                .filter(|&sum| sum <= MINUTE_SUM_MAX)
                .ok_or(Refusal)?;
        }
    }
    Ok(spans)
}

fn header_encode(
    tables: &OpenTables,
    stamp: u64,
    spans: &[SpanTotals; SPANS + 1],
    fields: &mut Writer<'_>,
) -> Result<(), Refusal> {
    fields.bytes(&tables.run)?;
    fields.unsigned(u64::from(tables.part))?;
    fields.unsigned(tables.wall_minute)?;
    fields.bytes(&tables.boot.to_be_bytes())?;
    fields.signed(tables.retention_offset_ns)?;
    fields.unsigned(stamp)?;
    fields.unsigned(u64_from_usize(tables.facts.len()))?;
    fields.bytes(&tables.facts)?;
    fields.unsigned(u64_from_usize(tables.ticks.len()))?;
    for span in spans {
        fields.unsigned(span.seconds)?;
        fields.unsigned(span.elapsed_ns)?;
    }
    Ok(())
}
