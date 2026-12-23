//! How a chart on a board draws: round limits a person can divide by eye, flat fills, and thin
//! lines between the layers of a stack. A board shows many charts at once, so each draws less
//! than a chart that has a page to itself.
use super::Scale;
use super::cores::CoreLevel;
use super::states::StateRow;

pub(crate) const GRID: u32 = 0x002b_2e34;
pub(crate) const GRID_TIME: u32 = 0x0024_262b;
pub(crate) const GRID_ZERO: u32 = 0x0047_4b55;
/// What separates two layers of a stack, the color behind the modules.
pub(crate) const SEPARATOR: u32 = 0x0014_1518;
/// The room between a limit and a reading just past it, which the stroke covers.
const TOP_OVERSHOOT: f32 = 1.02;
/// How far past all the Mac has a reading may go and still end the chart there. A second read a
/// moment late holds more than a second's work, so 18 cores can read as 19.
const ALL_OVERSHOOT: f32 = 1.25;
/// The limits a chart may end at when none of its own fits, each with the step between its
/// labels, as a multiple of a power of ten.
const ROUND_LIMITS: [Limit; 8] = [
    Limit::of(1.0, 0.5),
    Limit::of(1.5, 0.5),
    Limit::of(2.0, 1.0),
    Limit::of(3.0, 1.0),
    Limit::of(4.0, 2.0),
    Limit::of(6.0, 2.0),
    Limit::of(8.0, 4.0),
    Limit::of(10.0, 5.0),
];
const _: () = {
    let mut index = 1;
    while index < ROUND_LIMITS.len() {
        assert!(ROUND_LIMITS[index - 1].top < ROUND_LIMITS[index].top);
        index += 1;
    }
};

/// How a chart draws, whatever its readings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoardPlot {
    /// The limits the chart prefers, lowest first, such as shares of the Mac's cores.
    pub limits: Vec<Limit>,
    /// The lowest limit, so an idle Mac's small changes don't fill the plot.
    pub top_min: f32,
    /// All the Mac has of it, such as its cores, where that has an end.
    pub all: Option<f32>,
    /// Whether the chart draws one direction below zero, at the same scale as the one above.
    pub mirrored: bool,
    pub form: BoardForm,
}

/// What a board's chart makes of its lines.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum BoardForm {
    #[default]
    Lines,
    /// A row for each line, filled by the state it was in.
    States(Vec<StateRow>),
    /// A row for each line, the busy share of a core, by the performance levels they share.
    Cores(Vec<CoreLevel>),
}

impl BoardForm {
    /// What each line's row shows of its states, none on a chart that has none.
    pub(crate) fn states(&self) -> &[StateRow] {
        match self {
            Self::States(rows) => rows,
            Self::Lines | Self::Cores(_) => &[],
        }
    }

    /// The levels the rows of cores stand in, none on another chart.
    pub(crate) fn core_levels(&self) -> &[CoreLevel] {
        match self {
            Self::Cores(levels) => levels,
            Self::Lines | Self::States(_) => &[],
        }
    }
}

/// Where a chart ends, and the step between its labels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub top: f32,
    pub step: f32,
}

impl Limit {
    pub const fn of(top: f32, step: f32) -> Self {
        Self { top, step }
    }
}

impl BoardPlot {
    /// The scale that holds readings from `low` to `high`, whose ends alone it labels.
    pub(super) fn scale(&self, low: f32, high: f32) -> Scale {
        assert!(low <= 0.0);
        assert!(high >= 0.0);
        let reach = if self.mirrored { high.max(-low) } else { high };
        let limit = self.limit(reach);

        Scale {
            minimum: if self.mirrored { -limit.top } else { 0.0 },
            maximum: limit.top,
            step: limit.top,
        }
    }

    /// Labels each step of `scale`, for a plot tall enough to tell them apart.
    pub(crate) fn label_steps(&self, scale: &mut Scale) {
        if !self.mirrored {
            scale.step = self.limit(scale.maximum).step;
        }
    }

    fn limit(&self, reach: f32) -> Limit {
        let reach = match self.all {
            Some(all) if reach <= all * ALL_OVERSHOOT => reach.min(all),
            _ => reach,
        };
        self.limits
            .iter()
            .copied()
            .find(|limit| reach <= limit.top * TOP_OVERSHOOT)
            .unwrap_or_else(|| round_limit(reach.max(self.top_min)))
    }
}

/// The lowest round limit at or above `reach`.
fn round_limit(reach: f32) -> Limit {
    if reach <= 0.0 {
        return Limit::of(1.0, 0.5);
    }

    let power = 10.0_f32.powf(reach.log10().floor());
    let round = ROUND_LIMITS
        .into_iter()
        .find(|limit| reach <= limit.top * power * TOP_OVERSHOOT)
        .unwrap_or(ROUND_LIMITS[ROUND_LIMITS.len() - 1]);
    Limit::of(round.top * power, round.step * power)
}

#[cfg(test)]
#[path = "charts_board_tests.rs"]
mod tests;
