//! The Apps a chart by App draws, ranked by their readings over the chart's range
//! (docs/recording-format.md, Readers group processes into Apps).
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::Range;
use std::path::Path;

use super::plan::Plan;
use super::{DayListing, Minute, Reader, SECOND_NS, Untaken, minute_seconds, read_stamp_kept_min};
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::convert::{u32_from_u64, u64_from_usize, usize_from_u32};
use crate::directory::Directory;
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::{SECOND_MEASURES, SPANS, SpanTotals, member_add};
use crate::names::FileName;
use crate::period::{Period, PeriodFile};
use crate::second::Tick;
use crate::summary::{AppSecond, AppSummary, MEASURES, Name, Reading};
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

/// An App of a range, and its summary over the range, which ranks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankedApp {
    pub kind: KeyKind,
    pub key: Vec<u8>,
    summary: AppSummary,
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

/// What a read of Apps reads the files into.
trait AppsRead {
    /// What the read takes in from one file, all of it or, where the file fails a check part
    /// way, none of it.
    type File: AppsFile;

    /// The measure the read reads, of `crate::summary::MEASURES`.
    fn measure(&self) -> usize;

    /// Forgets what the last read took in, for a read of `plan`.
    fn start(&mut self, plan: &Plan);

    /// A file whose Apps' keys are `keys`, before any of its seconds.
    fn file(&self, keys: Vec<(KeyKind, Vec<u8>)>) -> Self::File;

    /// Takes in the Apps of one file. Refuses a sum past an `i64`, which only files a hand or a
    /// fault made reach.
    fn merge(&mut self, file: Self::File) -> Result<(), ReadError>;

    /// Ends the read, once it has taken in every file.
    fn finish(&mut self);
}

/// What a read of Apps takes in from one file's Apps and seconds.
trait AppsFile {
    /// The count of the file's Apps.
    fn apps(&self) -> usize;

    /// Takes in the totals of the span, or the second, that starts at wall second `second`.
    fn totals_add(&mut self, second: u64, totals: SpanTotals);

    /// Takes in App `app`'s summary over the span that starts at wall second `second`.
    fn merge_span(&mut self, app: usize, second: u64, summary: &AppSummary) -> Result<(), Refusal>;

    /// Takes in second `one` of App `app`, of tick `tick`, its reading named `name`.
    fn add(&mut self, app: usize, one: AppSecond, tick: &Tick, name: Name) -> Result<(), Refusal>;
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
}

impl AppsFile for FileApps {
    fn apps(&self) -> usize {
        self.apps.len()
    }

    fn totals_add(&mut self, _second: u64, totals: SpanTotals) {
        self.totals.seconds = self.totals.seconds.strict_add(totals.seconds);
        self.totals.elapsed_ns = self.totals.elapsed_ns.strict_add(totals.elapsed_ns);
    }

    fn merge_span(
        &mut self,
        app: usize,
        _second: u64,
        summary: &AppSummary,
    ) -> Result<(), Refusal> {
        let app = &mut self.apps[app];
        app.present = true;
        app.summary.merge(self.kind, summary)
    }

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
}

impl AppsRead for RankedApps {
    type File = FileApps;

    fn measure(&self) -> usize {
        self.measure
    }

    fn start(&mut self, _plan: &Plan) {
        self.apps.clear();
        self.totals = SpanTotals::default();
        self.places.clear();
    }

    fn file(&self, keys: Vec<(KeyKind, Vec<u8>)>) -> FileApps {
        FileApps::new(MEASURES[self.measure].kind, keys.into_iter())
    }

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

    /// Orders the Apps by what ranks them, highest first, then by key, and an App with nothing
    /// to rank it last.
    fn finish(&mut self) {
        self.places.clear();
        let kind = MEASURES[self.measure].kind;
        let totals = self.totals;
        self.apps.sort_by(|left, right| {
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
}

/// What ranks an App whose summary over a range whose totals are `totals` is `summary`, under a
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
        self.read_apps_into(recording, seconds, level, apps)
    }

    /// Reads into `read` the Apps of what the recording at `recording` holds of wall seconds
    /// `seconds` at `level`.
    fn read_apps_into<R: AppsRead>(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        level: Level,
        read: &mut R,
    ) -> Result<(), ReadError> {
        assert!(seconds.start <= seconds.end);
        let root = Directory::open(recording).map_err(|error| ReadError::of(&error))?;
        let plan = Plan::new(&seconds, level, read_stamp_kept_min(&root));
        read.start(&plan);
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let opens = self.read_apps_opens(&root, &plan, read)?;
        let (mut taken, mut days) = (Vec::new(), Vec::new());
        // A day whose directory failed its checks adds no App to the read, as a chart draws its
        // seconds as a gap.
        self.days_listed(&root, &plan, |reader, listing| {
            reader.read_apps_listed(listing, &plan, read, (&mut taken, &mut days))
        })?;

        for (minute, file) in opens {
            // A minute file replaces the open file of its minute, run and part.
            if !taken.iter().any(|name| read_apps_minute_of(name) == minute) {
                read.merge(file)?;
            }
        }
        read.finish();
        Ok(())
    }

    /// The minute and the Apps of each open file whose minute falls within the plan's seconds.
    fn read_apps_opens<R: AppsRead>(
        &mut self,
        root: &Directory,
        plan: &Plan,
        read: &R,
    ) -> Result<Vec<(Minute, R::File)>, ReadError> {
        let open = root
            .open_directory(&crate::names::Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        // A listing that stopped at its bound left out open files, whose seconds add no App to
        // the ranking, as a chart draws them as a gap.
        let (names, _past_bound) = self.read_opens_names(&open, plan)?;
        let mut opens = Vec::new();
        for name in names {
            match self.read_apps_open(&open, &name, plan, read) {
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
    fn read_apps_open<R: AppsRead>(
        &mut self,
        open: &Directory,
        name: &FileName,
        plan: &Plan,
        read: &R,
    ) -> Result<Option<(Minute, R::File)>, ReadError> {
        let Some(minute) = self.read_opens_file_decode(open, name)? else {
            return Ok(None);
        };
        Ok(Some((minute, self.read_apps_rows(plan, read)?)))
    }

    /// The Apps of the file `decoded` holds, each with its summary under measure `measure` over
    /// the file's seconds of `plan`, grouped from its rows by the seal's rule.
    fn read_apps_rows<R: AppsRead>(&mut self, plan: &Plan, read: &R) -> Result<R::File, Refusal> {
        let decoded = &self.decoded;
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        grouping.group(&decoded.tables);
        let text = &decoded.tables.program_text;
        let keys = grouping.apps.iter();
        let mut file = read.file(
            keys.map(|app| (app.kind, slice(text, &app.key).to_vec()))
                .collect(),
        );
        let measure = MEASURES[read.measure()];
        let mut app_seconds = vec![AppSecond::default(); file.apps()];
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
                member_add(app, &row.usage, row.attribution, measure)?;
            }
            let name = read_apps_name(seconds, decoded.tables.part, tick);
            for (app, one) in app_seconds.iter().enumerate() {
                if one.known.strict_add(one.unknown) > 0 {
                    file.add(app, *one, tick, name)?;
                }
            }
        }
        read_apps_totals(&decoded.tables.ticks, seconds, &mut file);
        Ok(file)
    }

    /// Takes into `apps` the Apps of each file of `listing` that `plan` reads and `taken` does not
    /// name, its day files first, since they decide which hours the plan reads, and adds each to
    /// `taken`. False where a file was gone when opened, on a listing before the day's last, so
    /// that the day is to be listed again.
    fn read_apps_listed<R: AppsRead>(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        read: &mut R,
        (taken, days): (&mut Vec<FileName>, &mut Vec<(FileName, u64)>),
    ) -> Result<bool, ReadError> {
        if !self.read_apps_days(listing, plan, read, (taken, days))? {
            return Ok(false);
        }
        let DayListing { day, listed, last } = *listing;
        for name in plan.files(listed, days) {
            if taken.contains(&name) {
                continue;
            }
            let file = if plan.level() == Level::Second {
                self.read_apps_minute(day, &name, plan, read)
            } else {
                self.read_apps_spans(day, &name, plan, read)
            };
            match file {
                Ok(file) => read.merge(file)?,
                Err(error) => match self.untaken(error, name, last)? {
                    Untaken::Gap => {}
                    Untaken::Gone => return Ok(false),
                },
            }
            taken.push(name);
        }
        Ok(true)
    }

    /// Adds to `apps` the Apps of each day file of `listing` that `plan` reads and `days` does not
    /// hold yet, and adds each such file to `taken`, and to `days` with the bits of the hours its
    /// header says it holds. False where a file was gone when opened, on a listing before the
    /// day's last, so that the day is to be listed again.
    fn read_apps_days<R: AppsRead>(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        read: &mut R,
        (taken, days): (&mut Vec<FileName>, &mut Vec<(FileName, u64)>),
    ) -> Result<bool, ReadError> {
        let DayListing { day, listed, last } = *listing;
        for name in plan.day_files(listed) {
            if days.iter().any(|&(read, _)| read == name) {
                continue;
            }
            let file = match self.read_summaries_period(day, &name, Period::Day) {
                Ok((file, _runs)) => file,
                // The plan reads the day's hours from the hour and minute files the day file
                // would have replaced, as far as they remain.
                Err(error) => match self.untaken(error, name, last)? {
                    Untaken::Gap => continue,
                    Untaken::Gone => return Ok(false),
                },
            };
            days.push((name, self.day.header().places));
            taken.push(name);
            let level = plan.spans_level(&name);
            match read_apps_spans_period(&mut self.day, &file, (plan, level), read) {
                Ok(file) => read.merge(file)?,
                // A column that fails its checks adds no App over the day, whose hours the day
                // file has already replaced.
                Err(ReadError::Refused) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    /// The Apps of the minute file `name` in `day`, each with its summary under measure
    /// `measure` over the file's seconds of `plan`, from its column of each App's seconds where
    /// it keeps one, and from its rows where it does not.
    fn read_apps_minute<R: AppsRead>(
        &mut self,
        day: &Directory,
        name: &FileName,
        plan: &Plan,
        read: &R,
    ) -> Result<R::File, ReadError> {
        let measure = read.measure();
        let file = self.file_opened(day, name)?;
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        if !SECOND_MEASURES.contains(&measure) {
            // A minute file keeps each App's seconds only of the Overview's measures, so a read
            // of another groups the file's rows by App.
            self.minute.decode_whole(&file, &mut self.decoded)?;
            return Ok(self.read_apps_rows(plan, read)?);
        }
        let refused = self.minute.decode_machine(&file, &mut self.decoded, &[])?;
        assert!(refused.is_empty());
        let mut apps = read.file(self.minute.apps(&file)?);
        let part = self.minute.header().part;
        let ticks = &self.decoded.tables.ticks;
        let seconds = plan.seconds();
        let mut refused = Ok(());
        let count = apps.apps();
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
            return Ok(read.file(Vec::new()));
        }
        read_apps_totals(ticks, seconds, &mut apps);
        Ok(apps)
    }
}

impl Reader {
    /// The Apps of the sealed file `name` in `day`, each with its summary under measure
    /// `measure` over the file's spans of `plan`, a plan at a level of summaries.
    fn read_apps_spans<R: AppsRead>(
        &mut self,
        day: &Directory,
        name: &FileName,
        plan: &Plan,
        read: &R,
    ) -> Result<R::File, ReadError> {
        assert!(plan.level() > Level::Second);
        match name {
            FileName::Minute { .. } => self.read_apps_spans_minute(day, name, plan, read),
            FileName::Hour { .. } => {
                let (file, _runs) = self.read_summaries_period(day, name, Period::Hour)?;
                let level = plan.spans_level(name);
                read_apps_spans_period(&mut self.hour, &file, (plan, level), read)
            }
            FileName::Day { .. } => {
                unreachable!("read_apps_days took each day file the plan reads")
            }
            FileName::Open { .. } => unreachable!("the plan takes no open file from a day"),
        }
    }

    /// The Apps of the minute file `name` in `day` over its ten-second spans of `plan`.
    fn read_apps_spans_minute<R: AppsRead>(
        &mut self,
        day: &Directory,
        name: &FileName,
        plan: &Plan,
        read: &R,
    ) -> Result<R::File, ReadError> {
        let file = self.file_opened(day, name)?;
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        let mut apps = read.file(self.minute.apps(&file)?);
        let header = self.minute.header();
        let start = minute_seconds(header.wall_minute).start;
        let taken = |span| read_apps_spans_taken(plan, (start, Level::TenSeconds), span);
        read_apps_spans_totals(&header.spans[..SPANS], taken, &mut apps);
        let owners = apps.apps();
        let mut refused = Ok(());
        self.minute.app_summaries_rows(
            &file,
            (read.measure(), false),
            owners,
            0..owners,
            |owner, span, summary| {
                if let Some(second) = taken(span)
                    && refused.is_ok()
                {
                    refused = apps.merge_span(owner, second, summary);
                }
            },
        )?;
        refused?;
        Ok(apps)
    }
}

/// The Apps of the hour or day file `file`, which `reader` last read, over its spans of `level`
/// that `plan` takes.
fn read_apps_spans_period<R: AppsRead>(
    reader: &mut PeriodFile,
    file: &File,
    (plan, level): (&Plan, Level),
    read: &R,
) -> Result<R::File, ReadError> {
    let mut apps = read.file(reader.apps(file)?);
    let period = reader.period();
    let start = reader.header().start.strict_mul(period.seconds());
    let taken = |span| read_apps_spans_taken(plan, (start, level), span);
    read_apps_spans_totals(reader.header().totals(period, level), taken, &mut apps);
    let owners = apps.apps();
    let mut refused = Ok(());
    reader.owner_summaries_rows(
        file,
        level,
        (read.measure(), false),
        0..owners,
        |owner, span, summary| {
            if let Some(second) = taken(span)
                && refused.is_ok()
            {
                refused = apps.merge_span(owner, second, summary);
            }
        },
    )?;
    refused?;
    Ok(apps)
}

/// The first wall second of span `span` of a file whose first wall second is `start` and whose
/// spans are of `level`, where `plan` takes the span: where it starts within the plan's seconds.
fn read_apps_spans_taken(plan: &Plan, (start, level): (u64, Level), span: usize) -> Option<u64> {
    let span_start = start.strict_add(level.span_seconds().strict_mul(u64_from_usize(span)));
    plan.seconds().contains(&span_start).then_some(span_start)
}

/// Takes into `file` the totals of each span of `totals` that `taken` takes.
fn read_apps_spans_totals(
    totals: &[SpanTotals],
    taken: impl Fn(usize) -> Option<u64>,
    file: &mut impl AppsFile,
) {
    for (span, totals) in totals.iter().enumerate() {
        if let Some(second) = taken(span) {
            file.totals_add(second, *totals);
        }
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

/// Takes into `file` each tick of `ticks` within wall seconds `seconds` as a second, with its
/// elapsed time where it has one.
fn read_apps_totals(ticks: &[Tick], seconds: &Range<u64>, file: &mut impl AppsFile) {
    for tick in ticks {
        let second = tick.wall_ns / SECOND_NS; // floors to the second it was taken in
        if seconds.contains(&second) {
            // A run's first tick, and the tick after a missed one, have no elapsed time, which
            // adds none to a counter's denominator.
            let elapsed_ns = tick.elapsed_ns.unwrap_or_default();
            file.totals_add(
                second,
                SpanTotals {
                    seconds: 1,
                    elapsed_ns,
                },
            );
        }
    }
}
