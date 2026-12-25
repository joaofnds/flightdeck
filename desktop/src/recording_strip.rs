//! The strip under a board's bar: how busy the Mac was over the whole recording, and the stretch
//! a drag on it leaves the charts showing.
use std::path::Path;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::level::{Level, PLOT_PIXELS_MAX, level_for};
use recording_files::lines::Line;
use recording_files::read::{Points, Reader};

use crate::chart_axes::TimeWindow;
use crate::time_range::SHORTEST_SECONDS;

#[cfg(test)]
#[path = "recording_strip_tests.rs"]
mod tests;

/// The longest recording whose every second is read. A longer one is read by its ten-second
/// spans at the finest, whose files are far fewer, since a strip has no room to draw more.
const EVERY_SECOND_MAX: u64 = 3_600;
/// How many times a strip is read again over the time it covers, about once for each five
/// points of the default window, so its newest end is hardly seen to lag.
const READS_PER_SPAN: u64 = 240;
/// The seconds between two reads of the strip.
const REFRESH_SECONDS_MIN: u64 = 2;
const REFRESH_SECONDS_MAX: u64 = 300;

/// How busy the Mac's processor was over everything the recording holds.
#[derive(Debug, PartialEq)]
pub(crate) struct Strip {
    /// From the oldest tick's span to the newest second when it was read.
    pub(crate) seconds: TimeWindow,
    span_seconds: u64,
    /// The percentage of the processor in use in each span from the oldest tick's, none where the
    /// recording has no reading.
    readings: Vec<Option<f32>>,
}

impl Strip {
    /// Reads with `reader` what `recording` holds of wall seconds `seconds`, none where it holds no
    /// tick of them.
    pub(crate) fn read(
        reader: &mut Reader,
        recording: &Path,
        seconds: TimeWindow,
    ) -> Result<Option<Self>, ReadError> {
        let level = strip_level(seconds.span);
        let Some(strip) = Self::read_at(reader, recording, seconds, level)? else {
            return Ok(None);
        };
        // A young recording reaches back less far than it may, so its seconds have room.
        let finer = strip_level(strip.seconds.span);
        if finer == level {
            return Ok(Some(strip));
        }
        Self::read_at(reader, recording, strip.seconds, finer)
    }

    fn read_at(
        reader: &mut Reader,
        recording: &Path,
        seconds: TimeWindow,
        level: Level,
    ) -> Result<Option<Self>, ReadError> {
        let span_seconds = level.span_seconds();
        let first = seconds.first / span_seconds * span_seconds; // floors to the span's start
        let end = seconds.first + seconds.span;
        let mut points = Points::new(&[Line::CpuBusy]);
        reader.read_at(recording, first..end, level, &mut points)?;

        let read = (0..points.count()).map(|index| {
            let busy = points.value(index, Line::CpuBusy);
            (
                points.wall_second(index),
                busy.and_then(|busy| busy.to_f32()),
            )
        });
        Ok(Self::of(read, end, span_seconds))
    }

    /// The strip of `read`, the reading of each span with the span's first second. It starts at the
    /// first span with a tick, whose processor may have no reading, since a recording's first tick
    /// gives no rate.
    fn of(
        read: impl Iterator<Item = (u64, Option<f32>)>,
        end: u64,
        span_seconds: u64,
    ) -> Option<Self> {
        let mut first = None;
        let mut readings = Vec::new();
        for (second, reading) in read.filter(|(second, _)| *second < end) {
            let first = *first.get_or_insert(second);
            let index = (second - first) / span_seconds;
            let Some(index) = index.to_usize() else {
                unreachable!("a read covers fewer spans than memory holds");
            };
            if readings.len() <= index {
                readings.resize(index + 1, None);
            }
            readings[index] = reading;
        }
        let first = first?;
        Some(Self {
            seconds: TimeWindow {
                first,
                span: end - first,
            },
            span_seconds,
            readings,
        })
    }

    /// The seconds until the strip is worth reading again.
    pub(crate) fn refresh_seconds(&self) -> u64 {
        (self.seconds.span / READS_PER_SPAN).clamp(REFRESH_SECONDS_MIN, REFRESH_SECONDS_MAX)
    }

    /// The mean of the readings in each of `count` equal parts of the strip, none where a part
    /// holds no reading.
    pub(crate) fn columns(&self, count: usize) -> Vec<Option<f32>> {
        let parts = u128::try_from(count).unwrap_or(u128::MAX);
        let span = u128::from(self.seconds.span);
        let second_at = |part: usize| {
            let part = u128::try_from(part).unwrap_or(u128::MAX);
            part * span / parts // floors to the second the part starts in
        };
        let index_of = |second: u128| {
            let index = second / u128::from(self.span_seconds); // floors to its span
            index.to_usize().unwrap_or(usize::MAX)
        };
        (0..count)
            .map(|part| {
                let start = second_at(part);
                let last = second_at(part + 1).max(start + 1) - 1;
                let end = (index_of(last) + 1).min(self.readings.len());
                let readings = self.readings.get(index_of(start)..end)?;
                mean(readings)
            })
            .collect()
    }

    /// How many spans hold a reading, and how many between them hold none.
    #[cfg(any(test, feature = "automation"))]
    pub(crate) fn counts(&self) -> (usize, usize) {
        let held = self.readings.iter().flatten().count();
        (held, self.readings.len() - held)
    }
}

fn strip_level(seconds: u64) -> Level {
    match level_for(seconds, PLOT_PIXELS_MAX) {
        Level::Second if seconds > EVERY_SECOND_MAX => Level::TenSeconds,
        level => level,
    }
}

fn mean(readings: &[Option<f32>]) -> Option<f32> {
    let (sum, count) = readings
        .iter()
        .flatten()
        .fold((0.0, 0.0), |(sum, count), reading| {
            (sum + reading, count + 1.0)
        });
    (count > 0.0).then(|| sum / count)
}

/// What a press on the strip took hold of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grip {
    /// The start of the range shown.
    Start,
    /// The end of the range shown.
    End,
    /// The range shown, to move it at its length.
    Range,
    /// The strip beside the range, to pick another.
    Strip,
}

/// The narrowest the range is drawn, so one of a minute in a week can still be seen and held.
const RANGE_WIDTH_MIN: f32 = 8.0;
/// How far from an end of the range a press still takes hold of it.
pub(crate) const GRIP_REACH: f32 = 5.0;

/// Where `shown` stands across `width` of a strip over `strip`: its left edge and its width.
pub(crate) fn range_place(strip: TimeWindow, shown: TimeWindow, width: f32) -> (f32, f32) {
    let place = |second: u64| {
        let offset = second
            .clamp(strip.first, strip.first + strip.span)
            .strict_sub(strip.first);
        offset.to_f32().unwrap_or(0.0) / strip.span.to_f32().unwrap_or(1.0) * width
    };
    let left = place(shown.first);
    let wide = (place(shown.first + shown.span) - left)
        .max(RANGE_WIDTH_MIN)
        .min(width);
    (left.min(width - wide), wide)
}

/// The parts of the range that a press takes hold of, each with where it starts and ends across
/// `width` of a strip. A range as long as the strip cannot move, so a press inside it picks
/// another.
pub(crate) fn grips(strip: TimeWindow, shown: TimeWindow, width: f32) -> Vec<(Grip, [f32; 2])> {
    let (left, wide) = range_place(strip, shown, width);
    let right = left + wide;
    // A narrow range keeps its middle half to move it by.
    let inner = GRIP_REACH.min(wide / 4.0);
    let mut grips = vec![
        (Grip::Start, [left - GRIP_REACH, left + inner]),
        (Grip::End, [right - inner, right + GRIP_REACH]),
    ];
    if wide < width {
        grips.push((Grip::Range, [left + inner, right - inner]));
    }
    grips
}

/// What a press at `x` across `width` of a strip takes hold of.
pub(crate) fn grip_at(strip: TimeWindow, shown: TimeWindow, width: f32, x: f32) -> Grip {
    grips(strip, shown, width)
        .into_iter()
        .find(|(_, [start, end])| (*start..=*end).contains(&x))
        .map_or(Grip::Strip, |(grip, _)| grip)
}

/// A press on a strip, with where it began and where it has come to, in seconds from the strip's
/// first and parts of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StripDrag {
    pub(crate) grip: Grip,
    pub(crate) strip: TimeWindow,
    /// The range shown as the press began.
    pub(crate) shown: TimeWindow,
    pub(crate) from: f64,
    pub(crate) to: f64,
    /// Whether the pointer went far enough to mean a drag.
    pub(crate) moved: bool,
}

impl StripDrag {
    /// The stretch the drag leaves shown, inside the strip.
    pub(crate) fn stretch(&self) -> TimeWindow {
        let shown = self.shown_inside();
        let end = shown.first + shown.span;
        let strip_end = self.strip.first + self.strip.span;
        let shortest = SHORTEST_SECONDS.min(self.strip.span);
        let moved = (self.to - self.from).round().to_i64().unwrap_or(0);
        match self.grip {
            Grip::Range => TimeWindow {
                first: (shown.first.saturating_add_signed(moved))
                    .clamp(self.strip.first, strip_end - shown.span),
                span: shown.span,
            },
            Grip::Start => {
                let first = (shown.first.saturating_add_signed(moved))
                    .max(self.strip.first)
                    .min(end - shortest.min(shown.span));
                TimeWindow {
                    first,
                    span: end - first,
                }
            }
            Grip::End => {
                let end = (end.saturating_add_signed(moved))
                    .max(shown.first + shortest.min(shown.span))
                    .min(strip_end);
                TimeWindow {
                    first: shown.first,
                    span: end - shown.first,
                }
            }
            Grip::Strip if self.moved => self.stretch_picked(shortest),
            Grip::Strip => {
                let middle = self.strip.first + self.from.max(0.0).to_u64().unwrap_or(0);
                TimeWindow {
                    first: (middle.saturating_sub(shown.span / 2))
                        .clamp(self.strip.first, strip_end - shown.span),
                    span: shown.span,
                }
            }
        }
    }

    /// The range shown, moved to where the strip holds it. A range that follows the newest second
    /// ends past a strip read some seconds ago.
    fn shown_inside(&self) -> TimeWindow {
        let span = self.shown.span.min(self.strip.span);
        let last_first = self.strip.first + self.strip.span - span;
        TimeWindow {
            first: self.shown.first.clamp(self.strip.first, last_first),
            span,
        }
    }

    fn stretch_picked(&self, shortest: u64) -> TimeWindow {
        let offset = |place: f64| {
            let offset = place.round().max(0.0).to_u64().unwrap_or(0);
            offset.min(self.strip.span)
        };
        let (from, to) = (offset(self.from), offset(self.to));
        let first = from.min(to).min(self.strip.span - shortest);
        TimeWindow {
            first: self.strip.first + first,
            span: from.max(to).saturating_sub(first).max(shortest),
        }
    }

    /// Whether the stretch ends where the strip does, so it goes on following the newest second.
    pub(crate) fn reaches_newest(&self) -> bool {
        let stretch = self.stretch();
        stretch.first + stretch.span == self.strip.first + self.strip.span
    }
}
