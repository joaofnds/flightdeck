//! A read at a level of summaries (docs/recording-format.md, Which level a chart reads): each
//! span's mean and highest reading of each line, merged from the coarsest files that keep the
//! span and, for the spans the files have not summarized yet, from the open files' seconds.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::apps::{FileOwners, Origin};
use super::open_cache::{POINT_BYTES_MAX, SharedBudget, allocated, charge, selection_bytes};
use super::plan::Plan;
use super::question::{Asked, Question};
use super::{
    DayListing, FileDecoder, FileFacts, Gap, Losses, MINUTE_SECONDS, Minute, OpenParts, Points,
    Reader, ReadingName, Untaken, facts_newer, minute_seconds, of_file_facts,
};
use crate::Refusal;
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::directory::Directory;
use crate::level::Level;
use crate::lines::counts::{self, Count};
use crate::lines::{Line, LineCode};

use crate::names::FileName;
use crate::period::{LeftOut, Period, PeriodFile, PeriodHeader, Source};
use crate::summary::LineSummary;
use crate::{ReadAt, ReadError};

mod hours;
mod joined;
mod measures;
mod rows;

use hours::hours_together;
use joined::Unread;
use measures::period_owners_take;

/// What a read decodes a listed file for: the listing that names it, the plan it is read under and
/// what the read asks of it.
type Listed<'a> = (&'a DayListing<'a>, &'a Plan, Asked<'a>);

/// What the threads that decode the files of one read share.
#[derive(Clone, Copy)]
struct Decoding<'a> {
    /// Bounds the rows the files add.
    rows: &'a SharedBudget,
    /// Counts the files opened.
    opened: &'a AtomicU64,
    /// The threads each hour or day file decodes its measures on.
    threads: usize,
}

#[derive(Clone, Copy, Default)]
struct LineSpan {
    values: LineSummary<ReadingName>,
    count: Count,
}

/// The spans of a read and, for each, the summary of each line of its points as far as the
/// files read so far give it.
#[derive(Clone)]
pub(super) struct Spans {
    kept_from: u64,
    first_stamp: u64,
    level: Level,
    seconds: Range<u64>,
    lines: Vec<Line>,
    summaries: BTreeMap<u64, Vec<LineSpan>>,
    ticks: BTreeMap<u64, u64>,
    /// The seconds of each line that a file holds and the read could not take.
    gaps: Vec<Gap>,
    unread: Vec<Range<u64>>,
    incomplete: bool,
    /// The facts of the newest file the read took, and that file's minute, run and part.
    facts: Option<(Minute, FileFacts)>,
    questions: Vec<Arc<Question>>,
    /// The owners each question asks of each file the read took, over the file's own points.
    owners: Vec<Arc<FileOwners>>,
    /// The wall seconds `owners` hold the Apps of. Those of an hour or day file have a point for
    /// each of its spans, and no App's reading in one outside these.
    apps_kept: Range<u64>,
    /// The wall seconds of the file whose rows answered the questions its sums do not.
    rows: Range<u64>,
}

impl Spans {
    pub(super) fn new(plan: &Plan, points: &Points) -> Self {
        Self::of(plan.level(), plan.seconds().clone(), points.asked())
    }

    /// The spans of `level` over wall seconds `seconds` of the lines and the owners `asked` names,
    /// before a file gives any.
    fn of(level: Level, seconds: Range<u64>, asked: Asked<'_>) -> Self {
        Self {
            kept_from: 0,
            first_stamp: 0,
            level,
            lines: asked.lines.to_vec(),
            apps_kept: seconds.clone(),
            seconds,
            summaries: BTreeMap::new(),
            ticks: BTreeMap::new(),
            gaps: Vec::new(),
            unread: Vec::new(),
            incomplete: false,
            facts: None,
            questions: asked.questions.to_vec(),
            owners: Vec::new(),
            rows: 0..0,
        }
    }

    /// Charge the file and its spans. Each owner is charged when its keys are shared.
    fn charge_spans(&self, left: &mut usize) -> Result<(), ReadError> {
        charge(left, size_of::<SummarizedFile>())?;
        charge(left, selection_bytes(self.asked(), self.facts.as_ref()))?;
        charge(left, self.ticks.len().strict_mul(size_of::<(u64, u64)>()))?;
        charge(
            left,
            self.summaries
                .len()
                .strict_mul(size_of::<(u64, Vec<LineSpan>)>()),
        )?;
        charge(left, allocated(&self.lines))?;
        charge(left, allocated(&self.gaps))?;
        charge(left, allocated(&self.owners))?;
        for rows in self.summaries.values() {
            charge(left, allocated(rows))?;
        }
        Ok(())
    }

    /// What these spans ask of each file.
    fn asked(&self) -> Asked<'_> {
        Asked {
            lines: &self.lines,
            questions: &self.questions,
        }
    }

    /// The owners of these as their file answers `asked`, which asks something else than these
    /// do, with the rows `joining` give of those these let go of. None where only reading the file
    /// again tells.
    fn owners_renamed(
        &self,
        asked: Asked<'_>,
        joining: &[Arc<FileOwners>],
    ) -> Option<Vec<Arc<FileOwners>>> {
        let owners = self.owners_with_questions(asked)?;
        let renamed = owners.into_iter().map(|(owners, question)| {
            if owners.answers(question) {
                Some(Arc::clone(owners))
            } else {
                owners.renamed(question, joining).map(Arc::new)
            }
        });
        renamed.collect()
    }

    /// The owners of these, each beside the question of `asked` in place of the one they answer.
    /// None where `asked` asks of the file more than to keep others apart.
    fn owners_with_questions<'a>(
        &'a self,
        asked: Asked<'a>,
    ) -> Option<Vec<(&'a Arc<FileOwners>, &'a Arc<Question>)>> {
        if self.lines != asked.lines || self.questions.len() != asked.questions.len() {
            return None;
        }
        let questions = self.questions.iter().zip(asked.questions);
        let renamed = |(held, question): (&Arc<Question>, &Arc<Question>)| {
            held == question || question.shares_sums(held)
        };
        if !questions.clone().all(renamed) {
            return None;
        }
        let owners = self.owners.iter().map(|owners| {
            let (_, question) = questions.clone().find(|(held, _)| owners.answers(held))?;
            Some((owners, question))
        });
        owners.collect()
    }

    /// Makes these answer `asked` with `owners`.
    fn rename(&mut self, asked: Asked<'_>, owners: Vec<Arc<FileOwners>>) {
        self.questions = asked.questions.to_vec();
        self.owners = owners;
    }

    /// Takes in the spans, gaps and facts of `file`, the spans of the lines of these that a
    /// sealed file gave.
    fn take(&mut self, file: &Self) -> Result<(), ReadError> {
        assert_eq!(file.asked(), self.asked());
        self.take_machine(&file.ticks, &file.summaries)?;
        self.owners.extend(file.owners.iter().cloned());
        self.incomplete |= file.incomplete;
        self.gaps.extend_from_slice(&file.gaps);
        if let Some(facts) = &file.facts {
            facts_newer(&mut self.facts, facts);
        }

        Ok(())
    }

    /// Only fold a minute after checking every ten-second span's counts and peak names.
    fn reduce_minute(&mut self) -> Result<(), ReadError> {
        assert_eq!(self.level, Level::TenSeconds);
        assert_eq!(
            self.seconds.end.strict_sub(self.seconds.start),
            Level::Minute.span_seconds()
        );
        let ticks = std::mem::take(&mut self.ticks);
        let summaries = std::mem::take(&mut self.summaries);

        // A loss tied to a specific tick keeps its own identity.
        let start = self.seconds.start;
        FileOwners::fold_losses(&mut self.owners, |_, tick| tick.is_none().then_some(start))?;
        self.level = Level::Minute;
        self.take_machine(&ticks, &summaries)
    }

    /// Folds the minutes of an hour file into the spans of `level`, each of whole minutes, so
    /// a chart of many hours keeps no row that it does not draw.
    fn reduce_hour(&mut self, level: Level) -> Result<(), ReadError> {
        assert!(self.level >= Level::Minute);
        assert!(self.level < level);
        let ticks = std::mem::take(&mut self.ticks);
        let summaries = std::mem::take(&mut self.summaries);

        for owner in &mut self.owners {
            if let Some(reduced) = owner.reduced_hour(level)? {
                *owner = Arc::new(reduced);
            }
        }
        self.level = level;
        self.take_machine(&ticks, &summaries)
    }

    fn take_machine(
        &mut self,
        ticks: &BTreeMap<u64, u64>,
        summaries: &BTreeMap<u64, Vec<LineSpan>>,
    ) -> Result<(), ReadError> {
        for (&start, &ticks) in ticks {
            self.add_ticks(start, ticks);
        }

        for (&start, summaries) in summaries {
            for (position, summary) in summaries.iter().enumerate() {
                if let Some(target) = self.line(start, position) {
                    target.values.merge(&summary.values);
                    target.count.merge(&summary.count)?;
                }
            }
        }

        Ok(())
    }

    /// An unread source may have contributed to any line or owner in its interval.
    fn gap(&mut self, seconds: &Range<u64>, left: &mut usize) -> Result<(), ReadError> {
        if seconds.start >= self.seconds.end || self.seconds.start >= seconds.end {
            return Ok(());
        }
        charge(left, size_of::<Gap>().strict_mul(self.lines.len()))?;
        charge(left, size_of::<Range<u64>>())?;
        self.incomplete = true;
        self.unread.push(seconds.clone());
        for &line in &self.lines {
            self.gaps.push(Gap {
                line,
                seconds: seconds.clone(),
            });
        }
        Ok(())
    }

    /// The number of lost ticks is unknown. Mark each affected span once,
    /// even if more than one file could have supplied its missing readings.
    fn mark_unread(&mut self, left: &mut usize) -> Result<(), ReadError> {
        self.unread.sort_unstable_by_key(|range| range.start);
        let width = self.level.span_seconds();
        let mut gaps = self.unread.iter().peekable();
        let refused = super::Evidence {
            refused: 1,
            ..super::Evidence::default()
        };
        let unread = Losses {
            anyone: refused,
            ..Losses::default()
        };
        for &start in self.ticks.keys() {
            while gaps.next_if(|gap| gap.end <= start).is_some() {}
            if gaps
                .peek()
                .is_none_or(|gap| gap.start >= start.strict_add(width))
            {
                continue;
            }
            let lines = self
                .summaries
                .entry(start)
                .or_insert_with(|| vec![LineSpan::default(); self.lines.len()]);
            for line in lines {
                line.count.evidence.merge(&refused)?;
            }
            for ranking in (self.questions.iter()).flat_map(Question::rankings) {
                let loss = FileOwners::loss(ranking, start, None, &unread);
                charge(
                    left,
                    loss.kept_bytes().strict_add(size_of::<Arc<FileOwners>>()),
                )?;
                self.owners.push(Arc::new(loss));
            }
        }
        Ok(())
    }

    /// Takes in the summary of line number `position` over a span of the files, as long as or
    /// shorter than the read's, that starts at wall second `start`. Spans of the level align to
    /// the epoch, so a shorter span lies within one of the read's.
    fn line(&mut self, start: u64, position: usize) -> Option<&mut LineSpan> {
        if !self.seconds.contains(&start) {
            return None;
        }
        let span = self.level.span_seconds();
        let lines = self.lines.len();
        let summaries = self
            .summaries
            .entry(start.strict_div(span).strict_mul(span)) // floors to its span's start
            .or_insert_with(|| vec![LineSpan::default(); lines]);
        Some(&mut summaries[position])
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
    fn add_seconds(&mut self, seconds: &Points) -> Result<(), ReadError> {
        assert_eq!(seconds.asked(), self.asked());
        self.owners.extend(seconds.owners.iter().cloned());
        self.incomplete |= seconds.incomplete;
        self.gaps.extend_from_slice(&seconds.gaps);
        if let Some(facts) = &seconds.facts {
            facts_newer(&mut self.facts, facts);
        }
        for index in 0..seconds.count() {
            let name = seconds.place(index).name();
            self.add_ticks(name.wall_second, 1);
            for position in 0..self.lines.len() {
                let line = self.lines[position];
                let Some(target) = self.line(name.wall_second, position) else {
                    continue;
                };
                target.count.merge(&Count {
                    ticks: 1,
                    evidence: seconds.evidence(index, line),
                })?;
                if let Some(value) = seconds.value(index, line) {
                    target.values.add(value, name);
                }
            }
        }
        Ok(())
    }

    /// Keep a baseline-only tick visible as a span with no measured value.
    fn points(self, points: &mut Points) {
        assert_eq!(points.asked(), self.asked());
        assert_eq!(points.level, self.level);
        points.incomplete = self.incomplete;
        points.gaps_take(&self.gaps, &self.seconds);
        points.gaps_sort();
        let none = vec![LineSpan::default(); self.lines.len()];
        for (&start, &ticks) in &self.ticks {
            points.spans.push(start);
            points.span_ticks.push(ticks);
            for line in self.summaries.get(&start).unwrap_or(&none) {
                let mut evidence = line.count.evidence;
                evidence.missing = evidence
                    .missing
                    .strict_add(ticks.strict_sub(line.count.ticks));
                points.evidence.push(evidence);
                let summary = &line.values;
                points.values.push(summary.mean().map(super::Sample::Value));
                points.highs.push(summary.high);
            }
        }
        points.facts = self.facts;
        points.owners = self.owners;
    }

    /// Require the tick counts in the shared row to match the checked file totals.
    /// Each line can have fewer contributing ticks, for example when a CPU disappears.
    fn counts_take(
        &mut self,
        column: (crate::column::Entry, &[u8]),
        step: u64,
    ) -> Result<(), ReadError> {
        let start = self.seconds.start;
        let width = self.seconds.end.strict_sub(start);
        let spans = crate::convert::usize_from_u64(width.strict_div(step));
        let mut totals = BTreeMap::<u64, Count>::new();
        counts::each(column, spans, |line, index, count| {
            let second = start.strict_add(u64_from_usize(index).strict_mul(step));
            let span = self.level.span_seconds();
            let key = second.strict_sub(second.strict_rem(span));
            if let Some(line) = line {
                for position in 0..self.lines.len() {
                    if self.lines[position] == line {
                        let target = self.line(second, position).ok_or(Refusal)?;
                        target.count.merge(count)?;
                        if target.count.ticks > self.ticks.get(&key).copied().unwrap_or(0) {
                            return Err(Refusal);
                        }
                    }
                }
            } else {
                totals.entry(key).or_default().merge(count)?;
            }
            Ok(())
        })?;
        if totals.len() != self.ticks.len() {
            return Err(ReadError::Refused);
        }
        for (start, count) in totals {
            if self.ticks.get(&start) != Some(&count.ticks) {
                return Err(ReadError::Refused);
            }
            let losses = Losses::of_row(&count.evidence);
            let asked = Asked {
                lines: &self.lines,
                questions: &self.questions,
            };
            for (ranking, lost) in asked.lost(&losses) {
                self.owners
                    .push(Arc::new(FileOwners::loss(ranking, start, None, &lost)));
            }
        }
        Ok(())
    }

    /// The ranges must partition the period totals, including spans with no
    /// requested readings. Count runs in chunks at the selected span edges.
    fn verify_counts(&self, sources: &[Source]) -> Result<(), ReadError> {
        let span = self.level.span_seconds();
        let mut ticks = BTreeMap::<u64, u64>::new();
        let mut previous: Option<&Source> = None;
        for source in sources {
            if let Some(last) = previous
                && last.generation() == source.generation()
                && source.tick.strict_sub(last.tick) < last.count
            {
                return Err(ReadError::Refused);
            }
            previous = Some(source);
            let mut first = source.minute.strict_mul(60).strict_add(source.offset);
            let end = first.strict_add(source.count);
            // Each range lies within one minute and crosses at most six spans.
            for _ in 0..crate::minute::SPANS {
                let start = first.strict_sub(first.strict_rem(span));
                let next = start.strict_add(span).min(end);
                let count = ticks.entry(start).or_default();
                *count = count.strict_add(next.strict_sub(first));
                if next == end {
                    break;
                }
                first = next;
            }
        }
        if ticks != self.ticks {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    /// A hold must be able to find each named peak in an actual source tick.
    fn verify(&self, sources: &[Source], origin: &Origin) -> Result<(), ReadError> {
        let valid = |name| sources_hold(sources, name);
        for line in self.summaries.values().flatten() {
            let summary = &line.values;
            if (summary.count > 0) != (line.count.evidence.measured > 0) {
                return Err(ReadError::Refused);
            }
            if summary.high.is_some_and(|high| !valid(high.name)) {
                return Err(ReadError::Refused);
            }
        }
        for owner in &self.owners {
            if !owner.highs_match(|name| origin.name_of(name).is_some_and(valid)) {
                return Err(ReadError::Refused);
            }
        }
        Ok(())
    }
}

/// Whether `name` names one of the ticks that `sources`, which are in order, count.
fn sources_hold(sources: &[Source], name: ReadingName) -> bool {
    let minute = name.wall_second / 60; // floors
    let key = (minute, name.run, name.part, name.tick);
    let end = sources.partition_point(|s| (s.minute, s.run, s.part, s.tick) <= key);
    sources[..end].last().is_some_and(|s| {
        let elapsed = name.tick.saturating_sub(s.tick);
        (s.minute, s.run, s.part) == (minute, name.run, name.part)
            && elapsed < s.count
            && s.offset.strict_add(elapsed) == name.wall_second % 60
    })
}

/// Stage a listing before merging it. A relist can replace several minutes
/// with an hour, so a failed attempt must contribute nothing.
#[derive(Default)]
struct DayRead {
    files: Vec<SummarizedFile>,
    gaps: Vec<Range<u64>>,
    missing: BTreeSet<Minute>,
}

impl DayRead {
    /// Collapse refused parts before expanding gaps across requested lines.
    fn gaps_take(
        &mut self,
        opens: &BTreeSet<Minute>,
        spans: &mut Spans,
        left: &mut usize,
    ) -> Result<(), ReadError> {
        let missing: BTreeSet<_> = self
            .missing
            .difference(opens)
            .map(|minute| minute.0)
            .collect();
        self.gaps.extend(missing.into_iter().map(minute_seconds));
        for seconds in &self.gaps {
            spans.gap(seconds, left)?;
        }
        Ok(())
    }
}

/// Reuse only the same file generation and, for a period, the same minute generations.
#[derive(Clone)]
pub(super) struct Coverage {
    /// None for the minutes of an hour without a file, which the read added up.
    inode: Option<u64>,
    /// The minute files a period was made from and the inode of each, in the order of their names.
    sources: Vec<(FileName, u64)>,
    /// The minutes of an hour without a file that were not added to the others.
    apart: Vec<FileName>,
    places: u64,
    /// Whether a period left nothing its minutes held out.
    complete: bool,
}

impl Coverage {
    fn read(
        &mut self,
        reader: &mut PeriodFile,
        name: FileName,
        file: &File,
    ) -> Result<Vec<Source>, ReadError> {
        reader.reread(file)?;
        name.period_check(reader.period(), reader.header())?;
        self.places = reader.header().places;
        self.complete = reader.header().left_out == LeftOut::default();
        let mut sources = Vec::new();
        reader.sources(file, &mut sources)?;
        sources.sort_unstable();
        self.sources.extend(sources.iter().map(Source::generation));
        self.sources.dedup();
        Ok(sources)
    }

    fn includes(&self, name: FileName, minute: u64) -> bool {
        let hour = minute / 60; // floors
        match name {
            FileName::Day { wall_day, .. } => {
                hour / 24 == wall_day && (self.places >> (hour % 24)) & 1 == 1
            }
            FileName::Hour { wall_hour, .. } => hour == wall_hour,
            _ => false,
        }
    }

    /// The minutes `plan` reads that the period was made from and `listing` no longer holds.
    fn gone(
        &self,
        name: FileName,
        listing: &DayListing<'_>,
        plan: &Plan,
        gone: &mut BTreeSet<Minute>,
    ) {
        for (minute, _) in &self.sources {
            if let Some(identity @ (wall_minute, run, _)) = read_summaries_minute(minute)
                && self.includes(name, wall_minute)
                && plan.takes_run(run)
                && minute_seconds(wall_minute).start < plan.seconds().end
                && minute_seconds(wall_minute).end > plan.seconds().start
                && source_gone(minute, listing, plan.stamp_kept_min)
            {
                gone.insert(identity);
            }
        }
    }

    /// Whether the file, as `listing` holds it, stands for the minutes it was made from. A minute
    /// that is gone, let go of once its hour had its file or lost, leaves the file all there is of
    /// it. While every one of them is there, a minute changed or added since the build says more
    /// than the file, so the read takes the minutes.
    fn matches(&self, name: FileName, listing: &DayListing<'_>, cutoff: u64) -> bool {
        let Some(inode) = self.inode else {
            let listed = |(name, inode): &(FileName, u64)| listing.inodes.get(name) == Some(inode);
            return self.sources.iter().all(listed);
        };
        if listing.inodes.get(&name) != Some(&inode) {
            return false;
        }
        if matches!(name, FileName::Minute { .. }) {
            return true;
        }
        let mut current = self.current(name, listing, cutoff);
        current.all(|minute| self.sources.binary_search(&minute).is_ok())
            || self.alone(name, listing, cutoff)
    }

    /// Whether a minute of the period the retention period keeps is gone, so the file is all that
    /// is left of it.
    fn alone(&self, name: FileName, listing: &DayListing<'_>, cutoff: u64) -> bool {
        self.sources.iter().any(|(minute, _)| {
            read_summaries_minute(minute).is_some_and(|minute| self.includes(name, minute.0))
                && source_gone(minute, listing, cutoff)
        })
    }

    /// The minute files of the period that `listing` holds and `cutoff` keeps.
    fn current(
        &self,
        name: FileName,
        listing: &DayListing<'_>,
        cutoff: u64,
    ) -> impl Iterator<Item = (FileName, u64)> {
        (listing.inodes.iter()).filter_map(move |(&file, &inode)| match file {
            FileName::Minute {
                wall_minute, stamp, ..
            } if stamp >= cutoff && self.includes(name, wall_minute) => Some((file, inode)),
            _ => None,
        })
    }

    /// The minutes of the period `plan` reads that the file, standing alone, was not made from,
    /// such as those of a run whose clock went back into it, which are read beside the file.
    fn beside(&self, name: FileName, listing: &DayListing<'_>, plan: &Plan) -> Vec<FileName> {
        if matches!(name, FileName::Minute { .. }) || self.inode.is_none() {
            return Vec::new();
        }
        let added = |minute: &FileName| {
            let known = |(source, _): &(FileName, u64)| source.same_minute(minute);
            read_summaries_minute(minute).is_some_and(|minute| self.includes(name, minute.0))
                && !self.sources.iter().any(known)
        };
        plan.minutes(listing.listed, |_| true)
            .filter(added)
            .collect()
    }
}

/// Whether `listing` holds no file of the minute, run and part of `source`, which `cutoff` keeps.
fn source_gone(source: &FileName, listing: &DayListing<'_>, cutoff: u64) -> bool {
    let FileName::Minute {
        wall_minute,
        run,
        part,
        stamp,
    } = *source
    else {
        return false;
    };
    let stamped = |stamp| FileName::Minute {
        wall_minute,
        run,
        part,
        stamp,
    };
    let mut files = listing.inodes.range(stamped(0)..=stamped(u64::MAX));
    stamp >= cutoff && files.next().is_none()
}

#[derive(Clone)]
pub(super) struct SummarizedFile {
    name: FileName,
    /// The level decoded from disk. A minute's retained machine rows can be coarser.
    level: Level,
    spans: Spans,
    coverage: Coverage,
}

impl SummarizedFile {
    /// The most points one of its lists of owners keeps.
    #[cfg(test)]
    pub(super) fn owner_points_max(&self) -> Option<usize> {
        (self.spans.owners.iter())
            .map(|owner| owner.point_count())
            .max()
    }

    /// Whether each of its lists of owners is in the compact form a read keeps.
    #[cfg(test)]
    pub(super) fn owners_packed(&self) -> bool {
        self.spans.owners.iter().all(|owner| owner.is_packed())
    }

    /// Whether this is the file `name` as `listing` holds it, read for the spans of `plan` or finer
    /// ones.
    fn stands(&self, listing: &DayListing<'_>, plan: &Plan, name: FileName) -> bool {
        let cutoff = plan.stamp_kept_min;
        self.name == name
            && self.level == plan.spans_level(&name)
            && (self.spans.kept_from..=self.spans.first_stamp).contains(&cutoff)
            && self.coverage.matches(name, listing, cutoff)
    }

    /// Whether the Apps kept of this file are all that `plan` asks of it.
    fn apps_reach(&self, plan: &Plan) -> bool {
        let (asked, kept) = (apps_kept(plan, &self.spans.seconds), &self.spans.apps_kept);
        kept.start <= asked.start && asked.end <= kept.end
    }

    /// Whether this is the file `name` as `listing` holds it, with all the spans and the owners'
    /// seconds a read of `plan` takes of it.
    fn serves(&self, listing: &DayListing<'_>, plan: &Plan, name: FileName) -> bool {
        self.stands(listing, plan, name)
            && self.spans.level <= plan.level()
            && self.apps_reach(plan)
            && (self.spans.rows.is_empty() || self.rows_reach(plan))
    }

    /// Whether no open file of `parts` can still change what this holds.
    fn stable(&self, parts: &OpenParts) -> bool {
        let mut sources = self.coverage.sources.iter();
        parts.stable(self.name)
            && (self.coverage.inode.is_some() || sources.all(|&(name, _)| parts.stable(name)))
    }

    /// Folds these into the spans a read at `level` draws, and packs their owners.
    fn fold(&mut self, level: Level) -> Result<(), ReadError> {
        let minute = matches!(self.name, FileName::Minute { .. });
        let fold = minute && self.spans.level == Level::TenSeconds && level >= Level::Minute;
        let start = fold.then_some(self.spans.seconds.start);
        if fold {
            self.spans.reduce_minute()?;
        } else if !minute && self.spans.level < level {
            self.spans.reduce_hour(level)?;
        }
        for index in 0..self.spans.owners.len() {
            let (before, rest) = self.spans.owners.split_at_mut(index);
            let preceding = before.iter().rfind(|owner| owner.has_shared_keys());
            if let Some(packed) = rest[0].packed(start, preceding.map(Arc::as_ref))? {
                rest[0] = Arc::new(packed);
            }
        }
        Ok(())
    }

    /// Charge retained child data across the whole query. Share and charge
    /// against the same preceding keys, even when losses intervene.
    fn retain(&mut self, left: &mut usize, previous: Option<&Self>) -> Result<(), ReadError> {
        charge(left, allocated(&self.coverage.sources))?;
        charge(left, allocated(&self.coverage.apart))?;
        self.spans.charge_spans(left)?;
        let mut preceding = previous
            .and_then(|file| {
                file.spans
                    .owners
                    .iter()
                    .rfind(|owner| owner.has_shared_keys())
            })
            .map(Arc::as_ref);
        for owner in &mut self.spans.owners {
            if let Some(last) = preceding {
                FileOwners::share_cached(owner, last);
            }
            charge(left, owner.kept_after(preceding))?;
            if owner.has_shared_keys() {
                preceding = Some(owner);
            }
        }

        Ok(())
    }

    /// Exclude only the open parts this result supersedes. A damaged source
    /// with a complete open copy contributes nothing from the sealed file.
    fn preferred(&self, intact: &BTreeSet<Minute>, remaining: &mut BTreeSet<Minute>) -> bool {
        if let Some(minute) = read_summaries_minute(&self.name) {
            if (self.spans.incomplete || !self.spans.gaps.is_empty()) && intact.contains(&minute) {
                return false;
            }
            remaining.remove(&minute);
        }
        for (source, _) in &self.coverage.sources {
            if let Some(minute) = read_summaries_minute(source) {
                remaining.remove(&minute);
            }
        }
        true
    }
}

impl Reader {
    /// Keep identities for at most the last exact window. A summary is
    /// optional here, but any surviving manifest can expose a vanished minute, and one that left
    /// nothing out still answers for it in spans.
    pub(super) fn known_inputs(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        kept: &mut BTreeMap<FileName, Coverage>,
        (summarized, missing): (&mut BTreeSet<Minute>, &mut BTreeSet<Minute>),
    ) -> Result<(), ReadError> {
        for name in plan.evidence(listing.listed) {
            self.owner.check()?;
            let inode = listing.inodes[&name];
            let cached = self
                .evidence
                .remove(&name)
                .filter(|proof| proof.inode == Some(inode));
            let coverage = if let Some(cached) = cached {
                cached
            } else {
                let mut proof = Coverage {
                    inode: Some(inode),
                    sources: Vec::new(),
                    apart: Vec::new(),
                    places: 0,
                    complete: true,
                };
                let read = self.file_opened(listing.day, &name).and_then(|file| {
                    listing.verify(&file, &name)?;
                    proof.read(self.decoder.taken().period(&name), name, &file)
                });
                match read {
                    Ok(_) => proof,
                    Err(
                        ReadError::Refused | ReadError::Unreadable(std::io::ErrorKind::NotFound),
                    ) => continue,
                    Err(error) => return Err(error),
                }
            };
            let gone = if coverage.complete {
                &mut *summarized
            } else {
                &mut *missing
            };
            coverage.gone(name, listing, plan, gone);
            kept.insert(name, coverage);
        }
        Ok(())
    }

    /// Reads into `points` the spans of `plan`, a plan at a level of summaries, from the
    /// recording at `root`. Keeps the spans of each sealed file it took for the next read, and
    /// lets go of those it did not take, so it keeps at most one read's files.
    pub(super) fn read_summaries(
        &mut self,
        root: &Directory,
        plan: &Plan,
        points: &mut Points,
        left: &mut usize,
    ) -> Result<(), ReadError> {
        assert!(plan.level() > Level::Second);
        let mut spans = Spans::new(plan, points);
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let parts = self.read_opens(root, plan, points)?;
        // An open file the listing left out may hold any minute of the plan, of any day.
        if parts.past_bound {
            spans.gap(plan.seconds(), left)?;
        }
        let mut kept = Vec::new();
        let mut cache_left = POINT_BYTES_MAX;
        let available = self.intact_opens();
        let mut remaining: BTreeSet<_> = self.open_points.iter().map(|part| part.minute).collect();
        let refused = self.days_listed(root, plan, |reader, listing| {
            let mut attempt = *left;
            let Some(mut day) =
                reader.read_summaries_listed(listing, plan, spans.asked(), &mut attempt)?
            else {
                return Ok(false);
            };
            *left = attempt;
            if spans.asked().unsaved().next().is_some() {
                let files = day.files.iter();
                (points.let_go).extend(files.flat_map(|file| file.rows_let_go(plan, listing)));
            }
            day.gaps_take(&available, &mut spans, left)?;
            for file in day.files {
                reader.owner.check()?;
                if !file.preferred(&available, &mut remaining) {
                    continue;
                }
                spans.take(&file.spans)?;
                // Keep bounded proofs even when a read reaches years of day files.
                if charge(&mut cache_left, allocated(&file.coverage.sources)).is_ok() {
                    kept.push(file);
                }
            }
            Ok(true)
        })?;
        kept.retain(|file| file.stable(&parts));
        self.summarized = kept;
        for seconds in &refused {
            spans.gap(seconds, left)?;
        }

        for part in &self.open_points {
            self.owner.check()?;
            if remaining.contains(&part.minute) {
                if part.points.incomplete {
                    spans.gap(&minute_seconds(part.minute.0), left)?;
                }
                spans.add_seconds(&part.points)?;
            }
        }
        spans.mark_unread(left)?;
        spans.points(points);
        self.owner.check()
    }

    /// Try a day before its hours, and an hour before its minutes. A refused
    /// period never contributes a prefix of its columns or its owner totals.
    fn read_summaries_listed(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        asked: Asked<'_>,
        left: &mut usize,
    ) -> Result<Option<DayRead>, ReadError> {
        let mut day = DayRead::default();
        let Some(days) = self.read_summaries_listed_days(listing, plan, asked, &mut day)? else {
            return Ok(None);
        };
        let mut files = plan.files(listing.listed, &days);
        files.retain(|name| !matches!(name, FileName::Day { .. }));
        for file in &day.files {
            files.extend(file.coverage.beside(file.name, listing, plan));
        }
        // The minutes of the hours refused, and those beside an hour that stands alone, follow the
        // files the plan names, and no file follows a minute's.
        for _pass in 0..2 {
            let mut minutes = Vec::new();
            let read = self.summary_files(listing, plan, asked, &files, *left)?;
            for SummaryRead {
                name,
                file,
                missing,
            } in read
            {
                day.missing.extend(missing);
                match file {
                    Ok(mut file) => {
                        minutes.extend(file.coverage.beside(name, listing, plan));
                        file.retain(left, day.files.last())?;
                        day.files.push(file);
                    }
                    Err(error) => {
                        if matches!(self.untaken(error, name, listing.last)?, Untaken::Gone) {
                            return Ok(None);
                        }
                        if let FileName::Hour { wall_hour, .. } = name {
                            minutes.extend(plan.minutes(listing.listed, |hour| hour == wall_hour));
                            if day.missing.iter().any(|minute| minute.0 / 60 == wall_hour)
                                || listing.listed.iter().any(|file| {
                                    read_summaries_minute(file).is_some_and(|(minute, ..)| {
                                        minute / 60 == wall_hour // floors to the hour
                                    })
                                })
                            {
                                continue;
                            }
                        }
                        if let Some(minute) = read_summaries_minute(&name) {
                            day.missing.insert(minute);
                        } else {
                            day.gaps.push(read_summaries_listed_seconds(&name));
                        }
                    }
                }
            }
            files = minutes;
        }
        assert!(files.is_empty());
        if !self.read_summaries_rows(listing, plan, asked, &mut day.files, left)? {
            return Ok(None);
        }
        Ok(Some(day))
    }

    /// Reads the day files of `plan` into `day`: each one it took and the hours that file holds,
    /// none where a file is gone since the listing.
    fn read_summaries_listed_days(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        asked: Asked<'_>,
        day: &mut DayRead,
    ) -> Result<Option<Vec<(FileName, u64)>>, ReadError> {
        let mut days = Vec::new();
        let day_files = plan.day_files(listing.listed);
        let read = self.summary_files(listing, plan, asked, &day_files, usize::MAX)?;
        for SummaryRead {
            name,
            file,
            missing,
        } in read
        {
            day.missing.extend(missing);
            match file {
                Ok(file) => {
                    days.push((name, file.coverage.places));
                    day.files.push(file);
                }
                Err(error) => {
                    if matches!(self.untaken(error, name, listing.last)?, Untaken::Gone) {
                        return Ok(None);
                    }
                    if day.missing.is_empty()
                        && !listing.listed.iter().any(|file| {
                            matches!(file, FileName::Hour { .. } | FileName::Minute { .. })
                        })
                    {
                        day.gaps.push(read_summaries_listed_seconds(&name));
                    }
                }
            }
        }

        Ok(Some(days))
    }

    /// Each of the sealed files `names` of `listing`, folded into the spans of `plan`, the minutes
    /// of an hour without a file together where the plan's spans are longer: what the last read
    /// kept of it where it still stands, with the rows it lacks of a few Apps, and otherwise
    /// decoded, on several threads. The rows they add are refused past `left` bytes, which `retain`
    /// charges with all else a file keeps, so a read too large for its memory ends before it
    /// decodes every file.
    fn summary_files(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        asked: Asked<'_>,
        names: &[FileName],
        left: usize,
    ) -> Result<Vec<SummaryRead>, ReadError> {
        let listed = (listing, plan, asked);
        // Each part is what the last read kept, or what to read, in the order of `names`.
        let mut parts: Vec<Result<SummarizedFile, Unread>> = Vec::new();
        for mut together in hours_together(plan, names) {
            self.owner.check()?;
            if together.len() > 1 {
                let Some(hour) = self.hour_kept(listed, &together) else {
                    parts.push(Err(Unread::Whole(together)));
                    continue;
                };
                together.clone_from(&hour.coverage.apart);
                parts.push(Ok(hour));
            }
            for name in together {
                let kept = self.summary_file_kept(listed, name);
                parts.push(kept.ok_or_else(|| self.summary_file_unread(listed, name)));
            }
        }
        let unread: Vec<&Unread> = (parts.iter())
            .filter_map(|part| part.as_ref().err())
            .collect();

        let rows = SharedBudget::new(left);
        let opened = AtomicU64::new(0);
        let threads = self.decode_threads;
        let decoding = Decoding {
            rows: &rows,
            opened: &opened,
            threads: Unread::threads_each(&unread, threads),
        };
        let files = (unread.len(), threads);
        let decoded = self.files_decoded(files, |decoder, index| match unread[index] {
            Unread::Joining(file, joining) => {
                vec![decoder.summary_joined((file, joining), listed, decoding)]
            }
            Unread::Whole(names) => match names.as_slice() {
                &[name] => vec![decoder.summary_opened(name, listed, decoding)],
                minutes => decoder.summary_hour(minutes, listed, decoding),
            },
        });
        self.files_read = self.files_read.strict_add(opened.into_inner());

        let mut decoded = decoded?.into_iter();
        let mut read = Vec::with_capacity(names.len());
        for part in parts {
            if let Ok(mut file) = part {
                file.fold(plan.level())?;
                read.push(SummaryRead::taken(file));
            } else {
                match decoded.next() {
                    Some(decoded) => read.extend(decoded),
                    None => unreachable!("each part unread is decoded once"),
                }
            }
        }
        Ok(read)
    }

    /// The file `name` as the last read left it, where it is still the one `listing` holds and
    /// answers `asked` over the spans of `plan` or finer ones.
    fn summary_file_kept(
        &mut self,
        (listing, plan, asked): Listed<'_>,
        name: FileName,
    ) -> Option<SummarizedFile> {
        self.summarized_take(asked, |file| file.serves(listing, plan, name))
    }

    /// The file the last read kept that `stands` finds, as it answers `asked`. None where it
    /// cannot, and then the read that decodes it again still finds the rows it kept.
    fn summarized_take(
        &mut self,
        asked: Asked<'_>,
        stands: impl Fn(&SummarizedFile) -> bool,
    ) -> Option<SummarizedFile> {
        let mut files = self.summarized.iter();
        if let Some(kept) = files.position(|file| stands(file) && file.spans.asked() == asked) {
            return Some(self.summarized.swap_remove(kept));
        }
        let mut files = self.summarized.iter().enumerate();
        let (kept, owners) = files.find_map(|(index, file)| {
            let renamed = stands(file).then(|| file.spans.owners_renamed(asked, &[]))?;
            Some((index, renamed?))
        })?;
        let mut file = self.summarized.swap_remove(kept);
        file.spans.rename(asked, owners);
        Some(file)
    }
}

/// The parts a read takes the Apps of an hour or a day in. Those of two whole hours take more
/// memory than a read may on a Mac that runs hundreds of Apps, and a held second that steps on
/// reads the file again once it leaves its part.
const APPS_PART_SECONDS: u64 = Level::TenMinutes.span_seconds();

/// The part of `held`, the wall seconds of an hour or day file, whose Apps a read of `plan` keeps.
fn apps_kept(plan: &Plan, held: &Range<u64>) -> Range<u64> {
    let Range { start, end } = plan.seconds();
    let first = start.strict_sub(start.strict_rem(APPS_PART_SECONDS));
    let end = end.next_multiple_of(APPS_PART_SECONDS);
    first.max(held.start)..end.min(held.end)
}

/// What became of one sealed file of a read: the file or why it was not taken, and each minute file
/// it was made from that is gone, which even a file refused tells.
struct SummaryRead {
    name: FileName,
    file: Result<SummarizedFile, ReadError>,
    missing: BTreeSet<Minute>,
}

impl SummaryRead {
    fn taken(file: SummarizedFile) -> Self {
        Self {
            name: file.name,
            file: Ok(file),
            missing: BTreeSet::new(),
        }
    }

    fn failed(name: FileName, error: ReadError) -> Self {
        Self {
            name,
            file: Err(error),
            missing: BTreeSet::new(),
        }
    }
}

impl FileDecoder {
    /// Opens the sealed file `name` and reads it as `summary_file` does, once `rows` has room.
    fn summary_opened(
        &mut self,
        name: FileName,
        listed: Listed<'_>,
        decoding: Decoding<'_>,
    ) -> SummaryRead {
        let (listing, ..) = listed;
        let mut missing = BTreeSet::new();
        let file = (decoding.rows.check()).and_then(|()| listing.opened(&name));
        let file = file.and_then(|file| {
            decoding.opened.fetch_add(1, Ordering::Relaxed);
            self.summary_file(&file, listed, name, (&mut missing, decoding))
        });
        SummaryRead {
            name,
            file,
            missing,
        }
    }

    /// The sealed file `file`, named `name`, folded into the spans of the plan. Its owners' rows
    /// are charged as each measure's are packed, so a read too large for its memory ends within an
    /// hour's first measures.
    fn summary_file(
        &mut self,
        file: &File,
        (listing, plan, asked): Listed<'_>,
        name: FileName,
        (missing, decoding): (&mut BTreeSet<Minute>, Decoding<'_>),
    ) -> Result<SummarizedFile, ReadError> {
        let level = plan.spans_level(&name);
        let cutoff = plan.stamp_kept_min;
        let mut spans = Spans::of(level, read_summaries_listed_seconds(&name), asked);
        spans.kept_from = cutoff;
        let mut coverage = Coverage {
            inode: Some(listing.inodes[&name]),
            sources: Vec::new(),
            apart: Vec::new(),
            places: 0,
            complete: true,
        };
        match name {
            FileName::Minute { .. } => {
                self.read_summaries_minute(file, (&name, plan.level()), &mut spans)?;
            }
            FileName::Hour { .. } | FileName::Day { .. } => {
                let reader = self.period(&name);
                let sources = coverage.read(reader, name, file)?;
                coverage.gone(name, listing, plan, missing);
                spans.first_stamp = reader.oldest_stamp(file)?;
                spans.apps_kept = apps_kept(plan, &spans.seconds);
                // An hour whose minutes are gone is kept whole until its newest reading has passed
                // the period, since nothing else holds those still within it. A day has its hours.
                let whole = spans.first_stamp >= cutoff
                    || matches!(name, FileName::Hour { .. })
                        && coverage.alone(name, listing, cutoff);
                if !coverage.complete || !whole || !coverage.matches(name, listing, cutoff) {
                    return Err(ReadError::Refused);
                }
                spans.facts = period_facts(reader.header(), &name)?;
                let origin = Origin {
                    start: spans.seconds.start,
                    runs: reader.runs(file)?.into(),
                };
                period_lines_take(reader, (file, &origin.runs), level, &mut spans)?;
                spans.verify_counts(&sources)?;
                spans.verify(&sources, &origin)?;
                if level < plan.level() {
                    spans.reduce_hour(plan.level())?;
                }
                let of = (file, &origin, sources.as_slice());
                period_owners_take(reader, of, level, (&mut spans, decoding))?;
                missing.clear();
            }
            FileName::Open { .. } => unreachable!("a day directory holds only sealed files"),
        }
        let mut read = SummarizedFile {
            name,
            level,
            spans,
            coverage,
        };
        if matches!(name, FileName::Minute { .. }) {
            read.fold(plan.level())?;
            for owner in &read.spans.owners {
                decoding.rows.charge(owner.rows_bytes())?;
            }
        }
        Ok(read)
    }
}

impl FileDecoder {
    /// Takes the ten-second spans of the minute file `file`, named `name`, into `spans`, made from
    /// its seconds. Its owners come over the whole minute at once where a read of `level` keeps no
    /// shorter span.
    pub(super) fn read_summaries_minute(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (name, level): (&FileName, Level),
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        let request = Points {
            questions: spans.questions.clone(),
            kept_from: spans.kept_from,
            ..Points::new(&spans.lines)
        };
        let readings = request.readings();
        let whole = spans.kept_from == 0 || {
            self.minute.reread(file)?;
            self.minute.oldest_stamp(file)? >= spans.kept_from
        };
        let mut seconds = if whole {
            let level = level.min(Level::Minute);
            self.read_sealed_minute_at(file, (name, &request, &readings), Some(level))?
        } else {
            // The rows of a minute the retention period cuts are read with its seconds, which say
            // which ticks it keeps.
            let mut seconds = self.read_sealed_minute(file, name, &request, &readings)?;
            for owner in &mut seconds.owners {
                // The decoder just created this minute and has not cached any of its rows.
                Arc::get_mut(owner).ok_or(Refusal)?.reduce(spans.level)?;
            }
            spans.rows = spans.seconds.clone();
            seconds
        };
        // A process macOS refuses is a loss in every second, and a span says how many it had.
        let width = spans.level.span_seconds();
        FileOwners::fold_losses(&mut seconds.owners, |second, _| {
            Some(second.strict_sub(second.strict_rem(width)))
        })?;
        spans.first_stamp = seconds.first_stamp;
        spans.add_seconds(&seconds)?;
        Ok(())
    }
}

/// The facts of the Mac the hour or day file `name` holds, as of its newest minute, none where it
/// holds none. A minute file of that minute is as new and has its own, so it goes first.
fn period_facts(
    header: &PeriodHeader,
    name: &FileName,
) -> Result<Option<(Minute, FileFacts)>, ReadError> {
    if header.facts.is_empty() {
        return Ok(None);
    }
    let newest = read_summaries_listed_seconds(name).end.strict_sub(1);
    let minute = newest.strict_div(MINUTE_SECONDS); // floors to the period's last minute
    Ok(Some(((minute, [0; 16], 0), of_file_facts(&header.facts)?)))
}

/// Takes the lines of the spans of `level` of the hour or day file `reader` last read, `file`,
/// whose runs are `runs`, into `spans`, and how many ticks each counts.
fn period_lines_take(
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
        |line, each| reader.summaries_each(file, level, line, each),
    )?;
    let step = period.levels()[1].span_seconds();
    spans.counts_take(reader.column(file, counts::PERIOD_COUNTS)?, step)
}

/// Takes into `spans` the summaries of each of its line codes that `summaries_each` hands, a
/// file's over spans of `span_seconds` from the first of its wall seconds `seconds`.
/// The caller discards the entire attempt if any requested column fails.
fn summaries_take(
    spans: &mut Spans,
    (seconds, span_seconds): (Range<u64>, u64),
    run_of: impl Fn(u32) -> [u8; 16],
    mut summaries_each: impl FnMut(
        LineCode,
        &mut dyn FnMut(u32, usize, &LineSummary),
    ) -> Result<(), ReadError>,
) -> Result<(), ReadError> {
    for (code, positions) in summaries_take_lines_by_code(&spans.lines) {
        let Some(line) = LineCode::of(code) else {
            unreachable!("this build knows every line it draws");
        };
        summaries_each(line, &mut |instance, span, summary| {
            let span_start = seconds
                .start
                .strict_add(span_seconds.strict_mul(u64_from_usize(span)));
            assert!(seconds.contains(&span_start));
            let named = summary.named(|name| ReadingName {
                wall_second: seconds.start.strict_add(u64::from(name.offset)),
                run: run_of(name.run),
                part: name.part,
                tick: name.tick,
            });
            for &position in &positions {
                if spans.lines[position].instance() == instance {
                    if let Some(target) = spans.line(span_start, position) {
                        target.values.merge(&named);
                    }
                }
            }
        })?;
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
