//! A tick can remove a whole span from the data while its curve still crosses
//! the plot. Preserve the completed readings, including breaks and stack bases,
//! until the left edge passes them.
use super::{
    Curve, CurveLook, CurveReading, Geometry, HeldCurves, Panel, paint_line_runs_curves,
    panel_clock,
};
use crate::data::Line;

#[derive(Default)]
pub(crate) struct LeftEdge {
    runs: Vec<Run>,
}

struct Run {
    line: String,
    span: u64,
    readings: Vec<CurveReading>,
    next: Option<CurveReading>,
}

impl HeldCurves {
    pub(crate) fn left_edge(&self, panel: &Panel) -> LeftEdge {
        let mut edge = LeftEdge::default();
        let Some(clock) = panel_clock(panel) else {
            return edge;
        };
        let start = clock.window.first;

        for last in self.curves.borrow().iter() {
            let shape = &last.shape;
            let width = shape.size.width;
            let span = clock.span_seconds(width);
            let whole = start.next_multiple_of(span);
            let cut = shape
                .readings
                .partition_point(|reading| clock.covered(reading.second).start < whole);
            if cut == 0 || shape.span != clock.window.span {
                continue;
            }

            // Up to two seconds can still be in flight. One extra neighbour
            // keeps the tangent of the crossing segment unchanged.
            let outside = shape.readings[..cut]
                .partition_point(|reading| clock.stands(reading) <= start.saturating_sub(2));
            let next = shape.readings.get(cut).copied();
            if next.is_none() && outside == cut {
                // A dot can straddle the edge after its centre has left.
                let past = start.saturating_sub(2) - clock.stands(&shape.readings[cut - 1]);
                if width * super::window_fraction(past, clock.window.span) >= super::DOT_RADIUS {
                    continue;
                }
            }
            let drawn = panel.lines.iter().any(|line| {
                line.legend_id.as_ref().unwrap_or(&line.name) == &shape.line
                    && CurveLook::of(line, panel) == shape.look
            });
            if !drawn {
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
    pub(super) fn extent(&self, mut range: (f32, f32)) -> (f32, f32) {
        for run in &self.runs {
            for reading in &run.readings {
                range.0 = range.0.min(reading.top).min(reading.bottom);
                range.1 = range.1.max(reading.top).max(reading.bottom);
            }
        }

        range
    }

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
        let point = |reading: &CurveReading| geometry.clock_point(clock, reading);
        let span = clock.span_seconds(geometry.bounds.size.width);
        let mut crossing = None;
        for run in &self.runs {
            if run.line != *identity || run.span != span {
                continue;
            }

            if run.next.is_some() {
                crossing = Some(run);
            } else {
                draw(Curve {
                    points: run.readings.iter().map(point).collect(),
                    readings: run.readings.clone(),
                });
            }
        }

        // Steps the window cuts draw as means from its first whole point on, which the last step
        // drawn before it leads into.
        let whole = clock.window.first.next_multiple_of(span);
        let leads =
            |first: &CurveReading| geometry.steps.is_some() && clock.stands(first) <= whole + span;
        paint_line_runs_curves(values, geometry, |mut curve| {
            let first = curve.readings.first();
            if let Some(run) = crossing.take()
                && (run.next.as_ref() == first || first.is_some_and(leads))
            {
                curve.readings.splice(..0, run.readings.iter().copied());
                curve.points.splice(..0, run.readings.iter().map(point));
            }

            draw(curve);
        });
    }
}
