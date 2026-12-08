//! A read at a level of summaries (docs/recording-format.md, Which level a chart reads): each
//! span's first and highest reading of each line, merged from the coarsest files that keep the
//! span and, for the spans the files have not summarized yet, from the open files' seconds.
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::ops::Range;

use super::plan::Plan;
use super::{High, Points, Reader, ReadingName, regular_check};
use crate::ReadError;
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::directory::Directory;
use crate::level::Level;
use crate::lines::Line;
use crate::machine::Kind;
use crate::minute::SPANS;
use crate::names::{FileName, date_name};
use crate::period::Period;
use crate::summary::{Name, Named, Reading, SeriesSummary, Summarized};

const MINUTE_SECONDS: u64 = 60;
const TEN_SECONDS: u64 = 10;

/// The spans of a read and, for each, the summary of each line of its points as far as the
/// files read so far give it.
pub(super) struct Spans {
    level: Level,
    seconds: Range<u64>,
    lines: Vec<Line>,
    summaries: BTreeMap<u64, Vec<SeriesSummary<ReadingName>>>,
}

impl Spans {
    pub(super) fn new(plan: &Plan, lines: &[Line]) -> Self {
        Self {
            level: plan.level(),
            seconds: plan.seconds().clone(),
            lines: lines.to_vec(),
            summaries: BTreeMap::new(),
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
            .entry(start.strict_div(span).strict_mul(span))
            .or_insert_with(|| vec![SeriesSummary::default(); lines]);
        summaries[position].merge(Kind::Float, summary);
    }

    /// Takes in each reading of `seconds`, the points of an open file's seconds.
    fn add_seconds(&mut self, seconds: &Points) {
        assert_eq!(seconds.lines, self.lines);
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

    /// Puts in `points` each span that holds a reading of a line, oldest first.
    fn points(self, points: &mut Points) {
        assert_eq!(points.lines, self.lines);
        assert_eq!(points.level, self.level);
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
        let opens = self.read_opens(root, plan, points)?;
        let mut minutes = Vec::new();
        for wall_day in plan.days() {
            let day = match root.open_directory(&date_name(wall_day)) {
                Ok(day) => day,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(ReadError::of(&error)),
            };
            let listed = self.read_sealed_names(&day, wall_day)?;
            let mut days = Vec::new();
            let mut day_sources = Vec::new();
            for name in plan.day_files(&listed) {
                let file = self.read_summaries_period(&day, &name, Period::Day)?;
                days.push((name, self.day.header().places));
                day_sources.push((name, file));
            }
            for name in plan.files(&listed, &days) {
                match name {
                    FileName::Day { .. } => {
                        let Some((_, file)) = day_sources.iter().find(|(day, _)| *day == name)
                        else {
                            unreachable!("the plan takes only the day files it was given");
                        };
                        self.read_summaries_day(file, &name, plan.level(), &mut spans)?;
                    }
                    FileName::Hour { .. } => {
                        let file = self.read_summaries_period(&day, &name, Period::Hour)?;
                        // An hour file keeps ten-second and minute spans, and a coarser span is
                        // the merge of the minute spans within it.
                        let level = plan.level().min(Level::Minute);
                        read_summaries_period_spans(&mut self.hour, &file, level, &mut spans)?;
                    }
                    FileName::Minute {
                        wall_minute,
                        run,
                        part,
                        ..
                    } => {
                        self.read_summaries_minute(&day, &name, &mut spans)?;
                        minutes.push((wall_minute, run, part));
                    }
                    FileName::Open { .. } => {
                        unreachable!("the plan takes no open file from a day directory");
                    }
                }
            }
        }

        for (minute, file) in &opens {
            // A minute file replaces the open file of its minute, run and part.
            if !minutes.contains(minute) {
                spans.add_seconds(file);
            }
        }
        spans.points(points);
        Ok(())
    }

    /// Opens the hour or day file `name` of `period` in `day` and checks its header against its
    /// name, through the reader of that period.
    fn read_summaries_period(
        &mut self,
        day: &Directory,
        name: &FileName,
        period: Period,
    ) -> Result<File, ReadError> {
        let file = day
            .open_file(&name.name())
            .map_err(|error| ReadError::of(&error))?;
        regular_check(&file)?;
        self.files_read = self.files_read.strict_add(1);
        let reader = match period {
            Period::Hour => &mut self.hour,
            Period::Day => &mut self.day,
        };
        reader.reread(&file)?;
        name.period_check(period, reader.header())?;
        Ok(file)
    }

    /// Takes the spans of `level` of the day file `name`, opened as `file`, into `spans`.
    fn read_summaries_day(
        &mut self,
        file: &File,
        name: &FileName,
        level: Level,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        // The day file's header was read when the plan asked for its hours, and another day's
        // file may have been read since.
        self.day.reread(file)?;
        name.period_check(Period::Day, self.day.header())?;
        read_summaries_period_spans(&mut self.day, file, level, spans)
    }

    /// Takes the ten-second spans of the minute file `name` in `day` into `spans`.
    fn read_summaries_minute(
        &mut self,
        day: &Directory,
        name: &FileName,
        spans: &mut Spans,
    ) -> Result<(), ReadError> {
        let file = day
            .open_file(&name.name())
            .map_err(|error| ReadError::of(&error))?;
        regular_check(&file)?;
        self.files_read = self.files_read.strict_add(1);
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        let header = self.minute.header();
        let (start, run) = (header.wall_minute.strict_mul(MINUTE_SECONDS), header.run);
        for (code, lines) in lines_by_code(&spans.lines) {
            let Some(summarized) = Summarized::line(code) else {
                unreachable!("this build knows every line it draws");
            };
            let mut refused = false;
            self.minute
                .summaries_each(&file, summarized, |instance, span, summary| {
                    assert!(span < SPANS);
                    // A minute file holds one run, so each name's run is its first.
                    let named = summary_named(summary, |name| {
                        (name.run == 0).then_some(run).map(|run| ReadingName {
                            wall_second: start.strict_add(u64::from(name.offset)),
                            run,
                            part: name.part,
                            tick: name.tick,
                        })
                    });
                    let Some(named) = named else {
                        refused = true;
                        return;
                    };
                    let span_start = start.strict_add(TEN_SECONDS.strict_mul(u64_from_usize(span)));
                    for &position in &lines {
                        if spans.lines[position].instance() == instance {
                            spans.merge(span_start, position, &named);
                        }
                    }
                })?;
            if refused {
                return Err(ReadError::Refused);
            }
        }
        Ok(())
    }
}

/// Takes the spans of `level` of the hour or day file `reader` last read, `file`, into `spans`.
fn read_summaries_period_spans(
    reader: &mut crate::period::PeriodFile,
    file: &File,
    level: Level,
    spans: &mut Spans,
) -> Result<(), ReadError> {
    let period = reader.period();
    let start = reader.header().start.strict_mul(period.seconds());
    let runs = reader.runs(file)?;
    let span_seconds = level.span_seconds();
    for (code, lines) in lines_by_code(&spans.lines) {
        let Some(summarized) = Summarized::line(code) else {
            unreachable!("this build knows every line it draws");
        };
        let mut refused = false;
        reader.summaries_each(file, level, summarized, |instance, span, summary| {
            let named = summary_named(summary, |name| {
                runs.get(usize_from_u32(name.run)).map(|&run| ReadingName {
                    wall_second: start.strict_add(u64::from(name.offset)),
                    run,
                    part: name.part,
                    tick: name.tick,
                })
            });
            let Some(named) = named else {
                refused = true;
                return;
            };
            let span_start = start.strict_add(span_seconds.strict_mul(u64_from_usize(span)));
            for &position in &lines {
                if spans.lines[position].instance() == instance {
                    spans.merge(span_start, position, &named);
                }
            }
        })?;
        if refused {
            return Err(ReadError::Refused);
        }
    }
    Ok(())
}

/// Each line code of `lines` and the positions of its lines in `lines`, so a file's column of a
/// code is decoded once for all its instances.
fn lines_by_code(lines: &[Line]) -> BTreeMap<u16, Vec<usize>> {
    let mut by_code: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (position, line) in lines.iter().enumerate() {
        by_code.entry(line.code()).or_default().push(position);
    }
    by_code
}

/// `summary` with each name `name_of` gives, none where it gives none for a name.
fn summary_named(
    summary: &SeriesSummary,
    name_of: impl Fn(Name) -> Option<ReadingName>,
) -> Option<SeriesSummary<ReadingName>> {
    let named = |named: Option<Named>| match named {
        Some(Named { reading, name }) => name_of(name).map(|name| Some(Named { reading, name })),
        None => Some(None),
    };
    Some(SeriesSummary {
        first: named(summary.first)?,
        high: named(summary.high)?,
    })
}
