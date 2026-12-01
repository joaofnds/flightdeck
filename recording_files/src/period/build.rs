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

use super::union::KeyUnion;
use super::{
    Detail, HeaderParts, LeftOut, OWNERS_TOP, Part, Period, PeriodFile, RUNS_MAX, UNION_KEYS_MAX,
    UNION_TEXT_BYTES_MAX, details_encode, header_encode, ids, table_name_encode,
};
use crate::Refusal;
use crate::apps::KeyKind;
use crate::bounds::{MACHINE_SERIES_MAX, OWNERS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX};
use crate::column::{ColumnFileWriter, FORM_NAMES, FORM_SIGNED, WriteAt};
use crate::frames::FramesWriter;
use crate::level::Level;
use crate::machine::{Kind, MACHINE_READINGS, machine_reading};
use crate::minute::{MinuteFile, SPANS, SpanTotals};
use crate::read_at::ReadAt;
use crate::summary::{AppSummary, MEASURES, Name, Named, SeriesSummary, series_summary_encode};
use crate::varint::Writer;

#[cfg(test)]
mod tests;

/// The Apps or process groups, and the whole-Mac instances, a build merges at once, which bound
/// its room for a level's spans.
const CHUNK_OWNERS: usize = 512;
const CHUNK_INSTANCES: usize = 256;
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

    /// A reader with room for any input of a file of `output`.
    fn with_room(output: Period) -> Self;
    fn reread<S: ReadAt + ?Sized>(&mut self, source: &S) -> Result<(), Refusal>;
    /// Its start: its wall minute, or wall hour.
    fn start(&self) -> u64;
    fn stamp(&self) -> u64;
    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, Refusal>;
    /// The totals of its spans at the level the build reads.
    fn totals(&self) -> &[SpanTotals];
    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, Refusal>;
    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, Refusal>;
    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal>;
    fn codes(&self, each: impl FnMut(u16));
    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        code: u16,
        each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), Refusal>;
}

impl Input for MinuteFile {
    const OUTPUT: Period = Period::Hour;
    const RUNS_MAX: usize = 1;
    const OWNERS_MAX: usize = PROGRAMS_MAX + 1;

    fn with_room(output: Period) -> Self {
        assert_eq!(output, Period::Hour);
        Self::with_room()
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, source: &S) -> Result<(), Refusal> {
        MinuteFile::reread(self, source)
    }

    fn start(&self) -> u64 {
        self.header.wall_minute
    }

    fn stamp(&self) -> u64 {
        self.header.stamp
    }

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        _source: &S,
        mut each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, Refusal> {
        each(&self.header.run);
        Ok(1)
    }

    fn totals(&self) -> &[SpanTotals] {
        &self.header.spans[..SPANS]
    }

    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, Refusal> {
        MinuteFile::apps_each(self, source, each)
    }

    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, Refusal> {
        MinuteFile::groups_each(self, source, apps, each)
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        self.app_summaries_each(source, measure, owners, each)
    }

    fn codes(&self, each: impl FnMut(u16)) {
        self.machine_codes().for_each(each);
    }

    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        code: u16,
        each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), Refusal> {
        self.machine_summaries_each(source, code, each)
    }
}

impl Input for PeriodFile {
    const OUTPUT: Period = Period::Day;
    const RUNS_MAX: usize = RUNS_MAX;
    const OWNERS_MAX: usize = OWNERS_MAX;

    fn with_room(output: Period) -> Self {
        assert_eq!(output, Period::Day);
        Self::with_room(Period::Hour)
    }

    fn reread<S: ReadAt + ?Sized>(&mut self, source: &S) -> Result<(), Refusal> {
        PeriodFile::reread(self, source)
    }

    fn start(&self) -> u64 {
        self.header.start
    }

    fn stamp(&self) -> u64 {
        self.header.stamp
    }

    fn runs_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(&[u8; 16]),
    ) -> Result<usize, Refusal> {
        PeriodFile::runs_each(self, source, each)
    }

    fn totals(&self) -> &[SpanTotals] {
        self.header.totals(Period::Hour, Period::Day.input_level())
    }

    fn apps_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        each: impl FnMut(KeyKind, &[u8]),
    ) -> Result<usize, Refusal> {
        PeriodFile::apps_each(self, source, each)
    }

    fn groups_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        apps: usize,
        each: impl FnMut(u32, &[u8]),
    ) -> Result<usize, Refusal> {
        if apps != self.header.apps {
            return Err(Refusal);
        }
        PeriodFile::groups_each(self, source, each)
    }

    fn owners_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        measure: (usize, bool),
        owners: usize,
        each: impl FnMut(usize, usize, &AppSummary),
    ) -> Result<(), Refusal> {
        let kept = if measure.1 {
            self.header.groups
        } else {
            self.header.apps
        };
        if owners != kept {
            return Err(Refusal);
        }
        self.owner_summaries_each(source, Period::Day.input_level(), measure, each)
    }

    fn codes(&self, each: impl FnMut(u16)) {
        self.machine_codes(Period::Day.input_level()).for_each(each);
    }

    fn machine_each<S: ReadAt + ?Sized>(
        &mut self,
        source: &S,
        code: u16,
        each: impl FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), Refusal> {
        self.machine_summaries_each(source, Period::Day.input_level(), code, each)
    }
}

/// An input the build keeps: which source it is, the place of the period it fills, and where
/// its runs', Apps' and process groups' rows in the period lie in the build's maps.
#[derive(Clone, Debug)]
struct Kept {
    source: usize,
    place: usize,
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

/// Builds the files of one period, through room taken once.
pub struct PeriodBuilder<I: Input> {
    period: Period,
    input: I,
    writer: ColumnFileWriter,
    frames: FramesWriter,
    runs: Vec<[u8; 16]>,
    kept: Vec<Kept>,
    run_map: Vec<u32>,
    app_map: Vec<u32>,
    group_map: Vec<u32>,
    apps: KeyUnion,
    groups: KeyUnion,
    input_apps: Vec<(KeyKind, Range<u32>)>,
    input_text: Vec<u8>,
    scores: Vec<[i64; 4]>,
    order: Vec<u32>,
    keep: Vec<bool>,
    totals: Vec<Vec<SpanTotals>>,
    codes: Vec<u16>,
    instances: Vec<u32>,
    series: Vec<SeriesSummary>,
    owners: Vec<OwnerSpan>,
    details: Vec<Detail>,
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
        let spans = period
            .levels()
            .iter()
            .map(|&level| period.spans(level))
            .max()
            .unwrap_or(0);
        let maps = inputs * I::OWNERS_MAX;
        Self {
            period,
            input: I::with_room(period),
            writer: ColumnFileWriter::new(3),
            frames: FramesWriter::new(),
            runs: Vec::with_capacity(RUNS_MAX),
            kept: Vec::with_capacity(inputs),
            run_map: Vec::with_capacity(inputs * I::RUNS_MAX),
            app_map: Vec::with_capacity(maps),
            group_map: Vec::with_capacity(maps),
            apps: KeyUnion::new(UNION_KEYS_MAX, UNION_TEXT_BYTES_MAX),
            groups: KeyUnion::new(UNION_KEYS_MAX, 2 * UNION_TEXT_BYTES_MAX),
            input_apps: Vec::with_capacity(I::OWNERS_MAX),
            input_text: Vec::with_capacity(INPUT_TEXT_BYTES_MAX),
            scores: Vec::with_capacity(UNION_KEYS_MAX),
            order: Vec::with_capacity(UNION_KEYS_MAX),
            keep: Vec::with_capacity(UNION_KEYS_MAX),
            totals: period
                .levels()
                .iter()
                .map(|&level| Vec::with_capacity(period.spans(level)))
                .collect(),
            codes: Vec::with_capacity(MACHINE_READINGS.len()),
            instances: Vec::with_capacity(MACHINE_SERIES_MAX),
            series: Vec::with_capacity(CHUNK_INSTANCES * spans),
            owners: Vec::with_capacity(CHUNK_OWNERS * spans),
            details: Vec::with_capacity(spans),
        }
    }

    /// Builds the file of the period that starts at `start`, its wall hour or wall day, retained
    /// at `stamp`, from `sources`, and writes it to `out`. It returns what it left out: each
    /// source that fails its checks, is of another period or passes the bound, and the Apps and
    /// process groups past the file's bounds.
    pub fn build<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (start, stamp): (u64, u64),
        out: &mut impl WriteAt,
    ) -> io::Result<LeftOut> {
        let refused = |_: Refusal| io::Error::from(io::ErrorKind::InvalidData);
        let mut left_out = LeftOut::default();
        self.inputs_choose(sources, start, &mut left_out);
        let places = self.inputs_read(sources, &mut left_out);
        self.keys_merge(sources);
        self.keys_map(sources);
        left_out.apps = self.apps.left_out;
        left_out.groups = self.groups.left_out;
        self.keys_cut(sources, &mut left_out);
        let header = HeaderParts {
            start,
            stamp,
            left_out,
            places,
            runs: self.runs.len(),
            apps: self.apps.len(),
            groups: self.groups.len(),
            totals: &self.totals,
        };
        let levels = self.period.levels().len();
        let column_count = 3 + levels * (self.codes.len() + 2 * MEASURES.len() * 3);
        self.writer
            .begin(column_count, |fields| header_encode(&header, fields))
            .map_err(refused)?;
        self.tables_write(out)?;
        for &level in self.period.levels() {
            for index in 0..self.codes.len() {
                let code = self.codes[index];
                self.machine_write(sources, (level, code), out)?;
            }
            for groups in [false, true] {
                for measure in 0..MEASURES.len() {
                    self.owners_write(sources, (level, measure, groups), out)?;
                }
            }
        }
        self.writer.finish(out, self.period.magic())?;
        Ok(left_out)
    }

    /// Takes the sources of the period, up to its bound, whose headers read, and merges their
    /// runs. A day takes one hour file an hour, the one with the larger stamp.
    fn inputs_choose<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        start: u64,
        left_out: &mut LeftOut,
    ) {
        self.kept.clear();
        self.runs.clear();
        for (index, source) in sources.iter().enumerate() {
            if index >= self.period.inputs_max() || self.input.reread(*source).is_err() {
                left_out.inputs += 1;
                continue;
            }
            let input_start = self.input.start();
            if input_start / self.period.places() != start {
                left_out.inputs += 1;
                continue;
            }
            let place = usize::try_from(input_start % self.period.places()).unwrap_or(0);
            let stamp = self.input.stamp();
            if self.period == Period::Day {
                if let Some(same) = self.kept.iter_mut().find(|kept| kept.place == place) {
                    left_out.inputs += 1;
                    if stamp > same.stamp {
                        same.source = index;
                        same.stamp = stamp;
                    } else {
                        continue;
                    }
                    let runs = &mut self.runs;
                    if self
                        .input
                        .runs_each(*source, |run| runs_insert(runs, run))
                        .is_err()
                    {
                        same.live = false;
                    }
                    continue;
                }
            }
            let mut new_runs = 0;
            let runs = &self.runs;
            let counted = self.input.runs_each(*source, |run| {
                new_runs += usize::from(runs.binary_search(run).is_err());
            });
            if counted.is_err() || self.runs.len() + new_runs > RUNS_MAX {
                left_out.inputs += 1;
                continue;
            }
            let runs = &mut self.runs;
            if self
                .input
                .runs_each(*source, |run| runs_insert(runs, run))
                .is_err()
            {
                left_out.inputs += 1;
                continue;
            }
            self.kept.push(Kept {
                source: index,
                place,
                stamp,
                live: true,
                runs: 0..0,
                apps: 0..0,
                groups: 0..0,
            });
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
        self.codes.clear();
        let mut places = 0;
        for kept in &mut self.kept {
            if !kept.live || self.input.reread(sources[kept.source]).is_err() {
                kept.live = false;
                left_out.inputs += 1;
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
                left_out.inputs += 1;
                continue;
            }
            kept.runs = start..self.run_map.len();
            places |= 1 << kept.place;
            for (span, totals) in self.input.totals().iter().enumerate() {
                for (level_totals, &level) in self.totals.iter_mut().zip(period.levels()) {
                    let target = &mut level_totals[period.span_of(level, kept.place, span)];
                    target.seconds += totals.seconds;
                    target.elapsed_ns += totals.elapsed_ns;
                }
            }
            let codes = &mut self.codes;
            self.input.codes(|code| {
                if let Err(at) = codes.binary_search(&code) {
                    codes.insert(at, code);
                }
            });
        }
        places
    }

    /// Merges every kept input's Apps and process groups into the unions.
    fn keys_merge<S: ReadAt + ?Sized>(&mut self, sources: &[&S]) {
        self.apps.clear();
        self.groups.clear();
        let Self {
            input,
            kept,
            apps,
            groups,
            input_apps,
            input_text,
            ..
        } = self;
        for kept in kept.iter().filter(|kept| kept.live) {
            let source = sources[kept.source];
            if input.reread(source).is_err() {
                continue;
            }
            input_apps.clear();
            input_text.clear();
            let mut roomless = false;
            let read = input.apps_each(source, |kind, key| {
                let range = key_kept(input_text, key);
                roomless |= range.is_none();
                input_apps.push((kind, range.unwrap_or(0..0)));
                apps.insert((kind, key, b""));
            });
            let Ok(count) = read else { continue };
            if roomless {
                continue;
            }
            let _groups = input.groups_each(source, count, |app, name| {
                let (kind, key) = &input_apps[usize::try_from(app).unwrap_or(0)];
                groups.insert((*kind, text(input_text, key), name));
            });
        }
    }

    /// Maps each kept input's Apps and process groups onto the unions' rows.
    fn keys_map<S: ReadAt + ?Sized>(&mut self, sources: &[&S]) {
        self.app_map.clear();
        self.group_map.clear();
        let Self {
            input,
            kept,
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
            if !kept.live || input.reread(sources[kept.source]).is_err() {
                continue;
            }
            let source = sources[kept.source];
            input_apps.clear();
            input_text.clear();
            let start = app_map.len();
            let mut roomless = false;
            let read = input.apps_each(source, |kind, key| {
                let range = key_kept(input_text, key);
                roomless |= range.is_none();
                input_apps.push((kind, range.unwrap_or(0..0)));
                app_map.push(row_of(apps.find((kind, key, b""))));
            });
            let Ok(count) = read else {
                app_map.truncate(start);
                continue;
            };
            kept.apps = start..app_map.len();
            if roomless {
                continue;
            }
            let group_start = group_map.len();
            let read = input.groups_each(source, count, |app, name| {
                let (kind, key) = &input_apps[usize::try_from(app).unwrap_or(0)];
                group_map.push(row_of(groups.find((*kind, text(input_text, key), name))));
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
    fn keys_cut<S: ReadAt + ?Sized>(&mut self, sources: &[&S], left_out: &mut LeftOut) {
        if self.apps.len() > OWNERS_MAX {
            self.scores_read(sources, false);
            let dropped = self.keep_top();
            left_out.apps += self.apps.retain(&self.keep);
            map_translate(&mut self.app_map, &self.keep, &mut self.order);
            assert!(dropped > 0);
            self.groups_of_kept_apps();
            left_out.groups += self.groups.retain(&self.keep);
            map_translate(&mut self.group_map, &self.keep, &mut self.order);
        }
        if self.groups.len() > OWNERS_MAX {
            self.scores_read(sources, true);
            self.keep_top();
            left_out.groups += self.groups.retain(&self.keep);
            map_translate(&mut self.group_map, &self.keep, &mut self.order);
        }
    }

    /// Each App's, or process group's, scores under the four ranked measures over the period:
    /// CPU, power and disk by their sums, and memory by its highest.
    fn scores_read<S: ReadAt + ?Sized>(&mut self, sources: &[&S], groups: bool) {
        let keys = if groups {
            self.groups.len()
        } else {
            self.apps.len()
        };
        self.scores.clear();
        self.scores.resize(keys, [0; 4]);
        let Self {
            input,
            kept,
            app_map,
            group_map,
            scores,
            ..
        } = self;
        for kept in kept.iter().filter(|kept| kept.live) {
            let source = sources[kept.source];
            if input.reread(source).is_err() {
                continue;
            }
            let map = if groups {
                &group_map[kept.groups.clone()]
            } else {
                &app_map[kept.apps.clone()]
            };
            for (slot, measure) in [0, 1, 2, 3].into_iter().enumerate() {
                let gauge = MEASURES[measure].kind == Kind::Gauge;
                let _read =
                    input.owners_each(source, (measure, groups), map.len(), |owner, _, summary| {
                        let row = map[owner];
                        if row == NONE {
                            return;
                        }
                        let score = &mut scores[usize::try_from(row).unwrap_or(0)][slot];
                        *score = if gauge {
                            (*score).max(summary.high.map_or(0, |high| high.reading.value))
                        } else {
                            score.saturating_add(summary.sum)
                        };
                    });
            }
        }
    }

    /// Marks in `keep` the union of the top `OWNERS_TOP` keys of each ranked measure, the
    /// earlier key first where two score the same, and returns how many it leaves out.
    fn keep_top(&mut self) -> usize {
        let keys = self.scores.len();
        self.keep.clear();
        self.keep.resize(keys, false);
        for slot in 0..4 {
            self.order.clear();
            self.order
                .extend((0..keys).map(|row| u32::try_from(row).unwrap_or(NONE)));
            let scores = &self.scores;
            self.order.sort_unstable_by_key(|&row| {
                (
                    Reverse(scores[usize::try_from(row).unwrap_or(0)][slot]),
                    row,
                )
            });
            for &row in self.order.iter().take(OWNERS_TOP) {
                self.keep[usize::try_from(row).unwrap_or(0)] = true;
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

    /// Writes the run table and the App and process group tables.
    fn tables_write(&mut self, out: &mut impl WriteAt) -> io::Result<()> {
        let Self {
            writer,
            runs,
            apps,
            groups,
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
                let app = apps
                    .find((key.kind, groups.text(&key.app), b""))
                    .ok_or(Refusal)?;
                let app = u64::try_from(app).map_err(|_| Refusal)?;
                table_name_encode(app, groups.text(&key.name), values)?;
            }
            Ok(groups.len())
        })
    }

    /// Writes the column of whole-Mac reading `code` at `level`: its instances' summaries over
    /// the level's spans, merged from every kept input a chunk of instances at a time.
    fn machine_write<S: ReadAt + ?Sized>(
        &mut self,
        sources: &[&S],
        (level, code): (Level, u16),
        out: &mut impl WriteAt,
    ) -> io::Result<()> {
        let period = self.period;
        let spans = period.spans(level);
        let kind = machine_reading(code).map_or(Kind::Gauge, |reading| reading.kind);
        let Self {
            input,
            writer,
            kept,
            run_map,
            instances,
            series,
            ..
        } = self;
        machine_write_instances(input, sources, (kept, code), instances);
        writer.column(out, ids::machine(level, code), FORM_SIGNED, |values| {
            let mut written = 0;
            for chunk_start in (0..instances.len()).step_by(CHUNK_INSTANCES) {
                let chunk =
                    &instances[chunk_start..instances.len().min(chunk_start + CHUNK_INSTANCES)];
                series.clear();
                series.resize(chunk.len() * spans, SeriesSummary::default());
                for kept in kept.iter().filter(|kept| kept.live) {
                    let source = sources[kept.source];
                    if input.reread(source).is_err() {
                        continue;
                    }
                    let runs = &run_map[kept.runs.clone()];
                    let _read = input.machine_each(source, code, |instance, span, summary| {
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
                        let at = row * spans + period.span_of(level, kept.place, span);
                        series[at].merge(kind, &renamed);
                    });
                }
                for (row, &instance) in chunk.iter().enumerate() {
                    values.unsigned(u64::from(instance))?;
                    written += 1;
                    for summary in &series[row * spans..(row + 1) * spans] {
                        written += series_summary_encode(summary, values)?;
                    }
                }
            }
            Ok(written)
        })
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
        let owners = if groups {
            self.groups.len()
        } else {
            self.apps.len()
        };
        let Self {
            input,
            writer,
            frames,
            kept,
            run_map,
            app_map,
            group_map,
            owners: merged,
            details,
            ..
        } = self;
        frames.clear();
        let rank = ids::owner(level, groups, measure, Part::Rank);
        writer.column(out, rank, FORM_SIGNED, |values| {
            for chunk_start in (0..owners).step_by(CHUNK_OWNERS) {
                let chunk = chunk_start..owners.min(chunk_start + CHUNK_OWNERS);
                merged.clear();
                merged.resize(chunk.len() * spans, OwnerSpan::default());
                for kept in kept.iter().filter(|kept| kept.live) {
                    let source = sources[kept.source];
                    if input.reread(source).is_err() {
                        continue;
                    }
                    let map = if groups {
                        &group_map[kept.groups.clone()]
                    } else {
                        &app_map[kept.apps.clone()]
                    };
                    if map.is_empty() {
                        continue;
                    }
                    let runs = &run_map[kept.runs.clone()];
                    let into = (chunk.clone(), &mut **merged);
                    owners_write_merge(
                        input,
                        source,
                        (kept, map, runs),
                        (level, measure, groups),
                        into,
                    )?;
                }
                owners_emit((merged, spans), values, (frames, details))?;
            }
            Ok(owners * spans * 2)
        })?;
        let index = ids::owner(level, groups, measure, Part::Index);
        let frames_id = ids::owner(level, groups, measure, Part::Frames);
        writer.frames(out, index, frames_id, frames)
    }
}

/// Gathers into `instances`, sorted, every instance of whole-Mac reading `code` that a kept input
/// summarizes, up to the bound of a file's series.
fn machine_write_instances<I: Input, S: ReadAt + ?Sized>(
    input: &mut I,
    sources: &[&S],
    (kept, code): (&[Kept], u16),
    instances: &mut Vec<u32>,
) {
    instances.clear();
    for kept in kept.iter().filter(|kept| kept.live) {
        let source = sources[kept.source];
        if input.reread(source).is_err() {
            continue;
        }
        let _read = input.machine_each(source, code, |instance, _, _| {
            if let Err(at) = instances.binary_search(&instance) {
                if instances.len() < MACHINE_SERIES_MAX {
                    instances.insert(at, instance);
                }
            }
        });
    }
}

/// Merges `measure` of one kept input's Apps, or process groups, that fall in `chunk` of the
/// period's rows into `merged`, renamed to the period. A column of the input that fails its
/// checks adds nothing, and a sum that overflows refuses the build.
fn owners_write_merge<I: Input, S: ReadAt + ?Sized>(
    input: &mut I,
    source: &S,
    (kept, map, runs): (&Kept, &[u32], &[u32]),
    (level, measure, groups): (Level, usize, bool),
    (chunk, merged): (Range<usize>, &mut [OwnerSpan]),
) -> Result<(), Refusal> {
    let period = I::OUTPUT;
    let spans = period.spans(level);
    let kind = MEASURES[measure].kind;
    let mut overflowed = false;
    let _read = input.owners_each(
        source,
        (measure, groups),
        map.len(),
        |owner, span, summary| {
            let row = usize::try_from(map[owner]).unwrap_or(usize::MAX);
            if !chunk.contains(&row) {
                return;
            }
            let mut renamed_summary = *summary;
            renamed_summary.high = summary
                .high
                .map(|named| renamed(period, named, kept.place, runs));
            let at = (row - chunk.start) * spans + period.span_of(level, kept.place, span);
            let slot = &mut merged[at];
            if slot.present {
                overflowed |= slot.summary.merge(kind, &renamed_summary).is_err();
            } else {
                *slot = OwnerSpan {
                    summary: renamed_summary,
                    present: true,
                };
            }
        },
    );
    if overflowed { Err(Refusal) } else { Ok(()) }
}

/// Writes a chunk of merged owners: each span's ranking values into the ranking column, and
/// each owner's details as a row of the frames.
fn owners_emit(
    (merged, spans): (&[OwnerSpan], usize),
    values: &mut Writer<'_>,
    (frames, details): (&mut FramesWriter, &mut Vec<Detail>),
) -> Result<(), Refusal> {
    for owner in merged.chunks(spans) {
        for span in owner {
            values.signed(span.summary.sum)?;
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
    let place = u32::try_from(place).unwrap_or(0);
    let input_seconds = u32::try_from(period.input_seconds()).unwrap_or(0);
    named.name = Name {
        offset: place * input_seconds + named.name.offset,
        run: runs
            .get(usize::try_from(named.name.run).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or(NONE),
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
    if start + key.len() > INPUT_TEXT_BYTES_MAX {
        return None;
    }
    text.extend_from_slice(key);
    let start = u32::try_from(start).ok()?;
    let end = u32::try_from(text.len()).ok()?;
    Some(start..end)
}

fn row_of(found: Option<usize>) -> u32 {
    found
        .and_then(|row| u32::try_from(row).ok())
        .unwrap_or(NONE)
}

fn text<'text>(text: &'text [u8], range: &Range<u32>) -> &'text [u8] {
    let wide = |value: u32| usize::try_from(value).unwrap_or(usize::MAX);
    &text[wide(range.start)..wide(range.end)]
}

/// Rewrites `map`'s union rows as the rows they hold once the keys `keep` leaves out are gone,
/// and those it leaves out as no row, through `order`, which it fills with each old row's new
/// one.
fn map_translate(map: &mut [u32], keep: &[bool], order: &mut Vec<u32>) {
    order.clear();
    let mut next = 0_u32;
    for &kept in keep {
        order.push(if kept { next } else { NONE });
        next += u32::from(kept);
    }
    for row in map.iter_mut() {
        if *row != NONE {
            *row = order[usize::try_from(*row).unwrap_or(0)];
        }
    }
}
