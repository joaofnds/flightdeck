//! The minute file (docs/recording-format.md, The minute file): one run's part of one wall
//! minute, sealed from its open file, one column per series and reading, with the six ten-second
//! summaries a page draws older readings from.
use std::io;

use crate::Refusal;
use crate::apps::{AppGrouping, slice};
use crate::bounds::{PROCESS_ROWS_MAX, SECONDS_MAX};
use crate::column::{ColumnFileWriter, FORM_NAMES, FORM_SIGNED, FORM_UNSIGNED, WriteAt};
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

pub const MINUTE_MAGIC: [u8; 8] = *b"FDMINUT1";
/// The ten-second spans of a minute.
pub const SPANS: usize = 6;
const SECOND_NS: u64 = 1_000_000_000;

/// The ids of a file's columns. The top byte is the column's group and the rest its place in
/// it, so the columns one page reads lie next to each other. The App tables and the summaries
/// come first, right after the header, so a page of an hour or more reads them in one read and
/// never reads past them into seconds it does not draw.
pub mod ids {
    use crate::second::Series;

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
    pub const PROCESS_ATTRIBUTION: u64 = (8 << 56) | (3 << 16);
    pub const COALITION_PRESENCE: u64 = 9 << 56;
    pub const EVENTS: u64 = 10 << 56;
    /// The resolutions of summaries: a minute's, then ten seconds'.
    pub const MINUTES: u64 = 0;
    pub const TEN_SECONDS: u64 = 1;

    #[must_use]
    pub fn app_summary(resolution: u64, measure: usize) -> u64 {
        (2 << 56) | (resolution << 32) | u64::try_from(measure).unwrap_or(0xFFFF)
    }

    #[must_use]
    pub fn group_summary(resolution: u64, measure: usize) -> u64 {
        (3 << 56) | (resolution << 32) | u64::try_from(measure).unwrap_or(0xFFFF)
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
        PROCESS_PRESENCE | (1 << 16) | u64::try_from(reading).unwrap_or(0xFFFF)
    }

    #[must_use]
    pub fn process_absences(reading: usize) -> u64 {
        PROCESS_PRESENCE | (2 << 16) | u64::try_from(reading).unwrap_or(0xFFFF)
    }

    #[must_use]
    pub fn coalition_values(reading: usize) -> u64 {
        COALITION_PRESENCE | (1 << 16) | u64::try_from(reading).unwrap_or(0xFFFF)
    }

    #[must_use]
    pub fn coalition_absences(reading: usize) -> u64 {
        COALITION_PRESENCE | (2 << 16) | u64::try_from(reading).unwrap_or(0xFFFF)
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
    u32::try_from(wall_ns / SECOND_NS % 60).unwrap_or(0)
}

fn wide(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn narrow(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// The machine summaries of one series over a minute's spans.
type SeriesSpans = [SeriesSummary; SPANS];

/// An App's or a group's summaries over a minute's spans, and in which spans it had a member.
#[derive(Clone, Copy, Default)]
struct AppSpans {
    summaries: [AppSummary; SPANS],
    present: [bool; SPANS],
}

/// Seals decoded open files into minute files, through buffers taken once (coding-style.md,
/// Memory).
pub struct MinuteEncoder {
    writer: ColumnFileWriter,
    grouping: AppGrouping,
    series: Vec<Series>,
    series_spans: Vec<SeriesSpans>,
    row_order: Vec<u32>,
    row_starts: Vec<u32>,
    row_second: Vec<u32>,
    coalition_order: Vec<u32>,
    coalition_starts: Vec<u32>,
    coalition_second: Vec<u32>,
    app_seconds: Vec<AppSecond>,
    app_spans: Vec<AppSpans>,
}

impl MinuteEncoder {
    #[must_use]
    pub fn new() -> Self {
        use crate::bounds::{COALITION_ROWS_MAX, MACHINE_SERIES_MAX, PROGRAMS_MAX};
        Self {
            writer: ColumnFileWriter::new(3),
            grouping: AppGrouping::new(),
            series: Vec::with_capacity(MACHINE_SERIES_MAX),
            series_spans: Vec::with_capacity(MACHINE_SERIES_MAX),
            row_order: Vec::with_capacity(PROCESS_ROWS_MAX),
            row_starts: Vec::with_capacity(PROCESS_ROWS_MAX + 1),
            row_second: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalition_order: Vec::with_capacity(COALITION_ROWS_MAX),
            coalition_starts: Vec::with_capacity(COALITION_ROWS_MAX + 1),
            coalition_second: Vec::with_capacity(COALITION_ROWS_MAX),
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
        let refused = |_: Refusal| io::Error::from(io::ErrorKind::InvalidData);
        assert!(!file.seconds.is_empty(), "an empty minute is not saved");
        assert!(file.seconds.len() <= SECONDS_MAX);
        self.grouping.group(file);
        self.series_list(file);
        rows_by_owner(
            file.process_rows.iter().map(|row| row.process),
            file.processes.len(),
            &file.seconds,
            |second| second.processes.clone(),
            (
                &mut self.row_order,
                &mut self.row_starts,
                &mut self.row_second,
            ),
        );
        rows_by_owner(
            file.coalition_rows.iter().map(|row| row.coalition),
            file.coalitions.len(),
            &file.seconds,
            |second| second.coalitions.clone(),
            (
                &mut self.coalition_order,
                &mut self.coalition_starts,
                &mut self.coalition_second,
            ),
        );
        let readings = self.summary_readings();
        let column_count = 1 + 6 + self.series.len() + 38 + 19 + 1 + readings + 2 * MEASURES.len();
        let spans = span_totals(file);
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

    /// The distinct whole-Mac series of the file, sorted.
    fn series_list(&mut self, file: &DecodedFile) {
        self.series.clear();
        self.series
            .extend(file.machine.iter().map(|value| value.series));
        self.series.sort_unstable();
        self.series.dedup();
    }

    /// The count of readings of the file's series whose kind this build knows, which take a
    /// summary column each.
    fn summary_readings(&self) -> usize {
        let mut readings = 0;
        let mut last = None;
        for series in &self.series {
            if last != Some(series.reading) && machine_reading(series.reading).is_some() {
                readings += 1;
            }
            last = Some(series.reading);
        }
        readings
    }
}

impl Default for MinuteEncoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Orders the rows of a file by their owner, a process or a coalition, and within an owner by
/// second, by counting: `order` lists row indices, `starts` each owner's first place in it,
/// and `second` each row's second.
fn rows_by_owner(
    owners: impl Iterator<Item = u32> + Clone,
    owner_count: usize,
    seconds: &[crate::open_file::DecodedSecond],
    rows_of: impl Fn(&crate::open_file::DecodedSecond) -> std::ops::Range<u32>,
    (order, starts, second_of): (&mut Vec<u32>, &mut Vec<u32>, &mut Vec<u32>),
) {
    starts.clear();
    starts.resize(owner_count + 1, 0);
    for owner in owners.clone() {
        starts[wide(owner) + 1] += 1;
    }
    for index in 0..owner_count {
        starts[index + 1] += starts[index];
    }
    let row_count = wide(starts[owner_count]);
    second_of.clear();
    second_of.resize(row_count, 0);
    for (index, second) in seconds.iter().enumerate() {
        for row in rows_of(second) {
            second_of[wide(row)] = narrow(index);
        }
    }
    order.clear();
    order.resize(row_count, 0);
    for (row, owner) in owners.enumerate() {
        order[wide(starts[wide(owner)])] = narrow(row);
        starts[wide(owner)] += 1;
    }
    // Each owner's start has moved to its end, which is the next owner's start.
    for index in (1..=owner_count).rev() {
        starts[index] = starts[index - 1];
    }
    starts[0] = 0;
}

fn span_totals(file: &DecodedFile) -> [SpanTotals; SPANS + 1] {
    let mut spans = [SpanTotals::default(); SPANS + 1];
    for second in &file.seconds {
        let span = wide(minute_offset(second.tick.wall_ns) / 10);
        for index in [span, SPANS] {
            spans[index].seconds += 1;
            spans[index].elapsed_ns += second.tick.elapsed_ns.unwrap_or(0);
        }
    }
    spans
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
    fields.unsigned(file.boot)?;
    fields.signed(file.retention_offset_ns)?;
    fields.unsigned(stamp)?;
    fields.unsigned(count(file.facts.len()))?;
    fields.bytes(&file.facts)?;
    fields.unsigned(count(file.seconds.len()))?;
    for span in spans {
        fields.unsigned(span.seconds)?;
        fields.unsigned(span.elapsed_ns)?;
    }
    Ok(())
}

impl MinuteEncoder {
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
                    values.unsigned(tick.elapsed_ns.map_or(0, |elapsed| elapsed + 1))?;
                    values.unsigned(u64::from(tick.sources))?;
                }
                Ok(file.seconds.len() * 7)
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
                for process in &file.processes {
                    values.signed(i64::from(process.identity.pid))?;
                    values.signed(process.identity.unique_id.cast_signed())?;
                    values.signed(i64::from(process.identity.pid_version))?;
                    values.signed(process.program.map_or(0, |program| i64::from(program) + 1))?;
                }
                Ok(file.processes.len() * 4)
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
                        let machine =
                            &file.machine[wide(second.machine.start)..wide(second.machine.end)];
                        if machine.iter().any(|value| value.series == series) {
                            bitmap |= 1 << second_index;
                        }
                    }
                    bitmap_encode(bitmap, values)?;
                    let mut written = 2;
                    for second in &file.seconds {
                        let machine =
                            &file.machine[wide(second.machine.start)..wide(second.machine.end)];
                        if let Some(value) = machine.iter().find(|value| value.series == series) {
                            values.signed(value.value)?;
                            written += 1;
                        }
                    }
                    Ok(written)
                })?;
        }
        Ok(())
    }
}

fn name_encode(name: &[u8], values: &mut Writer<'_>) -> Result<(), Refusal> {
    values.unsigned(count(name.len()))?;
    values.bytes(name)
}

/// A bitmap of at most 128 seconds, as two words.
fn bitmap_encode(bitmap: u128, values: &mut Writer<'_>) -> Result<(), Refusal> {
    let low = u64::try_from(bitmap & u128::from(u64::MAX)).unwrap_or(0);
    let high = u64::try_from(bitmap >> 64).unwrap_or(0);
    values.unsigned(low)?;
    values.unsigned(high)
}

impl MinuteEncoder {
    /// The process columns: each process's bitmap of seconds, then a column a reading of the
    /// values present, sorted by process and second, gauges as their change from the process's
    /// value before, then a column a reading of the absent values' places and reasons, then the
    /// rows whose App takes none of their changes.
    fn columns_processes(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        let (order, starts, second_of) = (&self.row_order, &self.row_starts, &self.row_second);
        let rows = &file.process_rows;
        self.writer
            .column(out, ids::PROCESS_PRESENCE, FORM_UNSIGNED, |values| {
                owner_bitmaps(starts, order, second_of, values)
            })?;
        for reading in 0..PROCESS_READINGS {
            let gauge = reading >= PROCESS_GAUGE_FIRST;
            self.writer.column(
                out,
                ids::process_values(reading),
                if gauge { FORM_SIGNED } else { FORM_UNSIGNED },
                |values| usage_values(starts, order, |row| rows[row].usage, reading, gauge, values),
            )?;
        }
        for reading in 0..PROCESS_READINGS {
            self.writer.column(
                out,
                ids::process_absences(reading),
                FORM_UNSIGNED,
                |values| usage_absences(order, |row| rows[row].usage, reading, values),
            )?;
        }
        self.writer
            .column(out, ids::PROCESS_ATTRIBUTION, FORM_UNSIGNED, |values| {
                let mut written = 0;
                for (place, &row) in order.iter().enumerate() {
                    let attribution = rows[wide(row)].attribution;
                    if attribution != Attribution::App {
                        values.unsigned(count(place))?;
                        values.unsigned(u64::from(attribution.code()))?;
                        written += 2;
                    }
                }
                Ok(written)
            })
    }

    fn columns_coalitions(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        let (order, starts, second_of) = (
            &self.coalition_order,
            &self.coalition_starts,
            &self.coalition_second,
        );
        let rows = &file.coalition_rows;
        self.writer
            .column(out, ids::COALITION_PRESENCE, FORM_UNSIGNED, |values| {
                owner_bitmaps(starts, order, second_of, values)
            })?;
        for reading in 0..COALITION_READINGS {
            self.writer.column(
                out,
                ids::coalition_values(reading),
                FORM_UNSIGNED,
                |values| usage_values(starts, order, |row| rows[row].usage, reading, false, values),
            )?;
        }
        for reading in 0..COALITION_READINGS {
            self.writer.column(
                out,
                ids::coalition_absences(reading),
                FORM_UNSIGNED,
                |values| usage_absences(order, |row| rows[row].usage, reading, values),
            )?;
        }
        Ok(())
    }

    fn columns_events(&mut self, file: &DecodedFile, out: &mut impl WriteAt) -> io::Result<()> {
        self.writer
            .column(out, ids::EVENTS, FORM_UNSIGNED, |values| {
                for (second_index, second) in file.seconds.iter().enumerate() {
                    for event in &file.events[wide(second.events.start)..wide(second.events.end)] {
                        values.unsigned(count(second_index))?;
                        values.unsigned(event.number)?;
                        values.unsigned(u64::from(event.kind))?;
                        values.unsigned(u64::from(event.process))?;
                        values.unsigned(event.coalition)?;
                        values.unsigned(u64::from(event.noticed))?;
                    }
                }
                Ok(file.events.len() * 6)
            })
    }
}

/// Each owner's bitmap of the file's seconds it has a row in.
fn owner_bitmaps(
    starts: &[u32],
    order: &[u32],
    second_of: &[u32],
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let owners = starts.len() - 1;
    for owner in 0..owners {
        let mut bitmap = 0_u128;
        for &row in &order[wide(starts[owner])..wide(starts[owner + 1])] {
            bitmap |= 1 << second_of[wide(row)];
        }
        bitmap_encode(bitmap, values)?;
    }
    Ok(owners * 2)
}

/// The present values of one reading, by owner and second, a gauge as its change from the
/// owner's value before it in the column.
fn usage_values<const READINGS: usize>(
    starts: &[u32],
    order: &[u32],
    usage_of: impl Fn(usize) -> Usage<READINGS>,
    reading: usize,
    gauge: bool,
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut written = 0;
    for owner in 0..starts.len() - 1 {
        let mut before = 0_i64;
        for &row in &order[wide(starts[owner])..wide(starts[owner + 1])] {
            let usage = usage_of(wide(row));
            if usage.has(reading) {
                let value = usage.values[reading];
                if gauge {
                    values.signed(value.wrapping_sub(before))?;
                    before = value;
                } else {
                    values.unsigned(value.cast_unsigned())?;
                }
                written += 1;
            }
        }
    }
    Ok(written)
}

/// The place in the owner order and the reason of each absent value of one reading.
fn usage_absences<const READINGS: usize>(
    order: &[u32],
    usage_of: impl Fn(usize) -> Usage<READINGS>,
    reading: usize,
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut written = 0;
    for (place, &row) in order.iter().enumerate() {
        let usage = usage_of(wide(row));
        if !usage.has(reading) {
            values.unsigned(count(place))?;
            let absence = usage.absences[reading];
            values.unsigned(u64::from(absence.map_or(0, crate::second::Absence::code)))?;
            written += 2;
        }
    }
    Ok(written)
}

impl MinuteEncoder {
    /// One column a whole-Mac reading of its summaries: for each of its instances, the
    /// instance and its six spans.
    fn columns_machine_summaries(
        &mut self,
        file: &DecodedFile,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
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
            for value in &file.machine[wide(second.machine.start)..wide(second.machine.end)] {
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
                self.series_spans[index][wide(offset / 10)].add(reading.kind, named);
            }
        }
        let mut start = 0;
        while start < self.series.len() {
            let code = self.series[start].reading;
            let end = start
                + self.series[start..]
                    .iter()
                    .take_while(|series| series.reading == code)
                    .count();
            if machine_reading(code).is_some() {
                let (series, spans) = (&self.series[start..end], &self.series_spans[start..end]);
                self.writer.column(
                    out,
                    ids::machine_summary(ids::TEN_SECONDS, code),
                    FORM_SIGNED,
                    |values| {
                        let mut written = 0;
                        for (one, spans) in series.iter().zip(spans) {
                            values.unsigned(u64::from(one.instance))?;
                            written += 1;
                            for span in spans {
                                written += series_summary_encode(span, values)?;
                            }
                        }
                        Ok(written)
                    },
                )?;
            }
            start = end;
        }
        Ok(())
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
            for row in &file.process_rows[wide(second.processes.start)..wide(second.processes.end)]
            {
                let owner = &mut self.app_seconds[wide(owner_of[wide(row.process)])];
                member_add(owner, &row.usage, row.attribution, definition);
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
                if one.known + one.unknown > 0 {
                    let span = wide(offset / 10);
                    spans.summaries[span].add(definition.kind, *one, tick.elapsed_ns, name);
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
            let mut written = 0;
            for owner in spans {
                for (summary, &present) in owner.summaries.iter().zip(&owner.present) {
                    values.unsigned(u64::from(present))?;
                    written += 1;
                    if present {
                        written += app_summary_encode(summary, values)?;
                    }
                }
            }
            Ok(written)
        })
    }
}

/// Adds one member's value under `measure` to its App's second: known where every reading the
/// measure sums is present and, for a rate, where the App takes the member's changes.
pub fn member_add(
    second: &mut AppSecond,
    usage: &Usage<PROCESS_READINGS>,
    attribution: Attribution,
    measure: crate::summary::Measure,
) {
    let withheld = measure.kind == Kind::Counter && attribution != Attribution::App;
    if withheld || !measure.readings.iter().all(|&reading| usage.has(reading)) {
        second.unknown += 1;
        return;
    }
    second.known += 1;
    for &reading in measure.readings {
        second.known_sum += usage.values[reading];
    }
}

const _: () = assert!(SPANS * 10 == 60);
