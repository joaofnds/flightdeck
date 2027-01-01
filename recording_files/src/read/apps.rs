//! The owners a chart draws, the Apps or one App's process groups, ranked by their readings over
//! the chart's range (docs/recording-format.md, Apps are grouped in one place). The read of a
//! page's lines decodes each file's owners in the step that decodes its lines, so the page opens
//! each file once (decision 6), and the ranking and the drawn owners' points come from those
//! owners in memory.
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::question::{Owners, Question, Ranking};
use super::{
    Evidence, FileDecoder, Losses, MINUTE_SECONDS, Points, ReadingName, SECOND_NS, minute_seconds,
};
use crate::apps::KeyKind;
use crate::convert::{
    f64_from_i64, f64_from_u64, u32_from_u64, u32_from_usize, u64_from_usize, usize_from_u32,
    usize_from_u64,
};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::{MinuteFile, Observed, SpanTotals};
use crate::open_file::OpenTables;
use crate::second::Tick;
use crate::summary::{AppSecond, AppSummary, Name, Reading};
use crate::{ReadAt, ReadError, Refusal};

mod highs;
mod packed;
mod periods;
mod points;
mod processes;
mod programs;
mod rows;
mod seconds;
mod started;
#[cfg(test)]
mod tests;
mod tick;
mod ticks;
mod together;
mod whole;

pub use highs::OwnerHigh;
pub(super) use highs::{Origin, highs_of};
use periods::Packing;
pub(super) use periods::{read_apps_spans_period, read_programs_spans_period};
pub use points::{OwnerLine, OwnerPoints};
pub use processes::OwnerProcess;
pub(super) use processes::process_key;
pub(super) use programs::Programs;
#[cfg(test)]
pub(super) use rows::OPEN_ROWS;
pub(super) use rows::{UnnamedOwners, row_owners_bytes, row_totals};
pub use started::OwnerStarted;
pub(super) use tick::TickSums;
use ticks::ReadingTicks;
use whole::Whole;

/// The owners of a range ranked under one measure, each with its summary over the range.
pub struct RankedOwners {
    kind: Kind,
    /// The totals of the range's points.
    totals: SpanTotals,
    owners: Vec<RankedOwner>,
    evidence: Evidence,
    losses: Evidence,
}

/// Wall seconds of those a read took, to rank owners over beside other stretches.
#[derive(Clone)]
pub struct Stretch<'points> {
    pub points: &'points Points,
    pub seconds: Range<u64>,
}

/// What an owner read over a range under one measure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnerReading {
    /// A counter's mean change per second, or a gauge's highest reading, in the measure's unit,
    /// none where nothing ranks the owner, as where every change of a counter was withheld.
    pub value: Option<f64>,
    /// The owner's readings added up over the range's seconds, in the measure's unit: a
    /// counter's change over them, from which `value` is its mean, and a gauge's readings, one a
    /// second.
    pub sum: i64,
    /// The owner's measured members, including measured inactivity.
    pub known: Option<u64>,
    /// The owner's processes whose value the readings did not know, over the range's seconds.
    pub unknown: u64,
    pub evidence: Evidence,
}

/// An owner of a range, and its summary over the range, which ranks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedOwner {
    pub kind: KeyKind,
    pub key: Vec<u8>,
    summary: AppSummary,
    unavailable: u64,
}

/// The Apps of one file under one measure, or one App's process groups: each owner's readings in
/// the points it had a member in, each point a second or a span, its summary over all of them, and
/// the totals of each point's seconds. A read keeps it with the file's lines, so a later read of
/// the same sealed file takes it rather than read the file again. It keeps nothing of an owner in
/// a point the owner had no member in, so it grows with the owners' readings and not with the
/// owners times the points, since most of a busy Mac's Apps run in few of its seconds.
#[derive(Clone)]
pub(super) struct FileOwners {
    /// What these owners answer, under its measure `measure`.
    question: Arc<Question>,
    measure: usize,
    /// Each owner's key: an App's, or a process group's, its executable's name as an executable's
    /// key, and the ungrouped App's one group an ungrouped key.
    keys: packed::Keys,
    /// Each point, oldest first.
    points: Vec<FilePoint>,
    /// Where each owner's readings start in `readings`, in the order of `keys`, then where the
    /// last owner's end.
    starts: Vec<u32>,
    readings: FileReadings,
    /// Each owner's summary over all of the file's points, in the order of `keys`, none where it
    /// had no member in one. A single reduced minute already holds this summary
    /// in its only point and needs no copy here.
    whole: Whole,
    /// The run and part whose ticks the points are, each a second, none where they are spans,
    /// which no ranking of one reading takes.
    run_part: Option<([u8; 16], u32)>,
    /// What names their readings across files, none where the read that made them kept no names.
    origin: Option<Origin>,
}

/// One point of a file's owners.
#[derive(Clone, Copy)]
struct FilePoint {
    /// Its first wall second.
    second: u64,
    totals: SpanTotals,
    /// The readings of every owner in the point together, which a chart's Other line takes less
    /// those of the owners it draws.
    owners_total: OwnersTotal,
}

/// Readings of owners in one point together: their sum, and how many readings it adds up, which
/// counts an owner once for each of its ticks in the point.
#[derive(Clone, Copy, Default)]
struct OwnersTotal {
    /// Wider than any one reading's sum, so it holds the sum of every reading a file keeps.
    sum: i128,
    evidence: Evidence,
}

impl OwnersTotal {
    fn add(&mut self, summary: &AppSummary) -> Result<(), Refusal> {
        self.sum = self.sum.strict_add(i128::from(summary.sum));
        self.evidence.merge(&summary.evidence)
    }

    fn merge(&mut self, other: &Self) -> Result<(), Refusal> {
        self.sum = self.sum.strict_add(other.sum);
        self.evidence.merge(&other.evidence)
    }

    /// Whether owners ran in the point and none of them could be read.
    fn unread(&self) -> bool {
        self.evidence.measured == 0 && self.evidence.incomplete()
    }

    /// The contribution of a drawn owner was counted once in this same point.
    fn remove(&mut self, summary: &AppSummary) {
        self.sum = self.sum.strict_sub(i128::from(summary.sum));
        let counts = &mut self.evidence;
        let taken = &summary.evidence;
        counts.measured = counts.measured.strict_sub(taken.measured);
        counts.missing = counts.missing.strict_sub(taken.missing);
        counts.refused = counts.refused.strict_sub(taken.refused);
        counts.dropped = counts.dropped.strict_sub(taken.dropped);
    }
}

/// The readings of a file's owners, each owner's oldest first.
#[derive(Clone)]
enum FileReadings {
    /// Checked owner rows from a sealed file, indexed by byte range.
    Packed(packed::Rows),
    /// One source loss whose members cannot be assigned to any particular owner.
    Loss {
        second: u64,
        tick: Option<u64>,
        losses: Losses,
    },
    /// A file whose points are seconds: each of its ticks, and the index into `ticks` of each
    /// reading's tick, and the owner's second in it, which the summary of the reading is made from
    /// as it is read, since a second takes under a quarter of the memory a summary does.
    Seconds {
        ticks: Vec<FileTick>,
        reading_ticks: ReadingTicks,
        seconds: seconds::Seconds,
    },
    /// A file whose points are spans: the index into the file's points of each reading's point,
    /// and the owner's summary over it.
    Spans {
        point_indexes: Vec<u32>,
        summaries: Vec<AppSummary>,
    },
}

const _: () = assert!(size_of::<Observed>().strict_mul(4) < size_of::<AppSummary>());

/// One tick of a file of seconds.
#[derive(Clone, Copy)]
struct FileTick {
    /// The index of its second in the file's points.
    point_index: u32,
    /// The continuous nanoseconds since the previous tick of its run, none for a run's first tick
    /// and after a missed tick.
    elapsed_ns: Option<u64>,
    /// The name of its readings.
    name: Name,
}

impl FileTick {
    /// The tick in a file that holds only the points of indexes `taken`. No reading names a tick
    /// of another point, which then has the index of none.
    fn within(&self, taken: &Range<usize>) -> Self {
        let point_index = usize_from_u32(self.point_index);
        let point_index = if taken.contains(&point_index) {
            u32_from_usize(point_index.strict_sub(taken.start))
        } else {
            u32::MAX
        };
        Self {
            point_index,
            ..*self
        }
    }
}

impl FileOwners {
    pub(super) fn has_ticks(&self) -> bool {
        matches!(self.readings, FileReadings::Seconds { .. })
    }

    /// The ticks of an open file these are of.
    pub(super) fn tick_count(&self) -> usize {
        let FileReadings::Seconds { ticks, .. } = &self.readings else {
            unreachable!("only an open file's owners are of ticks");
        };
        ticks.len()
    }

    /// An append may add programs sorting before the old ones. Reindex the
    /// saved observations by key before checking totals over the whole part.
    fn rows_before_append(
        &self,
        keys: &[(KeyKind, Vec<u8>)],
        readings: &mut Vec<(u32, u32, Observed)>,
    ) -> Result<usize, ReadError> {
        let FileReadings::Seconds {
            ticks,
            reading_ticks,
            seconds,
        } = &self.readings
        else {
            unreachable!("only open tick readings can be extended");
        };
        readings.reserve(seconds.len());
        let mut current = (0_u32..).zip(keys);
        for (held, (key, bounds)) in self.keys.iter().zip(self.starts.windows(2)).enumerate() {
            let (owner, _) = current.find(|(_, next)| *next == key).ok_or(Refusal)?;
            for (place, index) in (usize_from_u32(bounds[0])..usize_from_u32(bounds[1])).enumerate()
            {
                let tick = u32_from_usize(reading_ticks.at(held, place));
                readings.push((owner, tick, seconds.at(index)));
            }
        }
        Ok(ticks.len())
    }

    #[cfg(test)]
    pub(super) fn point_count(&self) -> usize {
        self.points.len()
    }

    /// Whether these hold no row outside the compact form, as a loss does, which has none.
    #[cfg(test)]
    pub(super) fn is_packed(&self) -> bool {
        self.points.is_empty() || matches!(self.readings, FileReadings::Packed(_))
    }

    /// Buffer payload retained for this file and measure alone.
    pub(super) fn kept_bytes(&self) -> usize {
        self.kept_after(None)
    }

    /// The bytes of the rows alone in their compact form, the part of what these keep that no
    /// other file shares.
    pub(super) fn rows_bytes(&self) -> usize {
        match &self.readings {
            FileReadings::Packed(rows) => rows.kept_bytes(),
            FileReadings::Loss { .. }
            | FileReadings::Seconds { .. }
            | FileReadings::Spans { .. } => 0,
        }
    }

    /// The caller charges consecutive entries in order. Only keys the previous
    /// entry paid for can be omitted from this one's cost.
    pub(super) fn kept_after(&self, previous: Option<&Self>) -> usize {
        use super::open_cache::allocated;
        let readings = match &self.readings {
            FileReadings::Packed(rows) => rows.kept_bytes(),
            FileReadings::Loss { .. } => 0,
            FileReadings::Seconds {
                ticks,
                reading_ticks,
                seconds,
            } => allocated(ticks)
                .strict_add(reading_ticks.kept_bytes())
                .strict_add(seconds.kept_bytes()),
            FileReadings::Spans {
                point_indexes,
                summaries,
            } => allocated(point_indexes).strict_add(allocated(summaries)),
        };
        [
            size_of::<Self>(),
            readings,
            self.keys.kept_after(previous.map(|file| &file.keys)),
            allocated(&self.points),
            allocated(&self.starts),
            self.whole.kept_bytes(),
            self.origin.as_ref().map_or(0, Origin::kept_bytes),
        ]
        .into_iter()
        .fold(0, usize::strict_add)
    }

    /// Build one point per wall second for the owners in `ranking`. The minute's
    /// `tables` supply the run, part and ticks. Each reading pairs the owner's index
    /// in `keys` and the tick index with that owner's observation for the tick. Where the
    /// question asks about some of the seconds, an owner without a reading in them is left out,
    /// since a build starts tens of thousands of processes in a minute and few in each second.
    /// Refuses seconds whose totals pass a `u64`, and an owner whose sum over the file passes an
    /// `i64`, which only files a hand or a fault made reach.
    fn seconds(
        ranking: Ranking<'_>,
        mut keys: Vec<(KeyKind, Vec<u8>)>,
        tables: &OpenTables,
        mut readings: Vec<(u32, u32, Observed)>,
        (kept_from, offset_ns): (u64, i64),
    ) -> Result<Self, ReadError> {
        if !ranking.question.takes_every_second() {
            seconds_owners_read(&mut keys, &mut readings);
        }
        let (run, part, ticks) = (tables.run, tables.part, &tables.ticks);
        let start = minute_seconds(tables.wall_minute).start;
        let mut totals = BTreeMap::new();
        let retained =
            |tick: &&Tick| crate::retention::stamp_of(offset_ns, tick.continuous_ns) >= kept_from;
        for tick in ticks.iter().filter(retained) {
            // A run's first tick, and the tick after a missed one, have no elapsed time, which
            // adds none to a counter's denominator.
            let elapsed_ns = tick.elapsed_ns.unwrap_or_default();
            let second = tick.wall_ns / SECOND_NS; // floors to the second it was taken in
            totals
                .entry(second)
                .or_insert_with(SpanTotals::default)
                .add(SpanTotals {
                    seconds: 1,
                    elapsed_ns,
                })?;
        }
        let points = file_points(totals);
        let file_ticks: Vec<FileTick> = ticks
            .iter()
            .filter(retained)
            .map(|tick| FileTick {
                point_index: u32_from_usize(file_point_index(&points, tick.wall_ns / SECOND_NS)),
                elapsed_ns: tick.elapsed_ns,
                name: read_apps_name(start, part, tick),
            })
            .collect();
        if file_ticks.len() != ticks.len() {
            seconds_retained(&mut readings, ticks.iter().map(|tick| retained(&tick)));
        }
        let starts = owner_starts(readings.iter().map(|&(owner, ..)| owner), keys.len());
        let readings = seconds_ordered(&readings, &starts, &file_ticks);
        let readings = FileReadings::Seconds {
            reading_ticks: ReadingTicks::new(&readings, &starts),
            seconds: seconds::Seconds::new(&readings),
            ticks: file_ticks,
        };
        let mut owners = Self::of(ranking, keys, (points, starts, readings), Some((run, part)))?;
        owners.origin = Some(Origin {
            start,
            runs: Arc::new([run]),
        });
        Ok(owners)
    }

    /// The owners `keys` under `ranking` in the ticks of `tables`, each of which read all of them.
    /// `sums` say what an owner did in a tick, each by its index.
    pub(super) fn told(
        ranking: Ranking<'_>,
        keys: Vec<(KeyKind, Vec<u8>)>,
        tables: &OpenTables,
        sums: impl Iterator<Item = (u32, u32, i64)>,
    ) -> Result<Self, ReadError> {
        let readings = sums.map(|(owner, tick, known_sum)| {
            let second = AppSecond {
                known_sum,
                known: 1,
                unknown: 0,
            };
            let observed = Observed {
                second,
                ..Observed::default()
            };
            (owner, tick, observed)
        });
        Self::seconds(ranking, keys, tables, readings.collect(), (0, 0))
    }

    /// Folds the seconds of a minute into the spans of `level`, which a read packs and keeps.
    pub(super) fn reduce(&mut self, level: Level) -> Result<(), ReadError> {
        if self.has_ticks() {
            *self = Self::over(&[self], level)?;
        }
        Ok(())
    }

    /// Build one point per span for the owners in `ranking`. The first wall second
    /// identifies a span in `totals`. Each reading gives the owner's index in `keys`,
    /// the first wall second and that owner's summary for the span.
    /// Refuses an owner withheld for longer than its span holds, a counter's elapsed time or a
    /// gauge's seconds, and an owner whose sum over the file passes an `i64`, which only files a
    /// hand or a fault made hold. Owners within their points stay within the sum of any points,
    /// so a ranking and a chart take the withheld time from the time a range holds without a
    /// check that could fail.
    pub(super) fn spans(
        ranking: Ranking<'_>,
        keys: Vec<(KeyKind, Vec<u8>)>,
        mut totals: BTreeMap<u64, SpanTotals>,
        readings: Vec<(u32, u64, AppSummary)>,
    ) -> Result<Self, ReadError> {
        let kind = ranking.kind();
        for &(_, second, _) in &readings {
            totals.entry(second).or_default();
        }
        let points = file_points(totals);
        let mut readings: Vec<(u32, u32, AppSummary)> = readings
            .into_iter()
            .map(|(owner, second, summary)| {
                let point_index = u32_from_usize(file_point_index(&points, second));
                (owner, point_index, summary)
            })
            .collect();
        // A stable sort, so two summaries of one owner and span merge in the order the file gave
        // them.
        readings.sort_by_key(|&(owner, point_index, _)| (owner, point_index));
        // Merged in place, since an hour's readings take tens of megabytes.
        let mut merged = 0;
        for index in 0..readings.len() {
            let (owner, point_index, summary) = readings[index];
            if let Some(last) = readings[..merged].last_mut()
                && (last.0, last.1) == (owner, point_index)
            {
                last.2.merge(kind, &summary)?;
                continue;
            }
            readings[merged] = (owner, point_index, summary);
            merged = merged.strict_add(1);
        }
        readings.truncate(merged);
        let starts = owner_starts(readings.iter().map(|&(owner, ..)| owner), keys.len());
        let point_indexes = readings
            .iter()
            .map(|&(_, point_index, _)| point_index)
            .collect();
        // The list itself becomes the summaries, since a copy of an hour's would double them.
        let summaries = readings.into_iter().map(|(.., summary)| summary).collect();
        let readings = FileReadings::Spans {
            point_indexes,
            summaries,
        };
        Self::of(ranking, keys, (points, starts, readings), None)
    }

    /// The owners `ranking` asks, whose keys are `keys`, whose points are `points` and whose
    /// readings are `readings`, each owner's starting at its place in `starts`, of the run and part
    /// `run_part`, with each owner's summary over the file and the readings of each point together.
    /// Refuses an owner whose sum over the file passes an `i64`.
    fn of(
        ranking: Ranking<'_>,
        keys: Vec<(KeyKind, Vec<u8>)>,
        (points, starts, readings): (Vec<FilePoint>, Vec<u32>, FileReadings),
        run_part: Option<([u8; 16], u32)>,
    ) -> Result<Self, ReadError> {
        assert_eq!(starts.len(), keys.len().strict_add(1));
        let mut file = Self {
            question: Arc::clone(ranking.question),
            measure: ranking.measure,
            keys: packed::Keys::Owned(keys),
            points,
            starts,
            readings,
            whole: Whole::none(),
            run_part,
            origin: None,
        };
        let kind = ranking.kind();
        let all = 0..file.points.len();
        let mut owners_totals = vec![OwnersTotal::default(); file.points.len()];
        let mut whole = Vec::with_capacity(file.keys.len());
        for owner in 0..file.keys.len() {
            let mut summary: Option<AppSummary> = None;
            file.owner_readings(owner, all.clone(), None, |point_index, reading| {
                if run_part.is_none() {
                    check_span(kind, file.points[point_index].totals, reading)?;
                }
                owners_totals[point_index].add(reading)?;
                summary.get_or_insert_default().merge(kind, reading)
            })?;
            whole.push(summary);
        }
        for (point, owners_total) in file.points.iter_mut().zip(owners_totals) {
            point.owners_total = owners_total;
        }
        file.whole = Whole::of(&whole)?;
        Ok(file)
    }

    /// Record a refused source or a dropped process separately from the owners
    /// that survived. Counting it per member would multiply one loss by the number of Apps.
    pub(super) fn loss(
        ranking: Ranking<'_>,
        second: u64,
        name: Option<&ReadingName>,
        losses: &Losses,
    ) -> Self {
        Self {
            question: Arc::clone(ranking.question),
            measure: ranking.measure,
            keys: packed::Keys::Owned(Vec::new()),
            points: Vec::new(),
            starts: vec![0],
            readings: FileReadings::Loss {
                second,
                tick: name.map(|held| held.tick),
                losses: *losses,
            },
            whole: Whole::none(),
            run_part: name.map(|held| (held.run, held.part)),
            origin: None,
        }
    }

    /// Whether these are the owners `ranking` asks.
    pub(super) fn holds(&self, ranking: Ranking<'_>) -> bool {
        self.ranking() == ranking
    }

    fn ranking(&self) -> Ranking<'_> {
        Ranking {
            question: &self.question,
            measure: self.measure,
        }
    }

    /// Names the readings of these, which are of the file `origin` is of.
    pub(super) fn named(self, origin: &Origin) -> Self {
        Self {
            origin: Some(origin.clone()),
            ..self
        }
    }

    /// Whether a read for `ranking` can read on from these, which an open file's first ticks gave
    /// for a question that may ask of other measures too.
    pub(super) fn reads_on(&self, ranking: Ranking<'_>) -> bool {
        self.measure == ranking.measure && self.question.groups_alike(ranking.question)
    }

    /// Whether what started a process decides which of these it counts for.
    pub(super) fn asks_starters(&self) -> bool {
        self.question.asks_starters()
    }

    /// These as the owners `ranking` asks, which it can read on from.
    pub(super) fn asked_as(self: Arc<Self>, ranking: Ranking<'_>) -> Arc<Self> {
        assert!(self.reads_on(ranking));
        if self.holds(ranking) {
            return self;
        }

        Arc::new(Self {
            question: Arc::clone(ranking.question),
            ..Self::clone(&self)
        })
    }

    /// Whether these are owners `question` asks, under any of its measures.
    pub(super) fn answers(&self, question: &Arc<Question>) -> bool {
        self.question == *question
    }

    /// What was lost, the wall second and the tick it was of and the measure it was lost to, none
    /// where these are owners.
    pub(super) fn lost(&self) -> Option<(usize, u64, Option<u64>, &Losses)> {
        match &self.readings {
            FileReadings::Loss {
                second,
                tick,
                losses,
            } => Some((self.measure, *second, *tick, losses)),
            FileReadings::Seconds { .. } | FileReadings::Spans { .. } | FileReadings::Packed(_) => {
                None
            }
        }
    }

    /// Whether these hold a point or a loss at wall second `second` or after it.
    pub(super) fn reaches(&self, second: u64) -> bool {
        match &self.readings {
            FileReadings::Loss { second: lost, .. } => *lost >= second,
            FileReadings::Seconds { .. } | FileReadings::Spans { .. } | FileReadings::Packed(_) => {
                self.points.last().is_some_and(|last| last.second >= second)
            }
        }
    }

    /// These owners, whose question asks about wall seconds `seconds` alone, as an answer to
    /// `question`, which asks the same of every second. None where they hold none of `seconds`.
    pub(super) fn within(&self, question: &Arc<Question>, seconds: &Range<u64>) -> Option<Self> {
        assert!(question.takes_every_second());
        let taken = self.taken(seconds);
        let readings = match &self.readings {
            FileReadings::Loss {
                second,
                tick,
                losses,
            } => seconds.contains(second).then_some(FileReadings::Loss {
                second: *second,
                tick: *tick,
                losses: *losses,
            }),
            FileReadings::Seconds {
                ticks,
                reading_ticks,
                seconds,
            } => (!taken.is_empty()).then(|| FileReadings::Seconds {
                ticks: ticks.iter().map(|tick| tick.within(&taken)).collect(),
                reading_ticks: reading_ticks.clone(),
                seconds: seconds.clone(),
            }),
            FileReadings::Spans { .. } | FileReadings::Packed(_) => {
                unreachable!("only a read of seconds asks about some of them")
            }
        };
        Some(Self {
            question: Arc::clone(question),
            measure: self.measure,
            keys: packed::Keys::Owned(self.keys.iter().cloned().collect()),
            points: self.points[taken].to_vec(),
            starts: self.starts.clone(),
            readings: readings?,
            whole: self.whole.clone(),
            run_part: self.run_part,
            origin: self.origin.clone(),
        })
    }

    /// Whether the run and part these owners' points are of read the reading `name` names.
    pub(super) fn read(&self, name: &ReadingName) -> bool {
        self.run_part == Some((name.run, name.part))
    }

    /// The indexes of the points that start within wall seconds `seconds`.
    fn taken(&self, seconds: &Range<u64>) -> Range<usize> {
        assert!(seconds.start <= seconds.end);
        let first = self
            .points
            .partition_point(|point| point.second < seconds.start);
        first
            ..self
                .points
                .partition_point(|point| point.second < seconds.end)
    }

    pub(super) fn highs_match(&self, valid: impl Fn(Name) -> bool) -> bool {
        match &self.readings {
            FileReadings::Spans { summaries, .. } => summaries
                .iter()
                .all(|summary| summary.high.is_none_or(|high| valid(high.name))),
            // Owners come packed from an hour or a day file alone, whose pass checks each peak.
            FileReadings::Packed(_) | FileReadings::Seconds { .. } | FileReadings::Loss { .. } => {
                true
            }
        }
    }

    /// One denominator for the whole interval or for the selected tick alone.
    fn add_totals(
        &self,
        taken: &Range<usize>,
        tick: Option<u64>,
        totals: &mut SpanTotals,
    ) -> Result<bool, Refusal> {
        assert!(!taken.is_empty(), "only rank files in the selected span");
        if let Some(held) = tick {
            let FileReadings::Seconds { ticks, .. } = &self.readings else {
                return Ok(false);
            };
            let Some(found) = ticks.iter().find(|entry| {
                entry.name.tick == held && taken.contains(&usize_from_u32(entry.point_index))
            }) else {
                return Ok(false);
            };
            totals.add(SpanTotals {
                seconds: 1,
                elapsed_ns: found.elapsed_ns.unwrap_or_default(),
            })?;
        } else {
            for point in &self.points[taken.clone()] {
                totals.add(point.totals)?;
            }
        }
        Ok(true)
    }

    /// Hands `each` each reading of owner `owner` in the points of indexes `taken`, oldest
    /// first, with its point's index and the owner's summary over it.
    /// Refuses what `each` refuses.
    fn owner_readings(
        &self,
        owner: usize,
        taken: Range<usize>,
        tick: Option<u64>,
        mut each: impl FnMut(usize, &AppSummary) -> Result<(), Refusal>,
    ) -> Result<(), ReadError> {
        let kind = self.ranking().kind();
        let readings =
            usize_from_u32(self.starts[owner])..usize_from_u32(self.starts[owner.strict_add(1)]);
        match &self.readings {
            FileReadings::Packed(rows) => rows.read(readings, taken, each)?,
            FileReadings::Loss { .. } => unreachable!("a lost source names no owner"),
            FileReadings::Seconds {
                ticks,
                reading_ticks,
                seconds,
            } => {
                let point_index_of = |tick: usize| usize_from_u32(ticks[tick].point_index);
                let count = readings.len();
                let first = reading_ticks
                    .count_before(owner, count, |tick| point_index_of(tick) < taken.start);
                let end = reading_ticks
                    .count_before(owner, count, |tick| point_index_of(tick) < taken.end);
                for place in first..end {
                    let file_tick = &ticks[reading_ticks.at(owner, place)];
                    if tick.is_some_and(|held| held != file_tick.name.tick) {
                        continue;
                    }
                    let second = seconds.at(readings.start.strict_add(place));
                    let mut summary = AppSummary::default();
                    second.summary_add(&mut summary, kind, file_tick.elapsed_ns, file_tick.name)?;
                    let point_index = usize_from_u32(file_tick.point_index);
                    each(point_index, &summary)?;
                }
            }
            FileReadings::Spans {
                point_indexes,
                summaries,
            } => {
                let point_indexes_read = &point_indexes[readings.clone()];
                let first = point_indexes_read
                    .partition_point(|&point_index| usize_from_u32(point_index) < taken.start);
                let end = point_indexes_read
                    .partition_point(|&point_index| usize_from_u32(point_index) < taken.end);
                for reading_index in
                    readings.start.strict_add(first)..readings.start.strict_add(end)
                {
                    let point_index = usize_from_u32(point_indexes[reading_index]);
                    each(point_index, &summaries[reading_index])?;
                }
            }
        }
        Ok(())
    }
}

fn check_span(kind: Kind, totals: SpanTotals, summary: &AppSummary) -> Result<(), Refusal> {
    summary.check_evidence()?;
    let held = match kind {
        Kind::Counter => totals.elapsed_ns,
        Kind::Gauge | Kind::Float => totals.seconds,
    };

    if summary.withheld > held {
        return Err(Refusal);
    }

    Ok(())
}

/// The points whose totals `totals` gives by their first wall second, oldest first, each with no
/// reading yet.
fn file_points(totals: BTreeMap<u64, SpanTotals>) -> Vec<FilePoint> {
    totals
        .into_iter()
        .map(|(second, totals)| FilePoint {
            second,
            totals,
            owners_total: OwnersTotal::default(),
        })
        .collect()
}

/// The index in `points` of the point that starts at wall second `second`, which holds one.
fn file_point_index(points: &[FilePoint], second: u64) -> usize {
    let index = points.partition_point(|point| point.second < second);
    assert_eq!(points[index].second, second);
    index
}

/// Keeps of `keys` the owners that have one of `readings`, each reading then naming its owner by
/// its new place.
fn seconds_owners_read(keys: &mut Vec<(KeyKind, Vec<u8>)>, readings: &mut [(u32, u32, Observed)]) {
    let mut read = vec![false; keys.len()];
    for &(owner, ..) in &*readings {
        read[usize_from_u32(owner)] = true;
    }
    let mut next = 0_u32;
    let places: Vec<u32> = (read.iter())
        .map(|&read| {
            let place = next;
            next = next.strict_add(u32::from(read));
            place
        })
        .collect();
    for (owner, ..) in readings {
        *owner = places[usize_from_u32(*owner)];
    }
    let mut read = read.into_iter();
    keys.retain(|_| read.next().is_some_and(|read| read));
}

/// The column indexes the original ticks. Keep its owner rows aligned even
/// when only one of two readings of the same wall second has expired.
fn seconds_retained(
    readings: &mut Vec<(u32, u32, Observed)>,
    retained: impl Iterator<Item = bool>,
) {
    let mut next = 0_u32;
    let indexes: Vec<_> = retained
        .map(|keep| {
            keep.then(|| {
                let index = next;
                next = next.strict_add(1);
                index
            })
        })
        .collect();
    readings.retain_mut(|(_, tick, _)| {
        let Some(index) = indexes[usize_from_u32(*tick)] else {
            return false;
        };
        *tick = index;
        true
    });
}

/// `readings`, each an owner's index, the index in `ticks` of a tick and the owner's second in
/// it, in the order of their owner, then of their tick's point, then of their tick, where `starts`
/// gives where each owner's readings start in that order. Each reading takes its owner's next
/// place in the order they come, so readings that come in the order of their ticks, as a file's
/// ticks name their seconds in order, leave each owner's in order of their points, which its sort
/// then finds in one pass, rather than every reading sorted at once.
fn seconds_ordered(
    readings: &[(u32, u32, Observed)],
    starts: &[u32],
    ticks: &[FileTick],
) -> Vec<(u32, u32, Observed)> {
    let mut next = starts.to_vec();
    let mut ordered = vec![(0, 0, Observed::default()); readings.len()];
    for &reading in readings {
        let place = &mut next[usize_from_u32(reading.0)];
        ordered[usize_from_u32(*place)] = reading;
        *place = place.strict_add(1);
    }

    for owner in starts.windows(2) {
        let owned = &mut ordered[usize_from_u32(owner[0])..usize_from_u32(owner[1])];
        owned.sort_by_key(|&(_, tick_index, _)| {
            (ticks[usize_from_u32(tick_index)].point_index, tick_index)
        });
    }
    ordered
}

/// Where the readings of each of `count` owners start among readings sorted by owner, whose
/// owners are `owners`, then where the last owner's end.
fn owner_starts(owners: impl Iterator<Item = u32>, count: usize) -> Vec<u32> {
    let mut starts = vec![0_u32; count.strict_add(1)];
    for owner in owners {
        let owner = usize_from_u32(owner);
        assert!(owner < count);
        starts[owner.strict_add(1)] = starts[owner.strict_add(1)].strict_add(1);
    }
    for index in 1..starts.len() {
        starts[index] = starts[index].strict_add(starts[index.strict_sub(1)]);
    }
    starts
}

impl RankedOwners {
    /// The owners `ranking` asks of `files`, which may hold other questions' owners too, ranked
    /// over the points that start within wall seconds `seconds`.
    /// Refuses a sum past an `i64`, which only files a hand or a fault made reach.
    pub(super) fn of<'a>(
        ranking: Ranking<'_>,
        files: impl IntoIterator<Item = &'a Arc<FileOwners>>,
        seconds: &Range<u64>,
    ) -> Result<Self, ReadError> {
        Self::select(ranking, [(files, seconds.clone())], None)
    }

    /// The owners `question` groups processes into, ranked under `measure` over all of `stretches`
    /// together, as where a range begins or ends within a span. A second that two of them hold
    /// counts twice.
    ///
    /// # Panics
    ///
    /// Where the points of a stretch were not made to ask `question` under `measure`, or
    /// `stretches` is empty.
    pub fn over(
        question: &Question,
        measure: usize,
        stretches: &[Stretch<'_>],
    ) -> Result<Self, ReadError> {
        let Some(first) = stretches.first() else {
            panic!("owners rank over at least one stretch");
        };
        let ranking = first.points.ranking(question, measure);
        let held = stretches.iter().map(|stretch| {
            // One that was never asked would read as seconds in which nobody ran.
            assert!(stretch.points.asks(question));
            let seconds = stretch.points.read_in(stretch.seconds.clone());
            (stretch.points.owners_held(), seconds)
        });
        Self::select(ranking, held, None)
    }

    /// The named tick alone, even when the clock repeats a second in a single part.
    pub(super) fn at<'a>(
        ranking: Ranking<'_>,
        files: impl IntoIterator<Item = &'a Arc<FileOwners>>,
        name: &ReadingName,
        seconds: &Range<u64>,
    ) -> Result<Self, ReadError> {
        Self::select(ranking, [(files, seconds.clone())], Some(name.tick))
    }

    /// Those of the files of each of `stretches`, over its own wall seconds.
    fn select<'a, Files: IntoIterator<Item = &'a Arc<FileOwners>>>(
        ranking: Ranking<'_>,
        stretches: impl IntoIterator<Item = (Files, Range<u64>)>,
        tick: Option<u64>,
    ) -> Result<Self, ReadError> {
        let kind = ranking.kind();
        let mut totals = SpanTotals::default();
        let mut ranks = Ranks::default();
        let mut losses = Losses::default();
        let files = stretches.into_iter().flat_map(|(files, seconds)| {
            let files = files.into_iter();
            files.map(move |file| (file, seconds.clone()))
        });
        for (file, seconds) in files.filter(|(file, _)| file.holds(ranking)) {
            if let FileReadings::Loss {
                second,
                tick: lost_tick,
                losses: lost,
            } = &file.readings
            {
                if seconds.contains(second) && (tick.is_none() || tick == *lost_tick) {
                    losses.merge(lost)?;
                }
                continue;
            }
            let taken = file.taken(&seconds);
            // A pointer often asks for a single span in a day. Skip every owner of the
            // other files together, after accounting for any lost evidence above.
            if taken.is_empty() || !file.add_totals(&taken, tick, &mut totals)? {
                continue;
            }
            ranks.add(kind, file, (taken, tick))?;
        }
        let mut ranked = ranks.owners;
        of_sort(kind, totals, &mut ranked);
        let mut evidence = losses.total()?;
        for owner in &mut ranked {
            evidence.merge(&owner.summary.evidence)?;
            owner.count_unavailable(&losses.anyone)?;
        }
        Ok(Self {
            kind,
            totals,
            evidence,
            losses: losses.anyone,
            owners: ranked,
        })
    }

    /// What `owner`, one of these owners, read over the range.
    #[must_use]
    pub fn reading(&self, owner: &RankedOwner) -> OwnerReading {
        let kind = self.kind;
        let value = rank_reading(kind, self.totals, &owner.summary)
            .map(|reading| reading_value(kind, reading));
        OwnerReading {
            value,
            sum: owner.summary.sum,
            known: Some(owner.summary.evidence.measured),
            unknown: owner.unavailable,
            evidence: owner.summary.evidence,
        }
    }

    /// The highest `owner`, one of these owners, read in one second of the range, in the measure's
    /// unit, a counter's per second, none where no second read it.
    #[must_use]
    pub fn highest(&self, owner: &RankedOwner) -> Option<f64> {
        let high = owner.summary.high?.reading;
        Some(reading_value(self.kind, high))
    }

    /// The observations behind all owners together, including any without a usable value.
    #[must_use]
    pub fn evidence(&self) -> Evidence {
        self.evidence
    }

    /// The losses that can be any one of these owners', which each owner's own evidence counts.
    #[must_use]
    pub fn losses(&self) -> Evidence {
        self.losses
    }

    /// The nanoseconds the range's seconds took, over which a counter's sum is its change.
    #[must_use]
    pub fn elapsed_ns(&self) -> u64 {
        self.totals.elapsed_ns
    }

    /// How many seconds of the range the files hold, over which a gauge's sum is its mean.
    #[must_use]
    pub fn seconds(&self) -> u64 {
        self.totals.seconds
    }

    /// The owners, highest first.
    #[must_use]
    pub fn ranked(&self) -> &[RankedOwner] {
        &self.owners
    }
}

impl RankedOwner {
    /// Counts this owner's readings that gave no value, and then `anyone`, the losses that can be
    /// any one owner's.
    fn count_unavailable(&mut self, anyone: &Evidence) -> Result<(), ReadError> {
        let counts = &self.summary.evidence;
        self.unavailable = counts
            .missing
            .checked_add(counts.refused)
            .and_then(|total| total.checked_add(counts.dropped))
            .ok_or(Refusal)?;
        self.summary.evidence.merge(anyone)?;
        Ok(())
    }
}

/// What `Points::stretch_means_in` gives of each owner, by its key.
pub type StretchMeans = BTreeMap<(KeyKind, Vec<u8>), f64>;

/// What an owner read in the stretch its readings were last added to, and in its highest one.
struct StretchRead {
    /// The place of the stretch on the clock.
    stretch: u64,
    sum: i64,
    /// Of each second that the files hold of the highest stretch.
    highest: f64,
}

/// The highest mean of each owner `ranking` asks of `files` over one stretch of `stretch_seconds`
/// of wall seconds `seconds`. The files stand in the order of the clock, so the parts of a stretch
/// that two of them hold follow each other. Refuses a sum past an `i64`, which only files a hand or
/// a fault made reach.
pub(super) fn stretch_means_of<'a>(
    ranking: Ranking<'_>,
    files: impl IntoIterator<Item = &'a Arc<FileOwners>>,
    (seconds, stretch_seconds): (&Range<u64>, u64),
) -> Result<StretchMeans, ReadError> {
    assert!(stretch_seconds > 0);
    let files = files.into_iter().filter(|file| file.holds(ranking));
    let files: Vec<&Arc<FileOwners>> = files.collect();
    // Floors to the stretch the point begins in.
    let stretch_of = |point: &FilePoint| point.second.strict_div(stretch_seconds);
    // How many of each stretch's seconds the files hold.
    let mut held = BTreeMap::<u64, u64>::new();
    for file in &files {
        for point in &file.points[file.taken(seconds)] {
            let held = held.entry(stretch_of(point)).or_default();
            *held = held.checked_add(point.totals.seconds).ok_or(Refusal)?;
        }
    }

    let mut places = OwnerPlaces::default();
    let mut reads: Vec<StretchRead> = Vec::new();
    for file in files {
        let taken = file.taken(seconds);
        if taken.is_empty() {
            continue;
        }
        // The stretch of each point taken and the seconds to count of it. A span longer than a
        // stretch may have read all of its sum within one.
        let stretches: Vec<(u64, u64)> = (file.points[taken.clone()].iter())
            .map(stretch_of)
            .map(|stretch| (stretch, held[&stretch].clamp(1, stretch_seconds)))
            .collect();
        for (index, key) in file.keys.iter().enumerate() {
            let mut place = None;
            file.owner_readings(index, taken.clone(), None, |point, summary| {
                let (stretch, read_seconds) = stretches[point.strict_sub(taken.start)];
                let place = *place.get_or_insert_with(|| places.of(key));
                let before = reads.get(place);
                let sum = match before.filter(|before| before.stretch == stretch) {
                    Some(before) => before.sum.checked_add(summary.sum).ok_or(Refusal)?,
                    None => summary.sum,
                };
                let mean = f64_from_i64(sum) / f64_from_u64(read_seconds);
                let read = StretchRead {
                    stretch,
                    sum,
                    highest: before.map_or(mean, |before| before.highest.max(mean)),
                };
                if place == reads.len() {
                    reads.push(read);
                } else {
                    reads[place] = read;
                }
                Ok(())
            })?;
        }
    }
    let owners = places.keys.into_iter().zip(reads);
    Ok(owners
        .map(|(key, read)| (key.clone(), read.highest))
        .collect())
}

/// The owners a ranking adds up while its files are read, each at the place its name has.
#[derive(Default)]
struct Ranks<'a> {
    places: OwnerPlaces<'a>,
    owners: Vec<RankedOwner>,
}

impl<'a> Ranks<'a> {
    /// Adds what each owner of `file` read under its measure of kind `kind` in the points `taken`,
    /// of their tick `tick` alone where it names one.
    fn add(
        &mut self,
        kind: Kind,
        file: &'a FileOwners,
        (taken, tick): (Range<usize>, Option<u64>),
    ) -> Result<(), ReadError> {
        // A file the range holds whole ranks each owner by its summary over the file.
        let whole = tick.is_none() && taken.len() == file.points.len() && !file.whole.is_none();
        for (index, key) in file.keys.iter().enumerate() {
            let mut place = None;
            let mut rank = |summary: &AppSummary| {
                let place = *place.get_or_insert_with(|| self.places.of(key));
                if place == self.owners.len() {
                    self.owners.push(RankedOwner {
                        kind: key.0,
                        key: key.1.clone(),
                        summary: AppSummary::default(),
                        unavailable: 0,
                    });
                }
                self.owners[place].summary.merge(kind, summary)
            };
            if whole {
                if let Some(summary) = file.whole.get(index)? {
                    rank(&summary)?;
                }
            } else {
                file.owner_readings(index, taken.clone(), tick, |_, summary| rank(summary))?;
            }
        }
        Ok(())
    }
}

/// The place of each owner that files name, in the order they were first asked for.
#[derive(Default)]
struct OwnerPlaces<'a> {
    keys: Vec<&'a (KeyKind, Vec<u8>)>,
    places: BTreeMap<&'a (KeyKind, Vec<u8>), usize>,
    /// The place after the last one asked for.
    likely: usize,
}

impl<'a> OwnerPlaces<'a> {
    /// The place of the owner `key`, the next free one where it has none. Files name nearly the
    /// same owners in the same order, and neighbors share the names themselves, so all but a few
    /// stand at the likely place and need no search.
    fn of(&mut self, key: &'a (KeyKind, Vec<u8>)) -> usize {
        let held = self.keys.get(self.likely);
        let place = if held.is_some_and(|held| std::ptr::eq(*held, key) || *held == key) {
            self.likely
        } else {
            let next = self.keys.len();
            let place = *self.places.entry(key).or_insert(next);
            if place == next {
                self.keys.push(key);
            }
            place
        };
        self.likely = place.strict_add(1);
        place
    }
}

/// Orders `ranked`, owners of a measure of kind `kind` over seconds whose totals are `totals`, by
/// what ranks them, highest first, then by key, and an owner with nothing to rank it last.
fn of_sort(kind: Kind, totals: SpanTotals, ranked: &mut [RankedOwner]) {
    ranked.sort_by(|left, right| {
        let left_rank = rank_reading(kind, totals, &left.summary);
        let right_rank = rank_reading(kind, totals, &right.summary);
        let order = match (left_rank, right_rank) {
            (Some(left), Some(right)) => Reading::compare(kind, right, left),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        order.then_with(|| (left.kind, &left.key).cmp(&(right.kind, &right.key)))
    });
}

/// A reading of a measure of kind `kind` in the measure's unit, a counter's per second.
fn reading_value(kind: Kind, reading: Reading) -> f64 {
    match kind {
        Kind::Counter => f64_from_i64(reading.value) * 1e9 / f64_from_u64(reading.elapsed),
        Kind::Gauge | Kind::Float => f64_from_i64(reading.value),
    }
}

/// What ranks an owner whose summary over a range whose totals are `totals` is `summary`, under a
/// measure of kind `kind` (decision 9): a counter's mean, its sum over the range's elapsed time
/// less the time the range withheld it in, none where that is all of it; and a gauge's highest
/// reading.
fn rank_reading(kind: Kind, totals: SpanTotals, summary: &AppSummary) -> Option<Reading> {
    let high = summary.high?;
    match kind {
        Kind::Counter => {
            let known_ns = totals.elapsed_ns.strict_sub(summary.withheld);
            (known_ns > 0).then_some(Reading {
                value: summary.sum,
                elapsed: known_ns,
            })
        }
        Kind::Gauge | Kind::Float => Some(high.reading),
    }
}

/// `owners`, kept to be shared by the read and its cache, or none where the file's columns of
/// them failed their checks or withheld an owner for longer than a point holds, which adds none
/// of them to the read, as a chart draws a failed column's seconds as a gap.
pub(super) fn owners_kept(
    owners: Result<Arc<FileOwners>, ReadError>,
) -> Result<Option<Arc<FileOwners>>, ReadError> {
    match owners {
        Ok(owners) => Ok(Some(owners)),
        Err(ReadError::Refused) => Ok(None),
        Err(error) => Err(error),
    }
}

impl FileDecoder {
    /// The owners `owners`, which `ranking` ranks, of the minute file `file`, which `self.minute`
    /// last read and whose ticks `self.decoded` holds, each second a point, from its column of each
    /// process group's seconds: an App's second is the sum of its groups' seconds, since each
    /// member of an App is a member of exactly one of its groups, and of an App's groups, or of the
    /// App read alone, only its groups' rows are summed.
    pub(super) fn read_owners_minute(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (ranking, owners): (Ranking<'_>, &MinuteOwners),
        kept_from: u64,
    ) -> Result<FileOwners, ReadError> {
        self.read_owners_minute_sums(file, ranking.measure, owners)?;
        let tables = &self.decoded.tables;
        let count = owners.keys.len();
        let readings = read_owners_minute_readings(&self.sums, count, tables.ticks.len());
        FileOwners::seconds(
            ranking,
            owners.keys.iter().cloned().collect(),
            tables,
            readings,
            (kept_from, tables.retention_offset_ns),
        )
    }

    /// The same owners, each span of `level` that holds a second a point, packed as they are added
    /// up.
    pub(super) fn read_owners_minute_spans(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (ranking, owners): (Ranking<'_>, &MinuteOwners),
        level: Level,
    ) -> Result<FileOwners, ReadError> {
        self.read_owners_minute_sums(file, ranking.measure, owners)?;
        let tables = &self.decoded.tables;
        let kind = ranking.kind();
        let minute = minute_seconds(tables.wall_minute);
        let (totals, ticks) = read_owners_minute_ticks(tables, level)?;

        let left_out = (owners.keys.iter()).map(|key| ranking.question.leaves_out(key));
        let mut packing = Packing::new(
            kind,
            (minute.start, level, &totals),
            (level, &minute),
            left_out.collect(),
        )?;
        let mut spans: Vec<Option<AppSummary>> = vec![None; totals.len()];
        for (owner, seconds) in self.sums.chunks(ticks.len()).enumerate() {
            for (one, tick) in seconds.iter().zip(&ticks) {
                if one.has_member() {
                    let summary = spans[tick.span].get_or_insert_default();
                    one.summary_add(summary, kind, tick.elapsed_ns, tick.name)?;
                }
            }
            for (span, summary) in spans.iter_mut().enumerate() {
                if let Some(summary) = summary.take() {
                    // The name is of the tick it was just read in.
                    packing.add(owner, span, &summary, &|_| true)?;
                }
            }
        }
        let origin = Origin {
            start: minute.start,
            runs: Arc::new([tables.run]),
        };
        Ok(packing.finish(ranking, owners.keys.clone())?.named(&origin))
    }

    /// Reads into `self.sums` what each of `owners` read under measure `measure` in each second of
    /// the minute file `file`, one with no member where it had none.
    fn read_owners_minute_sums(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        measure: usize,
        owners: &MinuteOwners,
    ) -> Result<(), ReadError> {
        let header = self.minute.header();
        let tables = &self.decoded.tables;
        assert_eq!(header.wall_minute, tables.wall_minute);
        assert_eq!(header.part, tables.part);

        let seconds = tables.ticks.len();
        let sums = &mut self.sums;
        sums.clear();
        sums.resize(owners.keys.len().strict_mul(seconds), Observed::default());
        let summed = &owners.summed;
        let (rows, measured) = (summed.rows.clone(), (measure, owners.groups));
        (self.minute).group_seconds_each(file, measured, rows, |group, tick, one| {
            let row = group.strict_sub(summed.rows.start);
            let owner = usize_from_u32(summed.owner_of[row]);
            sums[owner.strict_mul(seconds).strict_add(tick)].add(one)
        })
    }
}

/// Where a tick of a minute stands among its spans.
struct SpanTick {
    /// The index of the span that holds it.
    span: usize,
    elapsed_ns: Option<u64>,
    name: Name,
}

/// The totals of each span of `level` of the minute of `tables`, none in one with no tick, and
/// where each of its ticks stands among them.
fn read_owners_minute_ticks(
    tables: &OpenTables,
    level: Level,
) -> Result<(Vec<SpanTotals>, Vec<SpanTick>), ReadError> {
    let start = minute_seconds(tables.wall_minute).start;
    let width = level.span_seconds();
    let spans = MINUTE_SECONDS.strict_div(width);
    assert_eq!(spans.strict_mul(width), MINUTE_SECONDS);
    let mut totals = vec![SpanTotals::default(); usize_from_u64(spans)];
    let mut ticks = Vec::with_capacity(tables.ticks.len());
    for tick in &tables.ticks {
        let name = read_apps_name(start, tables.part, tick);
        let span = usize_from_u64(u64::from(name.offset).strict_div(width)); // floors to its span
        totals[span].add(SpanTotals {
            seconds: 1,
            elapsed_ns: tick.elapsed_ns.unwrap_or_default(),
        })?;
        ticks.push(SpanTick {
            span,
            elapsed_ns: tick.elapsed_ns,
            name,
        });
    }
    Ok((totals, ticks))
}

/// The names of a minute file's Apps and of its process groups, read once for all its measures.
pub(super) struct MinuteNames {
    apps: Vec<(KeyKind, Vec<u8>)>,
    /// Each group's App, by its index in `apps`, and its executable's name.
    groups: Vec<(u32, Vec<u8>)>,
}

/// The owners a question asks of a minute file, each the sum of some of its process groups.
pub(super) struct MinuteOwners {
    keys: packed::Keys,
    summed: GroupsSummed,
    /// How many process groups the file has.
    groups: usize,
}

impl MinuteNames {
    pub(super) fn read(
        minute: &mut MinuteFile,
        file: &(impl ReadAt + ?Sized),
    ) -> Result<Self, ReadError> {
        let apps = minute.apps(file)?;
        let groups = minute.groups(file, apps.len())?;
        Ok(Self { apps, groups })
    }

    pub(super) fn owners(&self, asked: Owners<'_>) -> Result<MinuteOwners, ReadError> {
        let Self { apps, groups } = self;
        // An App's seconds are the sums of its groups' seconds, so every owner takes the groups.
        let summed = read_owners_minute_summed(apps, groups, asked)?;
        let AskedRows { keys, .. } = owners_asked(apps.clone(), asked, |_| Ok(groups.clone()))?;
        Ok(MinuteOwners {
            keys: packed::Keys::shared(keys),
            summed,
            groups: groups.len(),
        })
    }
}

/// The process groups' rows a read of a minute's owners sums into each owner's seconds, and the
/// index among the owners read of the owner each row's group sums into, in the order of the rows.
struct GroupsSummed {
    rows: Range<usize>,
    owner_of: Vec<u32>,
}

/// The rows of `groups`, each an App's index in `apps` and an executable's name, that the owners
/// `asked` sum, and the owner each sums into: every group into its App where every App is asked,
/// the App's groups into it where one App is asked alone, and each of an App's groups into itself
/// where its groups are asked, which takes each group's seconds as they are, since a group has no
/// second without a member, and each into its program where every program is asked.
fn read_owners_minute_summed(
    apps: &[(KeyKind, Vec<u8>)],
    groups: &[(u32, Vec<u8>)],
    asked: Owners<'_>,
) -> Result<GroupsSummed, ReadError> {
    match asked {
        Owners::Apps => Ok(GroupsSummed {
            rows: 0..groups.len(),
            owner_of: groups.iter().map(|&(app, _)| app).collect(),
        }),
        Owners::App(app) => {
            let rows = app_group_rows(apps, groups, app)?;
            Ok(GroupsSummed {
                owner_of: vec![0; rows.len()],
                rows,
            })
        }
        Owners::GroupsOf(app) => {
            let rows = app_group_rows(apps, groups, app)?;
            Ok(GroupsSummed {
                owner_of: (0..rows.len()).map(u32_from_usize).collect(),
                rows,
            })
        }
        Owners::Programs => Ok(GroupsSummed {
            rows: 0..groups.len(),
            owner_of: Programs::of(apps, groups).owner_of,
        }),
    }
}

/// The readings of the seconds `sums` of `owners` owners, owner by owner, each of `seconds`
/// seconds, as the owner's index, the tick's index and the second, leaving out each second no
/// member held.
fn read_owners_minute_readings(
    sums: &[Observed],
    owners: usize,
    seconds: usize,
) -> Vec<(u32, u32, Observed)> {
    assert_eq!(sums.len(), owners.strict_mul(seconds));
    let mut readings = Vec::new();
    for owner in 0..owners {
        for tick_index in 0..seconds {
            let one = sums[owner.strict_mul(seconds).strict_add(tick_index)];
            if one.has_member() {
                readings.push((u32_from_usize(owner), u32_from_usize(tick_index), one));
            }
        }
    }
    readings
}

/// The owners a read asks of a file, as rows of the file's owners of their kind.
struct AskedRows {
    /// Each owner's key, in the order of the rows.
    keys: Vec<(KeyKind, Vec<u8>)>,
    rows: Range<usize>,
}

/// The owners `owners` of a file whose Apps are `apps`: the Apps, an App alone, or an App's
/// process groups, which `groups` reads given the count of Apps, each an App's index and an
/// executable's name. The rows of the programs are every process group's, so several may count for
/// one key.
fn owners_asked(
    apps: Vec<(KeyKind, Vec<u8>)>,
    owners: Owners<'_>,
    groups: impl FnOnce(usize) -> Result<Vec<(u32, Vec<u8>)>, ReadError>,
) -> Result<AskedRows, ReadError> {
    let kept = apps.len();
    let app = match owners {
        Owners::Apps => {
            return Ok(AskedRows {
                keys: apps,
                rows: 0..kept,
            });
        }
        Owners::App(app) => {
            let rows = match apps.iter().position(|key| key == app) {
                Some(index) => index..index.strict_add(1),
                None => 0..0,
            };
            return Ok(AskedRows {
                keys: apps[rows.clone()].to_vec(),
                rows,
            });
        }
        Owners::Programs => {
            let groups = groups(kept)?;
            return Ok(AskedRows {
                keys: Programs::of(&apps, &groups).keys,
                rows: 0..groups.len(),
            });
        }
        Owners::GroupsOf(app) => app,
    };
    let groups = groups(kept)?;
    let rows = app_group_rows(&apps, &groups, app)?;
    let keys = groups[rows.clone()]
        .iter()
        .map(|(_, name)| owners_asked_group_key(app.0, name))
        .collect();
    Ok(AskedRows { keys, rows })
}

/// The rows of `groups`, each an App's index in `apps` and an executable's name, that are the
/// process groups of App `app`, none where `apps` lacks it.
/// Refuses more than one group of the ungrouped App, which only a damaged file holds.
fn app_group_rows(
    apps: &[(KeyKind, Vec<u8>)],
    groups: &[(u32, Vec<u8>)],
    app: &(KeyKind, Vec<u8>),
) -> Result<Range<usize>, ReadError> {
    let rows = match apps.iter().position(|key| key == app) {
        // Both decoders refuse a group table out of order by App, so an App's groups are one run
        // of its rows.
        Some(index) => {
            let index = u32_from_usize(index);
            let start = groups.partition_point(|(owner, _)| *owner < index);
            start..groups.partition_point(|(owner, _)| *owner <= index)
        }
        None => 0..0,
    };
    // The recording gives the ungrouped App one process group, so a file that gives it more is
    // damaged, and each of them would take the one ungrouped key.
    if app.0 == KeyKind::Ungrouped && 1 < rows.len() {
        return Err(ReadError::Refused);
    }
    Ok(rows)
}

/// The key of a process group of an App whose key is of kind `app`, its executable's name
/// `name`: an executable's key, or the ungrouped App's one group's, which names no executable.
fn owners_asked_group_key(app: KeyKind, name: &[u8]) -> (KeyKind, Vec<u8>) {
    match app {
        KeyKind::Ungrouped => (KeyKind::Ungrouped, Vec::new()),
        KeyKind::Bundle | KeyKind::Executable => (KeyKind::Executable, name.to_vec()),
        KeyKind::Process | KeyKind::Started => {
            unreachable!("an App's key names one App and no process")
        }
    }
}

/// The first wall second of span `span` of a file whose first wall second is `start` and whose
/// spans are of `level`.
fn read_apps_span_start(start: u64, level: Level, span: usize) -> u64 {
    start.strict_add(level.span_seconds().strict_mul(u64_from_usize(span)))
}

/// The name of the reading of tick `tick` of part `part`, in a file whose first wall second is
/// `start`, which orders as the readings of the file do.
fn read_apps_name(start: u64, part: u32, tick: &Tick) -> Name {
    let wall_second = tick.wall_ns / SECOND_NS; // floors to the second it was taken in
    // Both decoders refuse a tick outside its file's minute.
    assert!(wall_second.strict_sub(start) < 60);
    Name {
        offset: u32_from_u64(wall_second.strict_sub(start)),
        run: 0,
        part,
        tick: tick.tick,
    }
}
