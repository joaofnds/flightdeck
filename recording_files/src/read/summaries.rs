//! A read at a level of summaries (docs/recording-format.md, Which level a chart reads): each
//! span's first and highest reading of each line, merged from the coarsest files that keep the
//! span and, for the spans the files have not summarized yet, from the open files' seconds.
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::Range;

use super::plan::Plan;
use super::{
    DayListing, Gap, High, Minute, NamedLevel, Points, Reader, ReadingName, Untaken, levels_newer,
    minute_seconds, of_file_levels,
};
use crate::ReadError;
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::directory::Directory;
use crate::level::Level;
use crate::lines::Line;
use crate::machine::Kind;
use crate::names::FileName;
use crate::period::{Period, PeriodFile};
use crate::summary::{Name, Named, Reading, SeriesSummary, Summarized};

/// The spans of a read and, for each, the summary of each line of its points as far as the
/// files read so far give it.
pub(super) struct Spans {
    level: Level,
    seconds: Range<u64>,
    lines: Vec<Line>,
    summaries: BTreeMap<u64, Vec<SeriesSummary<ReadingName>>>,
    /// The seconds of each line that a file holds and the read could not take.
    gaps: Vec<Gap>,
    /// The levels the facts of the newest open or minute file the read took name, and that
    /// file's minute, run and part. Hour and day files keep no facts.
    levels: Option<(Minute, [NamedLevel; 2])>,
}

impl Spans {
    pub(super) fn new(plan: &Plan, lines: &[Line]) -> Self {
        Self {
            level: plan.level(),
            seconds: plan.seconds().clone(),
            lines: lines.to_vec(),
            summaries: BTreeMap::new(),
            gaps: Vec::new(),
            levels: None,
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

    /// Takes in each reading and gap of `seconds`, the points of an open file's seconds.
    fn add_seconds(&mut self, seconds: &Points) {
        assert_eq!(seconds.lines, self.lines);
        self.gaps.extend_from_slice(&seconds.gaps);
        if let Some(levels) = &seconds.levels {
            levels_newer(&mut self.levels, levels);
        }
        for index in 0..seconds.count() {
            let name = seconds.place(index).name();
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

    /// Puts in `points` each span that holds a reading of a line, oldest first, and each gap
    /// within the spans.
    fn points(self, points: &mut Points) {
        assert_eq!(points.lines, self.lines);
        assert_eq!(points.level, self.level);
        points.gaps_take(&self.gaps, &self.seconds);
        points.gaps_sort();
        points.levels = self.levels;
        for (start, summaries) in self.summaries {
            if summaries.iter().all(|summary| summary.first.is_none()) {
                continue;
            }
            points.spans.push(start);
            for summary in summaries {
                points
                    .values
                    .push(summary.first.map(|first| first.reading.line_value()));
                points.highs.push(summary.high.map(|high| High {
                    value: high.reading.line_value(),
                    name: high.name,
                }));
            }
        }
    }
}

impl Reader {
    /// Reads into `points` the spans of `plan`, a plan at a level of summaries, from the
    /// recording at `root`.
    pub(super) fn read_summaries(
        &mut self,
        root: &Directory,
        plan: &Plan,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        assert!(plan.level() > Level::Second);
        let mut spans = Spans::new(plan, &points.lines);
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let (opens, opens_past_bound) = self.read_opens(root, plan, points)?;
        // An open file the listing left out may hold any minute of the plan, of any day.
        if opens_past_bound {
            spans.gap(0..spans.lines.len(), plan.seconds());
        }
        let mut taken = Vec::new();
        let refused = self.days_listed(root, plan, |reader, listing| {
            reader.read_summaries_listed(listing, plan, &mut taken, &mut spans)
        })?;
        for seconds in &refused {
            spans.gap(0..spans.lines.len(), seconds);
        }
        let minutes: Vec<_> = taken
            .iter()
            .filter_map(|name| match *name {
                FileName::Minute {
                    wall_minute,
                    run,
                    part,
                    ..
                } => Some((wall_minute, run, part)),
                _ => None,
            })
            .collect();

        for (minute, file) in &opens {
            // A minute file replaces the open file of its minute, run and part.
            if !minutes.contains(minute) {
                spans.add_seconds(file);
            }
        }
        spans.points(points);
        Ok(())
    }

    /// Takes into `spans` the files of `plan` that `listing` names and `taken` does not, and adds
    /// each to `taken`. False where a file was gone when opened, on a listing before the day's
    /// last, so that the day is to be listed again.
    fn read_summaries_listed(
        &mut self,
        listing: &DayListing<'_>,
        plan: &Plan,
        taken: &mut Vec<FileName>,
        spans: &mut Spans,
    ) -> Result<bool, ReadError> {
        let DayListing { day, listed, last } = *listing;
        let mut days = Vec::new();
        let mut day_sources = Vec::new();
        for name in plan.day_files(listed) {
            match self.read_summaries_period(day, &name, Period::Day) {
                Ok(opened) => {
                    days.push((name, self.day.header().places));
                    day_sources.push((name, opened));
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
        for name in plan.files(listed, &days) {
            if taken.contains(&name) {
                continue;
            }
            let read = match name {
                FileName::Day { .. } => {
                    let Some((_, opened)) = day_sources.iter().find(|(day, _)| *day == name) else {
                        unreachable!("the plan takes only the day files it was given");
                    };
                    self.read_summaries_day(opened, &name, plan.spans_level(&name), spans)
                }
                FileName::Hour { .. } => {
                    self.read_summaries_hour(day, &name, plan.spans_level(&name), spans)
                }
                FileName::Minute { .. } => {
                    self.read_summaries_minute(day, &name, plan.spans_level(&name), spans)
                }
                FileName::Open { .. } => {
                    unreachable!("the plan takes no open file from a day directory");
                }
            };
            if let Err(error) = read {
                match self.untaken(error, name, last)? {
                    Untaken::Gap => {
                        spans.gap(0..spans.lines.len(), &read_summaries_listed_seconds(&name));
                    }
                    Untaken::Gone => return Ok(false),
                }
            }
            taken.push(name);
        }
        Ok(true)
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
    ) -> Result<(File, Vec<[u8; 16]>), ReadError> {
        let file = self.file_opened(day, name)?;
        let reader = match period {
            Period::Hour => &mut self.hour,
            Period::Day => &mut self.day,
        };
        reader.reread(&file)?;
        name.period_check(period, reader.header())?;
        let runs = reader.runs(&file)?;
        Ok((file, runs))
    }

    /// Takes the spans of `level` of the hour file `name` in `day` into `spans`.
    fn read_summaries_hour(
        &mut self,
        day: &Directory,
        name: &FileName,
        level: Level,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        let (file, runs) = self.read_summaries_period(day, name, Period::Hour)?;
        period_spans_take(&mut self.hour, (&file, &runs), level, spans)
    }

    /// Takes the spans of `level` of the day file `name`, opened with its runs as `opened`, into
    /// `spans`.
    fn read_summaries_day(
        &mut self,
        (file, runs): &(File, Vec<[u8; 16]>),
        name: &FileName,
        level: Level,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        // The day file's header was read when the plan asked for its hours, and another day's
        // file may have been read since.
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
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        let header = self.minute.header();
        if let Some(named) = of_file_levels(&header.facts)? {
            let minute = (header.wall_minute, header.run, header.part);
            levels_newer(&mut spans.levels, &(minute, named));
        }
        let (seconds, run) = (minute_seconds(header.wall_minute), header.run);
        let minute = &mut self.minute;
        // A minute file holds one run, and its decoder refuses a name of any other.
        summaries_take(
            spans,
            (seconds, level.span_seconds()),
            |_| run,
            |summarized, each| minute.summaries_each(&file, summarized, each),
        )
    }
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
    summaries_take(
        spans,
        (seconds, level.span_seconds()),
        |name_run| runs[usize_from_u32(name_run)],
        |summarized, each| reader.summaries_each(file, level, summarized, each),
    )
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
