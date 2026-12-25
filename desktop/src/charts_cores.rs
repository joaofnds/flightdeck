//! The Mac's CPU cores on a board: a row for each core, whose every stretch of time is as bright as
//! the core was busy in it. A stretch without a reading stays empty.
use gpui::{Bounds, Pixels, Window, fill, point, px, rgb, size};
use num_traits::ToPrimitive;

use super::facts::{LineStretch, line_stretches};
use super::{number, panel_clock, widened_start};
use crate::data::Panel;

/// The brightness of a core at rest, a third busy, two thirds and all of it. The first still
/// stands out from the module, since a core at rest was read and a missing reading was not. The
/// last stays well below the white of the Mac's lines and its text, since a busy Mac fills the
/// whole plot with it and would outshine every graph beside it.
const BUSY: [[f32; 3]; 4] = [
    [44.0, 48.0, 57.0],
    [76.0, 82.0, 95.0],
    [119.0, 126.0, 141.0],
    [174.0, 181.0, 195.0],
];
/// The room between the cores of two performance levels.
const LEVEL_GAP: f32 = 6.0;
const ROW_GAP: f32 = 1.0;
/// The room between two stretches of several seconds, which tells them apart where both read alike.
const STRETCH_GAP: f32 = 0.5;

/// The cores of one performance level, whose rows stand together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreLevel {
    pub name: String,
    pub cores: usize,
}

/// Where the row of core `core` stands in `plot`, whose rows the `levels` share from the top.
pub(crate) fn core_bounds(
    plot: Bounds<Pixels>,
    levels: &[CoreLevel],
    core: usize,
) -> Bounds<Pixels> {
    let cores: usize = levels.iter().map(|level| level.cores).sum();
    assert!(core < cores);
    let gaps = px(LEVEL_GAP) * number(levels.len() - 1);
    let pitch = (plot.size.height - gaps) / number(cores);
    let mut last = 0;
    let above = levels.iter().take_while(|level| {
        last += level.cores;
        last <= core
    });
    let gaps_above = px(LEVEL_GAP) * number(above.count());
    let row_gap = if pitch > px(3.0 * ROW_GAP) {
        ROW_GAP
    } else {
        0.0
    };
    Bounds::new(
        point(plot.left(), plot.top() + pitch * number(core) + gaps_above),
        size(plot.size.width, pitch - px(row_gap)),
    )
}

/// The core whose row holds `y`, none between two levels or outside `plot`.
pub(crate) fn core_at(plot: Bounds<Pixels>, levels: &[CoreLevel], y: Pixels) -> Option<usize> {
    let cores: usize = levels.iter().map(|level| level.cores).sum();
    (0..cores).find(|core| {
        let row = core_bounds(plot, levels, *core);
        (row.top()..row.bottom() + px(ROW_GAP)).contains(&y)
    })
}

pub(super) fn paint_cores(
    panel: &Panel,
    levels: &[CoreLevel],
    plot: Bounds<Pixels>,
    window: &mut Window,
) {
    let Some(clock) = panel_clock(panel) else {
        return;
    };
    for core in 0..panel.lines.len() {
        let row = core_bounds(plot, levels, core);
        let mut before = Pixels::MIN;
        for LineStretch { seconds, value } in line_stretches(panel, core, plot.size.width) {
            let across = |second| row.left() + row.size.width * clock.fraction(second);
            let gap = if seconds.end - seconds.start > 1 {
                px(STRETCH_GAP)
            } else {
                Pixels::ZERO
            };
            let end = across(seconds.end);
            let left = widened_start(across(seconds.start), end, before);
            before = end;
            let stretch =
                Bounds::from_corners(point(left, row.top()), point(end - gap, row.bottom()));
            window.paint_quad(fill(stretch, rgb(core_color(value))));
        }
    }
}

/// The color of a core `percent` busy.
pub(crate) fn core_color(percent: f32) -> u32 {
    let steps = number(BUSY.len() - 1);
    let at = (percent / 100.0).clamp(0.0, 1.0) * steps;
    let step = at.floor().min(steps - 1.0);
    let Some(from) = step.to_usize() else {
        unreachable!("a share of a core lies between 0 and 1");
    };
    let channel = |index: usize| {
        let (dark, bright) = (BUSY[from][index], BUSY[from + 1][index]);
        let mixed = (dark + (bright - dark) * (at - step)).round();
        let Some(mixed) = mixed.to_u32() else {
            unreachable!("a mix of two channels lies between them");
        };
        mixed
    };
    channel(0) << 16 | channel(1) << 8 | channel(2)
}

#[cfg(test)]
#[path = "charts_cores_tests.rs"]
mod tests;
