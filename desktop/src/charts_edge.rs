//! A tick can remove a whole span from the data while its curve still crosses
//! the plot. Preserve the completed readings, including breaks and stack bases,
//! until the left edge passes them. A range that just opened has none to
//! preserve, so its line starts at the window's first second on the mean of the
//! readings the range holds of the span it cuts.
use super::{
    Curve, CurveLook, CurveReading, Geometry, HeldCurves, Panel, ReadingClock, RunPoint,
    paint_line_runs_curves, panel_clock,
};
use crate::data::Line;

#[derive(Default)]
pub(crate) struct LeftEdge {
    runs: Vec<Run>,
}

struct Run {
    line: String,
    span: u64,
    /// The points past the left edge, none for a line that began within the window.
    readings: Vec<CurveReading>,
    /// The first point within the window.
    next: Option<CurveReading>,
}

impl HeldCurves {
    pub(crate) fn left_edge(&self, panel: &Panel) -> LeftEdge {
        let mut edge = LeftEdge::default();
        let Some(clock) = panel_clock(panel) else {
            return edge;
        };
        let start = clock.window.first;
        let drawn = self.curves.borrow();

        for last in drawn.iter() {
            let shape = &last.shape;
            if shape.span != clock.window.span {
                continue;
            }

            let width = shape.size.width;
            let span = clock.span_seconds(width);
            let whole = start.next_multiple_of(span);
            let cut = shape
                .readings
                .partition_point(|reading| clock.covered(reading.second).start < whole);

            // Up to two seconds can still be in flight. One extra neighbour
            // keeps the tangent of the crossing segment unchanged.
            let outside = shape.readings[..cut]
                .partition_point(|reading| clock.end(reading.second) <= start.saturating_sub(2));
            let next = shape.readings.get(cut).copied();
            if next.is_none() && outside == cut {
                // A dot can straddle the edge after its centre has left.
                let past = start.saturating_sub(2) - clock.end(shape.readings[cut - 1].second);
                if width * super::window_fraction(past, clock.window.span) >= super::DOT_RADIUS {
                    continue;
                }
            }
            let named = panel.lines.iter().any(|line| {
                line.legend_id.as_ref().unwrap_or(&line.name) == &shape.line
                    && CurveLook::of(line, panel) == shape.look
            });
            if !named {
                continue;
            }

            let first = outside.saturating_sub(2);
            edge.runs.push(Run {
                line: shape.line.clone(),
                span,
                readings: shape.readings[first..cut].to_vec(),
                next,
            });
        }

        edge
    }
}

impl LeftEdge {
    pub(super) fn curves(
        &self,
        line: &Line,
        panel: &Panel,
        values: &[Option<(f32, f32)>],
        geometry: &Geometry<'_>,
        mut draw: impl FnMut(Curve),
    ) {
        let Some(clock) = panel_clock(panel) else {
            return paint_line_runs_curves(values, geometry, draw);
        };
        let identity = line.legend_id.as_ref().unwrap_or(&line.name);
        let point = |reading: &CurveReading| RunPoint {
            top: geometry.clock_point(clock, reading.second, reading.top),
            bottom: geometry.clock_point(clock, reading.second, reading.bottom),
        };
        let span = clock.span_seconds(geometry.bounds.size.width);
        let mut crossing = None;
        let mut ended = false;
        for run in &self.runs {
            if run.line != *identity || run.span != span {
                continue;
            }

            if run.next.is_some() {
                crossing = crossing.or(Some(run));
            } else {
                ended = true;
                draw(Curve {
                    points: run.readings.iter().map(point).collect(),
                    readings: run.readings.clone(),
                });
            }
        }

        let mut curves = curves_of(values, geometry, false);
        let joined = crossing.zip(curves.first_mut());
        let joined = joined.filter(|(run, curve)| run.next.as_ref() == curve.readings.first());
        if let Some((run, curve)) = joined {
            curve.readings.splice(..0, run.readings.iter().copied());
            curve.points.splice(..0, run.readings.iter().map(point));
        } else if crossing.is_some() || !ended {
            // The window opened here, or finer readings came for the seconds the coarser ones drew.
            curves = curves_of(values, geometry, true);
            if let Some(curve) = curves.first_mut()
                && let Some(start) = curve_start(clock, &curve.readings, (values, geometry))
            {
                curve.readings.insert(0, start);
                curve.points.insert(0, point(&start));
            }
        }

        curves.into_iter().for_each(draw);
    }
}

/// The curves of a line, with the mean of the span its window opened in where it `opens` there.
fn curves_of(values: &[Option<(f32, f32)>], geometry: &Geometry<'_>, opens: bool) -> Vec<Curve> {
    let geometry = Geometry { opens, ..*geometry };
    let mut curves = Vec::new();
    paint_line_runs_curves(values, &geometry, |curve| curves.push(curve));
    curves
}

/// Where the line starts whose readings begin with the window: at its first second, as high as the
/// line's first point, since that is the mean of the readings nearest it. A reading of many seconds
/// that the window cuts is not among its readings, so the first may begin that much later. None for
/// a line that begins later still, or whose first point stands there already.
fn curve_start(
    clock: ReadingClock,
    readings: &[CurveReading],
    (values, geometry): (&[Option<(f32, f32)>], &Geometry<'_>),
) -> Option<CurveReading> {
    let first = clock.window.first;
    let (second, covered) = geometry.clock()?.at(geometry.lower)?;
    values.first().copied().flatten()?;
    let begins_before = first + clock.stride(second);

    let point = readings.first()?;
    let span = clock.span_seconds(geometry.bounds.size.width);
    let stands_for = match clock.span_index(point.second, span) {
        Some(index) => index * span,
        None => clock.covered(point.second).start,
    };
    let starts = covered.start < begins_before && stands_for < begins_before;
    let starts = starts && clock.end(point.second) > first;
    starts.then(|| CurveReading::at(clock.second_ending(first), point.top, point.bottom))
}
