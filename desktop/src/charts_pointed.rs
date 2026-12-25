//! Which line of a chart the pointer lies on, read off the curves the chart draws.
use gpui::{Bounds, Pixels, Point, point};

use super::{CurveLook, Inspection, LeftEdge, RunPoint, Scale, states, trace};
use crate::data::Panel;

/// A chart as its plot shows it.
pub(crate) struct Subject<'a> {
    pub panel: &'a Panel,
    pub inspection: Inspection,
    pub edge: &'a LeftEdge,
    /// None where the chart draws no curve.
    pub scale: Option<Scale>,
}

/// The line of `subject` under `pointer` in `plot`: the row or the layer it is in, or the area,
/// or else the nearest line. None beside the layers of a stack, or where no line has a reading.
pub(crate) fn pointed_line(
    subject: &Subject<'_>,
    plot: Bounds<Pixels>,
    pointer: Point<Pixels>,
) -> Option<usize> {
    let panel = subject.panel;
    let rows = panel.board.form.states().len();
    if rows > 0 {
        return states::row_at(plot, rows, pointer.y);
    }

    let layers = panel.stack == Some(true);
    let mut nearest: Option<(usize, Distance)> = None;
    pointed_line_crossings(subject, plot, pointer.x, |line, look, crossing| {
        let distance = Distance::of(look, crossing, pointer.y);
        if layers && !distance.within {
            return;
        }
        if nearest.is_none_or(|(_, nearest)| distance.nearer(nearest)) {
            nearest = Some((line, distance));
        }
    });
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

/// Hands `visit` each line of `subject` whose curve passes `x` in `plot`, and where it does.
fn pointed_line_crossings(
    subject: &Subject<'_>,
    plot: Bounds<Pixels>,
    x: Pixels,
    mut visit: impl FnMut(usize, CurveLook, RunPoint),
) {
    let Some(scale) = subject.scale else {
        return;
    };
    let mut index = 0;
    super::prepare_lines_on_axes(
        subject.panel,
        plot,
        subject.inspection,
        scale,
        |line, values, geometry| {
            let look = CurveLook::of(line, subject.panel);
            subject
                .edge
                .curves(line, subject.panel, values, geometry, |curve| {
                    let points = curve.drawn(geometry);
                    if let Some(crossing) = pointed_line_curve_at(look, &points, x) {
                        visit(index, look, crossing);
                    }
                });
            index += 1;
        },
    );
}

/// Where the curve through `points` passes `x`, none where it does not reach there.
fn pointed_line_curve_at(look: CurveLook, points: &[RunPoint], x: Pixels) -> Option<RunPoint> {
    let (first, last) = (points.first()?, points.last()?);
    if points.len() == 1 || x < first.top.x || x > last.top.x {
        return None;
    }

    let outline = trace::outline(look, points, last.top.x);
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
