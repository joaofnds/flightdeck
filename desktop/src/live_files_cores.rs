//! The CPU page's heatmap and bars a test build given `--files` draws from the recording's files.
use std::sync::Arc;

use recording_files::lines::Line;
use recording_files::read::Points;

use super::FilesError;
use crate::live_cpu::CPUActivity;
use crate::live_cpu_history::files::cores_lines;
use crate::live_cpu_history::{CPUHistory, PAGE_CPUS};
use crate::live_source::Presentation;

/// What the CPU page's heatmap and bars drew of the files.
pub(super) struct FilesCores {
    /// The logical CPUs whose busy share the page reads: a page of them for the heatmap, and as
    /// many as the newest reading read for the bars.
    pub(super) cpus: u32,
    /// The heatmap the last read drew, none before it and none where the files held no reading.
    pub(super) heatmap: Option<Arc<Presentation<CPUHistory>>>,
    /// The bars of the heatmap's newest reading, none where it drew no heatmap.
    pub(super) activity: Option<CPUActivity>,
}

/// What a draw of the heatmap and bars found.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CoresDrawn {
    /// It drew them, and whether the reading the heatmap is drawn for changed.
    Drawn(bool),
    /// The readings held fewer logical CPUs than the newest of them read, this many, so the page
    /// reads them again with every one, and the draw changed nothing.
    Short(u32),
}

impl FilesCores {
    pub(super) fn new() -> Self {
        Self {
            cpus: PAGE_CPUS,
            heatmap: None,
            activity: None,
        }
    }

    /// The lines the heatmap and bars read.
    pub(super) fn lines(&self) -> Vec<Line> {
        cores_lines(self.cpus)
    }

    /// Draws the heatmap of the 900 seconds that end at the newest reading `seconds` hold, which
    /// hold `lines`, and the bars of that reading.
    pub(super) fn draw(&mut self, seconds: &Points) -> Result<CoresDrawn, FilesError> {
        let Some(heatmap) = CPUHistory::from_files(seconds).map_err(FilesError::Chart)? else {
            let changed = self.heatmap.is_some();
            self.heatmap = None;
            self.activity = None;
            return Ok(CoresDrawn::Drawn(changed));
        };
        if heatmap.total() > self.cpus {
            return Ok(CoresDrawn::Short(heatmap.total()));
        }

        let identity = heatmap.selected_identity();
        let activity = heatmap
            .activity_of_files(seconds)
            .map_err(FilesError::Chart)?;
        let changed = self
            .heatmap
            .as_ref()
            .is_none_or(|before| before.selected_identity() != identity)
            || self.activity.is_some() != activity.is_some();
        self.heatmap = Some(Arc::new(Presentation::Shared(Arc::new(heatmap))));
        self.activity = activity;
        Ok(CoresDrawn::Drawn(changed))
    }
}
