//! The Mac's CPU cores on a board: a row for each core, whose every stretch of time goes from green
//! to red as the core was busier in it. A stretch without a reading stays empty.
use gpui::{Bounds, Pixels, point, px, size};
use num_traits::ToPrimitive;

use super::content::{Fill, Strip, width_of};
use super::facts::{LineStretch, line_stretches};
use super::{number, widened_start};
use crate::data::Panel;

/// The color of a core at rest, a quarter busy, half, three quarters and all of it, from green
/// over yellow to coral. A dark green at rest looked murky over the whole plot of a resting Mac.
/// Every one of them stands out from the module, which shows where nobody read the core.
const BUSY: [[f32; 3]; 5] = [
    [106.0, 174.0, 98.0],
    [147.0, 183.0, 80.0],
    [198.0, 180.0, 59.0],
    [216.0, 151.0, 61.0],
    [221.0, 98.0, 76.0],
];
/// The room between the cores of two performance levels.
const LEVEL_GAP: f32 = 6.0;
const ROW_GAP: f32 = 1.0;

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

/// What the rows of `panel` are filled with over `strip`.
pub(super) fn fills(panel: &Panel, levels: &[CoreLevel], strip: Strip) -> Vec<Fill> {
    let Some(window) = panel.window else {
        return Vec::new();
    };
    let plot = Bounds::new(gpui::Point::default(), size(px(1.0), strip.height));
    let mut fills = Vec::new();
    for core in 0..panel.lines.len() {
        let row = core_bounds(plot, levels, core);
        let mut before = Pixels::MIN;
        for LineStretch { seconds, value, .. } in
            line_stretches(panel, core, width_of(window, strip))
        {
            let end = strip.x(seconds.end);
            let left = widened_start(strip.x(seconds.start), end, before);
            before = end;
            if seconds.end <= strip.first || strip.end < seconds.start {
                continue;
            }
            fills.push(Fill {
                across: strip.whole_stretch(&(left..end)),
                down: row.top()..row.bottom(),
                color: core_color(value),
            });
        }
    }
    fills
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
        let (calmer, busier) = (BUSY[from][index], BUSY[from + 1][index]);
        let mixed = (calmer + (busier - calmer) * (at - step)).round();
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
