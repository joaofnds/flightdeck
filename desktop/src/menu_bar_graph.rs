//! The graph the menu bar shows: what the processor did over the last minute, with each App in the
//! color it has in the window. It reads the recording apart from the window, which may be closed.
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Pixels, Size, px, size};
use recording_files::ReadError;
use recording_files::read::{Points, Reader, ReadingName};

use crate::chart_axes::TimeWindow;
use crate::charts;
use crate::charts::board::Limit;
use crate::data::Panel;
use crate::live_graphs::{self, Graphs};
use crate::live_projection::files_projection::AppColors;
use crate::live_projection::{
    BoardAsked, BoardLeaders, Shown, board_ranked, page_lines, page_panels,
};

/// How large its plot is. macOS leaves the menu bar's items about 22 points of height.
pub(crate) const PLOT: Size<Pixels> = size(px(60.0), px(18.0));
const SPAN_SECONDS: u64 = 60;
/// The graph of the window it shows.
const GRAPH: &str = "board-cpu";

/// What reads the graph, one read at a time.
pub(crate) struct GraphReader {
    recording: PathBuf,
    graphs: Graphs,
    reader: Reader,
    points: Points,
    colors: AppColors,
}

/// The graph as one read found it.
pub(crate) struct GraphRead {
    pub panel: Panel,
    pub newest: ReadingName,
    /// The minute it shows, which ends with the newest second read.
    pub window: TimeWindow,
    /// The wall seconds its plot draws from.
    pub seconds: Range<u64>,
}

/// Why the graph stays as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GraphError {
    Read(ReadError),
    Draw(String),
}

impl GraphReader {
    pub(crate) fn new(recording: PathBuf, colors: AppColors) -> Self {
        let graphs = live_graphs::shipped().graphs.only(GRAPH);
        let measures: Vec<usize> = graphs.splits().map(|(_, split)| split.measure).collect();
        assert_eq!(measures.len(), 1);
        Self {
            points: Points::with_apps(&page_lines(&graphs, Shown::Every), &measures),
            recording,
            graphs,
            reader: Reader::new(),
            colors,
        }
    }

    /// The seconds a point of the graph stands for.
    pub(crate) fn point_seconds() -> u64 {
        charts::plot_span_seconds(SPAN_SECONDS, PLOT.width, 1)
    }

    /// Reads the graph up to wall second `end`, none where the recording has no reading for it.
    pub(crate) fn read(&mut self, end: u64) -> Result<Option<GraphRead>, GraphError> {
        // Its line bends in from two points before the first in view, and it trails the clock by
        // more than one.
        let margin = 5 * Self::point_seconds();
        let reaches = |end: u64| end.saturating_sub(SPAN_SECONDS + margin)..end;
        self.reader
            .read_seconds(&self.recording, reaches(end), &mut self.points)
            .map_err(GraphError::Read)?;
        let Some(newest) = self.points.count().checked_sub(1) else {
            return Ok(None);
        };

        let newest = self.points.place(newest).name();
        let newest_end = newest.wall_second + 1;
        let window = TimeWindow {
            first: newest_end.saturating_sub(SPAN_SECONDS),
            span: SPAN_SECONDS,
        };
        let seconds = reaches(newest_end);
        let mut panel = self.read_panel(&window, &seconds)?;
        Ok(fit(&mut panel).then_some(GraphRead {
            panel,
            newest,
            window,
            seconds,
        }))
    }

    fn read_panel(
        &mut self,
        window: &TimeWindow,
        seconds: &Range<u64>,
    ) -> Result<Panel, GraphError> {
        let shown = window.first..window.first + window.span;
        let ranks = board_ranked(&self.points, &shown, seconds.start).map_err(GraphError::Read)?;
        let leaders = BoardLeaders {
            ranks: ranks.as_ref(),
            seconds: &shown,
            point_seconds: Self::point_seconds(),
            asked: &BoardAsked::default(),
        };
        let drawn = self
            .colors
            .board_apps(&self.graphs, &self.points, leaders, Shown::Every)
            .map_err(GraphError::Read)?;
        let range = (&shown, Some(seconds));
        let panels = page_panels(
            &self.graphs,
            &self.points,
            &drawn,
            range,
            Shown::Every,
            None,
        )
        .map_err(GraphError::Draw)?;
        let Ok([panel]) = <[_; 1]>::try_from(panels) else {
            unreachable!("the menu bar shows one graph");
        };
        Ok(Rc::unwrap_or_clone(panel))
    }
}

/// Has `panel` draw as the menu bar has room for. It ends at all the Mac's cores, since it says
/// nowhere where it ends and one core of work would otherwise look like all of them, and it leaves
/// out the line over the stack, which would cover the layers of a Mac at rest. False where no
/// reading counts the cores.
fn fit(panel: &mut Panel) -> bool {
    let Some(every_core) = panel.board.all else {
        return false;
    };
    let reached = panel.reach.as_mut().map(Arc::make_mut);
    if let Some(reached) = reached {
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
