//! The CPU page's heatmap and bars a test build given `--files` draws from the recording's files.
use std::path::Path;
use std::sync::Arc;

use recording_files::lines::Line;
use recording_files::read::{Points, Reader};

use super::FilesError;
use crate::live_cpu::CPUActivity;
use crate::live_cpu_history::files::{FilesBars, cores_lines, files_bars, history_seconds};
use crate::live_cpu_history::{CPUHistory, PAGE_CPUS};
use crate::live_source::Presentation;

/// What the CPU page's heatmap and bars drew of the files.
pub(super) struct FilesCores {
    /// The logical CPUs whose busy share the bars read, at least a page of them, and as many as
    /// the reading they show read.
    pub(super) cpus: u32,
    /// The reader of the heatmap's seconds where the page's other reads hold none of them, apart
    /// from the page's other readers, since a reader keeps the files of its last read alone.
    reader: Reader,
    /// The heatmap's seconds `reader` read, of a page of logical CPUs.
    history: Points,
    /// The heatmap the last read drew, none before it and none where the files held no reading.
    pub(super) heatmap: Option<Arc<Presentation<CPUHistory>>>,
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
    /// The reading the bars show read more logical CPUs than the bars read, this many, so the
    /// page reads them again with every one, and the draw changed nothing.
    Short(u32),
}

impl FilesCores {
    pub(super) fn new() -> Self {
        Self {
            cpus: PAGE_CPUS,
            reader: Reader::new(),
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

    /// Reads the heatmap of the 900 seconds that end at the charts' newest second `last_second`
    /// from the recording at `recording`, none where it holds no reading of them.
    pub(super) fn heatmap_read(
        &mut self,
        recording: &Path,
        last_second: u64,
    ) -> Result<Option<CPUHistory>, FilesError> {
        self.reader
            .read_seconds(recording, history_seconds(last_second), &mut self.history)
            .map_err(FilesError::Read)?;
        CPUHistory::from_files(&self.history).map_err(FilesError::Chart)
    }

    /// Keeps `heatmap` and draws the bars of reading `shown` of `bars`, which hold `lines`, none
    /// where `shown` names none.
    pub(super) fn draw(
        &mut self,
        heatmap: Option<CPUHistory>,
        bars: &Points,
        shown: Option<usize>,
    ) -> Result<CoresDrawn, FilesError> {
        let shown_bars = shown
            .map(|index| files_bars(bars, index, self.cpus))
            .transpose()
            .map_err(FilesError::Chart)?;
        let activity = match shown_bars {
            Some(FilesBars::Short(cpus)) => return Ok(CoresDrawn::Short(cpus)),
            Some(FilesBars::Shown(activity)) => Some(activity),
            None => None,
        };

        let changed = heatmap.as_ref().map(CPUHistory::selected_identity)
            != self
                .heatmap
                .as_ref()
                .map(|before| before.selected_identity())
            || activity.as_ref().map(|activity| &activity.observation)
                != self.activity.as_ref().map(|before| &before.observation);
        self.heatmap = heatmap.map(|heatmap| Arc::new(Presentation::Shared(Arc::new(heatmap))));
        self.activity = activity;
        Ok(CoresDrawn::Drawn(changed))
    }
}
