//! The readings behind one drawn point.
use gpui::Pixels;

use super::{Panel, panel_clock};

/// What the readings one drawn point is the mean of come to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpanRead {
    pub(crate) mean: f32,
    /// The highest reading and the first wall second that read it. None where one of the readings
    /// is itself a mean or a sum of only some parts, which no second may have read.
    pub(crate) highest: Option<(f32, u64)>,
    /// The seconds the point stands for.
    pub(crate) seconds: u64,
}

/// The readings of `line` the point a plot `width` wide draws around `second` is the mean of. None
/// where that point is one reading or is not whole yet at `newest`.
pub(crate) fn span_read(
    (panel, line): (&Panel, usize),
    width: Pixels,
    (newest, second): (u64, u64),
) -> Option<SpanRead> {
    let places = panel.places.as_ref()?;
    if panel.reading_seconds != 1 || width <= Pixels::ZERO {
        return None;
    }
    let clock = panel_clock(panel)?;
    let seconds = clock.span_seconds(width);
    // Floors, to the first second of the span `second` lies in.
    let first = second / seconds * seconds;
    let end = first + seconds;
    if seconds == 1 || first < clock.window.first || clock.stride(first) != 1 {
        return None;
    }
    if end > newest.saturating_add(1) || end > clock.window.first + clock.window.span {
        return None;
    }

    let line = panel.lines.get(line)?;
    let lower = places.partition_point(|place| place.wall_second < first);
    let past = places.partition_point(|place| place.wall_second < end);
    let mut highest: Option<(f32, u64)> = None;
    let mut exact = true;
    let mut mean = RunningMean::default();
    for index in lower..past {
        let combined = line.combined.as_ref();
        if combined.is_some_and(|combined| combined.get(index) == Some(&true)) {
            exact = false;
        }
        if line.loss(index).is_some() {
            exact = false;
        }
        let Some(value) = line.values.get(index).copied().flatten() else {
            continue;
        };
        mean.add(value);
        if highest.is_none_or(|(high, _)| value > high) {
            highest = Some((value, places[index].wall_second));
        }
    }
    let highest = highest?;
    Some(SpanRead {
        mean: mean.mean,
        highest: exact.then_some(highest),
        seconds,
    })
}

/// The mean of the readings added so far, each of one second.
#[derive(Default)]
struct RunningMean {
    mean: f32,
    count: f32,
}

impl RunningMean {
    fn add(&mut self, value: f32) {
        self.count += 1.0;
        self.mean += (value - self.mean) / self.count;
    }
}

#[cfg(test)]
#[path = "charts_trend_tests.rs"]
mod tests;
