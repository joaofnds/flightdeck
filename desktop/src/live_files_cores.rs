//! The CPU page's heatmap and bars a test build given `--files` draws from the recording's files.
use std::path::Path;
use std::sync::Arc;

use recording_files::read::{Points, Reader};

use super::FilesError;
use crate::live_cpu::CPUActivity;
use crate::live_cpu_history::CPUHistory;
use crate::live_cpu_history::files::{bars_lines, history_lines, history_seconds};
use crate::live_source::Presentation;

/// What the CPU page's heatmap and bars read of the files and what they drew of it.
pub(super) struct FilesCores {
    /// The reader of the heatmap's seconds, apart from the charts' readers, since a read of other
    /// lines reads the sealed minutes again.
    history_reader: Reader,
    history: Points,
    bars_reader: Reader,
    bars: Points,
    /// The heatmap the last read drew, none before it and none where the files held no reading.
    pub(super) heatmap: Option<Arc<Presentation<CPUHistory>>>,
    /// The bars of the heatmap's newest reading, none where it drew no heatmap.
    pub(super) activity: Option<CPUActivity>,
}

impl FilesCores {
    pub(super) fn new() -> Self {
        Self {
            history_reader: Reader::new(),
            history: Points::new(&history_lines()),
            bars_reader: Reader::new(),
            bars: Points::new(&bars_lines()),
            heatmap: None,
            activity: None,
        }
    }

    /// Reads the heatmap of the 900 seconds of the files of `recording` up to `now_second`, and
    /// the bars of its newest reading. Whether the reading the heatmap is read for changed.
    pub(super) fn read(&mut self, recording: &Path, now_second: u64) -> Result<bool, FilesError> {
        self.history_reader
            .read_seconds(recording, history_seconds(now_second), &mut self.history)
            .map_err(FilesError::Read)?;
        let Some(heatmap) = CPUHistory::from_files(&self.history).map_err(FilesError::Chart)?
        else {
            let changed = self.heatmap.is_some();
            self.heatmap = None;
            self.activity = None;
            return Ok(changed);
        };

        let identity = heatmap.selected_identity();
        self.bars_reader
            .read_seconds(recording, heatmap.bars_seconds(), &mut self.bars)
            .map_err(FilesError::Read)?;
        let activity = heatmap
            .activity_of_files(&self.bars)
            .map_err(FilesError::Chart)?;
        let changed = self
            .heatmap
            .as_ref()
            .is_none_or(|before| before.selected_identity() != identity)
            || self.activity.is_some() != activity.is_some();
        self.heatmap = Some(Arc::new(Presentation::Shared(Arc::new(heatmap))));
        self.activity = activity;
        Ok(changed)
    }
}
