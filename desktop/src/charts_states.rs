//! A chart of states on a board: a row for each thing that is in one state at a time, filled from
//! where the Mac entered a state to where it left it, with the state's name inside where it fits.
//! A stretch without a reading stays empty.
use gpui::{Bounds, Pixels, ShapedLine, SharedString, Window, fill, point, px, rgb, size};
use num_traits::ToPrimitive;

use super::{Inspection, number, widened_start};
use crate::data::Panel;

/// The state a row spends most of its time in, which leaves the others to stand out.
const CALM: u32 = 0x0034_3841;
const RAISED: u32 = 0x00e0_b56a;
const HIGH: u32 = 0x00ff_9d5c;
const HIGHEST: u32 = 0x00ff_5a4d;
/// A state that is worth telling apart and is no warning. A bar of it may fill the whole row for
/// hours, so it stands only a step over the calm one.
const WORKING: u32 = 0x0048_5063;
const DRAWN: u32 = 0x00b8_975a;
const NAME_ON_DARK: u32 = 0x00c3_c7d0;
const NAME_ON_BRIGHT: u32 = 0x0014_1518;
/// The room between two rows.
const ROW_GAP: f32 = 4.0;
const NAME_SIZE: f32 = 11.0;
const NAME_LINE: f32 = 16.0;
const NAME_PADDING: f32 = 8.0;
/// The least the battery gives or takes, in watts, to count as in use or charging. A battery at
/// rest still reads a few milliwatts either way.
const BATTERY_WATTS_MIN: f32 = 0.5;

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
            Self::Fans => &[("Off", CALM), ("Running", WORKING)],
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
            Self::Fans => usize::from(reading > 0.0),
            Self::Battery if reading <= -BATTERY_WATTS_MIN => 0,
            Self::Battery if reading < BATTERY_WATTS_MIN => 1,
            Self::Battery => 2,
        };
        assert!(state < self.states().len());
        state.to_f32()
    }

    /// Whether a span of readings shows the highest state it reached. The battery's states don't
    /// rank, so its span shows the one its own reading puts it in.
    pub(crate) const fn ranks(self) -> bool {
        !matches!(self, Self::Battery)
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

pub(super) fn paint_states(
    panel: &Panel,
    rows: &[StateRow],
    (plot, view): (Bounds<Pixels>, Inspection),
    (window, cx): (&mut Window, &mut gpui::App),
) {
    assert_eq!(rows.len(), panel.lines.len());
    for (index, (row, line)) in rows.iter().zip(&panel.lines).enumerate() {
        let bounds = row_bounds(plot, index, rows.len());
        let count = number(view.upper - view.lower + 1);
        let across = |cell: usize| bounds.size.width * (number(cell - view.lower) / count);
        let mut runs: Vec<Run> = Vec::new();
        for (cells, state) in paint_states_runs(&line.values, view) {
            let Some((word, color)) = row.shown(Some(state)) else {
                continue;
            };
            let (start, end) = (across(cells.start), across(cells.end));
            let before = runs.last().map_or(Pixels::MIN, |run| run.room_after(color));
            let across = widened_start(start, end, before)..end;
            let filled = Bounds::from_corners(
                point(bounds.left() + across.start, bounds.top()),
                point(bounds.left() + across.end, bounds.bottom()),
            );
            window.paint_quad(fill(filled, rgb(color)));
            runs.push(Run {
                across,
                color,
                word,
                word_width: paint_states_word(word, color, window).width,
            });
        }
        if bounds.size.height < px(NAME_SIZE) {
            continue;
        }

        let top = bounds.top() + (bounds.size.height - px(NAME_LINE)) / 2.0;
        for (word, left, ink) in paint_states_names(&runs) {
            let shaped = paint_states_word(word, ink, window);
            let origin = point(bounds.left() + left, top);
            let align = gpui::TextAlign::Left;
            if let Err(error) = shaped.paint(origin, px(NAME_LINE), align, None, window, cx) {
                eprintln!("state name: {error}");
            }
        }
    }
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

/// The names `runs` have the room for, each with where it starts and its color. A bright state too
/// short to hold its name has it just after, in its own color on the calm one that follows. That
/// one goes without a name there, since two in a row would leave open which of them is whose. The
/// name of a dark state would read as that of the calm one, so it has none.
fn paint_states_names(runs: &[Run]) -> Vec<(&'static str, Pixels, u32)> {
    let mut names = Vec::with_capacity(runs.len());
    let mut lent = false;
    for (index, run) in runs.iter().enumerate() {
        let dark = is_dark(run.color);
        let own = !lent && run.holds(run);
        if own {
            let ink = if dark { NAME_ON_DARK } else { NAME_ON_BRIGHT };
            names.push((run.word, run.across.start + px(NAME_PADDING), ink));
        }
        let after = runs.get(index + 1);
        let after = after.filter(|next| next.color == CALM && next.across.start <= run.across.end);
        lent = !own && !dark && after.is_some_and(|next| next.holds(run));
        if lent {
            names.push((run.word, run.across.end + px(NAME_PADDING), run.color));
        }
    }
    names
}

/// The stretches of cells of `values` in view that hold one state, oldest first.
fn paint_states_runs(
    values: &[Option<f32>],
    view: Inspection,
) -> Vec<(std::ops::Range<usize>, f32)> {
    let mut runs: Vec<(std::ops::Range<usize>, f32)> = Vec::new();
    let shown = values.iter().enumerate().take(view.upper + 1);
    for (cell, value) in shown.skip(view.lower) {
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

fn paint_states_word(word: &'static str, color: u32, window: &Window) -> ShapedLine {
    let run = gpui::TextRun {
        len: word.len(),
        font: gpui::font(".SystemUIFont"),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let word = SharedString::from(word);
    let text = window.text_system();
    text.shape_line(word, px(NAME_SIZE), &[run], None)
}

#[cfg(test)]
#[path = "charts_states_tests.rs"]
mod tests;
