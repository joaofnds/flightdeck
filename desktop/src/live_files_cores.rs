//! The CPU page's heatmap and bars a window given `--files` draws from the recording's files.
use std::path::Path;
use std::sync::Arc;

use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::read::Points;

use super::FilesError;
use crate::live_cpu::CPUActivity;
use crate::live_cpu_history::files::{CoreRead, cores_lines, files_bars};
use crate::live_cpu_history::{CPUHistory, PAGE_CPUS};

/// What the CPU page's heatmap and bars drew of the files.
pub(super) struct FilesCores {
    /// Start with one page and grow to include every CPU in the window.
    pub(super) cpus: u32,
    /// The reader of the heatmap's seconds where the page's other reads hold none of them, apart
    /// from the page's other readers, since a reader keeps the files of its last read alone.
    pub(super) reader: super::work::Cache,
    /// The heatmap's seconds for each logical CPU in the window.
    history: Points,
    /// The heatmap the last read drew, none before it and none where the files held no reading.
    pub(super) heatmap: Option<Arc<CPUHistory>>,
    /// The bars of the reading the page shows, none before the first read and where the files
    /// hold no such reading.
    pub(super) activity: Option<CPUActivity>,
}

/// What a draw of the heatmap and bars found.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CoresDrawn {
    /// It drew them, and whether the reading the heatmap is drawn for or the reading the bars
    /// show changed.
    Drawn(bool),
    /// The bars or heatmap need this many CPUs. Read again before drawing.
    Short(u32),
}

impl FilesCores {
    pub(super) fn new() -> Self {
        Self {
            cpus: PAGE_CPUS,
            reader: super::work::Cache::default(),
            history: Points::new(&cores_lines(PAGE_CPUS)),
            heatmap: None,
            activity: None,
        }
    }

    /// The lines the bars, and the heatmap where the page's other reads hold its seconds, read.
    pub(super) fn lines(&self) -> Vec<Line> {
        cores_lines(self.cpus)
    }

    /// The files the heatmap's own reader has opened.
    #[cfg(test)]
    pub(super) fn files_read(&self) -> u64 {
        self.reader.files_read()
    }

    /// When the charts read summaries, read just the core lines at full
    /// resolution. An hour plus the first interval's predecessor is 3601 seconds.
    pub(super) fn heatmap_read(
        &mut self,
        recording: &Path,
        window: &std::ops::Range<u64>,
    ) -> Result<CoreRead<Option<CPUHistory>>, FilesError> {
        if !self
            .history
            .lines()
            .contains(&Line::LogicalCpuBusy(self.cpus - 1))
        {
            self.history = Points::new(&self.lines());
        }
        let read = window.start.saturating_sub(1)..window.end;
        self.reader
            .get()
            .read_at(recording, read, Level::Second, &mut self.history)
            .map_err(FilesError::Read)?;
        CPUHistory::from_files(&self.history, window, self.cpus).map_err(FilesError::Chart)
    }

    /// Keeps `heatmap` and draws the bars of reading `shown` of `bars`, which hold `lines`, none
    /// where `shown` names none.
    pub(super) fn draw(
        &mut self,
        heatmap: CoreRead<Option<CPUHistory>>,
        bars: &Points,
        shown: Option<usize>,
    ) -> Result<CoresDrawn, FilesError> {
        let shown_bars = shown
            .map(|index| files_bars(bars, index, self.cpus))
            .transpose()
            .map_err(FilesError::Chart)?;
        // A hold can name a different run. Size the single retry for both.
        let (heatmap, activity) = match (heatmap, shown_bars) {
            (CoreRead::Short(a), Some(CoreRead::Short(b))) => {
                return Ok(CoresDrawn::Short(a.max(b)));
            }
            (CoreRead::Short(cpus), _) | (_, Some(CoreRead::Short(cpus))) => {
                return Ok(CoresDrawn::Short(cpus));
            }
            (CoreRead::Shown(history), Some(CoreRead::Shown(activity))) => {
                (history, Some(activity))
            }
            (CoreRead::Shown(history), None) => (history, None),
        };

        let changed = heatmap.as_ref().map(CPUHistory::selected_identity)
            != self
                .heatmap
                .as_ref()
                .map(|before| before.selected_identity())
            || activity.as_ref().map(|activity| &activity.observation)
                != self.activity.as_ref().map(|before| &before.observation);
        self.heatmap = heatmap.map(Arc::new);
        self.activity = activity;
        Ok(CoresDrawn::Drawn(changed))
    }
}
