//! The graph the menu bar shows: what the processor did over the last minute, with each App in the
//! color it has in the window.
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Pixels, Size, px, size};
use recording_files::read::ReadingName;

use crate::chart_axes::TimeWindow;
use crate::charts;
use crate::charts::board::Limit;
use crate::data::Panel;
use crate::live_graphs;
use crate::live_minutes::{Asked, MinutesError, MinutesReader};
use crate::live_projection::files_projection::AppColors;

/// How large its plot is. macOS leaves the menu bar's items about 22 points of height.
pub(crate) const PLOT: Size<Pixels> = size(px(60.0), px(18.0));
/// The graph of the window it shows.
pub(crate) const GRAPH: &str = "board-cpu";
const SPAN_SECONDS: u64 = 60;
/// How often it is read, which is what the app costs while its window is closed. It is as many
/// seconds as two points stand for.
pub(crate) const READ_EVERY_SECONDS: u64 = 10;

/// What reads the graph, one read at a time.
pub(crate) struct GraphReader(MinutesReader);

/// The graph as one read found it.
pub(crate) struct GraphRead {
    pub panel: Panel,
    pub newest: ReadingName,
    /// The minute it shows, which ends with the newest second read.
    pub window: TimeWindow,
    /// The wall seconds its plot draws from.
    pub seconds: Range<u64>,
}

impl GraphReader {
    pub(crate) fn new(recording: PathBuf, colors: AppColors) -> Self {
        let point_seconds = charts::plot_span_seconds(SPAN_SECONDS, PLOT.width, 1);
        // A point that a read finds short would change in view once the next has all of it.
        assert!(READ_EVERY_SECONDS.is_multiple_of(point_seconds));
        let asked = Asked {
            graphs: live_graphs::shipped().graphs.only(GRAPH),
            span_seconds: SPAN_SECONDS,
            point_seconds,
            every_seconds: READ_EVERY_SECONDS,
        };
        Self(MinutesReader::new(recording, colors, asked))
    }

    /// Reads the graph up to wall second `end`, none where the recording has no reading for it.
    pub(crate) fn read(&mut self, end: u64) -> Result<Option<GraphRead>, MinutesError> {
        let Some(read) = self.0.read(end)? else {
            return Ok(None);
        };
        let Ok([mut panel]) = <[_; 1]>::try_from(read.panels) else {
            unreachable!("the menu bar shows one graph");
        };
        Ok(fit(&mut panel).then_some(GraphRead {
            panel,
            newest: read.newest,
            window: read.window,
            seconds: read.seconds,
        }))
    }
}

/// Has `panel`, the processor's graph, draw where there is no room for a scale. It ends at all the
/// Mac's cores, since it says nowhere where it ends and one core of work would otherwise look like
/// all of them, and it leaves out the line over the stack, which would cover the layers of a Mac at
/// rest. False where no reading counts the cores.
pub(crate) fn fit(panel: &mut Panel) -> bool {
    let Some(every_core) = panel.board.all else {
        return false;
    };
    if let Some(reached) = panel.reach.as_mut().map(Arc::make_mut) {
        fit_part(reached, every_core);
    }
    fit_part(panel, every_core);
    true
}

fn fit_part(panel: &mut Panel, every_core: Limit) {
    panel.board.limits = vec![every_core];
    panel.lines.retain(|line| line.stack != Some(false));
}

#[cfg(test)]
#[path = "menu_bar_graph_tests.rs"]
mod tests;
