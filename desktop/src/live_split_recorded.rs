//! How much of what a stacked graph shows has its layers. The recording began to hold some readings
//! by App later than those of the whole Mac, so a graph that reaches back past that has its top
//! line from the start and its layers from then on.
use crate::charts::facts::line_reads;
use crate::data::{Line, Panel};

/// Since when the recording holds the layers of a stack, over what its graph shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitRecorded {
    Whole,
    /// From this wall second on, and before it the whole alone.
    Since(u64),
    Nothing,
}

/// One second without layers among this many shown hardly moves a mean.
const SHOWN_MIN: u64 = 100;
/// How long a recorder that has just started may take until it reads every App.
pub(crate) const START_SECONDS: u64 = 10;

impl SplitRecorded {
    /// Those of `panel`, a stack whose last line is the whole its layers add up to.
    pub(crate) fn of(panel: &Panel) -> Self {
        let Some((whole, layers)) = panel.lines.split_last() else {
            return Self::Whole;
        };
        let first = |line: &Line| line.values.iter().position(Option::is_some);
        // Without a reading of the whole there is nothing to have layers.
        let Some(whole_first) = first(whole) else {
            return Self::Whole;
        };
        let firsts = layers.iter().enumerate();
        let firsts = firsts.filter_map(|(layer, line)| Some((first(line)?, layer)));
        let Some((layer_first, layer)) = firsts.min() else {
            return Self::Nothing;
        };
        if layer_first <= whole_first {
            return Self::Whole;
        }

        let began = |line| Some(line_reads(panel, line).first()?.seconds.start);
        let (Some(whole_began), Some(began)) = (began(layers.len()), began(layer)) else {
            return Self::Whole;
        };
        let without = began.saturating_sub(whole_began);
        let shown = panel.window.map_or(0, |window| window.span);
        if without <= START_SECONDS || without.saturating_mul(SHOWN_MIN) < shown {
            return Self::Whole;
        }
        Self::Since(began)
    }
}

#[cfg(test)]
#[path = "live_split_recorded_tests.rs"]
mod tests;
