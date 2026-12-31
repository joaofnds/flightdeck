//! The readings behind one drawn point.
use gpui::Pixels;

use super::rest::rest_mean;
use super::{Panel, panel_clock};

/// What the readings one drawn point is the mean of come to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpanRead {
    pub(crate) mean: f32,
    /// The highest reading and the first wall second that read it. None where one of the readings
    /// is itself a mean or a sum of only some parts, which no second may have read, as every
    /// reading of a long range is.
    pub(crate) highest: Option<(f32, u64)>,
    /// The seconds the point stands for.
    pub(crate) seconds: u64,
}

/// The readings of `line` the point a plot `width` wide draws around `second` is the mean of. None
/// where that point is one reading or is not whole yet at `newest`.
pub(crate) fn span_read(
    (panel, line): (&Panel, usize),
    width: Pixels,
    at: (u64, u64),
) -> Option<SpanRead> {
    let read = |line| span_read_own((panel, line), width, at);
    Some(SpanRead {
        mean: rest_mean((panel, line), |line| Some(read(line)?.mean))?,
        ..read(line)?
    })
}

fn span_read_own(
    (panel, line): (&Panel, usize),
    width: Pixels,
    (newest, second): (u64, u64),
) -> Option<SpanRead> {
    if panel.reading_seconds != 1 || width <= Pixels::ZERO {
        return None;
    }
    let clock = panel_clock(panel)?;
    let seconds = clock.span_seconds(width);
    // Floors, to the first second of the span `second` lies in.
    let first = second / seconds * seconds;
    let end = first + seconds;
    let stride = clock.stride(first);
    if seconds == stride || first < clock.window.first || clock.stride(end - 1) != stride {
        return None;
    }
    if end > newest.saturating_add(1) || end > clock.window.first + clock.window.span {
        return None;
    }

    let line = panel.lines.get(line)?;
    let places = panel.places.as_deref();
    let positions = panel.positions.as_deref().unwrap_or_default();
    let read_before = |bound: u64| match places {
        Some(places) => places.partition_point(|place| place.wall_second < bound),
        None => positions.partition_point(|position| clock.second_of(*position) < Some(bound)),
    };
    let (lower, past) = (read_before(first), read_before(end));
    let mut highest: Option<(f32, u64)> = None;
    let mut exact = stride == 1;
    let mut mean = RunningMean::default();
    for index in lower..past {
        let combined = line.combined.as_ref();
        if combined.is_some_and(|combined| combined.get(index) == Some(&true)) {
            exact = false;
        }
        if line.partial_at(index) {
            exact = false;
        }
        let Some(value) = line.values.get(index).copied().flatten() else {
            continue;
        };
        mean.add(value);
        if highest.is_none_or(|(high, _)| value > high) {
            highest = Some((value, clock.second_at(positions, places, index)?));
        }
    }
    let highest = highest?;
    Some(SpanRead {
        mean: mean.mean,
        highest: exact.then_some(highest),
        seconds,
    })
}

/// The mean of the readings added so far, which all cover as many seconds.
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
