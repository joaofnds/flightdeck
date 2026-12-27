//! Hour and day files (docs/recording-format.md, Hour and day files): the summaries of an ended
//! wall hour, at the minute and ten-second levels, or of an ended wall day, at the hour and
//! ten-minute levels, for the whole Mac, its Apps and its process groups, across every run that
//! read the period.
//!
//! Each level keeps, for each measure of the process groups, a row of each group's spans
//! (`owners`), and the same for the Apps of several groups, since an App of one reads what its
//! group does. A table of the period's ticks (`ticks`) names every highest.
use std::ops::Range;

use crate::apps::KeyKind;
use crate::bounds::{
    COLUMN_BYTES_MAX, DAY_INPUTS_MAX, DAY_SUM_MAX, FACTS_BYTES_MAX, HOUR_INPUTS_MAX, HOUR_SUM_MAX,
    NAME_BYTES_MAX, OWNERS_MAX,
};
use crate::column::{ColumnFile, Entry, FORM_NAMES};
use crate::compression::Decompressor;
use crate::convert::{u64_from_usize, usize_from_u32, usize_from_u64};
use crate::facts::facts_decode;
use crate::level::Level;
use crate::lines::{LINE_INSTANCES_MAX, LineCode};
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::read_at::ReadAt;
use crate::summary::{AppSummary, LATER_MEMBERS, LineSummary, MEASURES, MEASURES_LATER};
use crate::varint::{Cursor, Writer};
use crate::{ReadError, Refusal};
use lines::{LineCodes, LineShape};
use owners::{COLUMN_CELLS_MAX, RowCodes, RowShape};
use ticks::Ticks;

mod build;
mod hour_sources;
mod lines;
mod owners;
mod read_back;
mod sources;
pub(crate) use hour_sources::HourSources;
pub(crate) use sources::Source;
#[cfg(test)]
mod tests;
mod ticks;
mod union;

pub use build::{DayBuilder, HourBuilder, PeriodBuilder};
pub use ticks::PeriodTick;

pub const HOUR_MAGIC: [u8; 8] = *b"FDHOURF4";
pub const DAY_MAGIC: [u8; 8] = *b"FDDAYFL3";
/// The most runs an hour or a day names.
pub const RUNS_MAX: usize = 1_024;
/// How many of the top of each ranked measure a period keeps where it names more Apps, or
/// process groups, than `OWNERS_MAX`.
pub const OWNERS_TOP: usize = 1_024;
/// The most keys, and bytes of their names, the union of a build's Apps, and of its process
/// groups, holds.
pub const UNION_KEYS_MAX: usize = 32_768;
pub const UNION_TEXT_BYTES_MAX: usize = 4 * 1024 * 1024;

/// What names an hour or day file a build writes: the period's start, its wall hour or wall
/// day, and the stamp the recording retains it at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeriodName {
    pub start: u64,
    pub stamp: u64,
}

/// An hour or a day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Hour,
    Day,
}

impl Period {
    #[must_use]
    pub const fn magic(self) -> [u8; 8] {
        match self {
            Self::Hour => HOUR_MAGIC,
            Self::Day => DAY_MAGIC,
        }
    }

    /// The wall seconds of the period.
    #[must_use]
    pub const fn seconds(self) -> u64 {
        match self {
            Self::Hour => 3_600,
            Self::Day => 86_400,
        }
    }

    /// The levels a file of the period keeps, the coarsest first, so a chart of the coarser
    /// level reads the columns nearest the header.
    #[must_use]
    pub const fn levels(self) -> &'static [Level] {
        match self {
            Self::Hour => &[Level::Minute, Level::TenSeconds],
            Self::Day => &[Level::Hour, Level::TenMinutes],
        }
    }

    /// The spans of `level` in the period.
    #[must_use]
    pub fn spans(self, level: Level) -> usize {
        let spans = self.seconds().strict_div(level.span_seconds());
        assert!(spans <= 86_400);
        usize_from_u64(spans)
    }

    /// The files a period is built from, the minute files of an hour or the hour files of a
    /// day, and how many of them the build reads at most.
    #[must_use]
    pub fn inputs_max(self) -> usize {
        usize_from_u64(match self {
            Self::Hour => HOUR_INPUTS_MAX,
            Self::Day => DAY_INPUTS_MAX,
        })
    }

    /// Reserve four ranges per possible minute, shared across the hour.
    /// Fragmentation past the bound forces readers down to source files.
    fn ranges_max(self) -> usize {
        match self {
            Self::Hour => self.inputs_max().strict_mul(4),
            Self::Day => self.inputs_max().strict_mul(Self::Hour.ranges_max()),
        }
    }

    /// The largest a sum a file of the period keeps may be, in either sign.
    #[must_use]
    pub const fn sum_max(self) -> u64 {
        match self {
            Self::Hour => HOUR_SUM_MAX,
            Self::Day => DAY_SUM_MAX,
        }
    }

    /// The places of the period an input fills: an hour's 60 minutes or a day's 24 hours.
    #[must_use]
    pub const fn places(self) -> u64 {
        match self {
            Self::Hour => 60,
            Self::Day => 24,
        }
    }

    /// The wall seconds of one input.
    #[must_use]
    pub const fn input_seconds(self) -> u64 {
        self.seconds().strict_div(self.places())
    }

    /// The level a build reads from its inputs: a minute file's ten-second spans, or an hour
    /// file's minute spans.
    #[must_use]
    pub const fn input_level(self) -> Level {
        match self {
            Self::Hour => Level::TenSeconds,
            Self::Day => Level::Minute,
        }
    }

    /// The spans of the input level in one input.
    #[must_use]
    pub fn input_spans(self) -> usize {
        usize_from_u64(
            self.input_seconds()
                .strict_div(self.input_level().span_seconds()),
        )
    }

    /// The span of `level` that the input at `place`'s span `input_span` falls in.
    #[must_use]
    pub fn span_of(self, level: Level, place: usize, input_span: usize) -> usize {
        let input_span_seconds = usize_from_u64(self.input_level().span_seconds());
        place
            .strict_mul(self.input_spans())
            .strict_add(input_span)
            .strict_mul(input_span_seconds)
            .strict_div(usize_from_u64(level.span_seconds()))
    }
}

const _: () = {
    let periods = [Period::Hour, Period::Day];
    let mut index = 0;
    while index < periods.len() {
        let period = periods[index];
        assert!(period.seconds().is_multiple_of(period.places()));
        assert!(period.places() <= 64);
        let levels = period.levels();
        let mut level = 0;
        while level < levels.len() {
            assert!(
                period
                    .seconds()
                    .is_multiple_of(levels[level].span_seconds())
            );
            assert!(levels[level].span_seconds() >= period.input_level().span_seconds());
            assert!(
                levels[level]
                    .span_seconds()
                    .is_multiple_of(period.input_level().span_seconds())
            );
            level += 1;
        }
        index += 1;
    }
};

/// The tables every hour or day file holds whatever its levels, in the order of their columns.
pub(crate) const TABLE_IDS: [u64; 9] = [
    ids::RUNS,
    ids::APPS,
    ids::GROUPS,
    ids::APP_ROWS,
    ids::OLDEST_STAMP,
    ids::SOURCES,
    ids::LINE_COUNTS,
    ids::TICKS,
    ids::TICKS_ELAPSED,
];
/// The owners a file keeps each measure of: its Apps, then its process groups.
pub(crate) const OWNER_GROUPS: [bool; 2] = [false, true];

/// The owners of the rows one column of `level` holds at most.
#[must_use]
pub(crate) fn column_owners(period: Period, level: Level) -> usize {
    COLUMN_CELLS_MAX.strict_div(period.spans(level)) // floors
}

/// The ids of an hour or a day file's columns: its tables, then each level, the coarsest first:
/// its whole-Mac lines, each in chunks of instances, then each measure of the Apps that have rows
/// of their own, in chunks of rows, then the same for the process groups.
pub mod ids {
    use crate::level::Level;
    use crate::lines::LineCode;
    use crate::summary::MEASURES;

    pub const RUNS: u64 = 1 << 56;
    pub const APPS: u64 = 2 << 56;
    pub const GROUPS: u64 = (2 << 56) | 1;
    pub const APP_ROWS: u64 = (2 << 56) | 2;
    pub const OLDEST_STAMP: u64 = 3 << 56;
    pub const SOURCES: u64 = 4 << 56;
    pub const LINE_COUNTS: u64 = crate::lines::counts::PERIOD_COUNTS;
    pub const TICKS: u64 = 6 << 56;
    pub const TICKS_ELAPSED: u64 = (6 << 56) | 1;

    const LINES: u64 = 1;
    const APP_OWNERS: u64 = 2;
    const GROUP_OWNERS: u64 = 3;

    /// The first byte of every id of `level`'s columns, the coarsest level's the smallest, so
    /// the coarser level's columns lie nearer the header.
    fn block(level: Level) -> u64 {
        let code = match level {
            Level::Hour => 0,
            Level::TenMinutes => 1,
            Level::Minute => 2,
            Level::TenSeconds => 3,
            Level::Second => 4,
        };
        0x10_u64.strict_add(code) << 56
    }

    /// The level whose columns `id` names, none for the tables.
    #[must_use]
    pub fn level_of(id: u64) -> Option<Level> {
        Level::ALL
            .into_iter()
            .find(|&level| id & (0xFF << 56) == block(level))
    }

    /// The column of chunk `chunk` of what `section` keeps at `level` under `item`.
    fn chunked(level: Level, section: u64, item: u16, chunk: u16) -> u64 {
        block(level) | (section << 48) | (u64::from(item) << 16) | u64::from(chunk)
    }

    /// The item and the chunk of a column of `section` at `level`, none for another column.
    fn chunked_of(level: Level, section: u64, id: u64) -> Option<(u16, u16)> {
        let item = u16::try_from((id >> 16) & 0xFFFF).ok()?;
        let chunk = u16::try_from(id & 0xFFFF).ok()?;
        (chunked(level, section, item, chunk) == id).then_some((item, chunk))
    }

    /// The column of chunk `chunk` of the instances of whole-Mac line `line` at `level`, the
    /// chunks of one next to each other.
    #[must_use]
    pub fn line(level: Level, line: LineCode, chunk: u16) -> u64 {
        chunked(level, LINES, line.code(), chunk)
    }

    /// The line and the chunk of a whole-Mac column at `level`, none for another column or for a
    /// line this build does not know.
    #[must_use]
    pub fn line_of(level: Level, id: u64) -> Option<(LineCode, u16)> {
        let (code, chunk) = chunked_of(level, LINES, id)?;
        Some((LineCode::of(code)?, chunk))
    }

    /// The column of chunk `chunk` of the rows of `measure` of the Apps, or of the process
    /// groups.
    #[must_use]
    pub fn owner(level: Level, groups: bool, measure: usize, chunk: u16) -> u64 {
        assert!(measure < MEASURES.len());
        let section = if groups { GROUP_OWNERS } else { APP_OWNERS };
        chunked(
            level,
            section,
            crate::convert::u16_from_usize(measure),
            chunk,
        )
    }

    /// Whether the column `id` names at `level` is the process groups', its measure and its
    /// chunk; none for another column.
    #[must_use]
    pub fn owner_of(level: Level, id: u64) -> Option<(bool, usize, u16)> {
        let apps = chunked_of(level, APP_OWNERS, id).map(|found| (false, found));
        let groups = || chunked_of(level, GROUP_OWNERS, id).map(|found| (true, found));
        let (groups, (measure, chunk)) = apps.or_else(groups)?;
        let measure = usize::from(measure);
        (measure < MEASURES.len()).then_some((groups, measure, chunk))
    }
}

/// What a build left out, which the file records so a page can say so: inputs that failed
/// their checks, were of another period, copies or past the bound; columns of the inputs it
/// kept that failed their checks; and Apps and process groups past the union's or the file's
/// bound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub inputs: u64,
    pub columns: u64,
    pub apps: u64,
    pub groups: u64,
}

/// An hour or a day file's header fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeriodHeader {
    /// The wall hour or wall day.
    pub start: u64,
    pub stamp: u64,
    pub left_out: LeftOut,
    /// A bit for each place, minute of the hour or hour of the day, an input filled.
    pub places: u64,
    pub runs: usize,
    pub apps: usize,
    pub groups: usize,
    /// The facts of the Mac as the newest input held them, empty where none did.
    pub facts: Vec<u8>,
    /// Each level's spans' totals, the levels in the period's order.
    pub totals: Vec<Vec<SpanTotals>>,
}

impl PeriodHeader {
    fn empty() -> Self {
        Self {
            start: 0,
            stamp: 0,
            left_out: LeftOut::default(),
            places: 0,
            runs: 0,
            apps: 0,
            groups: 0,
            facts: Vec::new(),
            totals: Vec::new(),
        }
    }

    /// A header with room for any of a file of `period`.
    fn with_room(period: Period) -> Self {
        let levels = period.levels().iter();
        Self {
            facts: Vec::with_capacity(FACTS_BYTES_MAX),
            totals: levels
                .map(|&level| Vec::with_capacity(period.spans(level)))
                .collect(),
            ..Self::empty()
        }
    }

    /// The spans' totals of `level`.
    #[must_use]
    pub fn totals(&self, period: Period, level: Level) -> &[SpanTotals] {
        period
            .levels()
            .iter()
            .position(|&kept| kept == level)
            .and_then(|index| self.totals.get(index))
            .map_or(&[], Vec::as_slice)
    }
}

/// A header's fields as a build has them, its totals borrowed from the build's room.
pub(crate) struct HeaderParts<'totals> {
    pub start: u64,
    pub stamp: u64,
    pub left_out: LeftOut,
    pub places: u64,
    pub runs: usize,
    pub apps: usize,
    pub groups: usize,
    pub facts: &'totals [u8],
    pub totals: &'totals [Vec<SpanTotals>],
}

/// Writes a header's fields.
pub(crate) fn header_encode(
    header: &HeaderParts<'_>,
    fields: &mut Writer<'_>,
) -> Result<(), Refusal> {
    let count = |value: usize| u64::try_from(value).map_err(|_| Refusal);
    fields.unsigned(header.start)?;
    fields.unsigned(header.stamp)?;
    // Fixed width, so a build rewrites them once its columns have counted what they left out.
    fields.fixed_u64(header.left_out.inputs)?;
    fields.fixed_u64(header.left_out.columns)?;
    fields.fixed_u64(header.left_out.apps)?;
    fields.fixed_u64(header.left_out.groups)?;
    fields.unsigned(header.places)?;
    fields.unsigned(count(header.runs)?)?;
    fields.unsigned(count(header.apps)?)?;
    fields.unsigned(count(header.groups)?)?;
    fields.unsigned(count(header.facts.len())?)?;
    fields.bytes(header.facts)?;
    for level in header.totals {
        for totals in level {
            fields.unsigned(totals.seconds)?;
            fields.unsigned(totals.elapsed_ns)?;
        }
    }
    Ok(())
}

/// Decodes and checks a header's fields into `header`, reusing its room: the counts within their
/// bounds, the places within the period, the facts whole, and each coarser span's totals the sum
/// of the finer spans within it.
fn header_decode(period: Period, fields: &[u8], header: &mut PeriodHeader) -> Result<(), Refusal> {
    let mut cursor = Cursor::new(fields);
    header.start = cursor.unsigned()?;
    header.stamp = cursor.unsigned()?;
    header.left_out = LeftOut {
        inputs: cursor.fixed_u64()?,
        columns: cursor.fixed_u64()?,
        apps: cursor.fixed_u64()?,
        groups: cursor.fixed_u64()?,
    };
    header.places = cursor.unsigned()?;
    header.runs = cursor.index(RUNS_MAX + 1)?;
    header.apps = cursor.index(OWNERS_MAX + 1)?;
    header.groups = cursor.index(OWNERS_MAX + 1)?;
    let facts_length = cursor.index(FACTS_BYTES_MAX + 1)?;
    let facts = cursor.take(facts_length)?;
    if !facts.is_empty() {
        facts_decode(facts)?;
    }
    header.facts.clear();
    header.facts.extend_from_slice(facts);
    header.totals.resize_with(period.levels().len(), Vec::new);
    for (totals, &level) in header.totals.iter_mut().zip(period.levels()) {
        totals.clear();
        for _span in 0..period.spans(level) {
            totals.push(SpanTotals {
                seconds: cursor.unsigned()?,
                elapsed_ns: cursor.unsigned()?,
            });
        }
    }
    let nanoseconds = header
        .start
        .checked_mul(period.seconds())
        .and_then(|seconds| seconds.checked_mul(1_000_000_000));
    let places_fit = header.places >> period.places() == 0;
    let within =
        header.totals.iter().flatten().all(|totals| {
            totals.seconds <= period.sum_max() && totals.elapsed_ns <= period.sum_max()
        });
    if !cursor.is_empty() || nanoseconds.is_none() || !places_fit || !within {
        return Err(Refusal);
    }
    totals_nested(period, &header.totals)
}

/// Checks that each span of a coarser level totals the spans of the finer level within it.
fn totals_nested(period: Period, totals: &[Vec<SpanTotals>]) -> Result<(), Refusal> {
    let levels = period.levels();
    for pair in 0..levels.len().saturating_sub(1) {
        let (coarse, fine) = (&totals[pair], &totals[pair.strict_add(1)]);
        let ratio = fine.len().strict_div(coarse.len().max(1));
        for (span, coarse) in coarse.iter().enumerate() {
            let within = &fine[span.strict_mul(ratio)..span.strict_add(1).strict_mul(ratio)];
            let seconds = within
                .iter()
                .try_fold(0_u64, |sum, fine| sum.checked_add(fine.seconds));
            let elapsed = within
                .iter()
                .try_fold(0_u64, |sum, fine| sum.checked_add(fine.elapsed_ns));
            if seconds != Some(coarse.seconds) || elapsed != Some(coarse.elapsed_ns) {
                return Err(Refusal);
            }
        }
    }
    Ok(())
}

/// The instances of a whole-Mac line one column of a period holds, so the column of a line with
/// many, one of each CPU, stays within a column's bounds.
pub const LINE_CHUNK_INSTANCES: usize = 256;
/// The most chunk columns one line takes.
const LINE_CHUNKS_MAX: u16 = 4;

const _: () = assert!(LINE_INSTANCES_MAX == 1_024);
const _: () = assert!(LINE_CHUNKS_MAX == 4);
const _: () = assert!(LINE_CHUNK_INSTANCES * 4 == 1_024);

/// Where an App's rows are: its own, for an App of several process groups, or those of its one
/// group, whose members are the App's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppRow {
    Own(usize),
    Group(usize),
}

/// The rows of a measure of the Apps with rows of their own, or of the process groups, at a level,
/// read in order a column at a time.
struct RowReader {
    groups: bool,
    bytes: Vec<u8>,
    /// How much of `bytes` the rows before `next` took.
    at: usize,
    next: usize,
    /// The row after the last one `bytes` holds.
    end: usize,
}

/// The file whose rows a `RowReader` reads, and the room it reads a column through.
struct RowSource<'file, S: ReadAt + ?Sized> {
    source: &'file S,
    columns: &'file ColumnFile,
    decompressor: &'file mut Decompressor,
    stored: &'file mut Vec<u8>,
}

impl RowReader {
    fn new(groups: bool) -> Self {
        Self {
            groups,
            bytes: Vec::new(),
            at: 0,
            next: 0,
            end: 0,
        }
    }

    /// Starts over, on the rows of another measure or level.
    fn rewind(&mut self) {
        (self.at, self.next, self.end) = (0, 0, 0);
    }

    /// Reads row `row` of `count` into `codes`, at or after the last one read.
    fn read<S: ReadAt + ?Sized>(
        &mut self,
        file: &mut RowSource<'_, S>,
        (row, count): (usize, usize),
        shape: RowShape<'_>,
        codes: &mut RowCodes,
    ) -> Result<(), ReadError> {
        assert!(self.next <= row);
        assert!(row < count);
        if self.end <= row {
            self.column_read(file, (row, count), shape)?;
        }
        let mut cursor = Cursor::new(self.bytes.get(self.at..).ok_or(Refusal)?);
        for _ in self.next..row.strict_add(1) {
            codes.read(&mut cursor, shape)?;
        }
        self.next = row.strict_add(1);
        self.at = self.bytes.len().strict_sub(cursor.remaining());
        if self.next == self.end && !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    /// Reads the column that holds row `row` of `count`.
    fn column_read<S: ReadAt + ?Sized>(
        &mut self,
        file: &mut RowSource<'_, S>,
        (row, count): (usize, usize),
        shape: RowShape<'_>,
    ) -> Result<(), ReadError> {
        let owners = column_owners(shape.period, shape.level);
        let chunk = row.strict_div(owners); // floors
        let start = chunk.strict_mul(owners);
        let number = u16::try_from(chunk).map_err(|_| Refusal)?;
        let id = ids::owner(shape.level, self.groups, shape.measure, number);
        let entry = *file.columns.entry(id).ok_or(Refusal)?;
        self.rewind();
        let RowSource {
            source,
            columns,
            decompressor,
            stored,
        } = file;
        columns.column_read(*source, &entry, decompressor, stored, &mut self.bytes)?;
        let end = count.min(start.strict_add(owners));
        let cells = end.strict_sub(start).strict_mul(shape.totals.len());
        if entry.form != FORM_NAMES || usize::try_from(entry.value_count) != Ok(cells) {
            return Err(ReadError::Refused);
        }
        (self.next, self.end) = (start, end);
        Ok(())
    }
}

/// An hour or a day file whose header a reader has checked, and the buffers it reads columns
/// through.
pub struct PeriodFile {
    period: Period,
    columns: ColumnFile,
    header: PeriodHeader,
    /// The header the last read decoded, which takes the place of `header` once it checks out,
    /// so a refused read leaves the header of the file read before whole.
    decoded: PeriodHeader,
    decompressor: Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
    /// The ticks and where the Apps' rows are, once a read of a row has taken them from the file
    /// read last.
    ticks: Ticks,
    app_rows: Vec<AppRow>,
    rows_ready: bool,
    /// The rows of the Apps and of the process groups.
    rows: [RowReader; 2],
    codes: RowCodes,
    line_codes: LineCodes,
}

impl PeriodFile {
    /// Reads and checks the prefix and header of a file of `period`.
    pub fn read(source: &(impl ReadAt + ?Sized), period: Period) -> Result<Self, ReadError> {
        let mut file = Self {
            period,
            columns: ColumnFile::new(),
            header: PeriodHeader::empty(),
            decoded: PeriodHeader::empty(),
            decompressor: Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
            ticks: Ticks::new(period),
            app_rows: Vec::new(),
            rows_ready: false,
            rows: OWNER_GROUPS.map(RowReader::new),
            codes: RowCodes::new(),
            line_codes: LineCodes::new(),
        };
        file.reread(source)?;
        Ok(file)
    }

    /// A reader of files of `period` whose buffers hold any such file within the format's
    /// bounds, so a build that reads file after file through it allocates nothing.
    #[must_use]
    pub fn with_room(period: Period) -> Self {
        Self {
            period,
            columns: ColumnFile::new(),
            header: PeriodHeader::with_room(period),
            decoded: PeriodHeader::with_room(period),
            decompressor: Decompressor::new(),
            stored: Vec::with_capacity(COLUMN_BYTES_MAX),
            output: Vec::with_capacity(COLUMN_BYTES_MAX),
            ticks: Ticks::with_room(period),
            app_rows: Vec::with_capacity(OWNERS_MAX),
            rows_ready: false,
            rows: OWNER_GROUPS.map(|groups| RowReader {
                bytes: Vec::with_capacity(COLUMN_BYTES_MAX),
                ..RowReader::new(groups)
            }),
            codes: RowCodes::new(),
            line_codes: LineCodes::new(),
        }
    }

    /// Reads and checks the prefix and header of another file of the same period.
    pub fn reread(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        self.columns.read(source, self.period.magic())?;
        header_decode(self.period, self.columns.fields(), &mut self.decoded)?;
        std::mem::swap(&mut self.header, &mut self.decoded);
        self.rows_ready = false;
        Ok(())
    }

    /// The period of the files this reader reads.
    #[must_use]
    pub fn period(&self) -> Period {
        self.period
    }

    /// The file's fields and directory, as the last read checked them.
    #[must_use]
    pub fn columns(&self) -> &ColumnFile {
        &self.columns
    }

    /// The file's header, as the last read checked it.
    #[must_use]
    pub fn header(&self) -> &PeriodHeader {
        &self.header
    }

    /// Reads the columns `ids` names in as few reads as lie between them.
    pub fn load(&mut self, source: &(impl ReadAt + ?Sized), ids: &[u64]) -> Result<(), ReadError> {
        self.columns.load(source, ids)
    }

    /// The decompressed bytes of column `id` and its entry.
    pub fn column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        id: u64,
    ) -> Result<(Entry, &[u8]), ReadError> {
        let entry = *self.columns.entry(id).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        Ok((entry, &self.output))
    }

    /// Zero for an input with no proven lower bound. Readers
    /// must fall back to the source files when the cutoff exceeds this stamp.
    pub fn oldest_stamp(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<u64, ReadError> {
        let newest = self.header.stamp;
        let (entry, bytes) = self.column(source, ids::OLDEST_STAMP)?;
        let mut cursor = Cursor::new(bytes);
        let stamp = cursor.unsigned()?;
        if entry.form != crate::column::FORM_UNSIGNED
            || entry.value_count != 1
            || stamp > newest
            || !cursor.is_empty()
        {
            return Err(ReadError::Refused);
        }
        Ok(stamp)
    }

    /// Even a partial build can identify lost inputs. Only a complete one
    /// can replace its children or certify another build.
    pub(crate) fn sources(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        minutes: &mut Vec<Source>,
    ) -> Result<(), ReadError> {
        let max = self.period().ranges_max();
        let (entry, bytes) = self.column(source, ids::SOURCES)?;
        if entry.form != FORM_NAMES || !(1..=max).contains(&usize_from_u32(entry.value_count)) {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for _ in 0..entry.value_count {
            minutes.push(Source::read(&mut cursor)?);
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    /// The period's runs, in the order their indices name them.
    pub fn runs(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<Vec<[u8; 16]>, ReadError> {
        let mut runs = Vec::new();
        self.runs_each(source, |run| runs.push(*run))?;
        Ok(runs)
    }

    /// Hands `each` the period's runs in order, once the whole table has passed its checks.
    pub fn runs_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError> {
        let runs = self.header.runs;
        let (entry, bytes) = self.column(source, ids::RUNS)?;
        let (chunks, rest) = bytes.as_chunks::<16>();
        let sorted = chunks.windows(2).all(|pair| pair[0] < pair[1]);
        let counted = usize::try_from(entry.value_count) == Ok(runs);
        if !rest.is_empty() || chunks.len() != runs || !counted || !sorted {
            return Err(ReadError::Refused);
        }
        chunks.iter().for_each(&mut each);
        Ok(runs)
    }

    /// The period's Apps, in table order.
    pub fn apps(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<Vec<(KeyKind, Vec<u8>)>, ReadError> {
        let mut apps = Vec::new();
        self.apps_each(source, |kind, key| apps.push((kind, key.to_vec())))?;
        Ok(apps)
    }

    /// Hands `each` the period's Apps in table order, once the whole table has passed its
    /// checks, and returns how many there are.
    pub fn apps_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, ReadError> {
        let apps = self.header.apps;
        let (entry, bytes) = self.column(source, ids::APPS)?;
        if usize::try_from(entry.value_count) != Ok(apps) {
            return Err(ReadError::Refused);
        }
        apps_decode(bytes, apps, &mut |_, _| {})?;
        apps_decode(bytes, apps, &mut each)?;
        Ok(apps)
    }

    /// The period's process groups, each its App's row and its executable's name.
    pub fn groups(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<Vec<(u32, Vec<u8>)>, ReadError> {
        let mut groups = Vec::new();
        self.groups_each(source, |app, name| groups.push((app, name.to_vec())))?;
        Ok(groups)
    }

    /// Hands `each` the period's process groups in table order, once the whole table has
    /// passed its checks, and returns how many there are.
    pub fn groups_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, ReadError> {
        let table = GroupTable {
            apps: self.header.apps,
            groups: self.header.groups,
        };
        let (entry, bytes) = self.column(source, ids::GROUPS)?;
        if usize::try_from(entry.value_count) != Ok(table.groups) {
            return Err(ReadError::Refused);
        }
        groups_decode(bytes, table, &mut |_, _| {})?;
        groups_decode(bytes, table, &mut each)?;
        Ok(table.groups)
    }

    /// The period's ticks, in the order of their names.
    pub fn ticks_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        mut each: impl FnMut(&PeriodTick),
    ) -> Result<(), ReadError> {
        self.rows_prepare(source)?;
        self.elapsed_prepare(source)?;
        self.ticks.iter().for_each(|tick| each(&tick));
        Ok(())
    }

    /// Reads the names of the ticks and where the Apps' rows are, which every row needs, where the
    /// file read last has not given them yet.
    fn rows_prepare(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        if self.rows_ready {
            return Ok(());
        }
        let Self {
            columns,
            header,
            decompressor,
            stored,
            output,
            ticks,
            app_rows,
            ..
        } = self;
        let mut read = |id: u64, output: &mut Vec<u8>| {
            let entry = *columns.entry(id).ok_or(Refusal)?;
            columns.column_read(source, &entry, decompressor, stored, output)?;
            if entry.form == FORM_NAMES {
                Ok(usize_from_u32(entry.value_count))
            } else {
                Err(ReadError::Refused)
            }
        };
        let count = read(ids::TICKS, output)?;
        ticks.read(output, count, header.runs)?;
        if read(ids::APP_ROWS, output)? != header.apps {
            return Err(ReadError::Refused);
        }
        app_rows_decode(output, header, app_rows)?;
        self.rows_ready = true;
        Ok(())
    }

    /// Reads how long each tick took, which only the rate of a counter's highest needs, where the
    /// file read last has not given it yet. `rows_prepare` has read the ticks.
    fn elapsed_prepare(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        assert!(self.rows_ready);
        if self.ticks.timed() {
            return Ok(());
        }
        let entry = *self.columns.entry(ids::TICKS_ELAPSED).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        if entry.form != FORM_NAMES {
            return Err(ReadError::Refused);
        }
        let count = usize_from_u32(entry.value_count);
        Ok(self.ticks.elapsed_read(&self.output, count)?)
    }

    /// The whole-Mac lines the file summarizes at `level` that this build knows, in the order of
    /// their columns.
    pub fn line_codes(&self, level: Level) -> impl Iterator<Item = LineCode> + '_ {
        self.columns
            .entries()
            .iter()
            .filter_map(move |entry| ids::line_of(level, entry.id))
            .filter(|&(_, chunk)| chunk == 0)
            .map(|(line, _)| line)
    }

    /// The summaries of each instance of whole-Mac line `line` at `level`.
    pub fn summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        line: LineCode,
    ) -> Result<Vec<(u32, Vec<LineSummary>)>, ReadError> {
        let spans = self.period.spans(level);
        let mut summaries: Vec<(u32, Vec<LineSummary>)> = Vec::new();
        self.line_chunks_decode(source, (level, line), &mut |instance, span, summary| {
            if span == 0 {
                summaries.push((instance, Vec::with_capacity(spans)));
            }
            if let Some(last) = summaries.last_mut() {
                last.1.push(*summary);
            }
        })?;
        Ok(summaries)
    }

    /// Hands `each` the summary of each instance of whole-Mac line `line` at `level` over each
    /// span, once the whole column has passed its checks.
    pub fn summaries_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        line: LineCode,
        mut each: impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError> {
        self.line_chunks_decode(source, (level, line), &mut |_, _, _| {})?;
        self.line_chunks_decode(source, (level, line), &mut each)
    }

    /// Decodes each chunk column of whole-Mac line `line` at `level` in turn and hands `each` each
    /// instance's summary over each span, the instances increasing across the chunks. One the file
    /// holds no column of hands nothing, since none of the period's inputs held it: a minute holds
    /// a line only where one of its seconds drew it.
    fn line_chunks_decode(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (level, line): (Level, LineCode),
        each: &mut impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError> {
        self.rows_prepare(source)?;
        let mut last = None;
        for chunk in 0..LINE_CHUNKS_MAX {
            let Some(&entry) = self.columns.entry(ids::line(level, line, chunk)) else {
                return Ok(());
            };
            self.columns.column_read(
                source,
                &entry,
                &mut self.decompressor,
                &mut self.stored,
                &mut self.output,
            )?;
            let shape = LineShape {
                level,
                totals: self.header.totals(self.period, level),
                ticks: &self.ticks,
            };
            let mut cursor = Cursor::new(&self.output);
            let mut cells = 0_usize;
            for _instance in 0..LINE_CHUNK_INSTANCES {
                if cursor.is_empty() {
                    break;
                }
                let codes = &mut self.line_codes;
                codes.read(&mut cursor, (line, &mut last), shape, each)?;
                cells = cells.strict_add(shape.totals.len());
            }
            let whole = cursor.is_empty() && usize::try_from(entry.value_count) == Ok(cells);
            if entry.form != FORM_NAMES || !whole {
                return Err(ReadError::Refused);
            }
        }
        Ok(())
    }

    /// The summaries of `measure` of every App, or process group, at `level`, none for a span
    /// the owner had no member in.
    pub fn owner_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        measure: (usize, bool),
    ) -> Result<Vec<Vec<Option<AppSummary>>>, ReadError> {
        let spans = self.period.spans(level);
        let owners = self.owners_kept(measure.1);
        let mut summaries = vec![vec![None; spans]; owners];
        self.owner_summaries_rows(source, level, measure, 0..owners, |owner, span, summary| {
            summaries[owner][span] = Some(*summary);
        })?;
        Ok(summaries)
    }

    /// Hands `each` the summary of `measure` of each App, or process group, of the rows `rows`
    /// at `level` over each span it had a member in, one owner after another, as it reads each. It
    /// reads only the columns those rows lie in and checks no row past them, so a build first reads
    /// every row.
    pub fn owner_summaries_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        (measure, groups): (usize, bool),
        rows: Range<usize>,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if rows.start > rows.end || rows.end > self.owners_kept(groups) {
            return Err(ReadError::Refused);
        }
        self.rows_prepare(source)?;
        if MEASURES[measure].kind == Kind::Counter {
            self.elapsed_prepare(source)?;
        }
        let kept = self.holds_measure(level, measure);
        let shape = RowShape {
            period: self.period,
            level,
            measure: if kept { measure } else { LATER_MEMBERS },
            totals: self.header.totals(self.period, level),
            ticks: &self.ticks,
        };
        let own = |row: &&AppRow| matches!(row, AppRow::Own(_));
        let counts = [self.app_rows.iter().filter(own).count(), self.header.groups];
        self.rows.iter_mut().for_each(RowReader::rewind);
        let mut file = RowSource {
            source,
            columns: &self.columns,
            decompressor: &mut self.decompressor,
            stored: &mut self.stored,
        };
        for owner in rows {
            let (groups, row) = match (groups, self.app_rows.get(owner)) {
                (true, _) => (true, owner),
                (false, Some(&AppRow::Own(row))) => (false, row),
                (false, Some(&AppRow::Group(row))) => (true, row),
                (false, None) => unreachable!("every App of the header has a row"),
            };
            let kind = usize::from(groups);
            self.rows[kind].read(&mut file, (row, counts[kind]), shape, &mut self.codes)?;
            self.codes.summaries(shape, |span, summary| {
                if kept {
                    each(owner, span, summary);
                } else {
                    each(owner, span, &summary.unread(shape.totals[span].elapsed_ns));
                }
            })?;
        }
        Ok(())
    }

    /// Whether the file is of a version that kept the summaries of measure `measure` at `level`.
    fn holds_measure(&self, level: Level, measure: usize) -> bool {
        let mut columns = OWNER_GROUPS
            .map(|groups| ids::owner(level, groups, measure, 0))
            .into_iter();
        measure < MEASURES_LATER || columns.any(|id| self.columns.entry(id).is_some())
    }

    /// The Apps, or where `groups` the process groups, the file keeps.
    pub(crate) fn owners_kept(&self, groups: bool) -> usize {
        if groups {
            self.header.groups
        } else {
            self.header.apps
        }
    }
}

/// Decodes where the rows of each App of `header` are: zero for its own, or how far its group is
/// past the last App's that has none of its own, so the groups increase as the Apps do.
fn app_rows_decode(
    bytes: &[u8],
    header: &PeriodHeader,
    app_rows: &mut Vec<AppRow>,
) -> Result<(), Refusal> {
    app_rows.clear();
    let mut cursor = Cursor::new(bytes);
    let (mut own, mut groups) = (0_usize, 0_usize);
    for _ in 0..header.apps {
        let past = cursor.index(header.groups.strict_add(1))?;
        app_rows.push(if past == 0 {
            own = own.strict_add(1);
            AppRow::Own(own.strict_sub(1))
        } else {
            groups = groups.strict_add(past);
            AppRow::Group(groups.strict_sub(1))
        });
    }
    if cursor.is_empty() && groups <= header.groups {
        Ok(())
    } else {
        app_rows.clear();
        Err(Refusal)
    }
}

/// Decodes a run, App or process group table's names: each name's length and bytes.
fn name_decode<'bytes>(cursor: &mut Cursor<'bytes>) -> Result<&'bytes [u8], Refusal> {
    let length = cursor.index(NAME_BYTES_MAX + 1)?;
    cursor.take(length)
}

/// Decodes an App table of `apps` Apps: each App's key kind and bytes, the keys strictly
/// increasing.
fn apps_decode(
    bytes: &[u8],
    apps: usize,
    each: &mut impl FnMut(KeyKind, &[u8]),
) -> Result<(), Refusal> {
    let mut cursor = Cursor::new(bytes);
    let mut last: Option<(KeyKind, &[u8])> = None;
    for _app in 0..apps {
        let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
        let kind = KeyKind::from_code(code).ok_or(Refusal)?;
        let key = name_decode(&mut cursor)?;
        if last.is_some_and(|last| last >= (kind, key)) {
            return Err(Refusal);
        }
        last = Some((kind, key));
        each(kind, key);
    }
    if cursor.is_empty() {
        Ok(())
    } else {
        Err(Refusal)
    }
}

/// The size of a process group table: its `groups` groups, of the file's `apps` Apps.
#[derive(Clone, Copy)]
struct GroupTable {
    apps: usize,
    groups: usize,
}

/// Decodes a process group table of the size `table` gives: each group's App row and executable
/// name, the pairs strictly increasing.
fn groups_decode(
    bytes: &[u8],
    table: GroupTable,
    each: &mut impl FnMut(u32, &[u8]),
) -> Result<(), Refusal> {
    let GroupTable { apps, groups } = table;
    let mut cursor = Cursor::new(bytes);
    let mut last: Option<(u32, &[u8])> = None;
    for _group in 0..groups {
        let app = u32::try_from(cursor.index(apps)?).map_err(|_| Refusal)?;
        let name = name_decode(&mut cursor)?;
        if last.is_some_and(|last| last >= (app, name)) {
            return Err(Refusal);
        }
        last = Some((app, name));
        each(app, name);
    }
    if cursor.is_empty() {
        Ok(())
    } else {
        Err(Refusal)
    }
}

/// Writes a table of names: an App table's kind and key, or a process group table's App row
/// and executable name.
pub(crate) fn table_name_encode(
    first: u64,
    name: &[u8],
    values: &mut Writer<'_>,
) -> Result<(), Refusal> {
    if name.len() > NAME_BYTES_MAX {
        return Err(Refusal);
    }
    values.unsigned(first)?;
    values.unsigned(u64_from_usize(name.len()))?;
    values.bytes(name)
}
