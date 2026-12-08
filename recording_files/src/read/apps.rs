//! The Apps a chart by App draws, ranked by their readings over the chart's range
//! (docs/recording-format.md, Readers group processes into Apps).
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use super::plan::Plan;
use super::{DayListing, Minute, Reader, SECOND_NS, Untaken, read_stamp_kept_min};
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::convert::{u32_from_u64, usize_from_u32};
use crate::directory::Directory;
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::{SpanTotals, member_add};
use crate::names::FileName;
use crate::second::Tick;
use crate::summary::{AppSecond, AppSummary, MEASURES, Name};
use crate::{ReadError, Refusal};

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

/// One file's Apps under one measure, of kind `kind`, over the seconds of the file a read takes,
/// and those seconds' totals.
struct FileApps {
    kind: Kind,
    apps: Vec<FileApp>,
    totals: SpanTotals,
}

/// An App of one file: its key, its summary over the seconds of the file the read takes, and
/// whether it had a member in any of them.
struct FileApp {
    key: (KeyKind, Vec<u8>),
    summary: AppSummary,
    present: bool,
}

impl FileApps {
    /// The Apps whose keys are `keys`, before any second, under a measure of kind `kind`.
    fn new(kind: Kind, keys: impl Iterator<Item = (KeyKind, Vec<u8>)>) -> Self {
        let apps = keys.map(|key| FileApp {
            key,
            summary: AppSummary::default(),
            present: false,
        });
        Self {
            kind,
            apps: apps.collect(),
            totals: SpanTotals::default(),
        }
    }

    /// Takes in second `one` of App `app`, of tick `tick`, its reading named `name`.
    fn add(&mut self, app: usize, one: AppSecond, tick: &Tick, name: Name) -> Result<(), Refusal> {
        let app = &mut self.apps[app];
        app.present = true;
        app.summary.add(self.kind, one, tick.elapsed_ns, name)
    }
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
    fn merge(&mut self, file: FileApps) -> Result<(), ReadError> {
        let kind = MEASURES[self.measure].kind;
        assert_eq!(file.kind, kind);
        self.totals.seconds = self.totals.seconds.strict_add(file.totals.seconds);
        self.totals.elapsed_ns = self.totals.elapsed_ns.strict_add(file.totals.elapsed_ns);
        for FileApp {
            key: (app_kind, key),
            summary,
            present,
        } in file.apps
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
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let opens = self.read_apps_opens(&root, &plan, apps.measure)?;
        let mut taken = Vec::new();
        // A day whose directory failed its checks adds no App to the ranking, as a chart draws
        // its seconds as a gap.
        self.days_listed(&root, &plan, |reader, listing| {
            reader.read_apps_listed(listing, &plan, apps, &mut taken)
        })?;

        for (minute, file) in opens {
            // A minute file replaces the open file of its minute, run and part.
            if !taken.iter().any(|name| read_apps_minute_of(name) == minute) {
                apps.merge(file)?;
            }
        }
        apps.rank();
        Ok(())
    }

    /// The minute and the Apps of each open file whose minute falls within the plan's seconds.
    fn read_apps_opens(
        &mut self,
        root: &Directory,
        plan: &Plan,
        measure: usize,
    ) -> Result<Vec<(Minute, FileApps)>, ReadError> {
        let open = root
            .open_directory(&crate::names::Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        // A listing that stopped at its bound left out open files, whose seconds add no App to
        // the ranking, as a chart draws them as a gap.
        let (names, _past_bound) = self.read_opens_names(&open, plan)?;
        let mut opens = Vec::new();
        for name in names {
            match self.read_apps_open(&open, &name, plan, measure) {
                Ok(Some(file)) => opens.push(file),
                // A file that holds nothing or failed its checks adds no App.
                Ok(None) | Err(ReadError::Refused) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(opens)
    }

    /// The minute of the open file `name` in `open`, and its Apps under measure `measure` over
    /// its seconds of `plan`, grouped from its rows as the seal groups them; none where the file
    /// holds nothing.
    fn read_apps_open(
        &mut self,
        open: &Directory,
        name: &FileName,
        plan: &Plan,
        measure: usize,
    ) -> Result<Option<(Minute, FileApps)>, ReadError> {
        let Some(minute) = self.read_opens_file_decode(open, name)? else {
            return Ok(None);
        };
        let decoded = &self.decoded;
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        grouping.group(&decoded.tables);
        let text = &decoded.tables.program_text;
        let keys = grouping.apps.iter();
        let mut file = FileApps::new(
            MEASURES[measure].kind,
            keys.map(|app| (app.kind, slice(text, &app.key).to_vec())),
        );
        let mut app_seconds = vec![AppSecond::default(); file.apps.len()];
        let seconds = plan.seconds();
        assert_eq!(decoded.seconds.len(), decoded.tables.ticks.len());
        for (second, tick) in decoded.seconds.iter().zip(&decoded.tables.ticks) {
            if !seconds.contains(&(tick.wall_ns / SECOND_NS)) {
                continue;
            }
            app_seconds.fill(AppSecond::default());
            let rows = usize_from_u32(second.processes.start)..usize_from_u32(second.processes.end);
            for row in &decoded.process_rows[rows] {
                let app = &mut app_seconds
                    [usize_from_u32(grouping.process_app[usize_from_u32(row.process)])];
                member_add(app, &row.usage, row.attribution, MEASURES[measure])?;
            }
            let name = read_apps_name(seconds, decoded.tables.part, tick);
            for (app, one) in app_seconds.iter().enumerate() {
                if one.known.strict_add(one.unknown) > 0 {
                    file.add(app, *one, tick, name)?;
                }
            }
        }
        file.totals = read_apps_totals(&decoded.tables.ticks, seconds);
        Ok(Some((minute, file)))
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
    /// `measure` over the file's seconds of `plan`, from its column of each App's seconds.
    fn read_apps_minute(
        &mut self,
        day: &Directory,
        name: &FileName,
        plan: &Plan,
        measure: usize,
    ) -> Result<FileApps, ReadError> {
        let file = self.file_opened(day, name)?;
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        let refused = self.minute.decode_machine(&file, &mut self.decoded, &[])?;
        assert!(refused.is_empty());
        let keys = self.minute.apps(&file)?;
        let mut apps = FileApps::new(MEASURES[measure].kind, keys.into_iter());
        let part = self.minute.header().part;
        let ticks = &self.decoded.tables.ticks;
        let seconds = plan.seconds();
        let mut refused = Ok(());
        let count = apps.apps.len();
        let held = self
            .minute
            .app_seconds_each(&file, measure, count, |app, second, one| {
                let tick = &ticks[second];
                if seconds.contains(&(tick.wall_ns / SECOND_NS)) && refused.is_ok() {
                    let name = read_apps_name(seconds, part, tick);
                    refused = apps.add(app, one, tick, name);
                }
            })?;
        refused?;
        if !held {
            // A file sealed before the seal wrote the App seconds holds none, which reads as a
            // gap (docs/recording-format.md, Versions).
            return Ok(FileApps::new(apps.kind, std::iter::empty()));
        }
        apps.totals = read_apps_totals(ticks, seconds);
        Ok(apps)
    }
}

/// The minute, run and part of the seconds of the minute file `name`.
fn read_apps_minute_of(name: &FileName) -> Minute {
    let FileName::Minute {
        wall_minute,
        run,
        part,
        ..
    } = *name
    else {
        unreachable!("a read of Apps takes only minute files from a day directory");
    };
    (wall_minute, run, part)
}

/// The name of the reading of tick `tick` of part `part`, in a read of wall seconds `seconds`,
/// which orders as the readings do.
fn read_apps_name(seconds: &Range<u64>, part: u32, tick: &Tick) -> Name {
    let wall_second = tick.wall_ns / SECOND_NS;
    Name {
        offset: u32_from_u64(wall_second.strict_sub(seconds.start)),
        run: 0,
        part,
        tick: tick.tick,
    }
}

/// The count of the ticks `ticks` within wall seconds `seconds`, and the sum of their elapsed
/// times, for those that have one.
fn read_apps_totals(ticks: &[Tick], seconds: &Range<u64>) -> SpanTotals {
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
