//! Which line of a chart the pointer lies on, read off the curves the chart draws.
use gpui::{Bounds, Pixels, Point, point, size};

use super::content::{Content, Trace};
use super::{CurveLook, RunPoint, states, trace};
use crate::data::Panel;

/// The line of `panel` under `pointer`, from the left edge of the strip `content` draws and the
/// top of its plot: the row or the layer it is in, or the area, or else the nearest line. None
/// beside the layers of a stack, or where no line has a reading.
pub(crate) fn pointed_line(
    panel: &Panel,
    content: &Content,
    pointer: Point<Pixels>,
) -> Option<usize> {
    let rows = panel.board.form.states().len();
    if rows > 0 {
        let plot = size(content.strip.width(), content.strip.height);
        return states::row_at(Bounds::new(Point::default(), plot), rows, pointer.y);
    }

    let layers = panel.stack == Some(true);
    let mut nearest: Option<(usize, Distance)> = None;
    for trace in content.traces() {
        let Some(crossing) = pointed_line_curve_at(content, trace, pointer.x) else {
            continue;
        };
        let distance = Distance::of(trace.look, crossing, pointer.y);
        if layers && !distance.within {
            continue;
        }
        if nearest.is_none_or(|(_, nearest)| distance.nearer(nearest)) {
            nearest = Some((trace.line, distance));
        }
    }
    nearest.map(|(line, _)| line)
}

/// How far the pointer is from a line.
#[derive(Clone, Copy)]
struct Distance {
    /// Whether it is in the area the line fills.
    within: bool,
    from_top: Pixels,
}

impl Distance {
    fn of(look: CurveLook, crossing: RunPoint, y: Pixels) -> Self {
        let (top, bottom) = (crossing.top.y, crossing.bottom.y);
        let area = top.min(bottom)..=top.max(bottom);

        Self {
            within: look.opacity > 0.0 && area.contains(&y),
            from_top: (y - top).abs(),
        }
    }

    fn nearer(self, other: Self) -> bool {
        if self.within != other.within {
            return self.within;
        }
        self.from_top < other.from_top
    }
}

/// Where the curve of `trace` passes `x`, none where it does not reach there.
fn pointed_line_curve_at(content: &Content, trace: &Trace, x: Pixels) -> Option<RunPoint> {
    let points = trace.points_near(content, x);
    assert!(points.len() <= 4, "one segment and its two neighbours");
    let (first, last) = (points.first()?, points.last()?);
    if points.len() == 1 || x < first.top.x || x > last.top.x {
        return None;
    }

    let outline = trace::outline(trace.look, &points, content.bend);
    pointed_line_crossing(&outline, x)
}

fn pointed_line_crossing(outline: &[RunPoint], x: Pixels) -> Option<RunPoint> {
    let after = outline.partition_point(|sample| sample.top.x < x);
    let right = outline.get(after)?;
    let left = outline[after.saturating_sub(1)];
    let width = right.top.x - left.top.x;
    if width <= Pixels::ZERO {
        return Some(*right);
    }

    let share = (x - left.top.x) / width;
    let across =
        |left: Point<Pixels>, right: Point<Pixels>| point(x, left.y + (right.y - left.y) * share);
    Some(RunPoint {
        top: across(left.top, right.top),
        bottom: across(left.bottom, right.bottom),
    })
}

#[cfg(test)]
#[path = "charts_pointed_tests.rs"]
mod tests;
