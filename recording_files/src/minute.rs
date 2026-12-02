//! The minute file (docs/recording-format.md, The minute file): one run's part of one wall
//! minute, sealed from its open file, one column per series and reading, with the six ten-second
//! summaries a page draws older readings from.
use std::io;

use crate::Refusal;
use crate::apps::{AppGrouping, slice};
use crate::bounds::{
    MACHINE_SERIES_MAX, MACHINE_VALUES_PER_SECOND_MAX, MINUTE_SUM_MAX, PROCESS_ROWS_MAX,
    SECONDS_MAX,
};
use crate::column::{ColumnFileWriter, FORM_NAMES, FORM_SIGNED, FORM_UNSIGNED, WriteAt};
use crate::convert::{u32_from_u64, u32_from_usize, u64_from_usize, usize_from_u32};
use crate::machine::{Kind, machine_reading};
use crate::open_file::DecodedFile;
use crate::second::{
    Attribution, COALITION_READINGS, PROCESS_GAUGE_FIRST, PROCESS_READINGS, Series, Usage,
};
use crate::summary::{
    AppSecond, AppSummary, MEASURES, Name, Named, Reading, SeriesSummary, app_summary_encode,
    series_summary_encode,
};
use crate::varint::Writer;

mod decode;
#[cfg(test)]
mod tests;
mod whole;

pub use decode::{MinuteFile, MinuteHeader};

pub const MINUTE_MAGIC: [u8; 8] = *b"FDMINUT4";
/// The values of a process in a minute's process table: pid, unique id, pid version, start and
/// program.
pub const PROCESS_FIELDS: usize = 5;
/// The values of an event in a minute's event column: second, number, process, kind, coalition
/// and how it was noticed.
pub const EVENT_FIELDS: usize = 6;
/// The ten-second spans of a minute.
pub const SPANS: usize = 6;
const SECOND_NS: u64 = 1_000_000_000;

/// The ids of a file's columns. The top byte is the column's group and the rest its place in
/// it, so the columns one page reads lie next to each other. The App tables and the summaries
/// come first, right after the header, so a page of an hour or more reads them in one read and
/// never reads past them into seconds it does not draw.
pub mod ids {
    use crate::convert::u64_from_usize;
    use crate::second::{COALITION_READINGS, PROCESS_READINGS, Series};
    use crate::summary::MEASURES;

    pub const APPS: u64 = 1 << 56;
    pub const GROUPS: u64 = (1 << 56) | 1;
    pub const SECONDS: u64 = 5 << 56;
    pub const PROGRAMS: u64 = 6 << 56;
    pub const PROCESSES: u64 = (6 << 56) | 1;
    pub const COALITIONS: u64 = (6 << 56) | 2;
    pub const LABELS: u64 = (6 << 56) | 3;
    /// The group of the whole-Mac series' columns.
    pub const MACHINE: u64 = 7 << 56;
    pub const PROCESS_PRESENCE: u64 = 8 << 56;
    pub const PROCESS_ABSENCES: u64 = PROCESS_PRESENCE | (2 << 16);
    pub const PROCESS_ATTRIBUTION: u64 = (8 << 56) | (3 << 16);
    pub const COALITION_PRESENCE: u64 = 9 << 56;
    pub const COALITION_ABSENCES: u64 = COALITION_PRESENCE | (2 << 16);
    pub const EVENTS: u64 = 10 << 56;
    /// The resolutions of summaries: a minute's, then ten seconds'.
    pub const MINUTES: u64 = 0;
    pub const TEN_SECONDS: u64 = 1;

    #[must_use]
    pub fn app_summary(resolution: u64, measure: usize) -> u64 {
        assert!(measure < MEASURES.len());
        (2 << 56) | (resolution << 32) | u64_from_usize(measure)
    }

    #[must_use]
    pub fn group_summary(resolution: u64, measure: usize) -> u64 {
        assert!(measure < MEASURES.len());
        (3 << 56) | (resolution << 32) | u64_from_usize(measure)
    }

    #[must_use]
    pub fn machine_summary(resolution: u64, reading: u16) -> u64 {
        (4 << 56) | (resolution << 32) | u64::from(reading)
    }

    #[must_use]
    pub fn machine(series: Series) -> u64 {
        MACHINE | (u64::from(series.reading) << 32) | u64::from(series.instance)
    }

    #[must_use]
    pub fn process_values(reading: usize) -> u64 {
        assert!(reading < PROCESS_READINGS);
        PROCESS_PRESENCE | (1 << 16) | u64_from_usize(reading)
    }

    #[must_use]
    pub fn coalition_values(reading: usize) -> u64 {
        assert!(reading < COALITION_READINGS);
        COALITION_PRESENCE | (1 << 16) | u64_from_usize(reading)
    }
}

/// The count of seconds a span holds and the sum of their elapsed times, for the seconds that
/// have one: each summary's denominator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpanTotals {
    pub seconds: u64,
    pub elapsed_ns: u64,
}

/// A second's offset in its wall minute.
#[must_use]
pub fn minute_offset(wall_ns: u64) -> u32 {
    u32_from_u64(wall_ns / SECOND_NS % 60)
}

/// The columns besides the whole-Mac series and summaries, which the encoder writes whatever
/// the minute holds: the seconds; the programs, processes, coalitions, labels, Apps and process
/// groups; each process reading's values and absences, the presence bitmaps and the
/// attributions; each coalition reading's values and absences and their bitmaps; the events; and
/// a column of each measure over the Apps and over the groups.
const SECONDS_COLUMNS: usize = 1;
const TABLE_COLUMNS: usize = 6;
const PROCESS_COLUMNS: usize = PROCESS_READINGS + 3;
const COALITION_COLUMNS: usize = COALITION_READINGS + 2;
const EVENT_COLUMNS: usize = 1;
const APP_SUMMARY_COLUMNS: usize = 2 * MEASURES.len();
const FIXED_COLUMNS: usize = SECONDS_COLUMNS
    + TABLE_COLUMNS
    + PROCESS_COLUMNS
    + COALITION_COLUMNS
    + EVENT_COLUMNS
    + APP_SUMMARY_COLUMNS;

/// The error a seal returns for a minute it refuses to write.
fn refused(_: Refusal) -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

/// The machine summaries of one series over a minute's spans.
type SeriesSpans = [SeriesSummary; SPANS];

/// An App's or a group's summaries over a minute's spans, and in which spans it had a member.
#[derive(Clone, Copy, Default)]
struct AppSpans {
    summaries: [AppSummary; SPANS],
    present: [bool; SPANS],
}

/// A file's rows of one kind, process or coalition, in the order of their owner and, within an
/// owner, of their second: `order` lists row indices, `starts` each owner's first place in it,
/// with one more for the end, and `second_of` each row's second.
struct RowsByOwner {
    order: Vec<u32>,
    starts: Vec<u32>,
    second_of: Vec<u32>,
}

impl RowsByOwner {
    /// Orders with room for `rows_max` rows and as many owners.
    fn with_room(rows_max: usize) -> Self {
        Self {
            order: Vec::with_capacity(rows_max),
            starts: Vec::with_capacity(rows_max.strict_add(1)),
            second_of: Vec::with_capacity(rows_max),
        }
    }
}

/// Seals decoded open files into minute files, through buffers taken once (coding-style.md,
/// Memory).
pub struct MinuteEncoder {
    writer: ColumnFileWriter,
    grouping: AppGrouping,
    series: Vec<Series>,
    series_spans: Vec<SeriesSpans>,
    process_rows: RowsByOwner,
    coalition_rows: RowsByOwner,
    app_seconds: Vec<AppSecond>,
    app_spans: Vec<AppSpans>,
}

impl MinuteEncoder {
    #[must_use]
    pub fn new() -> Self {
        use crate::bounds::{COALITION_ROWS_MAX, PROGRAMS_MAX};
        Self {
            writer: ColumnFileWriter::new(3),
            grouping: AppGrouping::new(),
            series: Vec::with_capacity(MACHINE_SERIES_MAX + MACHINE_VALUES_PER_SECOND_MAX),
            series_spans: Vec::with_capacity(MACHINE_SERIES_MAX),
            process_rows: RowsByOwner::with_room(PROCESS_ROWS_MAX),
            coalition_rows: RowsByOwner::with_room(COALITION_ROWS_MAX),
            app_seconds: Vec::with_capacity(PROGRAMS_MAX + 1),
            app_spans: Vec::with_capacity(PROGRAMS_MAX + 1),
        }
    }

    /// Writes the minute file of `file`, retained at `stamp`, to `out`, and returns its length.
    pub fn encode(
        &mut self,
        file: &DecodedFile,
        stamp: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<u64> {
        assert!(!file.seconds.is_empty(), "an empty minute is not saved");
        assert!(file.seconds.len() <= SECONDS_MAX);
        self.grouping.group(file);
        self.series_list(file).map_err(refused)?;
        rows_by_owner(
            file.process_rows.iter().map(|row| row.process),
            file.processes.len(),
            &file.seconds,
            |second| second.processes.clone(),
            &mut self.process_rows,
        );
        rows_by_owner(
            file.coalition_rows.iter().map(|row| row.coalition),
            file.coalitions.len(),
            &file.seconds,
            |second| second.coalitions.clone(),
            &mut self.coalition_rows,
        );
        let readings = self.summary_readings();
        let column_count = FIXED_COLUMNS
            .strict_add(self.series.len())
            .strict_add(readings);
        let spans = span_totals(file).map_err(refused)?;
        self.writer
            .begin(column_count, |fields| {
                header_encode(file, stamp, &spans, fields)
            })
            .map_err(refused)?;
        self.columns_app_tables(file, out)?;
        for groups in [false, true] {
            for measure in 0..MEASURES.len() {
                self.column_app_summary(file, measure, groups, out)?;
            }
        }
        self.columns_machine_summaries(file, out)?;
        self.columns_seconds_and_tables(file, out)?;
        self.columns_machine(file, out)?;
        self.columns_processes(file, out)?;
        self.columns_coalitions(file, out)?;
        self.columns_events(file, out)?;
        self.writer.finish(out, MINUTE_MAGIC)
    }

    /// The distinct whole-Mac series of the file, sorted, or a refusal where it names more than
    /// a file holds. Each second's series join the list before it is sorted and deduplicated, so
    /// the list never holds more than a file's series and one second's.
    fn series_list(&mut self, file: &DecodedFile) -> Result<(), Refusal> {
        self.series.clear();
        for second in &file.seconds {
            let values = &file.machine[usize_from_u32(second.machine.start)..]
                [..usize_from_u32(second.machine.end.strict_sub(second.machine.start))];
            assert!(values.len() <= MACHINE_VALUES_PER_SECOND_MAX);
            assert!(self.series.len() <= MACHINE_SERIES_MAX);
            self.series.extend(values.iter().map(|value| value.series));
            self.series.sort_unstable();
            self.series.dedup();
            if self.series.len() > MACHINE_SERIES_MAX {
                return Err(Refusal);
            }
        }
        Ok(())
    }

    /// The count of readings of the file's series whose kind this build knows, which take a
    /// summary column each.
    fn summary_readings(&self) -> usize {
        let mut readings = 0_usize;
        let mut last = None;
        for series in &self.series {
            if last != Some(series.reading) && machine_reading(series.reading).is_some() {
                readings = readings.strict_add(1);
            }
            last = Some(series.reading);
        }
        readings
    }

    fn columns_seconds_and_tables(
        &mut self,
        file: &DecodedFile,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        self.writer
            .column(out, ids::SECONDS, FORM_UNSIGNED, |values| {
                for second in &file.seconds {
                    let tick = second.tick;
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
                }
                Ok(file.seconds.len().strict_mul(7))
            })?;
        self.writer
            .column(out, ids::PROGRAMS, FORM_NAMES, |values| {
                for program in &file.programs {
                    name_encode(slice(&file.program_text, &program.executable_name), values)?;
                    match &program.app_path {
                        Some(path) => {
                            values.unsigned(1)?;
                            name_encode(slice(&file.program_text, path), values)?;
                        }
                        None => values.unsigned(0)?,
                    }
                }
                Ok(file.programs.len())
            })?;
        self.writer
            .column(out, ids::PROCESSES, FORM_SIGNED, |values| {
                processes_encode(&file.processes, values)
            })?;
        self.writer
            .column(out, ids::COALITIONS, FORM_UNSIGNED, |values| {
                for &coalition in &file.coalitions {
                    values.unsigned(coalition)?;
                }
                Ok(file.coalitions.len())
            })?;
        self.writer.column(out, ids::LABELS, FORM_NAMES, |values| {
            for label in &file.labels {
                values.unsigned(u64::from(label.series.reading))?;
                values.unsigned(u64::from(label.series.instance))?;
                values.unsigned(label.number)?;
                name_encode(DecodedFile::text(&file.label_text, &label.text), values)?;
            }
            Ok(file.labels.len())
        })
    }

    fn columns_app_tables(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        let grouping = &self.grouping;
        self.writer.column(out, ids::APPS, FORM_NAMES, |values| {
            for app in &grouping.apps {
                values.unsigned(u64::from(app.kind.code()))?;
                name_encode(slice(&file.program_text, &app.key), values)?;
            }
            Ok(grouping.apps.len())
        })?;
        self.writer.column(out, ids::GROUPS, FORM_NAMES, |values| {
            for group in &grouping.groups {
                values.unsigned(u64::from(group.app))?;
                name_encode(slice(&file.program_text, &group.name), values)?;
            }
            Ok(grouping.groups.len())
        })
    }

    /// One column a whole-Mac series: a bitmap of the file's seconds that hold it, then its
    /// values in those seconds.
    fn columns_machine(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        for index in 0..self.series.len() {
            let series = self.series[index];
            self.writer
                .column(out, ids::machine(series), FORM_SIGNED, |values| {
                    let mut bitmap = 0_u128;
                    for (second_index, second) in file.seconds.iter().enumerate() {
                        let machine = &file.machine[usize_from_u32(second.machine.start)
                            ..usize_from_u32(second.machine.end)];
                        if machine.iter().any(|value| value.series == series) {
                            bitmap |= 1_u128.strict_shl(u32_from_usize(second_index));
                        }
                    }
                    bitmap_encode(bitmap, values)?;
                    let mut written = 2_usize;
                    for second in &file.seconds {
                        let machine = &file.machine[usize_from_u32(second.machine.start)
                            ..usize_from_u32(second.machine.end)];
                        if let Some(value) = machine.iter().find(|value| value.series == series) {
                            values.signed(value.value)?;
                            written = written.strict_add(1);
                        }
                    }
                    Ok(written)
                })?;
        }
        Ok(())
    }

    /// The process columns: each process's bitmap of seconds, then a column a reading of the
    /// values present, sorted by process and second, gauges as their change from the process's
    /// value before, then a column a reading of the absent values' places and reasons, then the
    /// rows whose App takes none of their changes.
    fn columns_processes(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        let by_owner = &self.process_rows;
        let order = &by_owner.order;
        let rows = &file.process_rows;
        self.writer
            .column(out, ids::PROCESS_PRESENCE, FORM_UNSIGNED, |values| {
                owner_bitmaps(by_owner, values)
            })?;
        for reading in 0..PROCESS_READINGS {
            let gauge = reading >= PROCESS_GAUGE_FIRST;
            self.writer.column(
                out,
                ids::process_values(reading),
                if gauge { FORM_SIGNED } else { FORM_UNSIGNED },
                |values| usage_values(by_owner, |row| rows[row].usage, reading, gauge, values),
            )?;
        }
        self.writer
            .column(out, ids::PROCESS_ABSENCES, FORM_UNSIGNED, |values| {
                usage_absences(order, |row| rows[row].usage, values)
            })?;
        self.writer
            .column(out, ids::PROCESS_ATTRIBUTION, FORM_UNSIGNED, |values| {
                let mut written = 0_usize;
                let mut next = 0_usize;
                for (place, &row) in order.iter().enumerate() {
                    let attribution = rows[usize_from_u32(row)].attribution;
                    if attribution != Attribution::App {
                        values.unsigned(u64_from_usize(place.strict_sub(next)))?;
                        values.unsigned(u64::from(attribution.code()))?;
                        written = written.strict_add(2);
                        next = place.strict_add(1);
                    }
                }
                Ok(written)
            })
    }

    fn columns_coalitions(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        let by_owner = &self.coalition_rows;
        let order = &by_owner.order;
        let rows = &file.coalition_rows;
        self.writer
            .column(out, ids::COALITION_PRESENCE, FORM_UNSIGNED, |values| {
                owner_bitmaps(by_owner, values)
            })?;
        for reading in 0..COALITION_READINGS {
            self.writer.column(
                out,
                ids::coalition_values(reading),
                FORM_UNSIGNED,
                |values| usage_values(by_owner, |row| rows[row].usage, reading, false, values),
            )?;
        }
        self.writer
            .column(out, ids::COALITION_ABSENCES, FORM_UNSIGNED, |values| {
                usage_absences(order, |row| rows[row].usage, values)
            })
    }

    fn columns_events(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        self.writer.column(out, ids::EVENTS, FORM_SIGNED, |values| {
            events_encode(file, values)
        })
    }

    /// One column a whole-Mac reading of its summaries: for each of its instances, the
    /// instance and its six spans.
    fn columns_machine_summaries(
        &mut self,
        file: &DecodedFile,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        self.columns_machine_summaries_spans(file);
        let mut start = 0;
        while start < self.series.len() {
            let code = self.series[start].reading;
            let end = start.strict_add(
                self.series[start..]
                    .iter()
                    .take_while(|series| series.reading == code)
                    .count(),
            );
            if machine_reading(code).is_some() {
                let (series, spans) = (&self.series[start..end], &self.series_spans[start..end]);
                self.writer.column(
                    out,
                    ids::machine_summary(ids::TEN_SECONDS, code),
                    FORM_SIGNED,
                    |values| columns_machine_summaries_encode(series, spans, values),
                )?;
            }
            start = end;
        }
        Ok(())
    }

    /// Summarizes each whole-Mac series of the file over each of its six spans.
    fn columns_machine_summaries_spans(&mut self, file: &DecodedFile) {
        self.series_spans.clear();
        self.series_spans
            .resize(self.series.len(), [SeriesSummary::default(); SPANS]);
        for second in &file.seconds {
            let tick = second.tick;
            let offset = minute_offset(tick.wall_ns);
            let name = Name {
                offset,
                run: 0,
                part: file.part,
                tick: tick.tick,
            };
            let machine = &file.machine
                [usize_from_u32(second.machine.start)..usize_from_u32(second.machine.end)];
            for value in machine {
                let Some(reading) = machine_reading(value.series.reading) else {
                    continue;
                };
                let Ok(index) = self.series.binary_search(&value.series) else {
                    unreachable!("the series list holds every series of the file");
                };
                let elapsed = match reading.kind {
                    Kind::Counter => tick.elapsed_ns.unwrap_or(0),
                    Kind::Gauge | Kind::Float => 1,
                };
                let named = Named {
                    reading: Reading {
                        value: value.value,
                        elapsed,
                    },
                    name,
                };
                self.series_spans[index][usize_from_u32(offset / 10)].add(reading.kind, named);
            }
        }
    }

    /// One column of measure `measure` over the file's Apps, or its process groups: for each, in
    /// table order, each span's flag and, where it had a member, its summary.
    fn column_app_summary(
        &mut self,
        file: &DecodedFile,
        measure: usize,
        groups: bool,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let definition = MEASURES[measure];
        let (owners, owner_of) = if groups {
            (self.grouping.groups.len(), &self.grouping.process_group)
        } else {
            (self.grouping.apps.len(), &self.grouping.process_app)
        };
        self.app_spans.clear();
        self.app_spans.resize(owners, AppSpans::default());
        for second in &file.seconds {
            self.app_seconds.clear();
            self.app_seconds.resize(owners, AppSecond::default());
            let rows = &file.process_rows
                [usize_from_u32(second.processes.start)..usize_from_u32(second.processes.end)];
            for row in rows {
                let owner = owner_of[usize_from_u32(row.process)];
                let owner = &mut self.app_seconds[usize_from_u32(owner)];
                member_add(owner, &row.usage, row.attribution, definition).map_err(refused)?;
            }
            let tick = second.tick;
            let offset = minute_offset(tick.wall_ns);
            let name = Name {
                offset,
                run: 0,
                part: file.part,
                tick: tick.tick,
            };
            for (spans, one) in self.app_spans.iter_mut().zip(&self.app_seconds) {
                if one.known.strict_add(one.unknown) > 0 {
                    let span = usize_from_u32(offset / 10);
                    spans.summaries[span]
                        .add(definition.kind, *one, tick.elapsed_ns, name)
                        .map_err(refused)?;
                    spans.present[span] = true;
                }
            }
        }
        let id = if groups {
            ids::group_summary(ids::TEN_SECONDS, measure)
        } else {
            ids::app_summary(ids::TEN_SECONDS, measure)
        };
        let spans = &self.app_spans;
        self.writer.column(out, id, FORM_SIGNED, |values| {
            let mut written = 0_usize;
            for owner in spans {
                for (summary, &present) in owner.summaries.iter().zip(&owner.present) {
                    values.unsigned(u64::from(present))?;
                    written = written.strict_add(1);
                    if present {
                        summary.check(MINUTE_SUM_MAX)?;
                        written = written.strict_add(app_summary_encode(summary, values)?);
                    }
                }
            }
            Ok(written)
        })
    }
}

impl Default for MinuteEncoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Orders the rows of a file by their owner, a process or a coalition, and within an owner by
/// second, by counting, into `by_owner`.
fn rows_by_owner(
    owners: impl Iterator<Item = u32> + Clone,
    owner_count: usize,
    seconds: &[crate::open_file::DecodedSecond],
    rows_of: impl Fn(&crate::open_file::DecodedSecond) -> std::ops::Range<u32>,
    by_owner: &mut RowsByOwner,
) {
    let RowsByOwner {
        order,
        starts,
        second_of,
    } = by_owner;
    starts.clear();
    starts.resize(owner_count.strict_add(1), 0);
    for owner in owners.clone() {
        let next = usize_from_u32(owner).strict_add(1);
        starts[next] = starts[next].strict_add(1);
    }
    for index in 0..owner_count {
        starts[index.strict_add(1)] = starts[index.strict_add(1)].strict_add(starts[index]);
    }
    let row_count = usize_from_u32(starts[owner_count]);
    second_of.clear();
    second_of.resize(row_count, 0);
    for (index, second) in seconds.iter().enumerate() {
        for row in rows_of(second) {
            second_of[usize_from_u32(row)] = u32_from_usize(index);
        }
    }
    order.clear();
    order.resize(row_count, 0);
    for (row, owner) in owners.enumerate() {
        let start = &mut starts[usize_from_u32(owner)];
        order[usize_from_u32(*start)] = u32_from_usize(row);
        *start = start.strict_add(1);
    }
    // Each owner's start has moved to its end, which is the next owner's start.
    for index in (1..=owner_count).rev() {
        starts[index] = starts[index.strict_sub(1)];
    }
    starts[0] = 0;
}

/// The second count and elapsed sum of each ten-second span and of the minute. Refuses a file
/// whose elapsed times pass a minute file's sum bound, which only a hand or a fault makes.
fn span_totals(file: &DecodedFile) -> Result<[SpanTotals; SPANS + 1], Refusal> {
    let mut spans = [SpanTotals::default(); SPANS + 1];
    for second in &file.seconds {
        let span = usize_from_u32(minute_offset(second.tick.wall_ns) / 10);
        let elapsed_ns = second.tick.elapsed_ns.unwrap_or(0);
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
    file: &DecodedFile,
    stamp: u64,
    spans: &[SpanTotals; SPANS + 1],
    fields: &mut Writer<'_>,
) -> Result<(), Refusal> {
    fields.bytes(&file.run)?;
    fields.unsigned(u64::from(file.part))?;
    fields.unsigned(file.wall_minute)?;
    fields.bytes(&file.boot.to_be_bytes())?;
    fields.signed(file.retention_offset_ns)?;
    fields.unsigned(stamp)?;
    fields.unsigned(u64_from_usize(file.facts.len()))?;
    fields.bytes(&file.facts)?;
    fields.unsigned(u64_from_usize(file.seconds.len()))?;
    for span in spans {
        fields.unsigned(span.seconds)?;
        fields.unsigned(span.elapsed_ns)?;
    }
    Ok(())
}

fn name_encode(name: &[u8], values: &mut Writer<'_>) -> Result<(), Refusal> {
    values.unsigned(u64_from_usize(name.len()))?;
    values.bytes(name)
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

/// Each owner's bitmap of the file's seconds it has a row in.
fn owner_bitmaps(by_owner: &RowsByOwner, values: &mut Writer<'_>) -> Result<usize, Refusal> {
    let RowsByOwner {
        order,
        starts,
        second_of,
    } = by_owner;
    let owners = starts.len().strict_sub(1);
    for owner in 0..owners {
        let mut bitmap = 0_u128;
        let rows = usize_from_u32(starts[owner])..usize_from_u32(starts[owner.strict_add(1)]);
        for &row in &order[rows] {
            bitmap |= 1_u128.strict_shl(second_of[usize_from_u32(row)]);
        }
        bitmap_encode(bitmap, values)?;
    }
    Ok(owners.strict_mul(2))
}

/// The present values of one reading, by owner and second, a gauge as its change from the
/// owner's value before it in the column.
fn usage_values<const READINGS: usize>(
    by_owner: &RowsByOwner,
    usage_of: impl Fn(usize) -> Usage<READINGS>,
    reading: usize,
    gauge: bool,
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let RowsByOwner { order, starts, .. } = by_owner;
    let mut written = 0_usize;
    for owner in 0..starts.len().strict_sub(1) {
        let mut before = 0_i64;
        let rows = usize_from_u32(starts[owner])..usize_from_u32(starts[owner.strict_add(1)]);
        for &row in &order[rows] {
            let usage = usage_of(usize_from_u32(row));
            if usage.has(reading) {
                let value = usage.values[reading];
                if gauge {
                    values.signed(value.wrapping_sub(before))?;
                    before = value;
                } else {
                    values.unsigned(value.cast_unsigned())?;
                }
                written = written.strict_add(1);
            }
        }
    }
    Ok(written)
}

/// The process table, each process's pid, unique id, pid version and start as its change from
/// the process before it, and its program's number plus one, or zero for none. The table lists
/// processes as the file first names them, so most of them started one after the other, and
/// their changes are small where their values are not.
fn processes_encode(
    processes: &[crate::open_file::FileProcess],
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut before = crate::second::ProcessIdentity {
        pid: 0,
        unique_id: 0,
        pid_version: 0,
        start_awake_ns: 0,
    };
    for process in processes {
        let identity = process.identity;
        values.signed(i64::from(identity.pid).strict_sub(i64::from(before.pid)))?;
        values.signed(
            identity
                .unique_id
                .wrapping_sub(before.unique_id)
                .cast_signed(),
        )?;
        values.signed(i64::from(identity.pid_version).strict_sub(i64::from(before.pid_version)))?;
        values.signed(
            identity
                .start_awake_ns
                .wrapping_sub(before.start_awake_ns)
                .cast_signed(),
        )?;
        let program = process
            .program
            .map_or(0, |program| i64::from(program).strict_add(1));
        values.signed(program)?;
        before = identity;
    }
    Ok(processes.len().strict_mul(PROCESS_FIELDS))
}

/// The events in second order, each its second's index, number and process as their change
/// from the event before it, then its kind, coalition and how it was noticed, so an event of
/// a burst, numbered one after the last and of a process the table lists next, takes a few
/// small values.
fn events_encode(file: &DecodedFile, values: &mut Writer<'_>) -> Result<usize, Refusal> {
    let mut before = (0_usize, 0_u64, 0_u32);
    for (second_index, second) in file.seconds.iter().enumerate() {
        let events =
            &file.events[usize_from_u32(second.events.start)..usize_from_u32(second.events.end)];
        for event in events {
            let (second_before, number_before, process_before) = before;
            values.signed(
                i64::try_from(second_index.strict_sub(second_before)).map_err(|_| Refusal)?,
            )?;
            values.signed(event.number.wrapping_sub(number_before).cast_signed())?;
            values.signed(i64::from(event.process).strict_sub(i64::from(process_before)))?;
            values.signed(i64::from(event.kind))?;
            values.signed(event.coalition.cast_signed())?;
            values.signed(i64::from(event.noticed))?;
            before = (second_index, event.number, event.process);
        }
    }
    Ok(file.events.len().strict_mul(EVENT_FIELDS))
}

/// Each row with an absent reading, in the owner order: its place as its gap from the place
/// after the row before it, a bitmap of its absent readings, then each absent reading's reason.
/// A row's readings are mostly absent together for one reason, as every counter of a process
/// first read or gone is, so the row's place is written once and not once for each reading.
fn usage_absences<const READINGS: usize>(
    order: &[u32],
    usage_of: impl Fn(usize) -> Usage<READINGS>,
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let all = (1_u32 << READINGS).strict_sub(1);
    let mut written = 0_usize;
    let mut next = 0_usize;
    for (place, &row) in order.iter().enumerate() {
        let usage = usage_of(usize_from_u32(row));
        let absent = !usage.present & all;
        if absent == 0 {
            continue;
        }
        values.unsigned(u64_from_usize(place.strict_sub(next)))?;
        values.unsigned(u64::from(absent))?;
        written = written.strict_add(2);
        for reading in (0..READINGS).filter(|&reading| !usage.has(reading)) {
            let absence = usage.absences[reading];
            values.unsigned(u64::from(absence.map_or(0, crate::second::Absence::code)))?;
            written = written.strict_add(1);
        }
        next = place.strict_add(1);
    }
    Ok(written)
}

/// Writes the summaries of one whole-Mac reading's instances `series` over their six spans:
/// each instance, then its spans.
fn columns_machine_summaries_encode(
    series: &[Series],
    spans: &[SeriesSpans],
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut written = 0_usize;
    for (one, spans) in series.iter().zip(spans) {
        values.unsigned(u64::from(one.instance))?;
        written = written.strict_add(1);
        for span in spans {
            written = written.strict_add(series_summary_encode(span, values)?);
        }
    }
    Ok(written)
}

/// Adds one member's value under `measure` to its App's second: known where every reading the
/// measure sums is present and, for a rate, where the App takes the member's changes. Refuses a
/// value that takes the App's sum past an `i64`, which only an open file a hand or a fault made
/// holds.
pub fn member_add(
    second: &mut AppSecond,
    usage: &Usage<PROCESS_READINGS>,
    attribution: Attribution,
    measure: crate::summary::Measure,
) -> Result<(), Refusal> {
    let withheld = measure.kind == Kind::Counter && attribution != Attribution::App;
    if withheld || !measure.readings.iter().all(|&reading| usage.has(reading)) {
        second.unknown = second.unknown.strict_add(1);
        return Ok(());
    }
    second.known = second.known.strict_add(1);
    for &reading in measure.readings {
        second.known_sum = second
            .known_sum
            .checked_add(usage.values[reading])
            .ok_or(Refusal)?;
    }
    Ok(())
}

const _: () = assert!(SPANS * 10 == 60);
