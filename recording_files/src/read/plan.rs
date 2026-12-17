//! Which files a chart's read takes (docs/recording-format.md, Which file a reader takes).
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::level::Level;
use crate::names::FileName;

#[cfg(test)]
mod tests;

const MINUTE_SECONDS: u64 = 60;
const HOUR_SECONDS: u64 = 3_600;
const DAY_SECONDS: u64 = 86_400;
const DAY_HOURS: u64 = 24;
const DAY_MINUTES: u64 = 1_440;

/// What a read of a chart takes: its level, the wall seconds of the level's spans that start
/// within its range, the oldest stamp of a file it reads, and the runs whose files it reads.
pub(crate) struct Plan {
    level: Level,
    pub(super) tracking: Option<Range<u64>>,
    seconds: Range<u64>,
    pub(super) stamp_kept_min: u64,
    runs: Runs,
}

/// The runs whose minute and open files a read takes.
#[derive(Clone, Copy)]
pub(crate) enum Runs {
    Every,
    /// The one run of this identity, as a hold of a reading that names its run reads.
    Only([u8; 16]),
}

impl Plan {
    /// The plan of a read of wall seconds `range` at `level` of the files whose stamps are
    /// `stamp_kept_min` or newer, those the retention period keeps. It takes each span of the
    /// level that starts within the range, so the newest span, which grows each second until it
    /// ends, is read whole, and a span the range's start cuts is not read.
    pub(crate) fn new(range: &Range<u64>, level: Level, stamp_kept_min: u64) -> Self {
        assert!(range.start <= range.end);
        let span = level.span_seconds();
        let start = range.start.div_ceil(span).strict_mul(span);
        let end = range.end.div_ceil(span).strict_mul(span).max(start);
        Self {
            level,
            tracking: None,
            seconds: start..end,
            stamp_kept_min,
            runs: Runs::Every,
        }
    }

    /// The plan, taking the minute and open files of `runs` alone.
    pub(crate) fn taking(self, runs: Runs) -> Self {
        Self { runs, ..self }
    }

    /// Whether the plan takes the minute and open files of run `run`.
    pub(crate) fn takes_run(&self, run: [u8; 16]) -> bool {
        match self.runs {
            Runs::Every => true,
            Runs::Only(only) => only == run,
        }
    }

    pub(crate) fn level(&self) -> Level {
        self.level
    }

    /// The level of the spans a read at a level of summaries takes from the file `name` the plan
    /// takes: of a day file, the plan's level; of an hour file, which keeps ten-second and minute
    /// spans, the plan's level, or the minute level where the plan's is coarser, since a coarser
    /// span is the merge of the minute spans within it; and of a minute file, which keeps
    /// ten-second spans, those.
    pub(crate) fn spans_level(&self, name: &FileName) -> Level {
        assert!(self.level > Level::Second);
        match *name {
            FileName::Day { .. } => self.level,
            FileName::Hour { .. } => self.level.min(Level::Minute),
            FileName::Minute { .. } => Level::TenSeconds,
            FileName::Open { .. } => {
                unreachable!("the plan takes no open file from a day directory")
            }
        }
    }

    /// The wall seconds of the spans the plan reads.
    pub(crate) fn seconds(&self) -> &Range<u64> {
        &self.seconds
    }

    /// The wall days whose directories hold the files of the plan's seconds.
    pub(crate) fn days(&self) -> Range<u64> {
        // The start floors to the day that holds it.
        self.seconds.start / DAY_SECONDS..self.seconds.end.div_ceil(DAY_SECONDS)
    }

    /// Whether an open file of minute `minute_of_day` of its day may hold a second of the plan,
    /// which only its header's wall minute settles, since its name gives no day.
    pub(crate) fn takes_open(&self, minute_of_day: u64) -> bool {
        let first = self.seconds.start / MINUTE_SECONDS; // floors to the minute that holds it
        let minutes = self.seconds.end.div_ceil(MINUTE_SECONDS).strict_sub(first);
        let since_first = minute_of_day
            .strict_add(DAY_MINUTES)
            .strict_sub(first % DAY_MINUTES)
            % DAY_MINUTES;
        since_first < minutes
    }

    /// The newest wall minute of the plan's seconds that is minute `minute_of_day` of its day,
    /// which the plan takes an open file of: an open file whose header fails its checks names
    /// no day, and the current run's open files hold the newest minutes.
    pub(crate) fn open_minute(&self, minute_of_day: u64) -> u64 {
        assert!(self.takes_open(minute_of_day));
        let last = self.seconds.end.div_ceil(MINUTE_SECONDS).strict_sub(1);
        let before = (last % DAY_MINUTES)
            .strict_add(DAY_MINUTES)
            .strict_sub(minute_of_day)
            % DAY_MINUTES;
        last.strict_sub(before)
    }

    /// Of the files `listed` in the plan's day directories, the day files a read takes: at the
    /// ten-minute and hour levels, of each day the plan reaches, the one with the larger stamp.
    pub(crate) fn day_files(&self, listed: &[FileName]) -> Vec<FileName> {
        if self.level < Level::TenMinutes {
            return Vec::new();
        }
        newest(listed, |name| match *name {
            FileName::Day { wall_day, stamp }
                if self.reaches(wall_day, DAY_SECONDS) && stamp >= self.stamp_kept_min =>
            {
                Some((wall_day, stamp))
            }
            _ => None,
        })
    }

    /// Of the files `listed` in the plan's day directories, the files a read takes, given
    /// `days`, each day file `day_files` chose with the bits of the hours of the day its header
    /// says its build read. A day file replaces the hours it read; of the other hours, at a
    /// level of summaries, an hour file replaces its hour's minute files, the one with the
    /// larger stamp of two; and the minute files give the rest.
    pub(crate) fn files(&self, listed: &[FileName], days: &[(FileName, u64)]) -> Vec<FileName> {
        let mut by_days = BTreeSet::new();
        let mut files = Vec::new();
        for &(day, bits) in days {
            let FileName::Day { wall_day, .. } = day else {
                unreachable!("day_files chooses only day files");
            };
            // A day file's header names at most the day's 24 hours, which its decoder checks.
            assert_eq!(bits >> DAY_HOURS, 0);
            let hours: Vec<u64> = (0..DAY_HOURS)
                .filter(|&hour| bits >> hour & 1 == 1)
                .map(|hour| wall_day.strict_mul(DAY_HOURS).strict_add(hour))
                .filter(|&wall_hour| self.reaches(wall_hour, HOUR_SECONDS))
                .collect();
            if !hours.is_empty() {
                files.push(day);
                by_days.extend(hours);
            }
        }

        let hours = if self.level >= Level::TenSeconds {
            newest(listed, |name| match *name {
                FileName::Hour { wall_hour, stamp }
                    if self.reaches(wall_hour, HOUR_SECONDS)
                        && !by_days.contains(&wall_hour)
                        && stamp >= self.stamp_kept_min =>
                {
                    Some((wall_hour, stamp))
                }
                _ => None,
            })
        } else {
            Vec::new()
        };
        let by_hours: BTreeSet<u64> = hours.iter().filter_map(files_wall_hour).collect();
        files.extend(hours);

        files.extend(self.minutes(listed, |hour| {
            !by_days.contains(&hour) && !by_hours.contains(&hour)
        }));
        files
    }

    /// The retained minute files of the hours that need their source readings.
    pub(super) fn minutes<'a>(
        &'a self,
        listed: &'a [FileName],
        takes_hour: impl Fn(u64) -> bool + 'a,
    ) -> impl Iterator<Item = FileName> + 'a {
        listed.iter().copied().filter(move |name| match *name {
            FileName::Minute {
                wall_minute,
                run,
                stamp,
                ..
            } => {
                let wall_hour = wall_minute / (HOUR_SECONDS / MINUTE_SECONDS); // floors
                self.reaches(wall_minute, MINUTE_SECONDS)
                    && takes_hour(wall_hour)
                    && stamp >= self.stamp_kept_min
                    && self.takes_run(run)
            }
            _ => false,
        })
    }

    /// Exact reads consult build identities for missing children, never the values.
    pub(super) fn evidence(&self, listed: &[FileName]) -> Vec<FileName> {
        let mut hours = newest(listed, |name| match *name {
            FileName::Hour { wall_hour, stamp }
                if stamp >= self.stamp_kept_min && self.reaches(wall_hour, HOUR_SECONDS) =>
            {
                Some((wall_hour, stamp))
            }
            _ => None,
        });
        let covered: BTreeSet<_> = hours.iter().filter_map(files_wall_hour).collect();
        hours.extend(newest(listed, |name| match *name {
            FileName::Day { wall_day, stamp } if stamp >= self.stamp_kept_min => {
                let start = wall_day.strict_mul(DAY_HOURS);
                (start..start.strict_add(DAY_HOURS))
                    .any(|hour| self.reaches(hour, HOUR_SECONDS) && !covered.contains(&hour))
                    .then_some((wall_day, stamp))
            }
            _ => None,
        }));
        hours
    }

    /// Whether period number `index` of `seconds` seconds holds a second of the plan.
    pub(super) fn reaches(&self, index: u64, seconds: u64) -> bool {
        let start = index.strict_mul(seconds);
        start < self.seconds.end && start.strict_add(seconds) > self.seconds.start
    }
}

/// Of the files of `listed` that `period` gives a period and a stamp, the one with the larger
/// stamp of each period.
fn newest(listed: &[FileName], period: impl Fn(&FileName) -> Option<(u64, u64)>) -> Vec<FileName> {
    let mut newest: BTreeMap<u64, (u64, FileName)> = BTreeMap::new();
    for name in listed {
        if let Some((index, stamp)) = period(name) {
            let kept = newest.entry(index).or_insert((stamp, *name));
            if stamp > kept.0 {
                *kept = (stamp, *name);
            }
        }
    }
    newest.into_values().map(|(_, name)| name).collect()
}

fn files_wall_hour(name: &FileName) -> Option<u64> {
    match *name {
        FileName::Hour { wall_hour, .. } => Some(wall_hour),
        _ => None,
    }
}
