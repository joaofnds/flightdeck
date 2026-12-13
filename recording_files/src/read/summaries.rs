//! A read at a level of summaries (docs/recording-format.md, Which level a chart reads): each
//! span's first and highest reading of each line, merged from the coarsest files that keep the
//! span and, for the spans the files have not summarized yet, from the open files' seconds.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::ops::Range;
use std::sync::Arc;

use super::apps::{FileOwners, Owners, owners_kept, read_apps_spans_period};
use super::plan::Plan;
use super::{
    AppsAsked, Asked, DayListing, FileDecoder, FileFacts, Gap, GroupsAsked, High, Minute, Points,
    Reader, ReadingName, Untaken, facts_newer, minute_seconds, of_file_facts, owners_read,
};
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::directory::Directory;
use crate::level::Level;
use crate::lines::Line;
use crate::machine::Kind;
use crate::minute::ids;
use crate::names::FileName;
use crate::period::{Period, PeriodFile};
use crate::summary::{Name, Named, Reading, SeriesSummary, Summarized};
use crate::{ReadAt, ReadError};

/// The spans of a read and, for each, the summary of each line of its points as far as the
/// files read so far give it.
pub(super) struct Spans {
    kept_from: u64,
    first_stamp: u64,
    level: Level,
    seconds: Range<u64>,
    lines: Vec<Line>,
    summaries: BTreeMap<u64, Vec<SeriesSummary<ReadingName>>>,
    ticks: BTreeMap<u64, u64>,
    /// The seconds of each line that a file holds and the read could not take.
    gaps: Vec<Gap>,
    /// The facts of the newest open or minute file the read took, and that file's minute, run
    /// and part. Hour and day files keep no facts.
    facts: Option<(Minute, FileFacts)>,
    /// The Apps the read ranks.
    apps: AppsAsked,
    /// The process groups of one App the read ranks, and the measures it ranks them under, none
    /// where it ranks no App's groups.
    groups: Option<GroupsAsked>,
    /// The Apps under each measure `apps` asks, and the groups under each measure `groups` asks, of
    /// each file the read took, over the file's own points.
    owners: Vec<Arc<FileOwners>>,
}

impl Spans {
    pub(super) fn new(plan: &Plan, points: &Points) -> Self {
        Self::of(plan.level(), plan.seconds().clone(), points.asked())
    }

    /// The spans of `level` over wall seconds `seconds` of the lines, the Apps under the measures
    /// and the groups that `(lines, apps, groups)` asks, before a file gives any.
    fn of(level: Level, seconds: Range<u64>, (lines, apps, groups): Asked<'_>) -> Self {
        Self {
            kept_from: 0,
            first_stamp: 0,
            level,
            seconds,
            lines: lines.to_vec(),
            summaries: BTreeMap::new(),
            ticks: BTreeMap::new(),
            gaps: Vec::new(),
            facts: None,
            apps: apps.clone(),
            groups: groups.cloned(),
            owners: Vec::new(),
        }
    }

    /// What these spans ask of each file.
    fn asked(&self) -> Asked<'_> {
        (&self.lines, &self.apps, self.groups.as_ref())
    }

    /// Takes in the spans, gaps and facts of `file`, the spans of the lines of these that a
    /// sealed file gave.
    fn take(&mut self, file: &Self) {
        assert_eq!(file.asked(), self.asked());
        for (&start, &ticks) in &file.ticks {
            self.add_ticks(start, ticks);
        }
        self.owners.extend(file.owners.iter().cloned());
        for (&start, summaries) in &file.summaries {
            for (position, summary) in summaries.iter().enumerate() {
                self.merge(start, position, summary);
            }
        }
        self.gaps.extend_from_slice(&file.gaps);
        if let Some(facts) = &file.facts {
            facts_newer(&mut self.facts, facts);
        }
    }

    /// Takes in wall seconds `seconds` of the lines at `positions` as a gap.
    fn gap(&mut self, positions: impl IntoIterator<Item = usize>, seconds: &Range<u64>) {
        for position in positions {
            self.gaps.push(Gap {
                line: self.lines[position],
                seconds: seconds.clone(),
            });
        }
    }

    /// Takes in the summary of line number `position` over a span of the files, as long as or
    /// shorter than the read's, that starts at wall second `start`. Spans of the level align to
    /// the epoch, so a shorter span lies within one of the read's.
    fn merge(&mut self, start: u64, position: usize, summary: &SeriesSummary<ReadingName>) {
        if !self.seconds.contains(&start) {
            return;
        }
        let span = self.level.span_seconds();
        let lines = self.lines.len();
        let summaries = self
            .summaries
            .entry(start.strict_div(span).strict_mul(span)) // floors to its span's start
            .or_insert_with(|| vec![SeriesSummary::default(); lines]);
        summaries[position].merge(Kind::Float, summary);
    }

    fn add_ticks(&mut self, second: u64, ticks: u64) {
        if ticks > 0 && self.seconds.contains(&second) {
            let span = self.level.span_seconds();
            let start = second.strict_div(span).strict_mul(span); // floors
            let count = self.ticks.entry(start).or_default();
            *count = count.strict_add(ticks);
        }
    }

    fn add_totals(&mut self, start: u64, totals: &[crate::minute::SpanTotals]) {
        for (index, span) in totals.iter().enumerate() {
            let offset = u64_from_usize(index).strict_mul(self.level.span_seconds());
            self.add_ticks(start.strict_add(offset), span.seconds);
        }
    }

    /// Takes in each reading and gap of `seconds`, the points of an open file's seconds.
    fn add_seconds(&mut self, seconds: &Points) {
        assert_eq!(seconds.asked(), self.asked());
        self.owners.extend(seconds.owners.iter().cloned());
        self.gaps.extend_from_slice(&seconds.gaps);
        if let Some(facts) = &seconds.facts {
            facts_newer(&mut self.facts, facts);
        }
        for index in 0..seconds.count() {
            let name = seconds.place(index).name();
            self.add_ticks(name.wall_second, 1);
            for position in 0..self.lines.len() {
                if let Some(value) = seconds.value(index, self.lines[position]) {
                    let mut summary = SeriesSummary::default();
                    summary.add(
                        Kind::Float,
                        Named {
                            reading: Reading::line(value),
                            name,
                        },
                    );
                    self.merge(name.wall_second, position, &summary);
                }
            }
        }
    }

    /// Puts in `points` each span that holds a reading of a line or of an App or a process group,
    /// oldest first, and each gap within the spans.
    fn points(self, points: &mut Points) {
        assert_eq!(points.asked(), self.asked());
        assert_eq!(points.level, self.level);
        points.gaps_take(&self.gaps, &self.seconds);
        points.gaps_sort();
        let none = vec![SeriesSummary::default(); self.lines.len()];
        for start in self.points_held() {
            points.spans.push(start);
            points.span_ticks.push(self.ticks.get(&start).copied().unwrap_or(0));
            for summary in self.summaries.get(&start).unwrap_or(&none) {
                points
                    .values
                    .push(summary.first.map(|first| first.reading.line_value()));
                points.highs.push(summary.high.map(|high| High {
                    value: high.reading.line_value(),
                    name: high.name,
                }));
            }
        }
        points.facts = self.facts;
        points.owners = self.owners;
    }

    /// The first wall second of each span that holds a reading of a line or of an App or a
    /// process group, as a read at the second level holds each second the files hold, whatever it
    /// asks.
    fn points_held(&self) -> BTreeSet<u64> {
        let span = self.level.span_seconds();
        let lines = self
            .summaries
            .iter()
            .filter(|(_, summaries)| summaries.iter().any(|summary| summary.first.is_some()))
            .map(|(&start, _)| start);
        let owners = self
            .owners
            .iter()
            .flat_map(|owners| owners.starts(&self.seconds))
            .map(|second| second.strict_div(span).strict_mul(span)); // floors to its span's start
        lines.chain(owners).collect()
    }
}

/// An hour or day file opened, with the runs every summary of it names.
struct OpenedPeriod {
    file: File,
    runs: Vec<[u8; 16]>,
    first_stamp: u64,
}

/// The hours replaced by a day file and any day files opened to find them.
#[derive(Default)]
struct DaySources {
    places: Vec<(FileName, u64)>,
    opened: Vec<(FileName, OpenedPeriod)>,
}

/// The spans a sealed file gave a read of its lines at a level, which a later read takes rather
/// than read the file again, since a sealed file never changes.
pub(super) struct SummarizedFile {
    name: FileName,
    /// The level of the spans the read took of the file.
    level: Level,
    /// The file's spans over its own seconds, which a read's spans take as far as they reach.
    spans: Spans,
    /// The places of a day file's header, the hours it holds, which the plan reads before it
    /// chooses a day's other files. None for any other file.
    places: Option<u64>,
}

impl Reader {
    /// Reads into `points` the spans of `plan`, a plan at a level of summaries, from the
    /// recording at `root`. Keeps the spans of each sealed file it took for the next read, and
    /// lets go of those it did not take, so it keeps at most one read's files.
    pub(super) fn read_summaries(
        &mut self,
        root: &Directory,
        plan: &Plan,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        assert!(plan.level() > Level::Second);
        let mut spans = Spans::new(plan, points);
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let (opens, parts) = self.read_opens(root, plan, points)?;
        // An open file the listing left out may hold any minute of the plan, of any day.
        if parts.past_bound {
            spans.gap(0..spans.lines.len(), plan.seconds());
        }
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        let mut minutes = Vec::new();
        let refused = self.days_listed(root, plan, |reader, listing| {
            minutes.extend(listing.listed.iter().filter_map(read_summaries_minute));
            reader.read_summaries_listed(listing, plan, (&mut taken, &mut kept), &mut spans)
        })?;
        kept.retain(|file| parts.stable(file.name));
        self.summarized = kept;
        for seconds in &refused {
            spans.gap(0..spans.lines.len(), seconds);
        }

        let closed = self.closed.iter().map(|part| (&part.minute, &part.points));
        for (minute, file) in opens
            .iter()
            .map(|(minute, file)| (minute, file))
            .chain(closed)
        {
            // A minute file replaces the open file of its minute, run and part whether or not
            // the read took it, since an hour or a day file the read took in its place holds
            // its seconds, which the open file would add again.
            if !minutes.contains(minute) {
                spans.add_seconds(file);
            }
        }
        spans.points(points);
        Ok(())
    }

    /// Takes into `spans` the files of `plan` that `listing` names and `taken` does not, and adds
    /// each to `taken`, and the spans of each sealed file it took to `kept`. False where a file
    /// was gone when opened, on a listing before the day's last, so that the day is to be listed
    /// again.
    fn read_summaries_listed(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        (taken, kept): (&mut Vec<FileName>, &mut Vec<SummarizedFile>),
        spans: &mut Spans,
    ) -> Result<bool, ReadError> {
        let DayListing { day, listed, last } = *listing;
        let mut days = DaySources::default();
        if !self.read_summaries_days(listing, plan, &mut days, spans)? {
            return Ok(false);
        }
        let mut files = plan.files(listed, &days.places);
        // An hour that crosses the cutoff adds its minute files to the plan.
        // Each file in the listing can be taken at most once.
        for index in 0..listed.len() {
            let Some(&name) = files.get(index) else { break };
            if taken.contains(&name) {
                continue;
            }
            let level = plan.spans_level(&name);
            let file = match self.read_summaries_listed_kept(
                &name,
                spans.asked(),
                level,
                plan.stamp_kept_min,
            ) {
                Some(file) => Ok(Some(file)),
                None => self.read_summaries_listed_read(
                    day,
                    &days.opened,
                    &name,
                    (spans.asked(), level, plan.stamp_kept_min),
                ),
            };
            match file {
                Ok(None) => {
                    let FileName::Hour { wall_hour, .. } = name else {
                        unreachable!("only a mixed hour needs its minutes");
                    };
                    files.extend(plan.minutes(listed, |hour| hour == wall_hour));
                    continue;
                }
                Ok(Some(file)) => {
                    spans.take(&file.spans);
                    kept.push(file);
                }
                Err(error) => match self.untaken(error, name, last)? {
                    Untaken::Gap => {
                        spans.gap(0..spans.lines.len(), &read_summaries_listed_seconds(&name));
                    }
                    Untaken::Gone => return Ok(false),
                },
            }
            taken.push(name);
        }
        Ok(true)
    }

    /// Only a day whose oldest input is retained can stand in for its hours.
    fn read_summaries_days(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        days: &mut DaySources,
        spans: &mut Spans,
    ) -> Result<bool, ReadError> {
        let DayListing { day, listed, last } = *listing;
        for name in plan.day_files(listed) {
            let places = self
                .summarized
                .iter()
                .find(|file| file.name == name && file.spans.first_stamp >= plan.stamp_kept_min);
            if let Some(places) = places.and_then(|file| file.places) {
                days.places.push((name, places));
                continue;
            }
            match self.read_summaries_period(day, &name, Period::Day) {
                Ok(opened) if opened.first_stamp < plan.stamp_kept_min => {}
                Ok(opened) => {
                    days.places.push((name, self.day.header().places));
                    days.opened.push((name, opened));
                }
                // The plan reads the day's hours from the hour and minute files the day file
                // would have replaced, as far as they remain.
                Err(error) => match self.untaken(error, name, last)? {
                    Untaken::Gap => {
                        spans.gap(0..spans.lines.len(), &read_summaries_listed_seconds(&name));
                    }
                    Untaken::Gone => return Ok(false),
                },
            }
        }
        Ok(true)
    }

    /// The spans at `level` of what `asked` names the last read kept of the sealed file `name`,
    /// which this read takes from it, none where it kept none.
    fn read_summaries_listed_kept(
        &mut self,
        name: &FileName,
        asked: Asked<'_>,
        level: Level,
        kept_from: u64,
    ) -> Option<SummarizedFile> {
        let index = self.summarized.iter().position(|file| {
            file.name == *name
                && file.level == level
                && file.spans.asked() == asked
                && (file.spans.kept_from..=file.spans.first_stamp).contains(&kept_from)
        })?;
        Some(self.summarized.swap_remove(index))
    }

    /// Reads the spans at `level` of what `asked` names of the sealed file `name` in `day`, a day
    /// file opened as `day_sources` holds it where it holds it.
    fn read_summaries_listed_read(
        &mut self,
        day: &Directory,
        day_sources: &[(FileName, OpenedPeriod)],
        name: &FileName,
        (asked, level, kept_from): (Asked<'_>, Level, u64),
    ) -> Result<Option<SummarizedFile>, ReadError> {
        let mut spans = Spans::of(level, read_summaries_listed_seconds(name), asked);
        spans.kept_from = kept_from;
        let places = match name {
            FileName::Day { .. } => {
                let opened = match day_sources.iter().find(|(day, _)| day == name) {
                    Some((_, opened)) => opened,
                    None => &self.read_summaries_period(day, name, Period::Day)?,
                };
                self.read_summaries_day(opened, name, level, &mut spans)?;
                Some(self.day.header().places)
            }
            FileName::Hour { .. } => {
                if !self.read_summaries_hour(day, name, level, &mut spans)? {
                    return Ok(None);
                }
                None
            }
            FileName::Minute { .. } => {
                self.read_summaries_minute(day, name, level, &mut spans)?;
                None
            }
            FileName::Open { .. } => {
                unreachable!("the plan takes no open file from a day directory");
            }
        };
        Ok(Some(SummarizedFile {
            name: *name,
            level,
            spans,
            places,
        }))
    }

    /// Opens the hour or day file `name` of `period` in `day`, checks its header against its
    /// name, and reads its runs, which every summary of the file names, through the reader of
    /// that period. A day file whose runs fail is refused here, before the plan takes it in place
    /// of its hours.
    fn read_summaries_period(
        &mut self,
        day: &Directory,
        name: &FileName,
        period: Period,
    ) -> Result<OpenedPeriod, ReadError> {
        let file = self.file_opened(day, name)?;
        let reader = match period {
            Period::Hour => &mut self.hour,
            Period::Day => &mut self.day,
        };
        reader.reread(&file)?;
        name.period_check(period, reader.header())?;
        let runs = reader.runs(&file)?;
        let first_stamp = match reader.oldest_stamp(&file) {
            Ok(stamp) => stamp,
            Err(ReadError::Refused) => 0,
            Err(error) => return Err(error),
        };
        Ok(OpenedPeriod {
            file,
            runs,
            first_stamp,
        })
    }

    /// Takes the spans of `level` of the hour file `name` in `day` into `spans`.
    fn read_summaries_hour(
        &mut self,
        day: &Directory,
        name: &FileName,
        level: Level,
        spans: &mut Spans,
    ) -> Result<bool, ReadError> {
        let opened = self.read_summaries_period(day, name, Period::Hour)?;
        if opened.first_stamp < spans.kept_from {
            return Ok(false);
        }
        spans.first_stamp = opened.first_stamp;
        period_spans_take(&mut self.hour, (&opened.file, &opened.runs), level, spans)?;
        Ok(true)
    }

    /// Takes the spans of `level` of the day file `name`, opened with its runs as `opened`, into
    /// `spans`.
    fn read_summaries_day(
        &mut self,
        OpenedPeriod {
            file,
            runs,
            first_stamp,
        }: &OpenedPeriod,
        name: &FileName,
        level: Level,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        // The day file's header was read when the plan asked for its hours, and another day's
        // file may have been read since.
        if *first_stamp < spans.kept_from {
            return Err(ReadError::Refused);
        }
        spans.first_stamp = *first_stamp;
        self.day.reread(file)?;
        name.period_check(Period::Day, self.day.header())?;
        period_spans_take(&mut self.day, (file, runs), level, spans)
    }

    /// Takes the spans of `level`, the ten-second spans a minute file keeps, of the minute file
    /// `name` in `day` into `spans`.
    fn read_summaries_minute(
        &mut self,
        day: &Directory,
        name: &FileName,
        level: Level,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        assert_eq!(level, Level::TenSeconds);
        let file = self.file_opened(day, name)?;
        self.decoder.read_summaries_minute(&file, name, spans)
    }
}

impl FileDecoder {
    /// Takes the ten-second spans of the minute file `file`, named `name`, into `spans`.
    pub(super) fn read_summaries_minute(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        name: &FileName,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        self.minute.reread(file)?;
        name.minute_check(self.minute.header())?;
        if spans.kept_from > 0 {
            spans.first_stamp = self.minute.oldest_stamp(file)?;
            if spans.first_stamp < spans.kept_from {
                let request = Points {
                    apps: spans.apps.clone(),
                    groups: spans.groups.clone(),
                    kept_from: spans.kept_from,
                    ..Points::new(&spans.lines)
                };
                let seconds = self.read_sealed_minute(file, name, &request, &request.readings())?;
                spans.first_stamp = seconds.first_stamp;
                spans.add_seconds(&seconds);
                return Ok(());
            }
        }
        let header = self.minute.header();
        let minute = (header.wall_minute, header.run, header.part);
        facts_newer(&mut spans.facts, &(minute, of_file_facts(&header.facts)?));
        let (seconds, run) = (minute_seconds(header.wall_minute), header.run);
        spans.add_totals(seconds.start, &header.spans[..crate::minute::SPANS]);
        let minute = &mut self.minute;
        minute.load(file, &summaries_minute_columns(spans.asked()))?;
        // A minute file holds one run, and its decoder refuses a name of any other.
        summaries_take(
            spans,
            (seconds, Level::TenSeconds.span_seconds()),
            |_| run,
            |summarized, each| minute.summaries_each(file, summarized, each),
        )?;
        let mut read = Vec::new();
        for owners in owners_read(spans.asked()) {
            read.extend(owners_kept(self.read_apps_spans_minute(file, owners))?);
        }
        spans.owners.extend(read);
        Ok(())
    }
}

/// The ids of the columns of a minute file that a ten-second read of `asked` decodes: the
/// summaries of its lines, and the owners and their summaries under each measure it ranks owners
/// under. They all lie before the file's seconds, so one load reads them at once.
fn summaries_minute_columns(asked: Asked<'_>) -> Vec<u64> {
    let (lines, ..) = asked;
    let mut columns: Vec<u64> = lines
        .iter()
        .map(|line| ids::line_summary(ids::TEN_SECONDS, line.code()))
        .collect();
    for (measure, owners) in owners_read(asked) {
        // A read of an App's process groups finds the App among the Apps first.
        columns.push(ids::APPS);
        match owners {
            Owners::Apps | Owners::App(_) => {
                columns.push(ids::app_summary(ids::TEN_SECONDS, measure));
            }
            Owners::GroupsOf(_) => {
                columns.extend([ids::GROUPS, ids::group_summary(ids::TEN_SECONDS, measure)]);
            }
        }
    }
    columns
}

/// Takes the spans of `level` of the hour or day file `reader` last read, `file`, whose runs are
/// `runs`, into `spans`.
fn period_spans_take(
    reader: &mut PeriodFile,
    (file, runs): (&File, &[[u8; 16]]),
    level: Level,
    spans: &mut Spans,
) -> Result<(), ReadError> {
    let period = reader.period();
    let start = reader.header().start.strict_mul(period.seconds());
    let seconds = start..start.strict_add(period.seconds());
    spans.add_totals(start, reader.header().totals(period, level));
    summaries_take(
        spans,
        (seconds, level.span_seconds()),
        |name_run| runs[usize_from_u32(name_run)],
        |summarized, each| reader.summaries_each(file, level, summarized, each),
    )?;
    let mut read = Vec::new();
    for owners in owners_read(spans.asked()) {
        read.extend(owners_kept(read_apps_spans_period(
            reader, file, level, owners,
        ))?);
    }
    spans.owners.extend(read);
    Ok(())
}

/// Takes into `spans` the summaries of each of its line codes that `summaries_each` hands, a
/// file's over spans of `span_seconds` from the first of its wall seconds `seconds`, each name's
/// run the one `run_of` gives for the name's run in the file. A code whose column fails its
/// checks is a gap of its lines over the file's seconds. The file's decoder hands a column's
/// summaries only once the whole column has passed its checks, each name's run among the file's
/// runs, so no span of a refused column is taken.
fn summaries_take(
    spans: &mut Spans,
    (seconds, span_seconds): (Range<u64>, u64),
    run_of: impl Fn(u32) -> [u8; 16],
    mut summaries_each: impl FnMut(
        Summarized,
        &mut dyn FnMut(u32, usize, &SeriesSummary),
    ) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    for (code, positions) in summaries_take_lines_by_code(&spans.lines) {
        let Some(summarized) = Summarized::line(code) else {
            unreachable!("this build knows every line it draws");
        };
        let handed = summaries_each(summarized, &mut |instance, span, summary| {
            let span_start = seconds
                .start
                .strict_add(span_seconds.strict_mul(u64_from_usize(span)));
            assert!(seconds.contains(&span_start));
            let named = summaries_take_named(summary, |name| ReadingName {
                wall_second: seconds.start.strict_add(u64::from(name.offset)),
                run: run_of(name.run),
                part: name.part,
                tick: name.tick,
            });
            for &position in &positions {
                if spans.lines[position].instance() == instance {
                    spans.merge(span_start, position, &named);
                }
            }
        });
        match handed {
            Ok(()) => {}
            Err(ReadError::Refused) => spans.gap(positions, &seconds),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The minute, run and part of `name`, where it names a minute file.
fn read_summaries_minute(name: &FileName) -> Option<(u64, [u8; 16], u32)> {
    match *name {
        FileName::Minute {
            wall_minute,
            run,
            part,
            ..
        } => Some((wall_minute, run, part)),
        _ => None,
    }
}

/// The wall seconds of the sealed file `name`.
fn read_summaries_listed_seconds(name: &FileName) -> Range<u64> {
    let (start, period) = match *name {
        FileName::Minute { wall_minute, .. } => return minute_seconds(wall_minute),
        FileName::Hour { wall_hour, .. } => (wall_hour, Period::Hour.seconds()),
        FileName::Day { wall_day, .. } => (wall_day, Period::Day.seconds()),
        FileName::Open { .. } => unreachable!("an open file is not sealed"),
    };
    let start = start.strict_mul(period);
    start..start.strict_add(period)
}

/// Each line code of `lines` and the positions of its lines in `lines`, so a file's column of a
/// code is decoded once for all its instances.
fn summaries_take_lines_by_code(lines: &[Line]) -> BTreeMap<u16, Vec<usize>> {
    let mut by_code: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (position, line) in lines.iter().enumerate() {
        by_code.entry(line.code()).or_default().push(position);
    }
    by_code
}

/// `summary` with each name the one `name_of` gives.
fn summaries_take_named(
    summary: &SeriesSummary,
    name_of: impl Fn(Name) -> ReadingName,
) -> SeriesSummary<ReadingName> {
    let named = |named: Option<Named>| {
        named.map(|Named { reading, name }| Named {
            reading,
            name: name_of(name),
        })
    };
    SeriesSummary {
        first: named(summary.first),
        high: named(summary.high),
    }
}
