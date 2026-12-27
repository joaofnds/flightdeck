//! Reads the last minutes of some graphs of the live recording for what shows them outside the
//! window, which may be closed: the menu bar and its panel.
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use recording_files::ReadError;
use recording_files::read::{Points, Reader, ReadingName};

use crate::chart_axes::TimeWindow;
use crate::data::Panel;
use crate::live_graphs::Graphs;
use crate::live_projection::files_projection::AppColors;
use crate::live_projection::{
    BoardAsked, BoardLeaders, Shown, StackRoom, board_ranked, page_lines, page_panels,
};

/// What reads the graphs, one read at a time.
pub(crate) struct MinutesReader {
    recording: PathBuf,
    asked: Asked,
    reader: Reader,
    points: Points,
    colors: AppColors,
}

/// Which graphs to read, and how much of the recording.
pub(crate) struct Asked {
    pub graphs: Graphs,
    pub span_seconds: u64,
    /// The seconds a point stands for on the plot whose points stand for the most.
    pub point_seconds: u64,
    pub room: StackRoom,
    /// How often they are read.
    pub every_seconds: u64,
}

/// The graphs as one read found them.
pub(crate) struct MinutesRead {
    /// One for each graph asked for, in their order.
    pub panels: Vec<Panel>,
    pub newest: ReadingName,
    /// The time they show, which ends with the newest second read.
    pub window: TimeWindow,
    /// The wall seconds their plots draw from.
    pub seconds: Range<u64>,
}

/// Why the graphs stay as they were.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MinutesError {
    Read(ReadError),
    Draw(String),
}

impl MinutesReader {
    pub(crate) fn new(recording: PathBuf, colors: AppColors, asked: Asked) -> Self {
        assert!(asked.point_seconds > 0);
        assert!(asked.span_seconds > 0);
        assert!(asked.every_seconds > 0);
        let splits = asked.graphs.splits();
        let measures: Vec<usize> = splits.map(|(_, split)| split.measure).collect();
        let lines = page_lines(&asked.graphs, Shown::Every);
        let points = if measures.is_empty() {
            Points::new(&lines)
        } else {
            Points::with_apps(&lines, &measures)
        };
        Self {
            points,
            recording,
            asked,
            reader: Reader::new(),
            colors,
        }
    }

    /// Reads the graphs up to wall second `end`, none where the recording has no reading for them.
    pub(crate) fn read(&mut self, end: u64) -> Result<Option<MinutesRead>, MinutesError> {
        let span = self.asked.span_seconds;
        // A line bends in from two points before the first in view, and it trails the clock by
        // more than one, or by more than what passes between two reads.
        let point = self.asked.point_seconds;
        let margin = 4 * point + point.max(self.asked.every_seconds);
        let reaches = |end: u64| end.saturating_sub(span + margin)..end;
        // Reading on ranks a list of owners for each read of the range. A list for every second
        // of minutes takes longer than all of the seconds afresh.
        let read_seconds = if self.asked.every_seconds > 1 {
            Reader::read_seconds_onward
        } else {
            Reader::read_seconds
        };
        let points = &mut self.points;
        read_seconds(&mut self.reader, &self.recording, reaches(end), points)
            .map_err(MinutesError::Read)?;
        let Some(newest) = self.points.count().checked_sub(1) else {
            return Ok(None);
        };

        let newest = self.points.place(newest).name();
        let newest_end = newest.wall_second + 1;
        let window = TimeWindow {
            first: newest_end.saturating_sub(span),
            span,
        };
        let seconds = reaches(newest_end);
        Ok(Some(MinutesRead {
            panels: self.read_panels(&window, &seconds)?,
            newest,
            window,
            seconds,
        }))
    }

    fn read_panels(
        &mut self,
        window: &TimeWindow,
        seconds: &Range<u64>,
    ) -> Result<Vec<Panel>, MinutesError> {
        let graphs = &self.asked.graphs;
        let shown = window.first..window.first + window.span;
        let ranks =
            board_ranked(&self.points, &shown, seconds.start).map_err(MinutesError::Read)?;
        let leaders = BoardLeaders {
            ranks: ranks.as_ref(),
            seconds: &shown,
            point_seconds: self.asked.point_seconds,
            room: self.asked.room,
            asked: &BoardAsked::default(),
        };
        let drawn = self
            .colors
            .board_apps(graphs, &self.points, leaders, Shown::Every)
            .map_err(MinutesError::Read)?;
        let range = (&shown, Some(seconds));
        let panels = page_panels(graphs, &self.points, &drawn, range, Shown::Every, None)
            .map_err(MinutesError::Draw)?;
        let mut panels: Vec<_> = panels.into_iter().map(Rc::unwrap_or_clone).collect();
        // They come with the graphs that split a reading last.
        panels.sort_by_key(|panel| graphs.iter().position(|graph| graph.id == panel.id));
        Ok(panels)
    }
}
