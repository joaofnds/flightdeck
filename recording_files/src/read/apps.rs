//! The Apps a chart by App draws, ranked by their readings over the chart's range
//! (docs/recording-format.md, Readers group processes into Apps).
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use super::plan::Plan;
use super::{DayListing, Reader, SECOND_NS, Untaken, read_stamp_kept_min};
use crate::ReadError;
use crate::apps::KeyKind;
use crate::convert::u32_from_u64;
use crate::directory::Directory;
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::names::FileName;
use crate::second::Tick;
use crate::summary::{AppSummary, MEASURES, Name};

/// The Apps of a range ranked under one measure, each with its summary over the range.
pub struct RankedApps {
    measure: usize,
    apps: Vec<RankedApp>,
    /// The seconds the read took and their elapsed time, each App's mean's denominator.
    totals: SpanTotals,
    /// Each App's place in `apps` by its key, while a read takes in the files.
    places: BTreeMap<(KeyKind, Vec<u8>), usize>,
}

/// An App of a range and its summary over it. The name of its highest reading orders as the
/// readings do: its offset is the reading's wall second less the first second of the read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedApp {
    pub kind: KeyKind,
    pub key: Vec<u8>,
    pub summary: AppSummary,
}

/// An App of one file: its key, its summary over the seconds of the file the read takes, and
/// whether it had a member in any of them.
struct FileApp {
    key: (KeyKind, Vec<u8>),
    summary: AppSummary,
    present: bool,
}

impl RankedApps {
    /// The Apps of no range yet, to be ranked under measure `measure` of
    /// `crate::summary::MEASURES`.
    ///
    /// # Panics
    ///
    /// Where `measure` names no measure.
    #[must_use]
    pub fn new(measure: usize) -> Self {
        assert!(measure < MEASURES.len());
        Self {
            measure,
            apps: Vec::new(),
            totals: SpanTotals::default(),
            places: BTreeMap::new(),
        }
    }

    /// The Apps, highest first.
    #[must_use]
    pub fn ranked(&self) -> &[RankedApp] {
        &self.apps
    }

    fn clear(&mut self) {
        self.apps.clear();
        self.totals = SpanTotals::default();
        self.places.clear();
    }

    /// Takes in the Apps of one file and the totals of its seconds the read took. Refuses a sum
    /// past an `i64`, which only files a hand or a fault made reach.
    fn merge(&mut self, (file, totals): (Vec<FileApp>, SpanTotals)) -> Result<(), ReadError> {
        let kind = MEASURES[self.measure].kind;
        self.totals.seconds = self.totals.seconds.strict_add(totals.seconds);
        self.totals.elapsed_ns = self.totals.elapsed_ns.strict_add(totals.elapsed_ns);
        for FileApp {
            key: (app_kind, key),
            summary,
            present,
        } in file
        {
            if !present {
                continue;
            }
            let next = self.apps.len();
            let place = *self.places.entry((app_kind, key.clone())).or_insert(next);
            if place == next {
                self.apps.push(RankedApp {
                    kind: app_kind,
                    key,
                    summary: AppSummary::default(),
                });
            }
            self.apps[place].summary.merge(kind, &summary)?;
        }
        Ok(())
    }

    /// Orders the Apps by their mean, highest first, then by key, and an App whose every
    /// second the range withheld last.
    fn rank(&mut self) {
        self.places.clear();
        let kind = MEASURES[self.measure].kind;
        let totals = self.totals;
        self.apps.sort_by(|left, right| {
            let left_mean = rank_mean(kind, totals, &left.summary);
            let right_mean = rank_mean(kind, totals, &right.summary);
            rank_compare(right_mean, left_mean)
                .then_with(|| (left.kind, &left.key).cmp(&(right.kind, &right.key)))
        });
    }
}

/// The mean of an App's summary `summary` over a range whose totals are `totals`, as its sum and
/// the time the sum is over: a counter's elapsed nanoseconds, or a gauge's seconds, less those
/// the range withheld it in. None where it withheld every one.
fn rank_mean(kind: Kind, totals: SpanTotals, summary: &AppSummary) -> Option<(i64, u64)> {
    let over = match kind {
        Kind::Counter => totals.elapsed_ns,
        Kind::Gauge | Kind::Float => totals.seconds,
    };
    let known = over.strict_sub(summary.withheld);
    (known > 0).then_some((summary.sum, known))
}

/// Compares two means exactly, as fractions, a mean before none.
fn rank_compare(left: Option<(i64, u64)>, right: Option<(i64, u64)>) -> Ordering {
    match (left, right) {
        (Some((left_sum, left_over)), Some((right_sum, right_over))) => {
            // Each product of an i64 and a u64 fits an i128.
            let left = i128::from(left_sum).strict_mul(i128::from(right_over));
            let right = i128::from(right_sum).strict_mul(i128::from(left_over));
            left.cmp(&right)
        }
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

impl Reader {
    /// Ranks into `apps` the Apps of what the recording at `recording` holds of wall seconds
    /// `seconds` at `level`.
    ///
    /// # Panics
    ///
    /// Where `seconds` ends before it starts.
    pub fn read_apps(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        level: Level,
        apps: &mut RankedApps,
    ) -> Result<(), ReadError> {
        assert!(seconds.start <= seconds.end);
        apps.clear();
        let root = Directory::open(recording).map_err(|error| ReadError::of(&error))?;
        let plan = Plan::new(&seconds, level, read_stamp_kept_min(&root));
        let mut taken = Vec::new();
        // A day whose directory failed its checks adds no App to the ranking, as a chart draws
        // its seconds as a gap.
        self.days_listed(&root, &plan, |reader, listing| {
            reader.read_apps_listed(listing, &plan, apps, &mut taken)
        })?;
        apps.rank();
        Ok(())
    }

    /// Takes into `apps` the Apps of each minute file of `listing` that `taken` does not name,
    /// and adds each to `taken`. False where a file was gone when opened, on a listing before
    /// the day's last, so that the day is to be listed again.
    fn read_apps_listed(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        apps: &mut RankedApps,
        taken: &mut Vec<FileName>,
    ) -> Result<bool, ReadError> {
        let DayListing { day, listed, last } = *listing;
        for name in plan.files(listed, &[]) {
            if taken.contains(&name) {
                continue;
            }
            match self.read_apps_minute(day, &name, plan, apps.measure) {
                Ok(file) => apps.merge(file)?,
                Err(error) => match self.untaken(error, name, last)? {
                    Untaken::Gap => {}
                    Untaken::Gone => return Ok(false),
                },
            }
            taken.push(name);
        }
        Ok(true)
    }

    /// The Apps of the minute file `name` in `day`, each with its summary under measure
    /// `measure` over the file's seconds of `plan`.
    fn read_apps_minute(
        &mut self,
        day: &Directory,
        name: &FileName,
        plan: &Plan,
        measure: usize,
    ) -> Result<(Vec<FileApp>, SpanTotals), ReadError> {
        let file = self.file_opened(day, name)?;
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        let refused = self.minute.decode_machine(&file, &mut self.decoded, &[])?;
        assert!(refused.is_empty());
        let mut apps: Vec<FileApp> = self
            .minute
            .apps(&file)?
            .into_iter()
            .map(|key| FileApp {
                key,
                summary: AppSummary::default(),
                present: false,
            })
            .collect();
        let kind = MEASURES[measure].kind;
        let part = self.minute.header().part;
        let ticks = &self.decoded.tables.ticks;
        let seconds = plan.seconds();
        let mut refused = Ok(());
        let count = apps.len();
        let held = self
            .minute
            .app_seconds_each(&file, measure, count, |app, second, one| {
                let tick = ticks[second];
                let wall_second = tick.wall_ns / SECOND_NS;
                if !seconds.contains(&wall_second) || refused.is_err() {
                    return;
                }
                let name = Name {
                    offset: u32_from_u64(wall_second.strict_sub(seconds.start)),
                    run: 0,
                    part,
                    tick: tick.tick,
                };
                apps[app].present = true;
                refused = apps[app].summary.add(kind, one, tick.elapsed_ns, name);
            })?;
        refused?;
        if !held {
            // A file sealed before the seal wrote the App seconds holds none, which reads as a
            // gap (docs/recording-format.md, Versions).
            return Ok((Vec::new(), SpanTotals::default()));
        }
        Ok((apps, read_apps_minute_totals(ticks, seconds)))
    }
}

/// The count of the ticks `ticks` within wall seconds `seconds`, and the sum of their elapsed
/// times, for those that have one.
fn read_apps_minute_totals(ticks: &[Tick], seconds: &Range<u64>) -> SpanTotals {
    let mut totals = SpanTotals::default();
    for tick in ticks {
        if seconds.contains(&(tick.wall_ns / SECOND_NS)) {
            totals.seconds = totals.seconds.strict_add(1);
            if let Some(elapsed_ns) = tick.elapsed_ns {
                totals.elapsed_ns = totals.elapsed_ns.strict_add(elapsed_ns);
            }
        }
    }
    totals
}
