//! Builds an hour file from the hour's minute files, and a day file from the day's hour files
//! (docs/recording-format.md, Building one), through room taken once, so the collector's seal
//! thread builds them without allocating (coding-style.md, Memory).
//!
//! The build reads one input at a time through one reader. It merges the inputs' runs, Apps and
//! process groups into bounded unions, cuts the unions to the file's bound by ranking where
//! they pass it, and maps each input's rows onto the period's. Then it writes each column in
//! turn: for each, it reads that column of every input and merges it into the period's spans,
//! a bounded chunk of Apps or instances at a time. A column of an input that fails its checks
//! adds nothing.
use std::cmp::Reverse;
use std::io;
use std::ops::Range;
use std::rc::Rc;

use super::Source;
use super::lines::{LineShape, line_write};
use super::owners::{COLUMN_CELLS_MAX, OwnerSpan, ROW_SPANS_MAX, RowShape, row_write};
use super::ticks::{PeriodTick, Ticks, elapsed_kept};
use super::union::{KeyUnion, UnionRoom};
use super::{
    HeaderParts, LINE_CHUNK_INSTANCES, LeftOut, OWNER_GROUPS, OWNERS_TOP, Period, PeriodFile,
    PeriodName, RUNS_MAX, TABLE_IDS, UNION_KEYS_MAX, UNION_TEXT_BYTES_MAX, column_owners,
    header_encode, ids, table_name_encode,
};
use crate::apps::KeyKind;
use crate::bounds::{FACTS_BYTES_MAX, OWNERS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX};
use crate::build_process::{Pace, pace_keep};
use crate::column::{ColumnFileWriter, FORM_NAMES, FORM_UNSIGNED, WriteAt};
use crate::convert::{
    u16_from_usize, u32_from_u64, u32_from_usize, u64_from_usize, usize_from_u32, usize_from_u64,
};
use crate::facts::facts_decode;
use crate::level::Level;
use crate::lines::counts::{self, Counts};
use crate::lines::{LINE_CODES_COUNT, LINES_MAX, LineCode};
use crate::machine::Kind;
use crate::minute::{MinuteFile, SPANS, SpanTotals, minute_offset};
use crate::read_at::ReadAt;
use crate::steps::summary_kept;
use crate::summary::{AppSummary, LineSummary, MEASURES, Name, Named};
use crate::{ReadError, Refusal};

#[cfg(test)]
mod tests;

/// The most Apps, or process groups, of an input that a build merges with no check of the column
/// before it: as many as one column of the period's level of the most spans holds.
const CHUNK_OWNERS: usize = 512;
const _: () = assert!(CHUNK_OWNERS * ROW_SPANS_MAX == COLUMN_CELLS_MAX);
/// The owner columns of an input a build merges: each measure of its Apps and of its process
/// groups.
const OWNER_COLUMNS: usize = MEASURES.len() * 2;
/// The row of an input's App or process group that the period does not keep.
const NONE: u32 = u32::MAX;
/// The most bytes of one input's App keys the build holds while it maps its process groups: a
/// minute file's program text, which an hour's union text matches.
const INPUT_TEXT_BYTES_MAX: usize = PROGRAM_TEXT_BYTES_MAX;
const _: () = assert!(UNION_TEXT_BYTES_MAX <= INPUT_TEXT_BYTES_MAX);

/// A file a period is built from, read through one reader that the build reuses.
pub trait Input {
    /// The period an input of this kind builds: an hour from minute files, a day from hour
    /// files.
    const OUTPUT: Period;
    /// The most runs, and the most Apps or process groups, one input names.
    const RUNS_MAX: usize;
    const OWNERS_MAX: usize;

    /// A reader with room for any input of a file of `OUTPUT`.
    fn with_room() -> Self;
    fn reset(&mut self) {}
    fn reread<S: ReadAt + ?Sized>(&mut self, index: usize, source: &S) -> Result<(), ReadError>;
    /// Its start: its wall minute, or wall hour.
    fn start(&self) -> u64;
    fn stamp(&self) -> u64;
    fn oldest_stamp(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<u64, ReadError>;
    fn sources(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        minutes: &mut Vec<Source>,
    ) -> Result<(), ReadError>;
    /// What tells it from another input of its place: a minute file's run and part, none for
    /// an hour file, of which a day takes one an hour.
    fn identity(&self) -> ([u8; 16], u32);
    /// The Mac's facts, as the collector encoded them, empty where it holds none.
    fn facts(&self) -> &[u8];
    /// Adds the counts behind its lines to `counts`, those of the build, at `place`.
    fn counts_take(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        place: usize,
        counts: &mut Counts,
    ) -> Result<(), ReadError>;
    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError>;
    /// Hands `each` its ticks, named as its summaries name them.
    fn ticks_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&PeriodTick),
    ) -> Result<(), ReadError>;
    /// Whether it holds every process group its Apps had.
    fn groups_whole(&self) -> bool;
    /// The totals of its spans at the level the build reads.
    fn totals(&self) -> &[SpanTotals];
    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, ReadError>;
    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, ReadError>;
    /// Checks `measure` of its `owners` Apps, or process groups, the whole column a build
    /// merges, and hands `each` the summaries it holds.
    fn owners_check<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        each: impl FnMut(&AppSummary),
    ) -> Result<(), ReadError>;
    /// Hands `each` the summaries of `measure` of the rows `rows` of its `owners` Apps, or
    /// process groups, or of those that `wanted` takes. Until the whole column passes, the caller
    /// must keep these rows separate from the period's sums.
    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners_and_rows: (usize, Range<usize>),
        wanted: impl Fn(usize) -> bool,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError>;
    /// Hands `each` each whole-Mac line it summarizes, in rising order.
    fn line_codes(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        each: impl FnMut(LineCode),
    ) -> Result<(), ReadError>;
    fn lines_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        line: LineCode,
        each: impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError>;
}

impl Input for MinuteFile {
    const OUTPUT: Period = Period::Hour;
    const RUNS_MAX: usize = 1;
    const OWNERS_MAX: usize = PROGRAMS_MAX + 1;

    fn with_room() -> Self {
        MinuteFile::for_hour()
    }

    fn reset(&mut self) {
        self.hour_begin();
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, index: usize, source: &S) -> Result<(), ReadError> {
        self.input_read(index, source)
    }

    fn start(&self) -> u64 {
        self.header().wall_minute
    }

    fn stamp(&self) -> u64 {
        self.header().stamp
    }

    fn oldest_stamp(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<u64, ReadError> {
        MinuteFile::oldest_stamp(self, source)
    }

    fn counts_take(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        place: usize,
        counts: &mut Counts,
    ) -> Result<(), ReadError> {
        Ok(counts.take_minute(place, self.hour_counts(source)?)?)
    }

    fn sources(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        minutes: &mut Vec<Source>,
    ) -> Result<(), ReadError> {
        let inode = source
            .inode()
            .map_err(|error| ReadError::of(&error))?
            .ok_or(ReadError::Refused)?;
        Source::collect(self, source, inode, minutes, Period::Hour.ranges_max())
    }

    fn identity(&self) -> ([u8; 16], u32) {
        (self.header().run, self.header().part)
    }

    fn facts(&self) -> &[u8] {
        &self.header().facts
    }

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        _source: &S,
        mut each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError> {
        each(&self.header().run);
        Ok(1)
    }

    fn ticks_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        mut each: impl FnMut(&PeriodTick),
    ) -> Result<(), ReadError> {
        let part = self.header().part;
        self.seconds_each(source, |tick| {
            each(&PeriodTick {
                name: Name {
                    offset: minute_offset(tick.wall_ns),
                    run: 0,
                    part,
                    tick: tick.tick,
                },
                elapsed_ns: tick.elapsed_ns,
            });
        })
    }

    fn groups_whole(&self) -> bool {
        true
    }

    fn totals(&self) -> &[SpanTotals] {
        &self.header().spans[..SPANS]
    }

    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, ReadError> {
        MinuteFile::apps_each(self, source, each)
    }

    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, ReadError> {
        MinuteFile::groups_each(self, source, apps, each)
    }

    fn owners_check<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        mut each: impl FnMut(&AppSummary),
    ) -> Result<(), ReadError> {
        self.owners_each(
            source,
            measure,
            (owners, 0..owners),
            |_| true,
            |_, _, summary| {
                each(summary);
            },
        )
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        (owners, rows): (usize, Range<usize>),
        wanted: impl Fn(usize) -> bool,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        self.hour_owners_each(source, measure, (owners, rows), wanted, each)
    }

    fn line_codes(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        each: impl FnMut(LineCode),
    ) -> Result<(), ReadError> {
        self.hour_line_codes(source, each)
    }

    fn lines_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        line: LineCode,
        each: impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError> {
        self.hour_lines_each(source, line, each)
    }
}

impl Input for PeriodFile {
    const OUTPUT: Period = Period::Day;
    const RUNS_MAX: usize = RUNS_MAX;
    const OWNERS_MAX: usize = OWNERS_MAX;

    fn with_room() -> Self {
        PeriodFile::with_room(Period::Hour)
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, _index: usize, source: &S) -> Result<(), ReadError> {
        PeriodFile::reread(self, source)
    }

    fn start(&self) -> u64 {
        self.header.start
    }

    fn stamp(&self) -> u64 {
        self.header.stamp
    }

    fn oldest_stamp(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<u64, ReadError> {
        PeriodFile::oldest_stamp(self, source)
    }

    fn counts_take(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        place: usize,
        counts: &mut Counts,
    ) -> Result<(), ReadError> {
        let column = self.column(source, counts::PERIOD_COUNTS)?;
        Ok(counts.take_hour(place, column)?)
    }

    fn sources(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        minutes: &mut Vec<Source>,
    ) -> Result<(), ReadError> {
        if self.header.left_out != LeftOut::default() {
            return Err(ReadError::Refused);
        }
        PeriodFile::sources(self, source, minutes)
    }

    fn identity(&self) -> ([u8; 16], u32) {
        ([0; 16], 0)
    }

    fn facts(&self) -> &[u8] {
        &self.header.facts
    }

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError> {
        PeriodFile::runs_each(self, source, each)
    }

    fn ticks_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&PeriodTick),
    ) -> Result<(), ReadError> {
        PeriodFile::ticks_each(self, source, each)
    }

    fn groups_whole(&self) -> bool {
        self.header.left_out.groups == 0
    }

    fn totals(&self) -> &[SpanTotals] {
        self.header.totals(Period::Hour, Period::Day.input_level())
    }

    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, ReadError> {
        PeriodFile::apps_each(self, source, each)
    }

    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, ReadError> {
        if apps != self.header.apps {
            return Err(ReadError::Refused);
        }
        PeriodFile::groups_each(self, source, each)
    }

    fn owners_check<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        mut each: impl FnMut(&AppSummary),
    ) -> Result<(), ReadError> {
        self.owners_each(
            source,
            measure,
            (owners, 0..owners),
            |_| true,
            |_, _, summary| {
                each(summary);
            },
        )
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        (owners, rows): (usize, Range<usize>),
        wanted: impl Fn(usize) -> bool,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if owners != self.owners_kept(measure.1) {
            return Err(ReadError::Refused);
        }
        let level = Period::Day.input_level();
        self.owner_summaries_rows(source, level, measure, rows, |owner, span, summary| {
            if wanted(owner) {
                each(owner, span, summary);
            }
        })
    }

    fn line_codes(
        &mut self,
        _source: &(impl ReadAt + ?Sized),
        each: impl FnMut(LineCode),
    ) -> Result<(), ReadError> {
        PeriodFile::line_codes(self, Period::Day.input_level()).for_each(each);
        Ok(())
    }

    fn lines_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        line: LineCode,
        each: impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError> {
        self.summaries_each(source, Period::Day.input_level(), line, each)
    }
}

/// The build's reader of its inputs. It notes an input that could not be read at all, which fails
/// the build so the seal tries it again, and hands the build only the refusals of inputs whose
/// bytes failed their checks, which it leaves out.
struct Inputs<I: Input> {
    reader: I,
    /// Where the build rests between two of its steps, each of which reads a column of an input.
    pace: Option<Rc<Pace>>,
    unreadable: Option<io::ErrorKind>,
    /// A small minute column must pass to the last byte before it can affect the hour.
    pending: Vec<(usize, usize, AppSummary)>,
}

impl<I: Input> Inputs<I> {
    fn noted<T>(&mut self, result: Result<T, ReadError>) -> Result<T, Refusal> {
        result.map_err(|error| {
            if let ReadError::Unreadable(kind) = error {
                self.unreadable.get_or_insert(kind);
            }
            Refusal
        })
    }

    fn sources<S: ReadAt + ?Sized>(&mut self, source: &S, minutes: &mut Vec<Source>) -> bool {
        let proof = self.reader.sources(source, minutes);
        self.noted(proof).is_ok()
    }

    fn counts<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        place: usize,
        counts: &mut Counts,
    ) -> bool {
        let result = self.reader.counts_take(source, place, counts);
        self.noted(result).is_ok()
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, index: usize, source: &S) -> Result<(), Refusal> {
        let rested = pace_keep(self.pace.as_deref());
        self.noted(rested)?;
        let read = self.reader.reread(index, source);
        self.noted(read)
    }

    fn start(&self) -> u64 {
        self.reader.start()
    }

    fn stamp(&self) -> u64 {
        self.reader.stamp()
    }

    fn identity(&self) -> ([u8; 16], u32) {
        self.reader.identity()
    }

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, Refusal> {
        let read = self.reader.runs_each(source, each);
        self.noted(read)
    }

    /// Reads the kept input `kept` again, maps its runs onto the period's `runs` at the end of
    /// `run_map`, giving their place there, and adds its ticks to `ticks`, renamed to the period.
    /// A highest names its tick by its place in the period's table, so an input whose runs or
    /// ticks do not read, or pass the period's bound, is refused and leaves neither behind.
    fn runs_take<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        kept: &Kept,
        (runs, run_map): (&[[u8; 16]], &mut Vec<u32>),
        ticks: &mut Ticks,
    ) -> Result<Range<usize>, Refusal> {
        self.reread(kept.source, source)?;
        let (start, ticks_start) = (run_map.len(), ticks.len());
        let mut known = true;
        let mapped = self.runs_each(source, |run| {
            let row = runs.binary_search(run).ok();
            known &= row.is_some();
            run_map.push(row_of(row));
        });
        let place = kept.place;
        let mut taken = if known { Ok(()) } else { Err(Refusal) };
        if mapped.is_ok() && known {
            let read = self.reader.ticks_each(source, |tick| {
                if taken.is_ok() {
                    taken = ticks.push(PeriodTick {
                        name: renamed(I::OUTPUT, tick.name, place, &run_map[start..]),
                        elapsed_ns: tick.elapsed_ns,
                    });
                }
            });
            taken = self.noted(read).and(taken);
        }
        if mapped.is_ok() && taken.is_ok() {
            return Ok(start..run_map.len());
        }
        run_map.truncate(start);
        ticks.truncate(ticks_start);
        Err(Refusal)
    }

    fn totals(&self) -> &[SpanTotals] {
        self.reader.totals()
    }

    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, Refusal> {
        let read = self.reader.apps_each(source, each);
        self.noted(read)
    }

    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, Refusal> {
        let read = self.reader.groups_each(source, apps, each);
        self.noted(read)
    }

    fn owners_check<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        naming: Naming<'_>,
    ) -> Result<(), Refusal> {
        let kind = MEASURES[measure.0].kind;
        let mut held = true;
        let read = self
            .reader
            .owners_check(source, measure, owners, |summary| {
                held = held && naming.holds(I::OUTPUT, kind, summary);
            });
        self.noted(read)?;
        if held { Ok(()) } else { Err(Refusal) }
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners_and_rows: (usize, Range<usize>),
        wanted: impl Fn(usize) -> bool,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        let read = self
            .reader
            .owners_each(source, measure, owners_and_rows, wanted, each);
        self.noted(read)
    }

    fn owners_whole<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        (owners, naming): (usize, Naming<'_>),
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        assert_eq!(I::OUTPUT, Period::Hour);
        assert!(owners <= CHUNK_OWNERS);
        self.pending.clear();
        let read = self.reader.owners_each(
            source,
            measure,
            (owners, 0..owners),
            |_| true,
            |owner, span, summary| {
                self.pending.push((owner, span, *summary));
            },
        );
        self.noted(read)?;
        let kind = MEASURES[measure.0].kind;
        let held =
            |(_, _, summary): &(usize, usize, AppSummary)| naming.holds(I::OUTPUT, kind, summary);
        if !self.pending.iter().all(held) {
            return Err(Refusal);
        }
        for (owner, span, summary) in &self.pending {
            each(*owner, *span, summary);
        }
        Ok(())
    }

    fn line_codes<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(LineCode),
    ) -> Result<(), Refusal> {
        let read = self.reader.line_codes(source, each);
        self.noted(read)
    }

    fn lines_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        line: LineCode,
        each: impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), Refusal> {
        let read = self.reader.lines_each(source, line, each);
        self.noted(read)
    }
}

/// An input the build keeps: which source it is, the place of the period it fills, and where
/// its runs', Apps' and process groups' rows in the period lie in the build's maps.
#[derive(Clone, Debug)]
struct Kept {
    source: usize,
    place: usize,
    identity: ([u8; 16], u32),
    stamp: u64,
    live: bool,
    runs: Range<usize>,
    apps: Range<usize>,
    groups: Range<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnerColumn {
    CheckAtMerge,
    Checked,
    Omitted,
}

/// Builds the files of one period, through room taken once.
pub struct PeriodBuilder<I: Input> {
    oldest_stamp: u64,
    minutes: Vec<Source>,
    counts: Counts,
    period: Period,
    input: Inputs<I>,
    writer: ColumnFileWriter,
    ticks: Ticks,
    runs: Vec<[u8; 16]>,
    /// The Mac's facts, as the newest input that has them gives them.
    facts: Vec<u8>,
    kept: Vec<Kept>,
    run_map: Vec<u32>,
    keys: PeriodKeys,
    totals: Vec<Vec<SpanTotals>>,
    /// Each whole-Mac line the kept inputs summarize, in the order of their columns.
    line_codes: Vec<LineCode>,
    /// Each whole-Mac line's instances, sorted, one range of `instances` each of `line_codes`, and
    /// for each which kept inputs' columns of it passed their checks.
    instances: Vec<u32>,
    line_instances: Vec<Range<usize>>,
    instances_read: Vec<bool>,
    series: Vec<LineSummary>,
    /// For each kept input, the check of each of its owner columns, a measure of
    /// its Apps and then of its process groups each, in the order `owner_column` gives.
    owners_read: Vec<OwnerColumn>,
    owners: Vec<OwnerSpan>,
    /// A code of each span of the row being written.
    codes: Vec<u64>,
    /// The columns of kept inputs that failed their checks while the build wrote the period's.
    columns_failed: u64,
}

/// The header of a build's file named `name`, of the Mac's `facts`, the period's `runs`, Apps and
/// process groups `keys` and each level's totals.
fn header_parts<'build>(
    name: PeriodName,
    (left_out, places): (LeftOut, u64),
    (facts, runs): (&'build [u8], &[[u8; 16]]),
    keys: &PeriodKeys,
    totals: &'build [Vec<SpanTotals>],
) -> HeaderParts<'build> {
    HeaderParts {
        start: name.start,
        stamp: name.stamp,
        left_out,
        places,
        runs: runs.len(),
        apps: keys.apps.len(),
        groups: keys.groups.len(),
        facts,
        totals,
    }
}

/// The Apps and process groups of a period: the unions of every kept input's, each kept input's
/// rows mapped onto the unions', and the room that cuts them to the file's bound.
struct PeriodKeys {
    apps: KeyUnion,
    groups: KeyUnion,
    app_map: Vec<u32>,
    group_map: Vec<u32>,
    /// The current input's Apps, each with its key's range of `input_text`, none where the
    /// union left the App out.
    input_apps: Vec<(KeyKind, Option<Range<u32>>)>,
    input_text: Vec<u8>,
    scores: Vec<[i64; 4]>,
    order: Vec<u32>,
    keep: Vec<bool>,
    /// For each App, how many process groups the period keeps of it and the last one's row.
    app_groups: Vec<(u32, u32)>,
    /// How many Apps have rows of their own.
    apps_own: usize,
}

/// Builds hour files from minute files.
pub type HourBuilder = PeriodBuilder<MinuteFile>;
/// Builds day files from hour files.
pub type DayBuilder = PeriodBuilder<PeriodFile>;

impl HourBuilder {
    #[must_use]
    pub fn hour() -> Self {
        Self::new()
    }
}

impl DayBuilder {
    #[must_use]
    pub fn day() -> Self {
        Self::new()
    }
}

impl<I: Input> Default for PeriodBuilder<I> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I: Input> PeriodBuilder<I> {
    /// A builder of the files its inputs build, with all the room any build of one takes.
    #[must_use]
    pub fn new() -> Self {
        let period = I::OUTPUT;
        let inputs = period.inputs_max();
        let spans = spans_most(period);
        let maps = inputs.strict_mul(I::OWNERS_MAX);
        Self {
            period,
            oldest_stamp: 0,
            minutes: Vec::with_capacity(period.ranges_max()),
            counts: Counts::new(spans),
            input: Inputs {
                reader: I::with_room(),
                pace: None,
                unreadable: None,
                pending: Vec::with_capacity(if period == Period::Hour {
                    CHUNK_OWNERS * SPANS
                } else {
                    0
                }),
            },
            writer: ColumnFileWriter::new(3),
            ticks: Ticks::for_build(period),
            runs: Vec::with_capacity(RUNS_MAX),
            facts: Vec::with_capacity(FACTS_BYTES_MAX),
            kept: Vec::with_capacity(inputs),
            run_map: Vec::with_capacity(inputs.strict_mul(I::RUNS_MAX)),
            keys: PeriodKeys {
                apps: KeyUnion::new(UnionRoom {
                    keys_max: UNION_KEYS_MAX,
                    text_max: UNION_TEXT_BYTES_MAX,
                }),
                groups: KeyUnion::new(UnionRoom {
                    keys_max: UNION_KEYS_MAX,
                    text_max: UNION_TEXT_BYTES_MAX.strict_mul(2),
                }),
                app_map: Vec::with_capacity(maps),
                group_map: Vec::with_capacity(maps),
                input_apps: Vec::with_capacity(I::OWNERS_MAX),
                input_text: Vec::with_capacity(INPUT_TEXT_BYTES_MAX),
                scores: Vec::with_capacity(UNION_KEYS_MAX),
                order: Vec::with_capacity(UNION_KEYS_MAX),
                keep: Vec::with_capacity(UNION_KEYS_MAX),
                app_groups: Vec::with_capacity(OWNERS_MAX),
                apps_own: 0,
            },
            totals: period
                .levels()
                .iter()
                .map(|&level| Vec::with_capacity(period.spans(level)))
                .collect(),
            line_codes: Vec::with_capacity(LINE_CODES_COUNT),
            instances: Vec::with_capacity(LINES_MAX),
            line_instances: Vec::with_capacity(LINE_CODES_COUNT),
            instances_read: Vec::with_capacity(LINE_CODES_COUNT.strict_mul(inputs)),
            series: Vec::with_capacity(LINE_CHUNK_INSTANCES.strict_mul(spans)),
            owners_read: Vec::with_capacity(inputs.strict_mul(OWNER_COLUMNS)),
            owners: Vec::with_capacity(COLUMN_CELLS_MAX),
            codes: Vec::with_capacity(ROW_SPANS_MAX),
            columns_failed: 0,
        }
    }

    /// This builder, resting as `pace` asks.
    #[must_use]
    pub fn paced(mut self, pace: Option<Rc<Pace>>) -> Self {
        self.input.pace = pace;
        self
    }

    /// Builds the file of the period `name` names from sealed `sources` that stay unchanged
    /// for the call. Writes to `out` and reports the sources that failed their checks, belong
    /// to another period or passed the bound, and the Apps and groups past the file's bounds.
    pub fn build<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        name: PeriodName,
        out: &mut impl WriteAt,
    ) -> io::Result<LeftOut> {
        self.build_counted(sources, name, 0, out)
    }

    /// Builds as `build` does, from the inputs a listing kept, counting `inputs_past_bound`
    /// more that the listing left out past the build's bound among the inputs left out.
    pub fn build_counted<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        name: PeriodName,
        inputs_past_bound: u64,
        out: &mut impl WriteAt,
    ) -> io::Result<LeftOut> {
        let refused = |_: Refusal| io::Error::from(io::ErrorKind::InvalidData);
        self.input.unreadable = None;
        self.input.reader.reset();
        let mut left_out = LeftOut {
            inputs: inputs_past_bound,
            ..LeftOut::default()
        };
        self.inputs_choose(sources, name.start, &mut left_out);
        self.runs_merge(sources, &mut left_out);
        let (places, groups_whole) = self.inputs_read(sources, &mut left_out);
        let failed = self.keys.merge(&mut self.input, &self.kept, sources);
        left_out.columns = left_out.columns.strict_add(failed);
        self.keys.map(&mut self.input, &mut self.kept, sources);
        left_out.columns = left_out.columns.strict_add(self.owners_gather(sources));
        left_out.apps = self.keys.apps.left_out;
        left_out.groups = self.keys.groups.left_out;
        let inputs = KeptInputs {
            input: &mut self.input,
            kept: &self.kept,
            owners_read: &self.owners_read,
        };
        self.keys.cut(inputs, sources, &mut left_out);
        self.keys
            .apps_own_find(groups_whole && left_out.groups == 0);
        self.columns_failed = self.lines_gather(sources);
        if let Some(kind) = self.input.unreadable {
            return Err(kind.into());
        }
        let column_count = self.column_count();
        let fields = header_parts(
            name,
            (left_out, places),
            (&self.facts, &self.runs),
            &self.keys,
            &self.totals,
        );
        self.writer
            .begin(column_count, |writer| header_encode(&fields, writer))
            .map_err(refused)?;
        self.columns_write(sources, out)?;
        if let Some(kind) = self.input.unreadable {
            return Err(kind.into());
        }
        left_out.columns = left_out.columns.strict_add(self.columns_failed);
        let fields = header_parts(
            name,
            (left_out, places),
            (&self.facts, &self.runs),
            &self.keys,
            &self.totals,
        );
        self.writer
            .fields_rewrite(|writer| header_encode(&fields, writer))
            .map_err(refused)?;
        self.writer.finish(out, self.period.magic())?;
        Ok(left_out)
    }

    /// The columns of the file: the tables, and at each level each whole-Mac column and each
    /// column of each measure's rows.
    fn column_count(&self) -> usize {
        let levels = self.period.levels().iter().map(|&level| {
            let rows = column_owners(self.period, level);
            let owners = OWNER_GROUPS.map(|groups| self.keys.owners(groups).div_ceil(rows));
            let columns = owners[0].strict_add(owners[1]).strict_mul(MEASURES.len());
            self.lines_columns().strict_add(columns)
        });
        levels.sum::<usize>().strict_add(TABLE_IDS.len())
    }

    /// Writes the tables and then each level's whole-Mac and owner columns, in the order of
    /// their ids.
    fn columns_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        self.tables_write(out)?;
        self.ticks_write(out)?;
        for &level in self.period.levels() {
            for index in 0..self.line_codes.len() {
                self.line_write(sources, (level, index), out)?;
            }
            for groups in OWNER_GROUPS {
                for measure in 0..MEASURES.len() {
                    let rows = column_owners(self.period, level);
                    for chunk in 0..self.keys.owners(groups).div_ceil(rows) {
                        self.owners_write(sources, (level, measure, groups), chunk, out)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Takes the sources of the period, up to its bound, whose headers and runs read. Of two
    /// inputs of one place and identity, a day's two hour files of one hour or a minute file and
    /// its copy, it keeps the one with the larger stamp, the first where they are equal, and
    /// leaves the other out.
    fn inputs_choose<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        start: u64,
        left_out: &mut LeftOut,
    ) {
        self.kept.clear();
        let places = self.period.places();
        for (index, source) in sources.iter().enumerate() {
            let readable = index < self.period.inputs_max()
                && self.input.reread(index, *source).is_ok()
                && self.input.runs_each(*source, |_| {}).is_ok();
            if !readable || self.input.start().strict_div(places) != start {
                left_out.inputs = left_out.inputs.strict_add(1);
                continue;
            }
            let place = usize_from_u64(self.input.start().strict_rem(places));
            let (identity, stamp) = (self.input.identity(), self.input.stamp());
            let same = self
                .kept
                .iter_mut()
                .find(|kept| kept.place == place && kept.identity == identity);
            if let Some(same) = same {
                left_out.inputs = left_out.inputs.strict_add(1);
                if stamp > same.stamp {
                    same.source = index;
                    same.stamp = stamp;
                }
                continue;
            }
            self.kept.push(Kept {
                source: index,
                place,
                identity,
                stamp,
                live: true,
                runs: 0..0,
                apps: 0..0,
                groups: 0..0,
            });
        }
    }

    /// Merges the kept inputs' runs into the period's run table, and leaves out an input whose
    /// new runs pass its room, or that no longer reads. Every merge from here on takes the kept
    /// inputs in the order of their places and identities, so where a bound leaves keys out,
    /// which it leaves out follows from the inputs and not from the order they came in.
    fn runs_merge<S: ReadAt + ?Sized>(&mut self, sources: &[&S], left_out: &mut LeftOut) {
        self.runs.clear();
        self.kept
            .sort_unstable_by_key(|kept| (kept.place, kept.identity));
        for kept in &mut self.kept {
            let source = sources[kept.source];
            let mut new_runs = 0_usize;
            let runs = &self.runs;
            let counted = self.input.reread(kept.source, source).and_then(|()| {
                self.input.runs_each(source, |run| {
                    new_runs = new_runs.strict_add(usize::from(runs.binary_search(run).is_err()));
                })
            });
            if counted.is_err() || self.runs.len().strict_add(new_runs) > RUNS_MAX {
                kept.live = false;
                left_out.inputs = left_out.inputs.strict_add(1);
                continue;
            }
            let runs = &mut self.runs;
            let merged = self.input.runs_each(source, |run| runs_insert(runs, run));
            assert!(merged.is_ok(), "a source whose runs read once reads again");
        }
    }

    /// Maps each kept input's runs onto the period's, takes its ticks, adds its spans' totals and
    /// gathers the whole-Mac lines it summarizes, and returns the places the inputs fill and
    /// whether each holds every process group its Apps had.
    fn inputs_read<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        left_out: &mut LeftOut,
    ) -> (u64, bool) {
        let period = self.period;
        for (totals, &level) in self.totals.iter_mut().zip(period.levels()) {
            totals.clear();
            totals.resize(period.spans(level), SpanTotals::default());
        }
        self.run_map.clear();
        self.line_codes.clear();
        self.ticks.clear();
        let mut places = 0_u64;
        let mut groups_whole = true;
        self.oldest_stamp = u64::MAX;
        self.facts.clear();
        self.minutes.clear();
        self.counts.clear();
        let mut all_sources = true;
        let mut all_counts = true;
        for kept in &mut self.kept {
            if !kept.live {
                continue;
            }
            let source = sources[kept.source];
            let taken = self.input.runs_take(
                source,
                kept,
                (&self.runs, &mut self.run_map),
                &mut self.ticks,
            );
            let Ok(runs) = taken else {
                kept.live = false;
                left_out.inputs = left_out.inputs.strict_add(1);
                continue;
            };
            kept.runs = runs;
            // The kept inputs come in the order of their places, so the last to give any is the
            // newest.
            facts_take(self.input.reader.facts(), &mut self.facts);
            groups_whole = groups_whole && self.input.reader.groups_whole();
            // A damaged bound makes the coverage unknown. Its summaries
            // remain useful to a reader that has no retention cutoff.
            let oldest = self.input.reader.oldest_stamp(source);
            self.oldest_stamp = self.oldest_stamp.min(self.input.noted(oldest).unwrap_or(0));
            all_sources = all_sources && self.input.sources(source, &mut self.minutes);
            all_counts = all_counts && self.input.counts(source, kept.place, &mut self.counts);
            places |= 1_u64.strict_shl(u32_from_usize(kept.place));
            inputs_read_totals(period, kept.place, self.input.totals(), &mut self.totals);
            let all = &mut self.line_codes;
            let read = self.input.line_codes(source, |line| {
                if let Err(at) = all.binary_search(&line) {
                    all.insert(at, line);
                }
            });
            // A minute whose lines do not read lacks every one of them, whichever they are.
            left_out.columns = left_out.columns.strict_add(u64::from(read.is_err()));
        }
        if !all_counts {
            self.counts.clear();
        }
        if !all_sources {
            self.minutes.clear();
        }
        self.ticks.order();
        (places, groups_whole)
    }

    /// Writes the tables of the runs, the Apps and the process groups, and what the file covers.
    fn tables_write(&mut self, out: &mut impl WriteAt) -> io::Result<()> {
        let Self {
            writer,
            runs,
            keys:
                PeriodKeys {
                    apps,
                    groups,
                    app_groups,
                    ..
                },
            ..
        } = self;
        writer.column(out, ids::RUNS, FORM_NAMES, |values| {
            for run in runs.iter() {
                values.bytes(run)?;
            }
            Ok(runs.len())
        })?;
        writer.column(out, ids::APPS, FORM_NAMES, |values| {
            for key in apps.keys() {
                table_name_encode(u64::from(key.kind.code()), apps.text(&key.app), values)?;
            }
            Ok(apps.len())
        })?;
        writer.column(out, ids::GROUPS, FORM_NAMES, |values| {
            for key in groups.keys() {
                let Some(app) = apps.find((key.kind, groups.text(&key.app), b"")) else {
                    unreachable!("every process group the union holds names an App it holds");
                };
                let app = u64_from_usize(app);
                table_name_encode(app, groups.text(&key.name), values)?;
            }
            Ok(groups.len())
        })?;
        writer.column(out, ids::APP_ROWS, FORM_NAMES, |values| {
            let mut last = 0_u32;
            for &(count, group) in app_groups.iter() {
                let row = group.strict_add(1);
                values.unsigned(if count == 1 {
                    u64::from(row.strict_sub(last))
                } else {
                    0
                })?;
                last = if count == 1 { row } else { last };
            }
            Ok(apps.len())
        })?;
        writer.column(out, ids::OLDEST_STAMP, FORM_UNSIGNED, |values| {
            values.unsigned(if self.oldest_stamp == u64::MAX {
                0
            } else {
                self.oldest_stamp
            })?;
            Ok(1)
        })?;
        writer.column(out, ids::SOURCES, FORM_NAMES, |values| {
            for source in &self.minutes {
                source.write(values)?;
            }
            Ok(self.minutes.len())
        })
    }

    /// Writes how much of each line the ticks measured, and the ticks.
    fn ticks_write(&mut self, out: &mut impl WriteAt) -> io::Result<()> {
        let (writer, counts, ticks) = (&mut self.writer, &self.counts, &self.ticks);
        writer.column(out, ids::LINE_COUNTS, FORM_NAMES, |values| {
            counts.write(values)
        })?;
        writer.column(out, ids::TICKS, FORM_NAMES, |values| ticks.write(values))?;
        writer.column(out, ids::TICKS_ELAPSED, FORM_NAMES, |values| {
            ticks.elapsed_write(values)
        })
    }

    /// Ranking and chunked merges need a whole-column check first. When every owner maps
    /// into a single chunk, the first merge can do that check while reading its rows.
    fn owners_gather<S: ReadAt + ?Sized>(&mut self, sources: &[&S]) -> u64 {
        let single_chunk = self.period == Period::Hour
            && self.keys.apps.len() <= CHUNK_OWNERS
            && self.keys.groups.len() <= CHUNK_OWNERS
            && !self.keys.app_map.contains(&NONE)
            && !self.keys.group_map.contains(&NONE);
        let Self {
            input,
            kept,
            owners_read,
            run_map,
            ticks,
            ..
        } = self;
        owners_read.clear();
        let mut failed = 0_u64;
        for kept in kept.iter() {
            let source = sources[kept.source];
            let reread = kept.live && input.reread(kept.source, source).is_ok();
            let naming = Naming {
                place: kept.place,
                runs: &run_map[kept.runs.clone()],
                ticks,
            };
            for column in 0..OWNER_COLUMNS {
                let (measure, groups) = owner_column(column);
                let owners = if groups {
                    kept.groups.len()
                } else {
                    kept.apps.len()
                };
                if single_chunk && reread && (1..=CHUNK_OWNERS).contains(&owners) {
                    owners_read.push(OwnerColumn::CheckAtMerge);
                    continue;
                }
                let passed = reread
                    && input
                        .owners_check(source, (measure, groups), owners, naming)
                        .is_ok();
                owners_read.push(if passed {
                    OwnerColumn::Checked
                } else {
                    OwnerColumn::Omitted
                });
                failed = failed.strict_add(u64::from(kept.live && !passed));
            }
        }
        failed
    }

    /// Gathers, for each whole-Mac line the kept inputs summarize, its instances, sorted, and
    /// which kept inputs' columns of it passed their checks. The instances stay within the most
    /// lines a file holds. Returns how many failed.
    fn lines_gather<S: ReadAt + ?Sized>(&mut self, sources: &[&S]) -> u64 {
        let Self {
            input,
            kept,
            line_codes,
            instances,
            line_instances,
            instances_read,
            run_map,
            ticks,
            ..
        } = self;
        instances.clear();
        line_instances.clear();
        instances_read.clear();
        let mut failed = 0_u64;
        for &line in line_codes.iter() {
            let start = instances.len();
            for kept in kept.iter() {
                let source = sources[kept.source];
                let runs = &run_map[kept.runs.clone()];
                let mut named = true;
                let gathered = kept.live
                    && input.reread(kept.source, source).is_ok()
                    && input
                        .lines_each(source, line, |instance, _, summary| {
                            named = named
                                && summary.high.is_none_or(|high| {
                                    let name = renamed(I::OUTPUT, high.name, kept.place, runs);
                                    ticks.find(name).is_some()
                                });
                            let ours = &instances[start..];
                            if let Err(at) = ours.binary_search(&instance) {
                                if instances.len() < LINES_MAX {
                                    instances.insert(start.strict_add(at), instance);
                                }
                            }
                        })
                        .is_ok()
                    && named;
                instances_read.push(gathered);
                failed = failed.strict_add(u64::from(kept.live && !gathered));
            }
            line_instances.push(start..instances.len());
        }
        failed
    }

    /// The whole-Mac columns of one level: a chunk of each line's instances each.
    fn lines_columns(&self) -> usize {
        self.line_instances
            .iter()
            .map(|range| range.len().div_ceil(LINE_CHUNK_INSTANCES))
            .sum()
    }

    /// Writes the columns of whole-Mac line `line_codes[line_index]` at `level`: its instances'
    /// summaries over the level's spans, merged from every kept input a chunk of instances at a
    /// time.
    fn line_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (level, line_index): (Level, usize),
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let spans = self.period.spans(level);
        let line = self.line_codes[line_index];
        let Self {
            input,
            writer,
            kept,
            run_map,
            instances,
            line_instances,
            instances_read,
            series,
            ticks,
            totals,
            codes,
            ..
        } = self;
        let shape = LineShape {
            level,
            totals: &totals[level_index(self.period, level)],
            ticks,
        };
        let line_instances = &instances[line_instances[line_index].clone()];
        let read = &instances_read[line_index.strict_mul(kept.len())..][..kept.len()];
        let mut failed = 0_u64;
        for (chunk_number, chunk) in line_instances.chunks(LINE_CHUNK_INSTANCES).enumerate() {
            series.clear();
            series.resize(chunk.len().strict_mul(spans), LineSummary::default());
            let gathered = kept.iter().zip(read.iter());
            for kept in gathered.filter(|&(_, &read)| read).map(|(kept, _)| kept) {
                let runs = &run_map[kept.runs.clone()];
                let merged = line_write_merge(
                    input,
                    sources[kept.source],
                    (kept, runs),
                    (level, line),
                    (chunk, series),
                );
                failed = failed.strict_add(u64::from(merged.is_err()));
            }
            let id = ids::line(level, line, u16_from_usize(chunk_number));
            writer.column(out, id, FORM_NAMES, |values| {
                for (&instance, spans) in chunk.iter().zip(series.chunks(spans)) {
                    line_write(instance, spans, shape, codes, values)?;
                }
                Ok(series.len())
            })?;
        }
        self.columns_failed = self.columns_failed.strict_add(failed);
        Ok(())
    }

    /// Writes column `chunk` of the rows of `measure` of the Apps with rows of their own, or of
    /// the process groups, at `level`, merged from every kept input.
    fn owners_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (level, measure, groups): (Level, usize, bool),
        chunk: usize,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let period = self.period;
        let spans = period.spans(level);
        let owners = column_owners(period, level);
        let first = chunk.strict_mul(owners);
        let rows = first..self.keys.owners(groups).min(first.strict_add(owners));
        self.owners_merge(sources, (level, measure, groups), &rows);
        let Self {
            writer,
            owners: merged,
            codes,
            ticks,
            totals,
            ..
        } = self;
        for owner in merged.iter_mut() {
            owner.summary = summary_kept(&owner.summary, measure);
        }
        let shape = RowShape {
            period,
            level,
            measure,
            totals: &totals[level_index(period, level)],
            ticks,
        };
        let id = ids::owner(level, groups, measure, u16_from_usize(chunk));
        writer.column(out, id, FORM_NAMES, |values| {
            for owner in merged.chunks(spans) {
                row_write(owner, shape, codes, values)?;
            }
            Ok(merged.len())
        })
    }

    /// Merges `measure` of the Apps with rows of their own, or of the process groups, of the rows
    /// `chunk` at `level` from every kept input into `owners`.
    fn owners_merge<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (level, measure, groups): (Level, usize, bool),
        chunk: &Range<usize>,
    ) {
        let spans = self.period.spans(level);
        let Self {
            input,
            kept,
            run_map,
            keys,
            owners_read,
            owners: merged,
            ticks,
            ..
        } = self;
        merged.clear();
        merged.resize(chunk.len().strict_mul(spans), OwnerSpan::default());
        let mut failed = 0_u64;
        for (at, kept) in kept.iter().enumerate() {
            let map = keys.owner_map(kept, groups);
            let rows = input_rows(map, chunk);
            let column = &mut owners_read[owner_column_at(at, (measure, groups))];
            if *column == OwnerColumn::Omitted || rows.is_empty() {
                continue;
            }
            let input_rows = InputRows {
                column: *column,
                kept,
                owner_map: map,
                run_map: &run_map[kept.runs.clone()],
                rows,
                ticks,
            };
            let read = owners_write_merge(
                input,
                sources[kept.source],
                input_rows,
                (level, measure, groups),
                (chunk.clone(), &mut **merged),
            );
            if *column == OwnerColumn::CheckAtMerge {
                *column = if read.is_ok() {
                    OwnerColumn::Checked
                } else {
                    OwnerColumn::Omitted
                };
            }
            failed = failed.strict_add(u64::from(read.is_err()));
        }
        self.columns_failed = self.columns_failed.strict_add(failed);
    }
}

/// Takes an input's `facts` of the Mac into `kept`, which holds those of the input before, where it
/// has some and a page can show them. Facts no page can show would cost the period every reading
/// it holds.
fn facts_take(facts: &[u8], kept: &mut Vec<u8>) {
    if facts_decode(facts).is_ok_and(|facts| facts.readable()) {
        kept.clear();
        kept.extend_from_slice(facts);
    }
}

fn inputs_read_totals(
    period: Period,
    place: usize,
    input: &[SpanTotals],
    output: &mut [Vec<SpanTotals>],
) {
    // An input's totals lie within its sum bound, and a period takes at most its inputs'
    // bound of them, so a period's totals stay within its own (bounds.rs).
    for (span, totals) in input.iter().enumerate() {
        for (level_totals, &level) in output.iter_mut().zip(period.levels()) {
            let target = &mut level_totals[period.span_of(level, place, span)];
            target.seconds = target.seconds.strict_add(totals.seconds);
            target.elapsed_ns = target.elapsed_ns.strict_add(totals.elapsed_ns);
        }
    }
}

/// The reader of a build's inputs, the inputs it keeps, and which of their owner columns passed
/// their checks, which the cut of a period's keys reads the scores of the keys through.
struct KeptInputs<'build, I: Input> {
    input: &'build mut Inputs<I>,
    kept: &'build [Kept],
    owners_read: &'build [OwnerColumn],
}

impl PeriodKeys {
    fn owner_map(&self, kept: &Kept, groups: bool) -> &[u32] {
        if groups {
            &self.group_map[kept.groups.clone()]
        } else {
            &self.app_map[kept.apps.clone()]
        }
    }

    /// How many process groups the period keeps rows of, or Apps, once `apps_own_find` has told
    /// which of those need rows of their own.
    fn owners(&self, groups: bool) -> usize {
        if groups {
            self.groups.len()
        } else {
            self.apps_own
        }
    }

    /// Finds the Apps that need rows of their own, and maps the inputs' Apps onto those rows. An
    /// App of one process group reads what that group does, since a member of either is one of
    /// the other. Where `groups_whole` does not hold, an App may have had a group the period left
    /// out, so each App has its own.
    fn apps_own_find(&mut self, groups_whole: bool) {
        let Self {
            apps,
            groups,
            app_map,
            order,
            keep,
            app_groups,
            apps_own,
            ..
        } = self;
        app_groups.clear();
        app_groups.resize(apps.len(), (0, 0));
        for (row, key) in groups.keys().iter().enumerate() {
            let Some(app) = apps.find((key.kind, groups.text(&key.app), b"")) else {
                unreachable!("every process group the union holds names an App it holds");
            };
            // More than one group reads the same as two, and so does one that may lack another.
            let count = if groups_whole { 1 } else { 2 };
            app_groups[app] = (app_groups[app].0.strict_add(count), u32_from_usize(row));
        }
        keep.clear();
        keep.extend(app_groups.iter().map(|&(count, _)| count != 1));
        *apps_own = keep.iter().filter(|&&own| own).count();
        map_translate(app_map, keep, order);
    }

    /// Merges every kept input's Apps and process groups into the unions, and returns how
    /// many of their tables failed their checks. A process group of an App the union left out
    /// is left out with it.
    fn merge<I: Input, S: ReadAt + ?Sized>(
        &mut self,
        input: &mut Inputs<I>,
        kept: &[Kept],
        sources: &[&S],
    ) -> u64 {
        self.apps.clear();
        self.groups.clear();
        let Self {
            apps,
            groups,
            input_apps,
            input_text,
            ..
        } = self;
        let mut failed = 0_u64;
        for kept in kept.iter().filter(|kept| kept.live) {
            let source = sources[kept.source];
            if input.reread(kept.source, source).is_err() {
                failed = failed.strict_add(1);
                continue;
            }
            input_apps.clear();
            input_text.clear();
            let read = input.apps_each(source, |kind, key| {
                let held = apps.insert((kind, key, b""));
                let range = if held {
                    key_kept(input_text, key)
                } else {
                    None
                };
                input_apps.push((kind, range));
            });
            let Ok(count) = read else {
                failed = failed.strict_add(1);
                continue;
            };
            let read = input.groups_each(source, count, |app, name| {
                match &input_apps[usize_from_u32(app)] {
                    (kind, Some(key)) => {
                        groups.insert((*kind, text(input_text, key), name));
                    }
                    (_, None) => groups.left_out_add(),
                }
            });
            if read.is_err() {
                failed = failed.strict_add(1);
            }
        }
        failed
    }

    /// Maps each kept input's Apps and process groups onto the unions' rows.
    fn map<I: Input, S: ReadAt + ?Sized>(
        &mut self,
        input: &mut Inputs<I>,
        kept: &mut [Kept],
        sources: &[&S],
    ) {
        self.app_map.clear();
        self.group_map.clear();
        let Self {
            apps,
            groups,
            app_map,
            group_map,
            input_apps,
            input_text,
            ..
        } = self;
        for kept in kept.iter_mut() {
            kept.apps = app_map.len()..app_map.len();
            kept.groups = group_map.len()..group_map.len();
            if !kept.live || input.reread(kept.source, sources[kept.source]).is_err() {
                continue;
            }
            let source = sources[kept.source];
            input_apps.clear();
            input_text.clear();
            let start = app_map.len();
            let read = input.apps_each(source, |kind, key| {
                let row = apps.find((kind, key, b""));
                let range = if row.is_some() {
                    key_kept(input_text, key)
                } else {
                    None
                };
                input_apps.push((kind, range));
                app_map.push(row_of(row));
            });
            let Ok(count) = read else {
                app_map.truncate(start);
                continue;
            };
            kept.apps = start..app_map.len();
            let group_start = group_map.len();
            let read = input.groups_each(source, count, |app, name| {
                let row = match &input_apps[usize_from_u32(app)] {
                    (kind, Some(key)) => groups.find((*kind, text(input_text, key), name)),
                    (_, None) => None,
                };
                group_map.push(row_of(row));
            });
            if read.is_ok() {
                kept.groups = group_start..group_map.len();
            } else {
                group_map.truncate(group_start);
            }
        }
    }

    /// Cuts the Apps, and then the process groups, to the file's bound where they pass it: the
    /// union of the top of each ranked measure stays. A process group whose App the cut left
    /// out goes with it.
    fn cut<I: Input, S: ReadAt + ?Sized>(
        &mut self,
        mut inputs: KeptInputs<'_, I>,
        sources: &[&S],
        left_out: &mut LeftOut,
    ) {
        if self.apps.len() > OWNERS_MAX {
            left_out.columns =
                left_out
                    .columns
                    .strict_add(self.scores_read(&mut inputs, sources, false));
            let dropped = self.keep_top();
            left_out.apps = left_out.apps.strict_add(self.apps.retain(&self.keep));
            map_translate(&mut self.app_map, &self.keep, &mut self.order);
            assert!(dropped > 0);
            self.groups_of_kept_apps();
            left_out.groups = left_out.groups.strict_add(self.groups.retain(&self.keep));
            map_translate(&mut self.group_map, &self.keep, &mut self.order);
        }
        if self.groups.len() > OWNERS_MAX {
            let failed = self.scores_read(&mut inputs, sources, true);
            left_out.columns = left_out.columns.strict_add(failed);
            self.keep_top();
            left_out.groups = left_out.groups.strict_add(self.groups.retain(&self.keep));
            map_translate(&mut self.group_map, &self.keep, &mut self.order);
        }
    }

    /// Each App's, or process group's, scores under the four ranked measures over the period:
    /// CPU, power and disk by their sums, and memory by its highest. Returns how many of the
    /// inputs' columns failed their checks, which add nothing.
    fn scores_read<I: Input, S: ReadAt + ?Sized>(
        &mut self,
        inputs: &mut KeptInputs<'_, I>,
        sources: &[&S],
        groups: bool,
    ) -> u64 {
        let keys = if groups {
            self.groups.len()
        } else {
            self.apps.len()
        };
        self.scores.clear();
        self.scores.resize(keys, [0; 4]);
        let Self {
            app_map,
            group_map,
            scores,
            ..
        } = self;
        let KeptInputs {
            input,
            kept,
            owners_read,
        } = inputs;
        let mut failed = 0_u64;
        for (at, kept) in kept.iter().enumerate() {
            let source = sources[kept.source];
            let map = if groups {
                &group_map[kept.groups.clone()]
            } else {
                &app_map[kept.apps.clone()]
            };
            let owners = (map.len(), 0..map.len());
            for (slot, measure) in [0, 1, 2, 3].into_iter().enumerate() {
                if owners_read[owner_column_at(at, (measure, groups))] != OwnerColumn::Checked {
                    continue;
                }
                if input.reread(kept.source, source).is_err() {
                    failed = failed.strict_add(1);
                    continue;
                }
                let gauge = MEASURES[measure].kind == Kind::Gauge;
                let read = input.owners_each(
                    source,
                    (measure, groups),
                    owners.clone(),
                    |_| true,
                    |owner, _, summary| {
                        let row = map[owner];
                        if row == NONE {
                            return;
                        }
                        let score = &mut scores[usize_from_u32(row)][slot];
                        *score = if gauge {
                            (*score).max(summary.high.map_or(0, |high| high.reading.value))
                        } else {
                            score.saturating_add(summary.sum)
                        };
                    },
                );
                failed = failed.strict_add(u64::from(read.is_err()));
            }
        }
        failed
    }

    /// Marks in `keep` the union of the top `OWNERS_TOP` keys of each ranked measure, the
    /// earlier key first where two score the same, and returns how many it leaves out.
    fn keep_top(&mut self) -> usize {
        let keys = self.scores.len();
        self.keep.clear();
        self.keep.resize(keys, false);
        for slot in 0..4 {
            self.order.clear();
            self.order.extend((0..keys).map(u32_from_usize));
            let scores = &self.scores;
            self.order
                .sort_unstable_by_key(|&row| (Reverse(scores[usize_from_u32(row)][slot]), row));
            for &row in self.order.iter().take(OWNERS_TOP) {
                self.keep[usize_from_u32(row)] = true;
            }
        }
        self.keep.iter().filter(|&&kept| !kept).count()
    }

    /// Marks in `keep` the process groups whose App the period keeps.
    fn groups_of_kept_apps(&mut self) {
        self.keep.clear();
        let (apps, groups) = (&self.apps, &self.groups);
        self.keep.extend(
            groups
                .keys()
                .iter()
                .map(|key| apps.find((key.kind, groups.text(&key.app), b"")).is_some()),
        );
    }
}

/// What tells a build which names an input's highests may hold: the place of the period it fills,
/// its runs in the period's and the period's ticks.
#[derive(Clone, Copy)]
struct Naming<'build> {
    place: usize,
    runs: &'build [u32],
    ticks: &'build Ticks,
}

impl Naming<'_> {
    /// Whether the period's rows can hold `summary`, an input's under a measure of `kind`. Only an
    /// input a hand or a fault made sums below zero, names a highest of no tick it read, or has a
    /// counter grow in no time.
    fn holds(self, period: Period, kind: Kind, summary: &AppSummary) -> bool {
        let named = summary.high.is_none_or(|high| {
            let name = renamed(period, high.name, self.place, self.runs);
            let elapsed = self.ticks.find(name).map(|tick| tick.elapsed_ns);
            let (sum, value) = (summary.sum, high.reading.value);
            match kind {
                Kind::Counter => {
                    elapsed == Some(Some(elapsed_kept(high.reading.elapsed)))
                        && high.reading.elapsed > 0
                        && value <= sum
                        && (value > 0) == (sum > 0)
                }
                Kind::Gauge | Kind::Float => elapsed.is_some() && value >= 0,
            }
        });
        named && summary.sum >= 0 && summary.check_evidence().is_ok()
    }
}

/// Merges whole-Mac line `line` of one kept input, for the instances `chunk`
/// names, into `series` at `level`, renamed to the period. A column that fails its checks adds
/// nothing and is refused.
fn line_write_merge<I: Input, S: ReadAt + ?Sized>(
    input: &mut Inputs<I>,
    source: &S,
    (kept, runs): (&Kept, &[u32]),
    (level, line): (Level, LineCode),
    (chunk, series): (&[u32], &mut [LineSummary]),
) -> Result<(), Refusal> {
    let period = I::OUTPUT;
    let spans = period.spans(level);
    input.reread(kept.source, source)?;
    input.lines_each(source, line, |instance, span, summary| {
        let Ok(row) = chunk.binary_search(&instance) else {
            return;
        };
        let renamed = summary.named(|name| renamed(period, name, kept.place, runs));
        let at = row
            .strict_mul(spans)
            .strict_add(period.span_of(level, kept.place, span));
        series[at].merge(&renamed);
    })
}

/// A kept input's owners as a merge reads them: the map of each of its Apps, or process groups,
/// onto the period's, the map of each of its runs onto the period's, and the rows of its owners
/// the merge reads.
struct InputRows<'build> {
    column: OwnerColumn,
    kept: &'build Kept,
    owner_map: &'build [u32],
    run_map: &'build [u32],
    rows: Range<usize>,
    ticks: &'build Ticks,
}

/// Merges `measure` of one kept input's Apps, or process groups, of its rows `rows`, which
/// cover those that fall in `chunk` of the period's rows, into `merged`, renamed to the period.
/// A column that failed its whole check adds nothing.
fn owners_write_merge<I: Input, S: ReadAt + ?Sized>(
    input: &mut Inputs<I>,
    source: &S,
    input_rows: InputRows<'_>,
    (level, measure, groups): (Level, usize, bool),
    (chunk, merged): (Range<usize>, &mut [OwnerSpan]),
) -> Result<(), Refusal> {
    let InputRows {
        column,
        kept,
        owner_map: map,
        run_map: runs,
        rows,
        ticks,
    } = input_rows;
    let period = I::OUTPUT;
    let spans = period.spans(level);
    let kind = MEASURES[measure].kind;
    input.reread(kept.source, source)?;
    let row_of = |owner: usize| {
        let row = map[owner];
        (row != NONE)
            .then(|| usize_from_u32(row))
            .filter(|row| chunk.contains(row))
    };
    let merge = |owner: usize, span: usize, summary: &AppSummary| {
        let Some(row) = row_of(owner) else {
            return;
        };
        let mut renamed_summary = summary_kept(summary, measure);
        renamed_summary.high = renamed_summary.high.map(|high| Named {
            reading: high.reading,
            name: renamed(period, high.name, kept.place, runs),
        });
        let at = row
            .strict_sub(chunk.start)
            .strict_mul(spans)
            .strict_add(period.span_of(level, kept.place, span));
        let slot = &mut merged[at];
        if slot.present {
            let merged = slot.summary.merge(kind, &renamed_summary);
            assert!(
                merged.is_ok(),
                "an input's sums lie within its bound, so a period's stay within an i64"
            );
        } else {
            *slot = OwnerSpan {
                summary: renamed_summary,
                present: true,
            };
        }
    };
    if column == OwnerColumn::CheckAtMerge {
        let naming = Naming {
            place: kept.place,
            runs,
            ticks,
        };
        input.owners_whole(source, (measure, groups), (map.len(), naming), merge)
    } else {
        let wanted = |owner| row_of(owner).is_some();
        input.owners_each(source, (measure, groups), (map.len(), rows), wanted, merge)
    }
}

/// An input's name of a reading as the period names it: its offset in the period and its run's
/// row in the period's run table.
fn renamed(period: Period, name: Name, place: usize, runs: &[u32]) -> Name {
    let input_seconds = u32_from_u64(period.input_seconds());
    Name {
        offset: u32_from_usize(place)
            .strict_mul(input_seconds)
            .strict_add(name.offset),
        // An input's decoder checks each name's run against its run table, which `runs` maps.
        run: runs[usize_from_u32(name.run)],
        part: name.part,
        tick: name.tick,
    }
}

fn runs_insert(runs: &mut Vec<[u8; 16]>, run: &[u8; 16]) {
    if let Err(at) = runs.binary_search(run) {
        if runs.len() < RUNS_MAX {
            runs.insert(at, *run);
        }
    }
}

/// Keeps an input's App key in `text` where it has room, so its process groups can name it,
/// and returns its range there, none where it has no room.
fn key_kept(text: &mut Vec<u8>, key: &[u8]) -> Option<Range<u32>> {
    let start = text.len();
    if start.strict_add(key.len()) > INPUT_TEXT_BYTES_MAX {
        return None;
    }
    text.extend_from_slice(key);
    Some(u32_from_usize(start)..u32_from_usize(text.len()))
}

/// The place of `level` among the period's levels.
fn level_index(period: Period, level: Level) -> usize {
    let Some(index) = period.levels().iter().position(|&kept| kept == level) else {
        unreachable!("a period writes only the levels it keeps");
    };
    index
}

/// The spans of the period's level of the most spans.
fn spans_most(period: Period) -> usize {
    let Some(spans) = period
        .levels()
        .iter()
        .map(|&level| period.spans(level))
        .max()
    else {
        unreachable!("a period keeps at least one level");
    };
    spans
}

/// The measure, and whether of the process groups, of owner column `column` of an input.
fn owner_column(column: usize) -> (usize, bool) {
    assert!(column < OWNER_COLUMNS);
    (column.strict_rem(MEASURES.len()), column >= MEASURES.len())
}

/// Where in `owners_read` the owner column of `measure` of the Apps, or process groups, of kept
/// input `kept` lies.
fn owner_column_at(kept: usize, (measure, groups): (usize, bool)) -> usize {
    assert!(measure < MEASURES.len());
    kept.strict_mul(OWNER_COLUMNS)
        .strict_add(usize::from(groups).strict_mul(MEASURES.len()))
        .strict_add(measure)
}

/// The rows of an input whose `map` sends them into the period's rows `chunk`: from the first
/// to the last, none where it sends none there.
fn input_rows(map: &[u32], chunk: &Range<usize>) -> Range<usize> {
    let within = |row: &u32| *row != NONE && chunk.contains(&usize_from_u32(*row));
    match (map.iter().position(within), map.iter().rposition(within)) {
        (Some(first), Some(last)) => first..last.strict_add(1),
        _ => 0..0,
    }
}

/// A union's row as a map holds it, `NONE` where the union does not hold the key.
fn row_of(found: Option<usize>) -> u32 {
    found.map_or(NONE, u32_from_usize)
}

fn text<'text>(text: &'text [u8], range: &Range<u32>) -> &'text [u8] {
    &text[usize_from_u32(range.start)..usize_from_u32(range.end)]
}

/// Rewrites `map`'s union rows as the rows they hold once the keys `keep` leaves out are gone,
/// and those it leaves out as no row, through `order`, which it fills with each old row's new
/// one.
fn map_translate(map: &mut [u32], keep: &[bool], order: &mut Vec<u32>) {
    order.clear();
    let mut next = 0_u32;
    for &kept in keep {
        order.push(if kept { next } else { NONE });
        next = next.strict_add(u32::from(kept));
    }
    for row in map.iter_mut() {
        if *row != NONE {
            *row = order[usize_from_u32(*row)];
        }
    }
}
