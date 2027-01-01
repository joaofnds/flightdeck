//! A chart of states on a board: a row for each thing that is in one state at a time, filled from
//! where the Mac entered a state to where it left it, with the state's name inside where it fits.
//! A stretch without a reading stays empty.
use gpui::{Bounds, Pixels, point, px, size};
use num_traits::ToPrimitive;

use super::content::{Fill, Name, Strip};
use super::{number, widened_start};
use crate::data::Panel;

/// The state a row spends most of its time in, which leaves the others to stand out.
const CALM: u32 = 0x0034_3841;
const RAISED: u32 = 0x00e0_b56a;
const HIGH: u32 = 0x00ff_9d5c;
const HIGHEST: u32 = 0x00ff_5a4d;
/// A state that is worth telling apart and is no warning. A bar of it may fill the whole row for
/// hours, so it stands only a step over the calm one.
const WORKING: u32 = 0x0048_5063;
const DRAWN: u32 = 0x00c9_a13c;
const NAME_ON_DARK: u32 = 0x00c3_c7d0;
const NAME_ON_BRIGHT: u32 = 0x0014_1518;
/// The room between two rows.
const ROW_GAP: f32 = 4.0;
pub(super) const NAME_SIZE: f32 = 11.0;
pub(super) const NAME_LINE: f32 = 16.0;
pub(crate) const NAME_PADDING: f32 = 8.0;
/// The least the battery gives or takes, in watts, to count as in use or charging. A battery at
/// rest still reads a few milliwatts either way.
const BATTERY_WATTS_MIN: f32 = 0.5;
/// The speed from which fans count as fast. Those that never stop rest at 1,000 to 2,317 rpm from
/// Mac to Mac, and reviews begin to hear them at about this speed.
pub(crate) const FANS_FAST_RPM: f32 = 2_500.0;

/// What a row of a chart of states shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateRow {
    MemoryPressure,
    HeatPressure,
    Fans,
    Battery,
}

impl StateRow {
    /// The states of the row, each a word and the color that fills it.
    const fn states(self) -> &'static [(&'static str, u32)] {
        match self {
            Self::MemoryPressure => &[("Normal", CALM), ("Warning", RAISED), ("Critical", HIGHEST)],
            Self::HeatPressure => &[
                ("Nominal", CALM),
                ("Moderate", RAISED),
                ("Heavy", HIGH),
                ("Trapping", HIGHEST),
                ("Sleeping", HIGHEST),
            ],
            Self::Fans => &[("Off", CALM), ("Slow", CALM), ("Fast", WORKING)],
            Self::Battery => &[
                ("In use", DRAWN),
                ("Not in use", CALM),
                ("Charging", WORKING),
            ],
        }
    }

    /// The index of the state a `reading` puts the row in, none for one macOS has no name for.
    pub(crate) fn state(self, reading: f32) -> Option<f32> {
        let state = match self {
            Self::MemoryPressure | Self::HeatPressure => {
                let level = reading.to_usize().filter(|_| reading.fract() == 0.0)?;
                (level < self.states().len()).then_some(level)?
            }
            Self::Fans if reading >= FANS_FAST_RPM => 2,
            Self::Fans => usize::from(reading > 0.0),
            Self::Battery if reading <= -BATTERY_WATTS_MIN => 0,
            Self::Battery if reading < BATTERY_WATTS_MIN => 1,
            Self::Battery => 2,
        };
        assert!(state < self.states().len());
        state.to_f32()
    }

    /// Whether each reading is a verdict of macOS. Verdicts have no mean, so a span of them shows
    /// the highest it reached. A speed and a power have one, and a span shows the state its mean
    /// puts the row in, as the graph of that speed draws it.
    pub(crate) const fn judged(self) -> bool {
        matches!(self, Self::MemoryPressure | Self::HeatPressure)
    }

    /// The word and the color of the state of index `state`, none where nothing was read.
    pub(crate) fn shown(self, state: Option<f32>) -> Option<(&'static str, u32)> {
        self.states().get(state?.to_usize()?).copied()
    }
}

/// Where the row of index `row` among `count` fills `plot`.
pub(crate) fn row_bounds(plot: Bounds<Pixels>, row: usize, count: usize) -> Bounds<Pixels> {
    assert!(row < count);
    let pitch = plot.size.height / number(count);
    Bounds::new(
        point(plot.left(), plot.top() + pitch * number(row)),
        size(plot.size.width, (pitch - px(ROW_GAP)).max(px(1.0))),
    )
}

/// The row among `count` that holds `y`, with the gap under it, none outside `plot`.
pub(crate) fn row_at(plot: Bounds<Pixels>, count: usize, y: Pixels) -> Option<usize> {
    (0..count).find(|row| {
        let row = row_bounds(plot, *row, count);
        (row.top()..row.bottom() + px(ROW_GAP)).contains(&y)
    })
}

/// What the rows of `panel`, a chart of `rows`, are filled with over `strip`, and the names of the
/// states that have the room.
pub(super) fn fills(panel: &Panel, rows: &[StateRow], strip: Strip) -> (Vec<Fill>, Vec<Name>) {
    assert_eq!(rows.len(), panel.lines.len());
    let (Some(window), Some(thinning)) = (panel.window, panel.thinning) else {
        return (Vec::new(), Vec::new());
    };

    let plot = Bounds::new(gpui::Point::default(), size(px(1.0), strip.height));
    let across = |cell: usize| {
        let Some(cells) = cell.to_u64() else {
            unreachable!("a chart's cells are counted in seconds");
        };
        strip.x(window.first + cells * thinning.seconds)
    };
    let (mut fills, mut names) = (Vec::new(), Vec::new());
    for (index, (row, line)) in rows.iter().zip(&panel.lines).enumerate() {
        let bounds = row_bounds(plot, index, rows.len());
        let mut runs: Vec<Run> = Vec::new();
        for (cells, state) in fills_runs(&line.values) {
            let Some((word, color)) = row.shown(Some(state)) else {
                continue;
            };
            let (start, end) = (across(cells.start), across(cells.end));
            let before = runs.last().map_or(Pixels::MIN, |run| run.room_after(color));
            runs.push(Run {
                across: widened_start(start, end, before)..end,
                color,
                word,
                word_width: super::picture::name_width(word),
            });
        }
        let shown = |run: &&Run| run.across.end > Pixels::ZERO && run.across.start < strip.width();
        fills.extend(runs.iter().filter(shown).map(|run| Fill {
            across: strip.whole_stretch(&run.across),
            down: bounds.top()..bounds.bottom(),
            color: run.color,
        }));
        if bounds.size.height >= px(NAME_SIZE) {
            let top = bounds.top() + (bounds.size.height - px(NAME_LINE)) / 2.0;
            names.extend(fills_names(&runs, top));
        }
    }
    names.retain(|name| name.room.end > Pixels::ZERO && name.room.start < strip.width());
    (fills, names)
}

/// A stretch of a row in one state, as far across the plot as it reaches.
struct Run {
    across: std::ops::Range<Pixels>,
    color: u32,
    word: &'static str,
    word_width: Pixels,
}

impl Run {
    /// Where the room starts that a short state of `color` after this one may take. A bright state
    /// takes a dark one's, since it is the one to find.
    fn room_after(&self, color: u32) -> Pixels {
        if is_dark(self.color) && !is_dark(color) {
            self.across.start
        } else {
            self.across.end
        }
    }

    /// Whether the name of `named` has the room inside it.
    fn holds(&self, named: &Self) -> bool {
        self.across.end - self.across.start >= named.word_width + px(2.0 * NAME_PADDING)
    }
}

const fn is_dark(color: u32) -> bool {
    matches!(color, CALM | WORKING)
}

/// The names `runs` have the room for, `top` down the plot. A bright state too short to hold its
/// name has it just after, in its own color on the calm one that follows. That one goes without a
/// name there, since two in a row would leave open which of them is whose. The name of a dark state
/// would read as that of the calm one, so it has none.
fn fills_names(runs: &[Run], top: Pixels) -> Vec<Name> {
    let mut names = Vec::with_capacity(runs.len());
    let mut lent = false;
    let name = |run: &Run, (ink, ground): (u32, u32), within: &std::ops::Range<Pixels>| Name {
        word: run.word,
        ink,
        ground,
        width: run.word_width,
        top,
        room: within.start.max(Pixels::ZERO) + px(NAME_PADDING)..within.end - px(NAME_PADDING),
    };
    for (index, run) in runs.iter().enumerate() {
        let dark = is_dark(run.color);
        let own = !lent && run.holds(run);
        if own {
            let ink = if dark { NAME_ON_DARK } else { NAME_ON_BRIGHT };
            names.push(name(run, (ink, run.color), &run.across));
        }
        let after = runs.get(index + 1);
        let after = after.filter(|next| next.color == CALM && next.across.start <= run.across.end);
        let after = after.filter(|next| !own && !dark && next.holds(run));
        lent = after.is_some();
        if let Some(next) = after {
            let lies = run.across.end..next.across.end;
            names.push(name(run, (run.color, next.color), &lies));
        }
    }
    names
}

/// The stretches of cells of `values` that hold one state, oldest first.
fn fills_runs(values: &[Option<f32>]) -> Vec<(std::ops::Range<usize>, f32)> {
    let mut runs: Vec<(std::ops::Range<usize>, f32)> = Vec::new();
    for (cell, value) in values.iter().enumerate() {
        let Some(value) = *value else {
            continue;
        };
        match runs.last_mut() {
            Some((cells, state)) if cells.end == cell && state.total_cmp(&value).is_eq() => {
                cells.end = cell + 1;
            }
            _ => runs.push((cell..cell + 1, value)),
        }
    }
    runs
}

#[cfg(test)]
#[path = "charts_states_tests.rs"]
mod tests;
