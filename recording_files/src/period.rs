//! Hour and day files (docs/recording-format.md, Hour and day files): the summaries of an ended
//! wall hour, at the minute and ten-second levels, or of an ended wall day, at the hour and
//! ten-minute levels, for the whole Mac, its Apps and its process groups, across every run that
//! read the period.
//!
//! Each level keeps, for each App or process group and each measure, a ranking column of each
//! span's sum and withheld time, which is all a chart line of an App needs, and a frames column
//! whose row for each App holds each span's presence, partial count and highest, so a page ranks
//! every App from the ranking column and then decodes the rows of only the Apps it draws.
use std::ops::{Range, RangeTo};

use crate::apps::KeyKind;
use crate::bounds::{
    COLUMN_BYTES_MAX, COLUMN_VALUES_MAX, DAY_INPUTS_MAX, DAY_SUM_MAX, FRAME_RAW_BYTES_MAX,
    FRAME_ROW_VALUES_MAX, HOUR_INPUTS_MAX, HOUR_SUM_MAX, MACHINE_SERIES_MAX, NAME_BYTES_MAX,
    OWNERS_MAX,
};
use crate::column::{ColumnFile, Entry, FORM_SIGNED, FramesIds};
use crate::compression::Decompressor;
use crate::convert::{u64_from_usize, usize_from_u64};
use crate::frames::{Buffers, FrameIndex};
use crate::level::Level;
use crate::minute::SpanTotals;
use crate::read_at::ReadAt;
use crate::summary::{
    AppSummary, Name, Named, SERIES_SUMMARY_VALUES_MAX, SeriesSummary, Summarized,
    series_summary_check, series_summary_decode,
};
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};
use crate::{ReadError, Refusal};

mod build;
#[cfg(test)]
mod tests;
mod union;

pub use build::{DayBuilder, HourBuilder, PeriodBuilder};

pub const HOUR_MAGIC: [u8; 8] = *b"FDHOURF3";
pub const DAY_MAGIC: [u8; 8] = *b"FDDAYFL2";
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

    fn minutes_max(self) -> usize {
        match self {
            Self::Hour => self.inputs_max(),
            Self::Day => self.inputs_max().strict_mul(Self::Hour.inputs_max()),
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

/// The part of an App's or a process group's measure a column holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Rank,
    Index,
    Frames,
}

impl Part {
    /// Every part, in the order of their columns.
    pub const ALL: [Self; 3] = [Self::Rank, Self::Index, Self::Frames];
}

/// The tables every hour or day file holds whatever its levels: its runs, Apps and process
/// groups.
pub(crate) const TABLE_IDS: [u64; 5] = [
    ids::RUNS,
    ids::APPS,
    ids::GROUPS,
    ids::OLDEST_STAMP,
    ids::SOURCES,
];
/// The owners a file keeps each measure of: its Apps, then its process groups.
pub(crate) const OWNER_GROUPS: [bool; 2] = [false, true];

/// The ids of an hour or a day file's columns: the run table and the App and process group
/// tables, then each level, the coarsest first: its whole-Mac readings, then its whole-Mac
/// lines, each in chunks of instances, then for each App measure its ranking, frames index and
/// frames, then the same for process groups.
pub mod ids {
    use super::Part;
    use crate::level::Level;
    use crate::summary::Summarized;

    pub const RUNS: u64 = 1 << 56;
    pub const APPS: u64 = 2 << 56;
    pub const GROUPS: u64 = (2 << 56) | 1;
    pub const OLDEST_STAMP: u64 = 3 << 56;
    pub const SOURCES: u64 = 4 << 56;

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

    /// The column of chunk `chunk` of the instances of whole-Mac reading or line `summarized`
    /// at `level`, the chunks of one next to each other, and every reading's before every
    /// line's.
    #[must_use]
    pub fn machine(level: Level, summarized: Summarized, chunk: u16) -> u64 {
        machine_prefix(level)
            | (u64::from(summarized.is_line()) << 32)
            | (u64::from(summarized.code()) << 16)
            | u64::from(chunk)
    }

    /// The bits every whole-Mac column at `level` shares.
    fn machine_prefix(level: Level) -> u64 {
        block(level) | (1 << 48)
    }

    /// The reading or line and the chunk of a whole-Mac column at `level`, none for another
    /// column or for a reading or line this build does not know.
    #[must_use]
    pub fn machine_of(level: Level, id: u64) -> Option<(Summarized, u16)> {
        if id & !0x1_FFFF_FFFF != machine_prefix(level) {
            return None;
        }
        let code = u16::try_from((id >> 16) & 0xFFFF).ok()?;
        let chunk = u16::try_from(id & 0xFFFF).ok()?;
        let summarized = if id & (1 << 32) == 0 {
            Summarized::reading(code)
        } else {
            Summarized::line(code)
        };
        Some((summarized?, chunk))
    }

    /// The column of `part` of `measure` of the Apps, or of the process groups.
    #[must_use]
    pub fn owner(level: Level, groups: bool, measure: usize, part: Part) -> u64 {
        let section = if groups { 3 } else { 2 };
        let part = match part {
            Part::Rank => 0,
            Part::Index => 1,
            Part::Frames => 2,
        };
        assert!(measure < crate::summary::MEASURES.len());
        block(level) | (section << 48) | (crate::convert::u64_from_usize(measure) << 8) | part
    }

    /// Whether the column `id` names at `level` is the process groups', its measure and its
    /// part, found among the ids `owner` makes; none for another column.
    #[must_use]
    pub fn owner_of(level: Level, id: u64) -> Option<(bool, usize, Part)> {
        for groups in [false, true] {
            for measure in 0..crate::summary::MEASURES.len() {
                for part in [Part::Rank, Part::Index, Part::Frames] {
                    if owner(level, groups, measure, part) == id {
                        return Some((groups, measure, part));
                    }
                }
            }
        }
        None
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

/// An App's ranking values over one span: the sum of its changes, or values, and the elapsed
/// time, or seconds, in which every member's value was withheld.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rank {
    pub sum: i64,
    pub withheld: u64,
}

/// The rest of an App's summary over one span, from its frame: whether it had a member, how
/// many members' values were not known, and its highest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Detail {
    pub present: bool,
    pub partial: u64,
    pub high: Option<Named>,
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
            totals: Vec::new(),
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
    for level in header.totals {
        for totals in level {
            fields.unsigned(totals.seconds)?;
            fields.unsigned(totals.elapsed_ns)?;
        }
    }
    Ok(())
}

/// Decodes and checks a header's fields into `header`, reusing its totals' room: the counts
/// within their bounds, the places within the period, and each coarser span's totals the sum of
/// the finer spans within it.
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

/// The instances of a whole-Mac reading one column of a period holds, so the column of a reading
/// with many, such as each core's frequency states, stays within a column's bounds.
pub const MACHINE_CHUNK_INSTANCES: usize = 256;
/// The most chunk columns one reading takes.
const MACHINE_CHUNKS_MAX: u16 = 64;

const _: () = assert!(MACHINE_SERIES_MAX <= MACHINE_CHUNK_INSTANCES * 64);
const _: () = assert!(MACHINE_CHUNKS_MAX == 64);
const _: () = assert!(
    MACHINE_CHUNK_INSTANCES * (1 + ROW_SPANS_MAX * SERIES_SUMMARY_VALUES_MAX) <= COLUMN_VALUES_MAX
);
const _: () = assert!(
    MACHINE_CHUNK_INSTANCES * (1 + ROW_SPANS_MAX * SERIES_SUMMARY_VALUES_MAX) * VARINT_BYTES_MAX
        <= COLUMN_BYTES_MAX
);

/// The values a span takes in a frames row: a flag, then where it had a member its partial
/// count, a flag for its highest and the highest's value, elapsed time and name.
pub const DETAIL_VALUES_MAX: usize = 1 + 1 + 1 + 6;
/// The most spans a level of a period has, ten-second spans of an hour.
const ROW_SPANS_MAX: usize = 360;

const _: () = assert!(DETAIL_VALUES_MAX * ROW_SPANS_MAX <= FRAME_ROW_VALUES_MAX);

/// A highest before the first of a row, which its first highest is written against.
const NAMED_ZERO: Named = Named {
    reading: crate::summary::Reading {
        value: 0,
        elapsed: 0,
    },
    name: Name {
        offset: 0,
        run: 0,
        part: 0,
        tick: 0,
    },
};

/// Writes one frames row, an App's or a process group's details over each span, a field at a
/// time so like values lie together: each span's flag, then each present span's partial count,
/// then each present span's flag for its highest, then each highest's value, elapsed time,
/// offset, run, part and tick, the elapsed time, offset and tick as their change from the
/// highest before it, which a highest of the next span lies close to.
pub(crate) fn details_encode(
    details: &[Detail],
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut written = 0_usize;
    for detail in details {
        values.unsigned(u64::from(detail.present))?;
        written = written.strict_add(1);
    }
    for detail in details.iter().filter(|detail| detail.present) {
        values.unsigned(detail.partial)?;
        written = written.strict_add(1);
    }
    for detail in details.iter().filter(|detail| detail.present) {
        values.unsigned(u64::from(detail.high.is_some()))?;
        written = written.strict_add(1);
    }
    let mut previous = NAMED_ZERO;
    let highs = details
        .iter()
        .filter(|detail| detail.present)
        .filter_map(|detail| detail.high);
    for high in highs {
        values.signed(high.reading.value)?;
        let elapsed = high.reading.elapsed.wrapping_sub(previous.reading.elapsed);
        values.signed(elapsed.cast_signed())?;
        values.signed(i64::from(high.name.offset).strict_sub(i64::from(previous.name.offset)))?;
        values.unsigned(u64::from(high.name.run))?;
        values.unsigned(u64::from(high.name.part))?;
        values.signed(
            high.name
                .tick
                .wrapping_sub(previous.name.tick)
                .cast_signed(),
        )?;
        previous = high;
        written = written.strict_add(6);
    }
    Ok(written)
}

fn flag(value: u64) -> Result<bool, Refusal> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Refusal),
    }
}

/// A frames index a reader has read: the level and the measure of the Apps, or process groups,
/// whose rows `frame_ranges`, `frames_load` and `details` then read. A reader holds one index at
/// a time, so these take the value `frames_index` gave and stop where another index was read
/// since, rather than read one measure's rows through another's index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frames {
    level: Level,
    measure: usize,
    groups: bool,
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
    frame_index: FrameIndex,
    /// The index `frame_index` holds, none before one is read or after a read of one failed.
    indexed: Option<Frames>,
    frame_output: Vec<u8>,
    ranks: Vec<Rank>,
    details: Vec<Detail>,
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
            frame_index: FrameIndex::new(),
            indexed: None,
            frame_output: Vec::new(),
            ranks: Vec::new(),
            details: Vec::new(),
        };
        file.reread(source)?;
        Ok(file)
    }

    /// A reader of files of `period` whose buffers hold any such file within the format's
    /// bounds, so a build that reads file after file through it allocates nothing.
    #[must_use]
    pub fn with_room(period: Period) -> Self {
        let Some(spans_max) = period
            .levels()
            .iter()
            .map(|&level| period.spans(level))
            .max()
        else {
            unreachable!("a period keeps at least one level");
        };
        let header_with_room = || {
            let mut header = PeriodHeader::empty();
            header.totals = period
                .levels()
                .iter()
                .map(|&level| Vec::with_capacity(period.spans(level)))
                .collect();
            header
        };
        Self {
            period,
            columns: ColumnFile::new(),
            header: header_with_room(),
            decoded: header_with_room(),
            decompressor: Decompressor::new(),
            stored: Vec::with_capacity(COLUMN_BYTES_MAX),
            output: Vec::with_capacity(COLUMN_BYTES_MAX),
            frame_index: FrameIndex::with_room(),
            indexed: None,
            frame_output: Vec::with_capacity(FRAME_RAW_BYTES_MAX),
            ranks: Vec::with_capacity(OWNERS_MAX.strict_mul(spans_max)),
            details: Vec::with_capacity(ROW_SPANS_MAX),
        }
    }

    /// Reads and checks the prefix and header of another file of the same period.
    pub fn reread(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<(), ReadError> {
        self.columns.read(source, self.period.magic())?;
        header_decode(self.period, self.columns.fields(), &mut self.decoded)?;
        std::mem::swap(&mut self.header, &mut self.decoded);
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

    /// Zero for a legacy file or an input with no proven lower bound. Readers
    /// must fall back to the source files when the cutoff exceeds this stamp.
    pub fn oldest_stamp(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<u64, ReadError> {
        if self.columns.entry(ids::OLDEST_STAMP).is_none() {
            return Ok(0);
        }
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

    /// Append the minute generations of a complete build. A day inherits the
    /// leaves of its hours, including the requirement that every hour was complete.
    pub(crate) fn sources(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        minutes: &mut Vec<(crate::names::FileName, u64)>,
    ) -> Result<(), ReadError> {
        if self.header.left_out != LeftOut::default() || self.columns.entry(ids::SOURCES).is_none()
        {
            return Err(ReadError::Refused);
        }
        let max = self.period().minutes_max();
        let (entry, bytes) = self.column(source, ids::SOURCES)?;
        if entry.form != crate::column::FORM_NAMES
            || !(1..=max).contains(&crate::convert::usize_from_u32(entry.value_count))
        {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        for _ in 0..entry.value_count {
            let wall_minute = cursor.unsigned()?;
            let mut run = [0; 16];
            run.copy_from_slice(cursor.take(16)?);
            let part = cursor.unsigned_u32()?;
            let stamp = cursor.unsigned()?;
            let inode = cursor.unsigned()?;
            minutes.push((
                crate::names::FileName::Minute {
                    wall_minute,
                    run,
                    part,
                    stamp,
                },
                inode,
            ));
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

    /// The whole-Mac readings and lines the file summarizes at `level` that this build knows, in
    /// the order of their columns.
    pub fn summarized(&self, level: Level) -> impl Iterator<Item = Summarized> + '_ {
        self.columns
            .entries()
            .iter()
            .filter_map(move |entry| ids::machine_of(level, entry.id))
            .filter(|&(_, chunk)| chunk == 0)
            .map(|(summarized, _)| summarized)
    }

    /// The summaries of each instance of whole-Mac reading or line `summarized` at `level`.
    pub fn summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        summarized: Summarized,
    ) -> Result<Vec<(u32, Vec<SeriesSummary>)>, ReadError> {
        let spans = self.period.spans(level);
        let mut summaries: Vec<(u32, Vec<SeriesSummary>)> = Vec::new();
        self.machine_chunks_decode(
            source,
            (level, summarized),
            &mut |instance, span, summary| {
                if span == 0 {
                    summaries.push((instance, Vec::with_capacity(spans)));
                }
                if let Some(last) = summaries.last_mut() {
                    last.1.push(*summary);
                }
            },
        )?;
        Ok(summaries)
    }

    /// Hands `each` the summary of each instance of whole-Mac reading or line `summarized` at
    /// `level` over each span, once the whole column has passed its checks.
    pub fn summaries_each(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        summarized: Summarized,
        mut each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError> {
        self.machine_chunks_decode(source, (level, summarized), &mut |_, _, _| {})?;
        self.machine_chunks_decode(source, (level, summarized), &mut each)
    }

    /// Decodes each chunk column of whole-Mac reading or line `summarized` at `level` in turn and
    /// hands `each` each instance's summary over each span, the instances increasing across the
    /// chunks. One the file holds no column of hands nothing, since none of the period's inputs
    /// held it: a minute holds a reading only where one of its seconds read it, and a line only
    /// where one drew it.
    fn machine_chunks_decode(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        (level, summarized): (Level, Summarized),
        each: &mut impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError> {
        let shape = Shape {
            period: self.period,
            level,
            runs: self.header.runs,
        };
        let mut instances = Instances::default();
        for chunk in 0..MACHINE_CHUNKS_MAX {
            let id = ids::machine(level, summarized, chunk);
            if self.columns.entry(id).is_none() {
                return Ok(());
            }
            let (entry, bytes) = self.column(source, id)?;
            machine_decode(bytes, &entry, (summarized, shape), &mut instances, each)?;
        }
        Ok(())
    }

    /// The ranking values of `measure` of every App, or process group, at `level`: the owners
    /// in table order, each its spans in order.
    pub fn ranks(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        (measure, groups): (usize, bool),
    ) -> Result<&[Rank], ReadError> {
        let owners = self.owners_kept(groups);
        self.ranks_read(source, level, (measure, groups), ..owners)?;
        Ok(&self.ranks)
    }

    /// Reads the ranking of `measure` at `level` into the reader's ranks, decoding the rows up
    /// to `rows` and checking the column whole where they are all of them.
    fn ranks_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        (measure, groups): (usize, bool),
        rows: RangeTo<usize>,
    ) -> Result<(), ReadError> {
        let owners = self.owners_kept(groups);
        let spans = self.period.spans(level);
        let id = ids::owner(level, groups, measure, Part::Rank);
        let entry = *self.columns.entry(id).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        let shape = RanksShape {
            owners,
            spans,
            sum_max: self.period.sum_max(),
        };
        ranks_decode(&self.output, &entry, shape, rows, &mut self.ranks)?;
        Ok(())
    }

    /// Reads and checks the frames index of `measure` of the Apps, or process groups, at
    /// `level`, and returns it, so `details` can read their rows.
    pub fn frames_index(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        (measure, groups): (usize, bool),
    ) -> Result<Frames, ReadError> {
        let owners = self.owners_kept(groups);
        let index = ids::owner(level, groups, measure, Part::Index);
        let frames = ids::owner(level, groups, measure, Part::Frames);
        self.indexed = None;
        let buffers = Buffers {
            decompressor: &mut self.decompressor,
            scratch: &mut self.stored,
            output: &mut self.output,
        };
        let ids = FramesIds { index, frames };
        self.frame_index.read(&self.columns, source, ids, buffers)?;
        if self.frame_index.rows() != owners {
            return Err(ReadError::Refused);
        }
        let read = Frames {
            level,
            measure,
            groups,
        };
        self.indexed = Some(read);
        Ok(read)
    }

    /// Stops where `frames` is not the index this reader read last.
    fn frames_check(&self, frames: Frames) {
        assert_eq!(
            self.indexed,
            Some(frames),
            "a frames read goes through the frames index read last"
        );
    }

    /// The places in the file of the rows `rows` of `frames`, so a page can load the rows of
    /// several measures together.
    #[must_use]
    pub fn frame_ranges(
        &self,
        frames: Frames,
        rows: impl Iterator<Item = usize>,
    ) -> Vec<(u64, u64)> {
        self.frames_check(frames);
        self.frame_index.ranges(rows).collect()
    }

    /// Loads the ranges `ranges` of the file, such as rows of several measures' frames, in as
    /// few reads as lie between them.
    pub fn load_ranges(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        ranges: &[(u64, u64)],
    ) -> Result<(), ReadError> {
        self.columns.load_ranges(source, ranges.iter().copied())
    }

    /// Reads the rows `rows` of `frames` in as few reads as lie between them.
    pub fn frames_load(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        frames: Frames,
        rows: impl Iterator<Item = usize>,
    ) -> Result<(), ReadError> {
        self.frames_check(frames);
        let ranges = self.frame_index.ranges(rows);
        self.columns.load_ranges(source, ranges)
    }

    /// The details of row `row` of `frames`, an App or a process group, over each span of its
    /// level, checked against `ranks`, the row's ranking over the same spans: a span without a
    /// member must rank zero, as a whole read checks.
    pub fn details(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        frames: Frames,
        row: usize,
        ranks: &[Rank],
    ) -> Result<Vec<Detail>, ReadError> {
        self.frames_check(frames);
        let shape = Shape {
            period: self.period,
            level: frames.level,
            runs: self.header.runs,
        };
        assert_eq!(ranks.len(), shape.spans(), "a ranking of the row's spans");
        let buffers = Buffers {
            decompressor: &mut self.decompressor,
            scratch: &mut self.stored,
            output: &mut self.frame_output,
        };
        let count = self
            .frame_index
            .frame_read(&self.columns, source, row, buffers)?;
        let mut details = Vec::with_capacity(shape.spans());
        detail_row_decode(
            &self.frame_output,
            (count, shape),
            &mut details,
            &mut |_, _| {},
        )?;
        let absent_ranked = details
            .iter()
            .zip(ranks)
            .any(|(detail, rank)| !detail.present && *rank != Rank::default());
        if absent_ranked {
            return Err(ReadError::Refused);
        }
        Ok(details)
    }

    /// The summaries of `measure` of every App, or process group, at `level`, none for a span
    /// the owner had no member in: its ranking and every row of its frames together.
    pub fn owner_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        measure: (usize, bool),
    ) -> Result<Vec<Vec<Option<AppSummary>>>, ReadError> {
        let spans = self.period.spans(level);
        let owners = self.owners_kept(measure.1);
        let mut summaries = vec![vec![None; spans]; owners];
        self.owner_summaries_decoded(
            source,
            level,
            measure,
            0..owners,
            &mut |owner, span, summary| {
                summaries[owner][span] = Some(*summary);
            },
        )?;
        Ok(summaries)
    }

    /// Checks `measure` of every App, or process group, at `level`: its ranking and every row
    /// of its frames.
    pub fn owner_summaries_check(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        measure: (usize, bool),
    ) -> Result<(), ReadError> {
        let owners = self.owners_kept(measure.1);
        self.owner_summaries_decoded(source, level, measure, 0..owners, &mut |_, _, _| {})
    }

    /// Hands `each` the summary of `measure` of each App, or process group, of the rows `rows`
    /// at `level` over each span it had a member in, as it reads each. It reads only those rows'
    /// frames and the ranking up to them, and checks no row past them, so a build hands it only
    /// a column `owner_summaries_check` passed, and merges a chunk of the period's rows without
    /// reading the rest of the column again.
    pub fn owner_summaries_rows(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        measure: (usize, bool),
        rows: Range<usize>,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        self.owner_summaries_decoded(source, level, measure, rows, &mut each)
    }

    /// The Apps, or where `groups` the process groups, the file keeps.
    pub(crate) fn owners_kept(&self, groups: bool) -> usize {
        if groups {
            self.header.groups
        } else {
            self.header.apps
        }
    }

    /// Decodes the ranking of `measure` at `level` up to the rows `rows` and then those rows of
    /// its frames, read into the reader's buffer in one read, and hands `each` each of their
    /// owners' summaries over each span. Rows from the first are the whole column, which it
    /// checks whole.
    fn owner_summaries_decoded(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        (measure, groups): (usize, bool),
        rows: Range<usize>,
        each: &mut impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if rows.start > rows.end || rows.end > self.owners_kept(groups) {
            return Err(ReadError::Refused);
        }
        let shape = Shape {
            period: self.period,
            level,
            runs: self.header.runs,
        };
        let spans = shape.spans();
        self.ranks_read(source, level, (measure, groups), ..rows.end)?;
        self.frames_index(source, level, (measure, groups))?;
        let mut places = self
            .frame_index
            .ranges([rows.start, rows.end.saturating_sub(1)].into_iter());
        let (Some((start, _)), Some((_, end))) = (places.next(), places.next()) else {
            return Ok(());
        };
        let length = usize::try_from(end.strict_sub(start)).map_err(|_| Refusal)?;
        self.stored.clear();
        self.stored.resize(length, 0);
        source
            .read_exact_at(&mut self.stored, start)
            .map_err(|error| ReadError::of(&error))?;
        for owner in rows {
            let count = self.frame_index.frame_from_column(
                (&self.stored, start),
                owner,
                &mut self.decompressor,
                &mut self.frame_output,
            )?;
            let ranks = self
                .ranks
                .get(owner.strict_mul(spans)..owner.strict_add(1).strict_mul(spans))
                .ok_or(Refusal)?;
            let mut absent_ranked = false;
            let row = (count, shape);
            detail_row_decode(
                &self.frame_output,
                row,
                &mut self.details,
                &mut |span, detail| {
                    let rank = ranks[span];
                    if detail.present {
                        let summary = AppSummary {
                            sum: rank.sum,
                            withheld: rank.withheld,
                            partial: detail.partial,
                            high: detail.high,
                        };
                        each(owner, span, &summary);
                    } else if rank != Rank::default() {
                        absent_ranked = true;
                    }
                },
            )?;
            if absent_ranked {
                return Err(ReadError::Refused);
            }
        }
        Ok(())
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

/// The period, the level read and the period's run count, which bound a kept reading's name.
#[derive(Clone, Copy)]
struct Shape {
    period: Period,
    level: Level,
    runs: usize,
}

impl Shape {
    fn spans(self) -> usize {
        self.period.spans(self.level)
    }
}

/// Checks a kept reading's name against span `span` of a period: its offset within the span and
/// its run within the run table.
fn name_check(name: Name, span: usize, shape: Shape) -> Result<(), Refusal> {
    let run = usize::try_from(name.run).map_err(|_| Refusal)?;
    let offset = u64::from(name.offset);
    let in_span = offset.strict_div(shape.level.span_seconds()) == u64_from_usize(span);
    if offset < shape.period.seconds() && in_span && run < shape.runs {
        Ok(())
    } else {
        Err(Refusal)
    }
}

/// The instances the chunks of one whole-Mac reading named so far: the last, and how many.
#[derive(Default)]
struct Instances {
    last: Option<u32>,
    count: usize,
}

/// Decodes one chunk column of whole-Mac summaries of `summarized`: each instance, increasing
/// from those of the chunks before it, and its spans.
fn machine_decode(
    bytes: &[u8],
    entry: &Entry,
    (summarized, shape): (Summarized, Shape),
    instances: &mut Instances,
    each: &mut impl FnMut(u32, usize, &SeriesSummary),
) -> Result<(), Refusal> {
    let (kind, instances_max) = summarized.shape();
    let spans = shape.spans();
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    for _instance in 0..MACHINE_CHUNK_INSTANCES {
        if cursor.is_empty() {
            break;
        }
        let instance = cursor.unsigned_u32()?;
        let increasing = instances.last.is_none_or(|last| instance > last);
        if !increasing || !summarized.has(instance) || instances.count >= instances_max {
            return Err(Refusal);
        }
        instances.last = Some(instance);
        instances.count = instances.count.strict_add(1);
        read = read.strict_add(1);
        for span in 0..spans {
            let (summary, values) = series_summary_decode(&mut cursor)?;
            for named in [summary.first, summary.high].into_iter().flatten() {
                name_check(named.name, span, shape)?;
            }
            series_summary_check(kind, &summary)?;
            each(instance, span, &summary);
            read = read.strict_add(values);
        }
    }
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    counted(read, entry)
}

/// Decodes a ranking column of `owners` owners of `spans` spans into `ranks`, which it clears
/// first: for each owner its spans' sums and then their withheld times, so the zeros of an idle
/// App lie together. Each sum and withheld time lies within `sum_max`, the period's bound.
/// The shape of a ranking column: its owners, each owner's spans, and the largest sum a span's
/// value may take.
#[derive(Clone, Copy)]
struct RanksShape {
    owners: usize,
    spans: usize,
    sum_max: u64,
}

/// Decodes the rows up to `rows` of a ranking column of `shape` into `ranks`, and where they are
/// all of its rows, checks that they fill the column.
fn ranks_decode(
    bytes: &[u8],
    entry: &Entry,
    shape: RanksShape,
    rows: RangeTo<usize>,
    ranks: &mut Vec<Rank>,
) -> Result<(), Refusal> {
    let RanksShape {
        owners,
        spans,
        sum_max,
    } = shape;
    ranks.clear();
    if entry.form != FORM_SIGNED || owners > OWNERS_MAX || spans > ROW_SPANS_MAX {
        return Err(Refusal);
    }
    assert!(rows.end <= owners, "a ranking's rows lie within its owners");
    ranks.resize(rows.end.strict_mul(spans), Rank::default());
    let mut cursor = Cursor::new(bytes);
    let decoded = ranks_fill(&mut cursor, spans, sum_max, ranks);
    let whole = rows.end == owners;
    if decoded.is_err() || (whole && !cursor.is_empty()) {
        ranks.clear();
        return Err(Refusal);
    }
    if whole {
        counted(owners.strict_mul(spans).strict_mul(2), entry)
    } else {
        Ok(())
    }
}

fn ranks_fill(
    cursor: &mut Cursor<'_>,
    spans: usize,
    sum_max: u64,
    ranks: &mut [Rank],
) -> Result<(), Refusal> {
    for owner in ranks.chunks_mut(spans.max(1)) {
        for rank in owner.iter_mut() {
            rank.sum = cursor.signed()?;
            if rank.sum.unsigned_abs() > sum_max {
                return Err(Refusal);
            }
        }
        for rank in owner.iter_mut() {
            rank.withheld = cursor.unsigned()?;
            if rank.withheld > sum_max {
                return Err(Refusal);
            }
        }
    }
    Ok(())
}

/// Decodes one frames row of `count` values, as `details_encode` writes it, and hands `each`
/// each span's detail once the whole row has passed its checks, each highest's name among them.
fn detail_row_decode(
    bytes: &[u8],
    (count, shape): (usize, Shape),
    details: &mut Vec<Detail>,
    each: &mut impl FnMut(usize, &Detail),
) -> Result<(), Refusal> {
    let spans = shape.spans();
    if spans > ROW_SPANS_MAX {
        return Err(Refusal);
    }
    details.clear();
    details.resize(spans, Detail::default());
    let mut cursor = Cursor::new(bytes);
    let mut read = 0_usize;
    for detail in details.iter_mut() {
        detail.present = flag(cursor.unsigned()?)?;
        read = read.strict_add(1);
    }
    for detail in details.iter_mut().filter(|detail| detail.present) {
        detail.partial = cursor.unsigned()?;
        if detail.partial > shape.period.sum_max() {
            return Err(Refusal);
        }
        read = read.strict_add(1);
    }
    for detail in details.iter_mut().filter(|detail| detail.present) {
        // A highest to come, which the loop below reads.
        detail.high = flag(cursor.unsigned()?)?.then_some(NAMED_ZERO);
        read = read.strict_add(1);
    }
    let mut previous = NAMED_ZERO;
    for (span, detail) in details
        .iter_mut()
        .enumerate()
        .filter(|(_, detail)| detail.high.is_some())
    {
        let value = cursor.signed()?;
        let elapsed = previous
            .reading
            .elapsed
            .wrapping_add(cursor.signed()?.cast_unsigned());
        let offset = i64::from(previous.name.offset)
            .checked_add(cursor.signed()?)
            .ok_or(Refusal)?;
        let high = Named {
            reading: crate::summary::Reading { value, elapsed },
            name: Name {
                offset: u32::try_from(offset).map_err(|_| Refusal)?,
                run: cursor.unsigned_u32()?,
                part: cursor.unsigned_u32()?,
                tick: previous
                    .name
                    .tick
                    .wrapping_add(cursor.signed()?.cast_unsigned()),
            },
        };
        name_check(high.name, span, shape)?;
        detail.high = Some(high);
        previous = high;
        read = read.strict_add(6);
    }
    if !cursor.is_empty() || read != count {
        return Err(Refusal);
    }
    for (span, detail) in details.iter().enumerate() {
        each(span, detail);
    }
    Ok(())
}

fn counted(read: usize, entry: &Entry) -> Result<(), Refusal> {
    if usize::try_from(entry.value_count) == Ok(read) {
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
