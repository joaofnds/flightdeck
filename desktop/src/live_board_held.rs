//! What a board says at one second alone, and what it keeps of the second the user holds. The
//! pointer shows other seconds while one is held, and what names the held one, as Where it went
//! and the sentences of the Simple page do, goes on giving its readings.
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::lines::Line;

use super::{BoardAlone, ChosenBy, LiveDashboard, Page, shown_of};
use crate::data::Panel;
use crate::live_graph_readings::MacReading;
use crate::live_graphs::Graph;
use crate::live_projection::{BoardTable, LineRanged};

/// What the page read of the second the user holds.
#[derive(PartialEq)]
pub(crate) struct BoardHeld {
    pub(crate) second: u64,
    /// The wall seconds around it the readings are means over, where the recording has let go of
    /// the second itself. None where they are its own.
    pub(crate) span: Option<std::ops::Range<u64>>,
    /// The charts at it alone, none where each of their points is one second.
    alone: BoardAlone,
    /// Every App then, none where the page lists none.
    pub(crate) apps: Option<BoardTable>,
    /// What the whole Mac read then of each part a graph splits, in the graph's unit.
    wholes: Vec<(String, f32)>,
}

/// What a line reads at a second the page shows alone, which starts as a second nobody read.
#[derive(Clone, Copy, Default)]
pub(crate) struct ApartReading {
    pub(crate) value: Option<f32>,
    /// The highest of the seconds `value` is the mean of, and the wall second that read it, none
    /// where it is one second's own.
    pub(crate) highest: Option<(f32, u64)>,
    /// Whether some of what adds up to it was not read.
    pub(crate) partial: bool,
    /// Whether the process the line draws was not running then.
    pub(crate) absent: bool,
}

impl ApartReading {
    /// Line `name` of chart `id` at the only second `panels` hold.
    fn of(panels: &[Panel], id: &str, name: &str) -> Self {
        let panel = panels.iter().find(|panel| panel.id == id);
        let read = panel.and_then(|panel| {
            let line = panel.lines.iter().find(|line| line.name == name)?;
            let newest = line.values.len().checked_sub(1)?;
            let reached = line.extremes.as_ref().and_then(|line| line.at(newest));
            let reached = reached.and_then(|reach| Some((reach.high.to_f32()?, reach.peak)));
            let owner = line.owner.and_then(|owner| owner.peak);
            let highest = reached.or(owner.map(|peak| (peak.value, peak.place)));
            Some(Self {
                value: line.values[newest],
                highest: highest.map(|(value, place)| (value, place.wall_second)),
                partial: line.partial_at(newest),
                absent: line.absent_at(newest),
            })
        });
        read.unwrap_or_default()
    }
}

impl BoardHeld {
    /// Line `name` of chart `id` then, none where the chart draws that second itself.
    pub(crate) fn line(&self, id: &str, name: &str) -> Option<ApartReading> {
        let alone = self.alone.as_ref()?;
        Some(ApartReading::of(alone, id, name))
    }

    /// What the whole Mac read then of the part chart `id` splits.
    pub(crate) fn whole(&self, id: &str) -> Option<f32> {
        let mut wholes = self.wholes.iter();
        wholes
            .find(|(graph, _)| graph == id)
            .map(|(_, value)| *value)
    }
}

impl Page {
    /// Keeps what the page just read of the second the user holds, or lets go of what it kept where
    /// they hold none. Under the pointer it keeps what it has.
    pub(super) fn board_held_keep(&mut self) {
        if self.read_by == ChosenBy::Pointer {
            return;
        }
        self.held = self.read_second.map(|second| {
            let points = self.seconds_points();
            let shown = shown_of(points, Some(second), self.read_name);
            let wholes = self.graphs.iter().filter_map(|graph| {
                let whole = whole_of(graph).filter(|whole| points.lines().contains(&whole.line))?;
                let value = points.value(shown?, whole.line)?;
                Some((graph.id.clone(), in_units(whole, value)?))
            });
            Arc::new(BoardHeld {
                second,
                span: self.readouts_span(),
                alone: self.board_apart.clone(),
                apps: self.board.second.clone(),
                wholes: wholes.collect(),
            })
        });
    }
}

impl LiveDashboard {
    /// What the page read of the second the user holds, none while they hold none and until the
    /// read that follows the hold ends.
    pub(crate) fn files_board_held(&self) -> Option<&BoardHeld> {
        let held = self.files_chart_shown()?.held.as_ref()?;
        (self.displayed_pin() == Some(held.second)).then_some(held)
    }

    /// Every App and its means over the range the charts show, whatever second the page shows.
    pub(crate) fn files_board_apps_range(&self) -> Option<&BoardTable> {
        self.files_chart_shown()?.board.range.as_ref()
    }

    /// The mean over the range the charts show of what the whole Mac read of the part `graph`
    /// splits, in the graph's unit.
    pub(crate) fn files_board_whole_range(&self, graph: &Graph) -> Option<f32> {
        let whole = whole_of(graph)?;
        in_units(whole, self.files_board_line_range(whole.line)?.mean)
    }

    /// What the recording holds of the whole Mac's `line` over the seconds the table counts its
    /// Apps over.
    pub(crate) fn files_board_line_range(&self, line: Line) -> Option<LineRanged> {
        let whole = &self.files_chart_shown()?.board.whole;
        whole.lines.get(&line).copied()
    }

    /// How many seconds of the range the charts show count in no mean of the whole Mac, as the
    /// recording keeps them only together with others that the range leaves out.
    pub(crate) fn files_board_seconds_cut(&self) -> u64 {
        self.files_chart_shown()
            .map_or(0, |chart| chart.board.whole.seconds_cut)
    }

    /// What line `name` of the board's chart `id` reads at the second the page shows alone. None
    /// where the page shows the point of the chart that stands for the second or the files have
    /// not read it yet.
    pub(crate) fn files_board_apart(&self, id: &str, name: &str) -> Option<ApartReading> {
        let chart = self.files_chart_shown()?;
        let target = self.reading_target()?;
        if chart.read_second != Some(target.second) {
            return None;
        }
        let panels = chart.board_apart.as_ref()?;
        Some(ApartReading::of(panels, id, name))
    }
}

/// The whole Mac's reading that ends the stack of `graph`.
fn whole_of(graph: &Graph) -> Option<&MacReading> {
    graph.split()?.whole.as_ref()
}

fn in_units(whole: &MacReading, value: f64) -> Option<f32> {
    (value / f64::from(whole.units.divisor)).to_f32()
}
