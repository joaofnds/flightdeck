//! The owners a chart draws, the Apps or one App's process groups, ranked by their readings over
//! the chart's range (docs/recording-format.md, Apps are grouped in one place). The read of a
//! page's lines decodes each file's owners in the step that decodes its lines, so the page opens
//! each file once (decision 6), and the ranking and the drawn owners' points come from those
//! owners in memory.
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::Range;
use std::sync::Arc;

use super::{Reader, ReadingName, SECOND_NS, minute_seconds};
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::convert::{
    f64_from_i64, f64_from_u64, u32_from_u64, u32_from_usize, u64_from_usize, usize_from_u32,
};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::{SECOND_MEASURES, SPANS, SpanTotals, member_add};
use crate::period::PeriodFile;
use crate::second::Tick;
use crate::summary::{AppSecond, AppSummary, MEASURES, Name, Reading};
use crate::{ReadError, Refusal};

mod points;

pub use points::{OwnerLine, OwnerPoints};

/// The owners of a range ranked under one measure, each with its summary over the range.
pub struct RankedOwners {
    measure: usize,
    /// The totals of the range's points.
    totals: SpanTotals,
    owners: Vec<RankedOwner>,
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
    /// The owner's processes whose value the readings knew, over the range's seconds, none where
    /// the files keep no count of them, as their summaries of spans do not.
    pub known: Option<u64>,
    /// The owner's processes whose value the readings did not know, over the range's seconds.
    pub unknown: u64,
}

/// An owner of a range, and its summary over the range, which ranks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedOwner {
    pub kind: KeyKind,
    pub key: Vec<u8>,
    summary: AppSummary,
    /// Its processes whose value the readings knew, over the range's seconds, none where a point
    /// of the range keeps no count.
    known: Option<u64>,
}

/// The Apps of one file under one measure, or one App's process groups: each owner's summary over
/// each point of the file, a second or a span, and the totals of each point's seconds. A read
/// keeps it with the file's lines, so a later read of the same sealed file takes it rather than
/// read the file again.
pub(super) struct FileOwners {
    measure: usize,
    /// The key of the App whose process groups these owners are, none where they are the Apps.
    groups_of: Option<(KeyKind, Vec<u8>)>,
    /// Each owner's key: an App's, or a process group's, its executable's name as an executable's
    /// key, and the ungrouped App's one group an ungrouped key.
    keys: Vec<(KeyKind, Vec<u8>)>,
    /// Each point by its first wall second.
    points: BTreeMap<u64, FilePoint>,
    /// The run and part whose ticks the points are, each a second, none where they are spans,
    /// which no ranking of one reading takes.
    run_part: Option<([u8; 16], u32)>,
}

/// One point of a file's owners.
struct FilePoint {
    totals: SpanTotals,
    /// Each owner's summary over the point, in the order of the file's keys, none where the owner
    /// had no member in it.
    owners: Vec<Option<AppSummary>>,
    /// Each owner's processes whose value was known, over the point's seconds, in the order of
    /// `owners`: kept for a point of seconds, and none for a span the files summarized, since a
    /// summary keeps no count of them.
    known: Option<Vec<u64>>,
}

impl FileOwners {
    /// The Apps whose keys are `keys`, under measure `measure`, before any point.
    fn new(measure: usize, keys: Vec<(KeyKind, Vec<u8>)>) -> Self {
        Self::of((measure, Owners::Apps), keys)
    }

    /// The owners `owners` whose keys are `keys`, under measure `measure`, before any point.
    fn of((measure, owners): OwnerMeasure<'_>, keys: Vec<(KeyKind, Vec<u8>)>) -> Self {
        let groups_of = match owners {
            Owners::Apps => None,
            Owners::GroupsOf(app) => Some(app.clone()),
        };
        Self {
            measure,
            groups_of,
            keys,
            points: BTreeMap::new(),
            run_part: None,
        }
    }

    /// Whether these are the owners `owners` under measure `measure`.
    fn holds(&self, (measure, owners): OwnerMeasure<'_>) -> bool {
        let held = match &self.groups_of {
            None => Owners::Apps,
            Some(app) => Owners::GroupsOf(app),
        };
        self.measure == measure && held == owners
    }

    /// Whether the run and part these owners' points are of read the reading `name` names.
    pub(super) fn read(&self, name: &ReadingName) -> bool {
        self.run_part == Some((name.run, name.part))
    }

    /// The points that start within wall seconds `seconds`, oldest first.
    fn taken(&self, seconds: &Range<u64>) -> impl Iterator<Item = (u64, &FilePoint)> {
        self.points
            .range(seconds.clone())
            .map(|(&second, point)| (second, point))
    }

    /// The first wall second of each point that starts within wall seconds `seconds`, oldest
    /// first.
    pub(super) fn starts(&self, seconds: &Range<u64>) -> impl Iterator<Item = u64> {
        self.taken(seconds).map(|(second, _)| second)
    }

    /// The point that starts at wall second `second`.
    fn point(&mut self, second: u64) -> &mut FilePoint {
        let count = self.keys.len();
        self.points.entry(second).or_insert_with(|| FilePoint {
            totals: SpanTotals::default(),
            owners: vec![None; count],
            known: None,
        })
    }

    /// The owners, refused where one was withheld for longer than a point holds, a counter's
    /// elapsed time or a gauge's seconds, which only a file a hand or a fault made holds. Owners
    /// within their points stay within the sum of any points, so a ranking and a chart take the
    /// withheld time from the time a range holds without a check that could fail.
    fn within_points(self) -> Result<Self, ReadError> {
        let kind = MEASURES[self.measure].kind;
        let within = self.points.values().all(|point| {
            let held = match kind {
                Kind::Counter => point.totals.elapsed_ns,
                Kind::Gauge | Kind::Float => point.totals.seconds,
            };
            point
                .owners
                .iter()
                .flatten()
                .all(|summary| summary.withheld <= held)
        });
        if within {
            Ok(self)
        } else {
            Err(ReadError::Refused)
        }
    }

    /// Takes in the totals of the point that starts at wall second `second`.
    fn totals_add(&mut self, second: u64, totals: SpanTotals) -> Result<(), Refusal> {
        self.point(second).totals.add(totals)
    }

    /// Takes in owner `owner`'s summary over the span that starts at wall second `second`.
    fn merge_span(
        &mut self,
        owner: usize,
        second: u64,
        summary: &AppSummary,
    ) -> Result<(), Refusal> {
        let kind = MEASURES[self.measure].kind;
        self.point(second).owners[owner]
            .get_or_insert_default()
            .merge(kind, summary)
    }

    /// Takes in second `one` of owner `owner`, of tick `tick`, its reading named `name`.
    fn add(
        &mut self,
        owner: usize,
        one: AppSecond,
        tick: &Tick,
        name: Name,
    ) -> Result<(), Refusal> {
        let kind = MEASURES[self.measure].kind;
        let second = tick.wall_ns / SECOND_NS; // floors to the second it was taken in
        let count = self.keys.len();
        let point = self.point(second);
        let known = &mut point.known.get_or_insert_with(|| vec![0; count])[owner];
        *known = known.strict_add(u64::from(one.known));
        point.owners[owner]
            .get_or_insert_default()
            .add(kind, one, tick.elapsed_ns, name)
    }
}

impl RankedOwners {
    /// The owners under measure `measure` of `files`, which may hold other measures' owners and
    /// other kinds of owner too, ranked over the points that start within wall seconds `seconds`:
    /// the owners `owners`.
    /// Refuses a sum past an `i64`, which only files a hand or a fault made reach.
    pub(super) fn of<'a>(
        (measure, owners): OwnerMeasure<'_>,
        files: impl IntoIterator<Item = &'a Arc<FileOwners>>,
        seconds: &Range<u64>,
    ) -> Result<Self, ReadError> {
        let kind = MEASURES[measure].kind;
        let mut totals = SpanTotals::default();
        let mut ranked: Vec<RankedOwner> = Vec::new();
        let mut places = BTreeMap::new();
        for file in files
            .into_iter()
            .filter(|file| file.holds((measure, owners)))
        {
            // Each of the file's owners' place in `ranked`, once it had a member in a point taken.
            let mut file_places = vec![None; file.keys.len()];
            for (_, point) in file.taken(seconds) {
                totals.add(point.totals)?;
                for (index, summary) in point.owners.iter().enumerate() {
                    let Some(summary) = summary else {
                        continue;
                    };
                    let place = *file_places[index].get_or_insert_with(|| {
                        of_place(&mut ranked, &mut places, &file.keys[index])
                    });
                    let owner = &mut ranked[place];
                    owner.summary.merge(kind, summary)?;
                    owner.known = owner
                        .known
                        .zip(point.known.as_ref())
                        .map(|(known, point)| known.strict_add(point[index]));
                }
            }
        }
        of_sort(kind, totals, &mut ranked);
        Ok(Self {
            measure,
            totals,
            owners: ranked,
        })
    }

    /// What `owner`, one of these owners, read over the range.
    #[must_use]
    pub fn reading(&self, owner: &RankedOwner) -> OwnerReading {
        let kind = MEASURES[self.measure].kind;
        let value = rank_reading(kind, self.totals, &owner.summary).map(|reading| match kind {
            Kind::Counter => f64_from_i64(reading.value) * 1e9 / f64_from_u64(reading.elapsed),
            Kind::Gauge | Kind::Float => f64_from_i64(reading.value),
        });
        OwnerReading {
            value,
            sum: owner.summary.sum,
            known: owner.known,
            unknown: owner.summary.partial,
        }
    }

    /// The nanoseconds the range's seconds took, over which a counter's sum is its change.
    #[must_use]
    pub fn elapsed_ns(&self) -> u64 {
        self.totals.elapsed_ns
    }

    /// The owners, highest first.
    #[must_use]
    pub fn ranked(&self) -> &[RankedOwner] {
        &self.owners
    }
}

/// The place in `ranked` of the owner `key`, which `places` holds by key, added where it holds
/// none.
fn of_place<'a>(
    ranked: &mut Vec<RankedOwner>,
    places: &mut BTreeMap<&'a (KeyKind, Vec<u8>), usize>,
    key: &'a (KeyKind, Vec<u8>),
) -> usize {
    let next = ranked.len();
    let place = *places.entry(key).or_insert(next);
    if place == next {
        ranked.push(RankedOwner {
            kind: key.0,
            key: key.1.clone(),
            summary: AppSummary::default(),
            known: Some(0),
        });
    }
    place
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

/// What ranks an owner whose summary over a range whose totals are `totals` is `summary`, under a
/// measure of kind `kind` (decision 9): a counter's mean, its sum over the range's elapsed time
/// less the time the range withheld it in, none where that is all of it; and a gauge's highest
/// reading.
fn rank_reading(kind: Kind, totals: SpanTotals, summary: &AppSummary) -> Option<Reading> {
    match kind {
        Kind::Counter => {
            let known_ns = totals.elapsed_ns.strict_sub(summary.withheld);
            (known_ns > 0).then_some(Reading {
                value: summary.sum,
                elapsed: known_ns,
            })
        }
        Kind::Gauge | Kind::Float => summary.high.map(|high| high.reading),
    }
}

/// `owners`, kept to be shared by the read and its cache, or none where the file's columns of
/// them failed their checks or withheld an owner for longer than a point holds, which adds none
/// of them to the read, as a chart draws a failed column's seconds as a gap.
pub(super) fn owners_kept(
    owners: Result<FileOwners, ReadError>,
) -> Result<Option<Arc<FileOwners>>, ReadError> {
    match owners.and_then(FileOwners::within_points) {
        Ok(owners) => Ok(Some(Arc::new(owners))),
        Err(ReadError::Refused) => Ok(None),
        Err(error) => Err(error),
    }
}

impl Reader {
    /// The owners under measure `measure` of the file `self.decoded` holds whole, an open file or
    /// a minute file, each second a point, grouped from its rows by the seal's rule: the owners
    /// `owners`.
    pub(super) fn read_apps_rows(
        &mut self,
        (measure, owners): OwnerMeasure<'_>,
    ) -> Result<FileOwners, ReadError> {
        let decoded = &self.decoded;
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        grouping.group(&decoded.tables);
        let text = &decoded.tables.program_text;
        let apps = grouping.apps.iter();
        let apps = apps.map(|app| (app.kind, slice(text, &app.key).to_vec()));
        let groups = grouping.groups.iter();
        let groups = groups.map(|group| (group.app, slice(text, &group.name).to_vec()));
        let AskedRows { keys, rows, .. } =
            owners_asked(apps.collect(), owners, |_| Ok(groups.collect()))?;
        let process_owner = match owners {
            Owners::GroupsOf(_) => &grouping.process_group,
            Owners::Apps => &grouping.process_app,
        };
        let mut file = FileOwners::of((measure, owners), keys);
        file.run_part = Some((decoded.tables.run, decoded.tables.part));
        let mut owner_seconds = vec![AppSecond::default(); file.keys.len()];
        let start = minute_seconds(decoded.tables.wall_minute).start;
        assert_eq!(decoded.seconds.len(), decoded.tables.ticks.len());
        for (second, tick) in decoded.seconds.iter().zip(&decoded.tables.ticks) {
            owner_seconds.fill(AppSecond::default());
            let process_rows =
                usize_from_u32(second.processes.start)..usize_from_u32(second.processes.end);
            for row in &decoded.process_rows[process_rows] {
                let owner = usize_from_u32(process_owner[usize_from_u32(row.process)]);
                if rows.contains(&owner) {
                    let one = &mut owner_seconds[owner.strict_sub(rows.start)];
                    member_add(one, &row.usage, row.attribution, MEASURES[measure])?;
                }
            }
            let name = read_apps_name(start, decoded.tables.part, tick);
            for (owner, one) in owner_seconds.iter().enumerate() {
                if one.known.strict_add(one.unknown) > 0 {
                    file.add(owner, *one, tick, name)?;
                }
            }
        }
        read_apps_totals(&decoded.tables.ticks, &mut file)?;
        Ok(file)
    }

    /// The Apps under measure `measure`, one of `SECOND_MEASURES`, of the minute file `file`,
    /// which `self.minute` last read and whose ticks `self.decoded` holds, each second a point,
    /// from its column of each App's seconds.
    pub(super) fn read_apps_minute(
        &mut self,
        file: &File,
        measure: usize,
    ) -> Result<FileOwners, ReadError> {
        assert!(SECOND_MEASURES.contains(&measure));
        let mut apps = FileOwners::new(measure, self.minute.apps(file)?);
        let header = self.minute.header();
        let (start, part) = (minute_seconds(header.wall_minute).start, header.part);
        assert_eq!(part, self.decoded.tables.part);
        apps.run_part = Some((self.decoded.tables.run, part));
        let ticks = &self.decoded.tables.ticks;
        let mut refused = Ok(());
        let count = apps.keys.len();
        let held = self
            .minute
            .app_seconds_each(file, measure, count, |app, second, one| {
                if refused.is_ok() {
                    let tick = &ticks[second];
                    refused = apps.add(app, one, tick, read_apps_name(start, part, tick));
                }
            })?;
        refused?;
        if !held {
            // A file sealed before the seal wrote the App seconds holds none, which reads as a
            // gap (docs/recording-format.md, Versions).
            return Ok(FileOwners::new(measure, Vec::new()));
        }
        read_apps_totals(ticks, &mut apps)?;
        Ok(apps)
    }

    /// The owners under measure `measure` of the minute file `file`, which `self.minute` last
    /// read, each of its ten-second spans that holds a second a point: the owners `asked`.
    pub(super) fn read_apps_spans_minute(
        &mut self,
        file: &File,
        (measure, asked): OwnerMeasure<'_>,
    ) -> Result<FileOwners, ReadError> {
        let apps = self.minute.apps(file)?;
        let minute = &mut self.minute;
        let AskedRows { keys, rows, kept } =
            owners_asked(apps, asked, |count| minute.groups(file, count))?;
        let owners = FileOwners::of((measure, asked), keys);
        let header = self.minute.header();
        let start = minute_seconds(header.wall_minute).start;
        let spans = header.spans;
        read_apps_spans(
            owners,
            &rows,
            (start, Level::TenSeconds, &spans[..SPANS]),
            |each| {
                let groups = asked != Owners::Apps;
                self.minute
                    .app_summaries_rows(file, (measure, groups), kept, rows.clone(), each)
            },
        )
    }
}

/// The owners under measure `measure` of the hour or day file `file`, which `reader` last read,
/// each of its spans of `level` that holds a second a point: the owners `asked`.
pub(super) fn read_apps_spans_period(
    reader: &mut PeriodFile,
    file: &File,
    level: Level,
    (measure, asked): OwnerMeasure<'_>,
) -> Result<FileOwners, ReadError> {
    let apps = reader.apps(file)?;
    let AskedRows { keys, rows, .. } = owners_asked(apps, asked, |_| reader.groups(file))?;
    let owners = FileOwners::of((measure, asked), keys);
    let period = reader.period();
    let start = reader.header().start.strict_mul(period.seconds());
    let totals = reader.header().totals(period, level).to_vec();
    read_apps_spans(owners, &rows, (start, level, &totals), |each| {
        let groups = asked != Owners::Apps;
        reader.owner_summaries_rows(file, level, (measure, groups), rows.clone(), each)
    })
}

/// Takes into `owners`, the owners of rows `rows` of a file, a point for each of its spans of
/// `level` from wall second `start` that holds a second, whose totals are `totals`, and the
/// summary of each owner over each span, which `decode` passes to the function it is given, each
/// with its row and its span.
/// Refuses a sum past an `i64`, which only files a hand or a fault made reach.
fn read_apps_spans(
    mut owners: FileOwners,
    rows: &Range<usize>,
    (start, level, totals): (u64, Level, &[SpanTotals]),
    decode: impl FnOnce(&mut dyn FnMut(usize, usize, &AppSummary)) -> Result<(), ReadError>,
) -> Result<FileOwners, ReadError> {
    let span_start = |span| read_apps_span_start(start, level, span);
    // A span the file holds no second of, as where a run stopped within its minute, holds no
    // reading, so it is no point.
    let held = totals
        .iter()
        .enumerate()
        .filter(|(_, totals)| totals.seconds > 0);
    for (span, totals) in held {
        owners.totals_add(span_start(span), *totals)?;
    }

    let mut refused = Ok(());
    decode(&mut |owner, span, summary| {
        if refused.is_ok() {
            let owner = owner.strict_sub(rows.start);
            refused = owners.merge_span(owner, span_start(span), summary);
        }
    })?;
    refused?;
    Ok(owners)
}

/// A measure of `crate::summary::MEASURES` a read ranks owners under, with the key of the App whose
/// process groups it ranks under it, none where it ranks the Apps.
pub(super) type OwnerMeasure<'a> = (usize, Owners<'a>);

/// Whose owners a read ranks: the Apps, or the process groups of the App whose key it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owners<'a> {
    Apps,
    GroupsOf(&'a (KeyKind, Vec<u8>)),
}

/// The owners a read asks of a file, as rows of the file's owners of their kind.
struct AskedRows {
    /// Each owner's key, in the order of the rows.
    keys: Vec<(KeyKind, Vec<u8>)>,
    rows: Range<usize>,
    /// How many owners of their kind the file keeps.
    kept: usize,
}

/// The owners `owners` of a file whose Apps are `apps`: the Apps, or an App's process groups,
/// which `groups` reads given the count of Apps, each an App's index and an executable's name.
fn owners_asked(
    apps: Vec<(KeyKind, Vec<u8>)>,
    owners: Owners<'_>,
    groups: impl FnOnce(usize) -> Result<Vec<(u32, Vec<u8>)>, ReadError>,
) -> Result<AskedRows, ReadError> {
    let Owners::GroupsOf(app) = owners else {
        let kept = apps.len();
        return Ok(AskedRows {
            keys: apps,
            rows: 0..kept,
            kept,
        });
    };
    let groups = groups(apps.len())?;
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
    let keys = groups[rows.clone()]
        .iter()
        .map(|(_, name)| owners_asked_group_key(app.0, name))
        .collect();
    Ok(AskedRows {
        keys,
        rows,
        kept: groups.len(),
    })
}

/// The key of a process group of an App whose key is of kind `app`, its executable's name
/// `name`: an executable's key, or the ungrouped App's one group's, which names no executable.
fn owners_asked_group_key(app: KeyKind, name: &[u8]) -> (KeyKind, Vec<u8>) {
    match app {
        KeyKind::Ungrouped => (KeyKind::Ungrouped, Vec::new()),
        KeyKind::Bundle | KeyKind::Executable => (KeyKind::Executable, name.to_vec()),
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

/// Takes into `file` each tick of `ticks` as a second, with its elapsed time where it has one.
/// Refuses seconds whose totals pass a `u64`.
fn read_apps_totals(ticks: &[Tick], file: &mut FileOwners) -> Result<(), Refusal> {
    for tick in ticks {
        // A run's first tick, and the tick after a missed one, have no elapsed time, which adds
        // none to a counter's denominator.
        let elapsed_ns = tick.elapsed_ns.unwrap_or_default();
        file.totals_add(
            tick.wall_ns / SECOND_NS, // floors to the second it was taken in
            SpanTotals {
                seconds: 1,
                elapsed_ns,
            },
        )?;
    }
    Ok(())
}
