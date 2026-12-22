//! What a line's readings come to over the time its chart shows, in the spans the chart draws, so
//! words beside a chart say what it shows.
use gpui::Pixels;
use num_traits::ToPrimitive;

use super::{ClockedReadings, Panel, panel_clock, span_mean_f32, span_seconds_f64};

/// What one line of a chart comes to over the chart's window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LineFacts {
    /// The mean of its readings, each counted for the seconds it covers, none where the window
    /// holds none.
    pub(crate) mean: Option<f32>,
    /// The highest point the chart draws whole, none where it draws none.
    pub(crate) highest: Option<Highest>,
    /// The seconds the recording holds a reading of.
    pub(crate) seconds_read: u64,
    /// The seconds of those that read more than zero.
    pub(crate) seconds_active: u64,
}

/// A line's highest point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Highest {
    pub(crate) value: f32,
    /// The seconds the point is the mean of.
    pub(crate) seconds: u64,
    /// The second it was read in, or where it is a mean, the end of its seconds, where it stands.
    pub(crate) second: u64,
}

#[derive(Clone, Copy, Default)]
struct Mean {
    sum: f64,
    seconds: f64,
}

impl Mean {
    fn add(&mut self, value: f32, seconds: u64) {
        let seconds = span_seconds_f64(seconds);
        self.sum += f64::from(value) * seconds;
        self.seconds += seconds;
    }

    fn value(self) -> Option<f32> {
        (self.seconds > 0.0).then(|| span_mean_f32(self.sum / self.seconds))
    }
}

/// What line `line` of `panel` comes to on a plot `width` wide. A line drawn below zero reads as
/// what it stands for, above it.
pub(crate) fn line_facts(panel: &Panel, line: usize, width: Pixels) -> LineFacts {
    let (Some(clock), Some(positions), Some(line)) = (
        panel_clock(panel),
        panel.positions.as_deref(),
        panel.lines.get(line),
    ) else {
        return LineFacts::default();
    };

    let readings = ClockedReadings {
        clock,
        positions,
        places: panel.places.as_deref(),
        lower: 0,
    };
    let window = clock.window.first..clock.window.first + clock.window.span;
    let mut mean = Mean::default();
    let mut points = Drawn::new(clock.span_seconds(width), window.clone());
    let (mut seconds_read, mut seconds_active) = (0, 0);
    let mut read_to = window.start;
    for (index, value) in line.values.iter().enumerate() {
        let Some((second, covered)) = readings.at(index) else {
            continue;
        };
        // Runs whose clocks overlap read a second twice, and it counts once.
        let start = covered.start.max(read_to);
        let end = covered.end.min(window.end);
        let read = value.is_some() || line.idle_at(index);
        if start >= end || !window.contains(&second) || !read {
            continue;
        }
        let seconds = end - start;
        seconds_read += seconds;
        read_to = end;

        let Some(value) = value.map(f32::abs) else {
            continue;
        };
        mean.add(value, seconds);
        points.add(clock.span_index(second, points.seconds), value, seconds);
        if value > 0.0 {
            seconds_active += seconds;
        }
    }

    LineFacts {
        mean: mean.value(),
        highest: points.highest(),
        seconds_read,
        seconds_active,
    }
}

/// The points a line draws, one at a time, and the highest of those gone by.
struct Drawn {
    /// The seconds each point is the mean of.
    seconds: u64,
    window: std::ops::Range<u64>,
    /// The span of the clock under way, and its readings so far.
    point: Option<(u64, Mean)>,
    highest: Option<Highest>,
}

impl Drawn {
    fn new(seconds: u64, window: std::ops::Range<u64>) -> Self {
        Self {
            seconds,
            window,
            point: None,
            highest: None,
        }
    }

    /// Counts a reading for the point of its `span`. A span the window cuts draws none.
    fn add(&mut self, span: Option<u64>, value: f32, seconds: u64) {
        let Some(span) = span else {
            return;
        };
        let first = span * self.seconds;
        if first < self.window.start || first + self.seconds > self.window.end {
            return;
        }

        if self.point.is_some_and(|(of, _)| of != span) {
            self.finish();
        }
        let (_, mean) = self.point.get_or_insert((span, Mean::default()));
        mean.add(value, seconds);
    }

    /// Ends the point under way, which takes the place of a lower one.
    fn finish(&mut self) {
        let Some((span, mean)) = self.point.take() else {
            return;
        };
        let Some(value) = mean.value() else {
            return;
        };
        if self.highest.is_some_and(|highest| highest.value >= value) {
            return;
        }

        let first = span * self.seconds;
        self.highest = Some(Highest {
            value,
            seconds: self.seconds,
            second: if self.seconds == 1 {
                first
            } else {
                first + self.seconds
            },
        });
    }

    fn highest(mut self) -> Option<Highest> {
        self.finish();
        self.highest
    }
}

/// `part` of `whole`, from 0 to 1. The two are read a moment apart, so a part can pass its whole.
pub(crate) fn share(part: f32, whole: f32) -> f32 {
    if whole > 0.0 {
        (part / whole).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// `seconds` as a float, for a rate summed over them.
pub(crate) fn seconds_f32(seconds: u64) -> f32 {
    seconds.to_f32().unwrap_or(f32::MAX)
}

#[cfg(test)]
#[path = "charts_facts_tests.rs"]
mod tests;
