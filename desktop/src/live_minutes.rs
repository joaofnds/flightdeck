//! Reads the last minutes of some graphs of the live recording for what shows them outside the
//! window, which may be closed: the menu bar and its panel. It goes on from what it read by what
//! the recorder told since, where that is enough, and else by the files.
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use recording_files::ReadError;
use recording_files::lines::Line;
use recording_files::read::{Points, Reader, ReadingName, kept_seconds};

use crate::chart_axes::TimeWindow;
use crate::data::Panel;
use crate::live_graphs::Graphs;
use crate::live_projection::files_projection::AppColors;
use crate::live_projection::{
    BoardAsked, BoardLeaders, PacedRange, RangePace, RangeRead, Shown, StackRoom, board_ranked,
    page_lines, page_panels,
};
use crate::menu_bar_recent::WholeSecond;
pub(crate) use told::tells;

#[path = "live_minutes_told.rs"]
mod told;

/// The nanoseconds a core works in a second.
const CORE_NS: f64 = 1e9;

/// What reads the graphs, one read at a time.
pub(crate) struct MinutesReader {
    recording: PathBuf,
    asked: Asked,
    reader: Reader,
    points: Points,
    colors: AppColors,
    names: told::Names,
    /// Whether some of the seconds held are as the recorder told them, in which an App that no file
    /// had named counts among the others.
    told: bool,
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
            names: told::Names::default(),
            told: false,
        }
    }

    /// The seconds that the plots draw from.
    pub(crate) fn reach_seconds(&self) -> u64 {
        // A line bends in from two points before the first in view, and it trails the clock by
        // more than one, or by more than what passes between two reads.
        let point = self.asked.point_seconds;
        self.asked.span_seconds + 4 * point + point.max(self.asked.every_seconds)
    }

    /// Draws the graphs, which the recorder tells all of, from the seconds held and those it told
    /// since. `told` are the last it told without a break. None where the files alone have what the
    /// graphs need, which is before the first read of them, after a second the app did not hear all
    /// of, and where an App large enough to draw is new.
    pub(crate) fn read_told(
        &mut self,
        told: &[WholeSecond],
    ) -> Result<Option<MinutesRead>, MinutesError> {
        let Some(later) = told::after(&self.points, told) else {
            return Ok(None);
        };
        // An App of a second older than the recording keeps is in no file, so none would name it.
        let kept = kept_seconds(&self.recording).map_err(MinutesError::Read)?;
        let reach = self.reach_seconds().min(kept.unwrap_or(u64::MAX));
        let told = told::newest(told, reach);
        let least = self.layer_least(told);
        if !self.told {
            let learned = self.names.learn(&self.points);
            learned.map_err(MinutesError::Read)?;
        }
        if !self.names.know(&self.points, told, least) {
            return Ok(None);
        }

        if let Some(newest) = later.last() {
            let first = (newest.readings.wall_second + 1).saturating_sub(reach);
            let goes_on = self.names.go_on(&mut self.points, first, later);
            goes_on.map_err(MinutesError::Read)?;
            self.told = true;
        }
        // What a read decoded of the files would stand in memory for as long as none follows.
        self.reader.discard_open_parts();
        self.read_held()
    }

    /// The least an App worked over `told` to have a layer.
    fn layer_least(&self, told: &[WholeSecond]) -> told::Least {
        let newest = told.last();
        let cores = newest.and_then(|newest| newest.readings.value(Line::LogicalCpus));
        // Of a Mac whose cores nobody counted, no App is known to be too small.
        let every_core_ns = cores.map_or(0.0, |cores| cores * CORE_NS);
        let second_ns = self.asked.room.layer_share_min * every_core_ns;
        told::Least {
            second_ns,
            sum_ns: second_ns * told::float(&self.asked.point_seconds),
        }
    }

    /// Reads the graphs up to wall second `end`, none where the recording has no reading for them.
    pub(crate) fn read(&mut self, end: u64) -> Result<Option<MinutesRead>, MinutesError> {
        // Reading on ranks a list of owners for each read of the range. A list for every second
        // of minutes takes longer than all of the seconds afresh.
        let read_seconds = if self.asked.every_seconds > 1 {
            Reader::read_seconds_onward
        } else {
            Reader::read_seconds
        };
        let reaches = end.saturating_sub(self.reach_seconds())..end;
        let points = &mut self.points;
        if std::mem::take(&mut self.told) {
            // The files name each App in every second, so none of those held can stay.
            points.let_owners_go();
        }
        read_seconds(&mut self.reader, &self.recording, reaches, points)
            .map_err(MinutesError::Read)?;
        self.read_held()
    }

    /// Draws the graphs from the points held, none where they hold no reading.
    fn read_held(&mut self) -> Result<Option<MinutesRead>, MinutesError> {
        let Some(newest) = self.points.count().checked_sub(1) else {
            return Ok(None);
        };

        let newest = self.points.place(newest).name();
        let newest_end = newest.wall_second + 1;
        let span = self.asked.span_seconds;
        let window = TimeWindow {
            first: newest_end.saturating_sub(span),
            span,
        };
        let seconds = newest_end.saturating_sub(self.reach_seconds())..newest_end;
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
        // A key names those that read most in view. Without one, all that the plots draw is ranked
        // as one stretch, which takes half as long.
        let ranked = if self.asked.room.keyed {
            &shown
        } else {
            seconds
        };
        let read = RangeRead {
            points: &self.points,
            shown: ranked,
            ends: &[],
        };
        let layered = (graphs, self.asked.point_seconds);
        let ranks = board_ranked(read, seconds.start, layered).map_err(MinutesError::Read)?;
        let leaders = BoardLeaders {
            ranks: ranks.as_ref(),
            range: &PacedRange {
                seconds: shown.clone(),
                pace: RangePace::Newest,
            },
            point_seconds: self.asked.point_seconds,
            room: self.asked.room,
            asked: &BoardAsked::default(),
        };
        let mut drawn = self
            .colors
            .board_apps(graphs, &self.points, leaders, Shown::Every)
            .map_err(MinutesError::Read)?;
        let range = (&shown, Some(seconds));
        let panels = page_panels(graphs, &self.points, &mut drawn, range, Shown::Every, None)
            .map_err(MinutesError::Draw)?;
        let mut panels: Vec<_> = panels.into_iter().map(Rc::unwrap_or_clone).collect();
        // They come with the graphs that split a reading last.
        panels.sort_by_key(|panel| graphs.iter().position(|graph| graph.id == panel.id));
        Ok(panels)
    }
}
