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

use super::Source;
use super::union::{KeyUnion, UnionRoom};
use super::{
    Detail, HeaderParts, LeftOut, MACHINE_CHUNK_INSTANCES, OWNER_GROUPS, OWNERS_TOP, Part, Period,
    PeriodFile, PeriodName, RUNS_MAX, TABLE_IDS, UNION_KEYS_MAX, UNION_TEXT_BYTES_MAX,
    details_encode, header_encode, ids, table_name_encode,
};
use crate::apps::KeyKind;
use crate::bounds::{MACHINE_SERIES_MAX, OWNERS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX};
use crate::column::{ColumnFileWriter, FORM_NAMES, FORM_SIGNED, FramesIds, WriteAt};
use crate::convert::{
    u32_from_u64, u32_from_usize, u64_from_usize, usize_from_u32, usize_from_u64,
};
use crate::frames::FramesWriter;
use crate::level::Level;
use crate::lines::counts::{self, Counts};
use crate::lines::{LINE_CODES_COUNT, LINES_MAX};
use crate::machine::{Kind, MACHINE_READINGS};
use crate::minute::{MinuteFile, SPANS, SpanTotals};
use crate::read_at::ReadAt;
use crate::summary::{
    AppSummary, MEASURES, Name, Named, SeriesSummary, Summarized, series_summary_encode,
};
use crate::varint::Writer;
use crate::{ReadError, Refusal};

#[cfg(test)]
mod tests;

/// The Apps or process groups a build merges at once at the period's level of the most spans,
/// which bound its room for a level's spans. At a level of fewer spans it merges as many more as
/// fill the same room, since each chunk reads every input's ranking again. It merges the
/// whole-Mac instances of one column at once.
const CHUNK_OWNERS: usize = 512;
/// The owner columns of an input a build merges: each measure of its Apps and of its process
/// groups.
const OWNER_COLUMNS: usize = MEASURES.len() * 2;
/// The row of an input's App or process group that the period does not keep.
const NONE: u32 = u32::MAX;
/// The most bytes of one input's App keys the build holds while it maps its process groups: a
/// minute file's program text, which an hour's union text matches.
const INPUT_TEXT_BYTES_MAX: usize = PROGRAM_TEXT_BYTES_MAX;
const _: () = assert!(UNION_TEXT_BYTES_MAX <= INPUT_TEXT_BYTES_MAX);
/// The most whole-Mac readings and lines a build merges: each reading and each line code this
/// build knows.
const SUMMARIZED_MAX: usize = MACHINE_READINGS.len() + LINE_CODES_COUNT;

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
    fn counts(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<(crate::column::Entry, &[u8]), ReadError>;
    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError>;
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
    /// merges.
    fn owners_check<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
    ) -> Result<(), ReadError>;
    /// Hands `each` the summaries of `measure` of the rows `rows` of its `owners` Apps, or
    /// process groups. Until the whole column passes, the caller must keep these rows
    /// separate from the period's sums.
    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners_and_rows: (usize, Range<usize>),
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError>;
    /// Hands `each` each whole-Mac reading and line it summarizes, in the order of their
    /// columns.
    fn summarized(&self, each: impl FnMut(Summarized));
    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        summarized: Summarized,
        each: impl FnMut(u32, usize, &SeriesSummary),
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
        self.reset_hour();
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, index: usize, source: &S) -> Result<(), ReadError> {
        self.read_input(index, source)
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

    fn counts(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<(crate::column::Entry, &[u8]), ReadError> {
        self.column(source, counts::MINUTE_COUNTS)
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

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        _source: &S,
        mut each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError> {
        each(&self.header().run);
        Ok(1)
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
    ) -> Result<(), ReadError> {
        self.owners_each(source, measure, (owners, 0..owners), |_, _, _| {})
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        (owners, rows): (usize, Range<usize>),
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if owners != 0
            && self
                .columns()
                .entry(crate::minute::members::MEMBERS)
                .is_none()
        {
            return Err(ReadError::Refused);
        }
        self.app_summaries_rows(source, measure, owners, rows, each)
    }

    fn summarized(&self, each: impl FnMut(Summarized)) {
        MinuteFile::summarized(self).for_each(each);
    }

    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        summarized: Summarized,
        each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError> {
        self.summaries_each(source, summarized, each)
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

    fn counts(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<(crate::column::Entry, &[u8]), ReadError> {
        self.column(source, counts::PERIOD_COUNTS)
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

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, ReadError> {
        PeriodFile::runs_each(self, source, each)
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
    ) -> Result<(), ReadError> {
        if owners != self.owners_kept(measure.1) {
            return Err(ReadError::Refused);
        }
        let level = Period::Day.input_level();
        let evidence = ids::owner(level, measure.1, measure.0, Part::Evidence);
        if owners != 0 && self.columns().entry(evidence).is_none() {
            return Err(ReadError::Refused);
        }
        self.owner_summaries_check(source, level, measure)
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        (owners, rows): (usize, Range<usize>),
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), ReadError> {
        if owners != self.owners_kept(measure.1) {
            return Err(ReadError::Refused);
        }
        self.owner_summaries_rows(source, Period::Day.input_level(), measure, rows, each)
    }

    fn summarized(&self, each: impl FnMut(Summarized)) {
        PeriodFile::summarized(self, Period::Day.input_level()).for_each(each);
    }

    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        summarized: Summarized,
        each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError> {
        self.summaries_each(source, Period::Day.input_level(), summarized, each)
    }
}

/// The build's reader of its inputs. It notes an input that could not be read at all, which fails
/// the build so the seal tries it again, and hands the build only the refusals of inputs whose
/// bytes failed their checks, which it leaves out.
struct Inputs<I: Input> {
    reader: I,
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
        let result = self.reader.counts(source).and_then(|column| {
            counts
                .take_input(I::OUTPUT, place, column)
                .map_err(ReadError::from)
        });
        self.noted(result).is_ok()
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, index: usize, source: &S) -> Result<(), Refusal> {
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
    ) -> Result<(), Refusal> {
        let read = self.reader.owners_check(source, measure, owners);
        self.noted(read)
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners_and_rows: (usize, Range<usize>),
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        let read = self
            .reader
            .owners_each(source, measure, owners_and_rows, each);
        self.noted(read)
    }

    fn owners_whole<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        mut each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        assert_eq!(I::OUTPUT, Period::Hour);
        assert!(owners <= CHUNK_OWNERS);
        self.pending.clear();
        let read = self.reader.owners_each(
            source,
            measure,
            (owners, 0..owners),
            |owner, span, summary| {
                self.pending.push((owner, span, *summary));
            },
        );
        self.noted(read)?;
        for (owner, span, summary) in &self.pending {
            each(*owner, *span, summary);
        }
        Ok(())
    }

    fn summarized(&self, each: impl FnMut(Summarized)) {
        self.reader.summarized(each);
    }

    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        summarized: Summarized,
        each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), Refusal> {
        let read = self.reader.machine_each(source, summarized, each);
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

/// An App's or a process group's summary over one span, and whether any input gave one.
#[derive(Clone, Copy, Default)]
struct OwnerSpan {
    summary: AppSummary,
    present: bool,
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
    frames: FramesWriter,
    runs: Vec<[u8; 16]>,
    kept: Vec<Kept>,
    run_map: Vec<u32>,
    keys: PeriodKeys,
    totals: Vec<Vec<SpanTotals>>,
    /// Each whole-Mac reading and line the kept inputs summarize, in the order of their columns.
    summarized: Vec<Summarized>,
    /// Each whole-Mac reading's and line's instances, sorted, one range of `instances` each of
    /// `summarized`, and for each which kept inputs' columns of it passed their checks.
    instances: Vec<u32>,
    summarized_instances: Vec<Range<usize>>,
    instances_read: Vec<bool>,
    series: Vec<SeriesSummary>,
    /// For each kept input, the check of each of its owner columns, a measure of
    /// its Apps and then of its process groups each, in the order `owner_column` gives.
    owners_read: Vec<OwnerColumn>,
    owners: Vec<OwnerSpan>,
    member_counts: Vec<u8>,
    details: Vec<Detail>,
    /// The columns of kept inputs that failed their checks while the build wrote the period's.
    columns_failed: u64,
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

/// Each detail writes at most nine varints. Reserving just their bound leaves room
/// for the hour's checked inputs within its construction budget.
fn period_frames(period: Period) -> FramesWriter {
    match period {
        Period::Day => FramesWriter::new(),
        Period::Hour => FramesWriter::with_row_bytes(
            spans_most(period)
                .strict_mul(super::DETAIL_VALUES_MAX)
                .strict_mul(crate::varint::VARINT_BYTES_MAX),
        ),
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
                unreadable: None,
                pending: Vec::with_capacity(if period == Period::Hour {
                    CHUNK_OWNERS * SPANS
                } else {
                    0
                }),
            },
            writer: ColumnFileWriter::new(3),
            frames: period_frames(period),
            runs: Vec::with_capacity(RUNS_MAX),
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
            },
            totals: period
                .levels()
                .iter()
                .map(|&level| Vec::with_capacity(period.spans(level)))
                .collect(),
            summarized: Vec::with_capacity(SUMMARIZED_MAX),
            instances: Vec::with_capacity(MACHINE_SERIES_MAX.strict_add(LINES_MAX)),
            summarized_instances: Vec::with_capacity(SUMMARIZED_MAX),
            instances_read: Vec::with_capacity(SUMMARIZED_MAX.strict_mul(inputs)),
            series: Vec::with_capacity(MACHINE_CHUNK_INSTANCES.strict_mul(spans)),
            owners_read: Vec::with_capacity(inputs.strict_mul(OWNER_COLUMNS)),
            owners: Vec::with_capacity(CHUNK_OWNERS.strict_mul(spans)),
            member_counts: Vec::with_capacity(
                OWNERS_MAX
                    .strict_mul(spans)
                    .strict_mul(super::members::BYTES_MAX),
            ),
            details: Vec::with_capacity(spans),
            columns_failed: 0,
        }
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
        let PeriodName { start, stamp } = name;
        let refused = |_: Refusal| io::Error::from(io::ErrorKind::InvalidData);
        self.input.unreadable = None;
        self.input.reader.reset();
        let mut left_out = LeftOut {
            inputs: inputs_past_bound,
            ..LeftOut::default()
        };
        self.inputs_choose(sources, start, &mut left_out);
        self.runs_merge(sources, &mut left_out);
        let places = self.inputs_read(sources, &mut left_out);
        left_out.columns = self.keys.merge(&mut self.input, &self.kept, sources);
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
        self.columns_failed = self.machine_gather(sources);
        if let Some(kind) = self.input.unreadable {
            return Err(kind.into());
        }
        let column_count = self.column_count();
        let fields = HeaderParts {
            start,
            stamp,
            left_out,
            places,
            runs: self.runs.len(),
            apps: self.keys.apps.len(),
            groups: self.keys.groups.len(),
            totals: &self.totals,
        };
        self.writer
            .begin(column_count, |writer| header_encode(&fields, writer))
            .map_err(refused)?;
        self.columns_write(sources, out)?;
        if let Some(kind) = self.input.unreadable {
            return Err(kind.into());
        }
        left_out.columns = left_out.columns.strict_add(self.columns_failed);
        let fields = HeaderParts {
            start,
            stamp,
            left_out,
            places,
            runs: self.runs.len(),
            apps: self.keys.apps.len(),
            groups: self.keys.groups.len(),
            totals: &self.totals,
        };
        self.writer
            .fields_rewrite(|writer| header_encode(&fields, writer))
            .map_err(refused)?;
        self.writer.finish(out, self.period.magic())?;
        Ok(left_out)
    }

    /// The columns of the file: the three tables, and at each level each whole-Mac column and
    /// each measure's ranking, frames index and frames for the Apps and for the groups.
    fn column_count(&self) -> usize {
        self.period
            .levels()
            .len()
            .strict_mul(
                self.machine_columns().strict_add(
                    MEASURES
                        .len()
                        .strict_mul(OWNER_GROUPS.len())
                        .strict_mul(Part::ALL.len()),
                ),
            )
            .strict_add(TABLE_IDS.len())
            .strict_add(1)
    }

    /// Writes the tables and then each level's whole-Mac and owner columns, in the order of
    /// their ids.
    fn columns_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        self.tables_write(out)?;
        self.writer
            .column(out, counts::PERIOD_COUNTS, FORM_NAMES, |writer| {
                self.counts.write(writer)
            })?;
        for &level in self.period.levels() {
            for index in 0..self.summarized.len() {
                self.machine_write(sources, (level, index), out)?;
            }
            for groups in OWNER_GROUPS {
                for measure in 0..MEASURES.len() {
                    self.owners_write(sources, (level, measure, groups), out)?;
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

    /// Maps each kept input's runs onto the period's, adds its spans' totals and gathers the
    /// whole-Mac readings it summarizes, and returns the places the inputs fill.
    fn inputs_read<S: ReadAt + ?Sized>(&mut self, sources: &[&S], left_out: &mut LeftOut) -> u64 {
        let period = self.period;
        for (totals, &level) in self.totals.iter_mut().zip(period.levels()) {
            totals.clear();
            totals.resize(period.spans(level), SpanTotals::default());
        }
        self.run_map.clear();
        self.summarized.clear();
        let mut places = 0_u64;
        self.oldest_stamp = u64::MAX;
        self.minutes.clear();
        self.counts.clear();
        let mut all_sources = true;
        let mut all_counts = true;
        for kept in &mut self.kept {
            if !kept.live {
                continue;
            }
            if self
                .input
                .reread(kept.source, sources[kept.source])
                .is_err()
            {
                kept.live = false;
                left_out.inputs = left_out.inputs.strict_add(1);
                continue;
            }
            let start = self.run_map.len();
            let (runs, run_map) = (&self.runs, &mut self.run_map);
            let mut unknown = false;
            let mapped = self.input.runs_each(sources[kept.source], |run| {
                let row = runs.binary_search(run).ok();
                unknown |= row.is_none();
                run_map.push(row_of(row));
            });
            if mapped.is_err() || unknown {
                self.run_map.truncate(start);
                kept.live = false;
                left_out.inputs = left_out.inputs.strict_add(1);
                continue;
            }
            // A damaged time column makes the coverage unknown. Its summaries
            // remain useful to a reader that has no retention cutoff.
            let oldest = self.input.reader.oldest_stamp(sources[kept.source]);
            self.oldest_stamp = self.oldest_stamp.min(self.input.noted(oldest).unwrap_or(0));
            let source = sources[kept.source];
            all_sources = all_sources && self.input.sources(source, &mut self.minutes);
            all_counts = all_counts && self.input.counts(source, kept.place, &mut self.counts);
            kept.runs = start..self.run_map.len();
            places |= 1_u64.strict_shl(u32_from_usize(kept.place));
            inputs_read_totals(period, kept.place, self.input.totals(), &mut self.totals);
            let all = &mut self.summarized;
            self.input.summarized(|summarized| {
                if let Err(at) = all.binary_search(&summarized) {
                    all.insert(at, summarized);
                }
            });
        }
        if !all_counts {
            self.counts.clear();
        }
        if !all_sources {
            self.minutes.clear();
        }
        places
    }

    /// Writes the run table and the App and process group tables.
    fn tables_write(&mut self, out: &mut impl WriteAt) -> io::Result<()> {
        let Self {
            writer,
            runs,
            keys: PeriodKeys { apps, groups, .. },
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
        writer.column(
            out,
            ids::OLDEST_STAMP,
            crate::column::FORM_UNSIGNED,
            |values| {
                values.unsigned(if self.oldest_stamp == u64::MAX {
                    0
                } else {
                    self.oldest_stamp
                })?;
                Ok(1)
            },
        )?;
        writer.column(out, ids::SOURCES, FORM_NAMES, |values| {
            for source in &self.minutes {
                source.write(values)?;
            }
            Ok(self.minutes.len())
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
            ..
        } = self;
        owners_read.clear();
        let mut failed = 0_u64;
        for kept in kept.iter() {
            let source = sources[kept.source];
            let reread = kept.live && input.reread(kept.source, source).is_ok();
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
                        .owners_check(source, (measure, groups), owners)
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

    /// Gathers, for each whole-Mac reading and line the kept inputs summarize, its instances,
    /// sorted, and which kept inputs' columns of it passed their checks. The readings' instances
    /// stay within the bound of a file's series over all readings, and the lines', which follow
    /// them, within the most lines a file holds past it. Returns how many failed.
    fn machine_gather<S: ReadAt + ?Sized>(&mut self, sources: &[&S]) -> u64 {
        let Self {
            input,
            kept,
            summarized,
            instances,
            summarized_instances,
            instances_read,
            ..
        } = self;
        instances.clear();
        summarized_instances.clear();
        instances_read.clear();
        let mut failed = 0_u64;
        for &summarized in summarized.iter() {
            let start = instances.len();
            let room = if summarized.is_line() {
                MACHINE_SERIES_MAX.strict_add(LINES_MAX)
            } else {
                MACHINE_SERIES_MAX
            };
            for kept in kept.iter() {
                let source = sources[kept.source];
                let gathered = kept.live
                    && input.reread(kept.source, source).is_ok()
                    && input
                        .machine_each(source, summarized, |instance, _, _| {
                            let ours = &instances[start..];
                            if let Err(at) = ours.binary_search(&instance) {
                                if instances.len() < room {
                                    instances.insert(start.strict_add(at), instance);
                                }
                            }
                        })
                        .is_ok();
                instances_read.push(gathered);
                failed = failed.strict_add(u64::from(kept.live && !gathered));
            }
            summarized_instances.push(start..instances.len());
        }
        failed
    }

    /// The whole-Mac columns of one level: a chunk of each reading's instances each.
    fn machine_columns(&self) -> usize {
        self.summarized_instances
            .iter()
            .map(|range| range.len().div_ceil(MACHINE_CHUNK_INSTANCES))
            .sum()
    }

    /// Writes the columns of whole-Mac reading or line `summarized[summarized_index]` at
    /// `level`: its instances' summaries over the level's spans, merged from every kept input a
    /// chunk of instances at a time.
    fn machine_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (level, summarized_index): (Level, usize),
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let spans = self.period.spans(level);
        let summarized = self.summarized[summarized_index];
        let (kind, _) = summarized.shape();
        let Self {
            input,
            writer,
            kept,
            run_map,
            instances,
            summarized_instances,
            instances_read,
            series,
            ..
        } = self;
        let summarized_instances = &instances[summarized_instances[summarized_index].clone()];
        let read = &instances_read[summarized_index.strict_mul(kept.len())..][..kept.len()];
        let mut failed = 0_u64;
        for (chunk_number, chunk) in summarized_instances
            .chunks(MACHINE_CHUNK_INSTANCES)
            .enumerate()
        {
            series.clear();
            series.resize(chunk.len().strict_mul(spans), SeriesSummary::default());
            let gathered = kept.iter().zip(read.iter());
            for kept in gathered.filter(|&(_, &read)| read).map(|(kept, _)| kept) {
                let runs = &run_map[kept.runs.clone()];
                let merged = machine_write_merge(
                    input,
                    sources[kept.source],
                    (kept, runs),
                    (level, summarized, kind),
                    (chunk, series),
                );
                failed = failed.strict_add(u64::from(merged.is_err()));
            }
            let chunk_number = match u16::try_from(chunk_number) {
                Ok(number) => number,
                Err(error) => unreachable!("a reading's chunks number under 64: {error}"),
            };
            let id = ids::machine(level, summarized, chunk_number);
            writer.column(out, id, FORM_SIGNED, |values| {
                machine_write_encode(chunk, (series, spans), values)
            })?;
        }
        self.columns_failed = self.columns_failed.strict_add(failed);
        Ok(())
    }

    /// Writes the ranking, frames index and frames of `measure` of the Apps, or process groups,
    /// at `level`, merged from every kept input a chunk of owners at a time.
    fn owners_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (level, measure, groups): (Level, usize, bool),
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let spans = self.period.spans(level);
        let owners = self.keys.owners(groups);
        let chunk_owners = CHUNK_OWNERS
            .strict_mul(spans_most(self.period))
            .strict_div(spans);
        let Self {
            input,
            writer,
            frames,
            kept,
            run_map,
            keys,
            owners_read,
            owners: merged,
            member_counts,
            details,
            ..
        } = self;
        frames.clear();
        member_counts.clear();
        let mut failed = 0_u64;
        let rank = ids::owner(level, groups, measure, Part::Rank);
        writer.column(out, rank, FORM_SIGNED, |values| {
            for chunk_start in (0..owners).step_by(chunk_owners) {
                let chunk = chunk_start..owners.min(chunk_start.strict_add(chunk_owners));
                merged.clear();
                merged.resize(chunk.len().strict_mul(spans), OwnerSpan::default());
                for (at, kept) in kept.iter().enumerate() {
                    let map = keys.owner_map(kept, groups);
                    let rows = input_rows(map, &chunk);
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
                owners_emit((merged, spans), values, (frames, details), member_counts)?;
            }
            Ok(owners.strict_mul(spans).strict_mul(2))
        })?;
        self.columns_failed = self.columns_failed.strict_add(failed);
        self.owners_write_details((level, measure, groups), owners.strict_mul(spans), out)
    }

    fn owners_write_details(
        &mut self,
        (level, measure, groups): (Level, usize, bool),
        count: usize,
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let ids = FramesIds {
            index: ids::owner(level, groups, measure, Part::Index),
            frames: ids::owner(level, groups, measure, Part::Frames),
        };
        self.writer.frames(out, ids, &self.frames)?;
        let evidence = ids::owner(level, groups, measure, Part::Evidence);
        self.writer.column(out, evidence, FORM_NAMES, |values| {
            values.bytes(&self.member_counts)?;
            Ok(count)
        })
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

    /// How many process groups the period keeps, or Apps.
    fn owners(&self, groups: bool) -> usize {
        if groups {
            self.groups.len()
        } else {
            self.apps.len()
        }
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
        let keys = self.owners(groups);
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

/// Writes a chunk of whole-Mac instances `chunk` and their summaries over `spans` spans, each
/// instance and then its spans.
fn machine_write_encode(
    chunk: &[u32],
    (series, spans): (&[SeriesSummary], usize),
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut written = 0_usize;
    for (row, &instance) in chunk.iter().enumerate() {
        values.unsigned(u64::from(instance))?;
        written = written.strict_add(1);
        let row_spans = row.strict_mul(spans)..row.strict_add(1).strict_mul(spans);
        for summary in &series[row_spans] {
            written = written.strict_add(series_summary_encode(summary, values)?);
        }
    }
    Ok(written)
}

/// Merges whole-Mac reading or line `summarized` of one kept input, for the instances `chunk`
/// names, into `series` at `level`, renamed to the period. A column that fails its checks adds
/// nothing and is refused.
fn machine_write_merge<I: Input, S: ReadAt + ?Sized>(
    input: &mut Inputs<I>,
    source: &S,
    (kept, runs): (&Kept, &[u32]),
    (level, summarized, kind): (Level, Summarized, Kind),
    (chunk, series): (&[u32], &mut [SeriesSummary]),
) -> Result<(), Refusal> {
    let period = I::OUTPUT;
    let spans = period.spans(level);
    input.reread(kept.source, source)?;
    input.machine_each(source, summarized, |instance, span, summary| {
        let Ok(row) = chunk.binary_search(&instance) else {
            return;
        };
        let renamed = SeriesSummary {
            first: summary
                .first
                .map(|named| renamed(period, named, kept.place, runs)),
            high: summary
                .high
                .map(|named| renamed(period, named, kept.place, runs)),
        };
        let at = row
            .strict_mul(spans)
            .strict_add(period.span_of(level, kept.place, span));
        series[at].merge(kind, &renamed);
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
    } = input_rows;
    let period = I::OUTPUT;
    let spans = period.spans(level);
    let kind = MEASURES[measure].kind;
    input.reread(kept.source, source)?;
    let merge = |owner: usize, span: usize, summary: &AppSummary| {
        let row = map[owner];
        if row == NONE {
            return;
        }
        let row = usize_from_u32(row);
        if !chunk.contains(&row) {
            return;
        }
        let mut renamed_summary = *summary;
        renamed_summary.high = summary
            .high
            .map(|named| renamed(period, named, kept.place, runs));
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
        assert_eq!(rows, 0..map.len());
        input.owners_whole(source, (measure, groups), map.len(), merge)
    } else {
        input.owners_each(source, (measure, groups), (map.len(), rows), merge)
    }
}

/// Writes a chunk of merged owners: each span's ranking values into the ranking column, and
/// each owner's details as a row of the frames.
fn owners_emit(
    (merged, spans): (&[OwnerSpan], usize),
    values: &mut Writer<'_>,
    (frames, details): (&mut FramesWriter, &mut Vec<Detail>),
    counts: &mut Vec<u8>,
) -> Result<(), Refusal> {
    for owner in merged.chunks(spans) {
        for span in owner {
            values.signed(span.summary.sum)?;
            super::members::append(counts, &span.summary.evidence)?;
        }
        for span in owner {
            values.unsigned(span.summary.withheld)?;
        }
        details.clear();
        details.extend(owner.iter().map(|span| Detail {
            present: span.present,
            partial: span.summary.partial,
            high: span.summary.high,
        }));
        frames.frame(|row| details_encode(details, row))?;
    }
    Ok(())
}

/// An input's name of a reading as the period names it: its offset in the period and its run's
/// row in the period's run table.
fn renamed(period: Period, mut named: Named, place: usize, runs: &[u32]) -> Named {
    let input_seconds = u32_from_u64(period.input_seconds());
    named.name = Name {
        offset: u32_from_usize(place)
            .strict_mul(input_seconds)
            .strict_add(named.name.offset),
        // An input's decoder checks each name's run against its run table, which `runs` maps.
        run: runs[usize_from_u32(named.name.run)],
        part: named.name.part,
        tick: named.name.tick,
    };
    named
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
