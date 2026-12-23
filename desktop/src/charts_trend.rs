//! The highest reading behind one drawn point.
use gpui::Pixels;

use super::{Panel, panel_clock};

/// The highest reading of `line` among those the point a plot `width` wide draws around `second`
/// is the mean of, and the second it was read at. None where that point is one reading, is not
/// whole yet at `newest`, or one of its readings is itself a mean or a sum of only some parts.
pub(crate) fn span_highest(
    (panel, line): (&Panel, usize),
    width: Pixels,
    (newest, second): (u64, u64),
) -> Option<(f32, u64)> {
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
    for index in lower..past {
        let combined = line.combined.as_ref();
        if combined.is_some_and(|combined| combined.get(index) == Some(&true)) {
            return None;
        }
        if line.loss(index).is_some() {
            return None;
        }
        let Some(value) = line.values.get(index).copied().flatten() else {
            continue;
        };
        if highest.is_none_or(|(high, _)| value > high) {
            highest = Some((value, places[index].wall_second));
        }
    }
    highest
}

#[cfg(test)]
#[path = "charts_trend_tests.rs"]
mod tests;
