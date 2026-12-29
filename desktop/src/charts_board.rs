//! How a chart on a board draws: round limits a person can divide by eye, flat fills, and thin
//! lines between the layers of a stack. A board shows many charts at once, so each draws less
//! than a chart that has a page to itself.
use super::Scale;
use super::condense::Condense;
use super::cores::CoreLevel;
use super::states::StateRow;
use crate::live_board::ink;

pub(crate) const GRID: u32 = ink::HAIRLINE;
pub(crate) const GRID_TIME: u32 = 0x001b_1d22;
pub(crate) const GRID_ZERO: u32 = 0x003c_404a;
/// What separates two layers of a stack, the color behind the modules.
pub(crate) const SEPARATOR: u32 = ink::WINDOW;
/// The room between a limit and a reading just past it, which the stroke covers.
const TOP_OVERSHOOT: f32 = 1.02;
/// The most of its plot a peak takes where the chart can end further up. One that touches the top
/// looks cut off there.
const TOP_REACH: f32 = 0.95;
/// Just past a limit, which the next one holds.
const TOP_FURTHER: f32 = 1.05;
const _: () = {
    assert!(TOP_REACH < 1.0);
    assert!(TOP_OVERSHOOT < TOP_FURTHER);
};
/// The limits a chart may end at when none of its own fits, each with the step between its
/// labels, as a multiple of a power of ten.
const ROUND_LIMITS: [Limit; 10] = [
    Limit::of(10.0, 5.0),
    Limit::of(12.0, 4.0),
    Limit::of(15.0, 5.0),
    Limit::of(20.0, 10.0),
    Limit::of(30.0, 10.0),
    Limit::of(40.0, 20.0),
    Limit::of(50.0, 25.0),
    Limit::of(60.0, 20.0),
    Limit::of(80.0, 40.0),
    Limit::of(100.0, 50.0),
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
    /// All the Mac has of it, such as its cores, past which the chart never ends however far its
    /// layers pass.
    pub all: Option<Limit>,
    /// What the Mac has of it, in the chart's unit, which words set a reading against. The memory
    /// charged to the Apps may pass it, so it is no end of the memory's chart.
    pub installed: Option<f32>,
    /// Whether the chart draws one direction below zero, at the same scale as the one above.
    pub mirrored: bool,
    pub form: BoardForm,
    /// Whether it draws one App or process alone, to its own scale instead of the whole Mac's.
    pub alone: bool,
    /// Its layers that are of one owner each, none on a chart that is no stack of owners.
    pub owners: OwnerLayers,
    /// What each point says of the seconds it stands for.
    pub condense: Condense,
}

/// The layers of a stack that each draw one owner, which are its first lines, from the lowest up.
/// The line after them is of every other owner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnerLayers {
    pub count: usize,
    /// Those the chart's key names, in its order. It sums the rest with the others.
    pub named: Vec<usize>,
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
    pub(crate) fn scale(&self, low: f32, high: f32) -> Scale {
        assert!(low <= 0.0);
        assert!(high >= 0.0);
        let reach = if self.mirrored { high.max(-low) } else { high };
        let limit = self.scale_limit(reach);

        Scale {
            minimum: if self.mirrored { -limit.top } else { 0.0 },
            maximum: limit.top,
            step: limit.top,
        }
    }

    /// All the Mac has of what the chart draws, where an axis of `scale` reaches past it.
    pub(crate) fn installed_within(&self, scale: Scale) -> Option<f32> {
        self.installed
            .filter(|installed| *installed < scale.maximum)
    }

    /// Labels each step of `scale`, for a plot tall enough to tell them apart.
    pub(crate) fn label_steps(&self, scale: &mut Scale) {
        scale.step = self.within_all(self.limit(scale.maximum)).step;
    }

    /// The limit that leaves a peak at `reach` clear of the top, or the last of the chart's own,
    /// past which the Mac seldom goes.
    fn scale_limit(&self, reach: f32) -> Limit {
        let reach = self.all.map_or(reach, |all| reach.min(all.top));
        let limit = self.within_all(self.limit(reach));
        if reach <= limit.top * TOP_REACH
            || self.limits.last() == Some(&limit)
            || self.all == Some(limit)
        {
            return limit;
        }

        let further = self.within_all(self.limit(limit.top * TOP_FURTHER));
        assert!(further.top > limit.top);
        further
    }

    /// `limit`, or all the Mac has where that is less.
    fn within_all(&self, limit: Limit) -> Limit {
        self.all.filter(|all| all.top < limit.top).unwrap_or(limit)
    }

    /// The lowest limit that holds `reach`.
    fn limit(&self, reach: f32) -> Limit {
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

    let power = 10.0_f32.powf(reach.log10().floor() - 1.0);
    let round = ROUND_LIMITS
        .into_iter()
        .find(|limit| reach <= limit.top * power * TOP_OVERSHOOT)
        .unwrap_or(ROUND_LIMITS[ROUND_LIMITS.len() - 1]);
    Limit::of(round.top * power, round.step * power)
}

#[cfg(test)]
#[path = "charts_board_tests.rs"]
mod tests;
