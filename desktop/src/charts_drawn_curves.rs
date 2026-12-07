//! The curves a chart draws for a line, which a test that puts nothing on screen reads to learn
//! where the line breaks.
use gpui::{Bounds, point, px, size};

use super::{Inspection, paint_line_runs_curves, prepare_lines};
use crate::data::Panel;

/// A plot width at which a chart over the hour and its lead-in draws a point for each ten
/// seconds, the stride of its older readings, so every older reading is a point of its own.
pub(crate) const TEN_SECOND_POINTS_WIDTH: f32 = 1464.0;

/// The seconds of the readings each unbroken curve of the line named `line` stands for, in time
/// order, where `panel` draws every reading it holds on a plot `width` pixels wide.
pub(crate) fn seconds(panel: &Panel, line: &str, width: f32) -> Vec<Vec<u64>> {
    let newest_index = panel
        .positions
        .as_ref()
        .and_then(|positions| positions.len().checked_sub(1))
        .expect("a drawn chart holds a reading");
    let inspection = Inspection {
        lower: 0,
        selected: newest_index,
        upper: newest_index,
    };
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(width), px(100.0)));

    let mut curves = Vec::new();
    prepare_lines(panel, bounds, inspection, &[], |drawn, values, geometry| {
        if drawn.name == line {
            paint_line_runs_curves(values, geometry, |curve| {
                curves.push(
                    curve
                        .readings
                        .iter()
                        .map(|reading| reading.second)
                        .collect(),
                );
            });
        }
    });
    curves
}

/// Whether the curve of `curves` that holds the reading twenty seconds before `seam`, the
/// second the older tail stops before, runs on past it.
pub(crate) fn run_on_across(curves: &[Vec<u64>], seam: u64) -> bool {
    let Some(curve) = curves.iter().find(|curve| curve.contains(&(seam - 20))) else {
        panic!("no curve holds {}: {curves:?}", seam - 20);
    };

    curve.iter().any(|second| *second >= seam)
}
