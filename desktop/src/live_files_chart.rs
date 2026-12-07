//! The Overview's CPU chart a test build given `--files` draws from the recording's files.
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::Context;
use recording_files::ReadError;
use recording_files::read::{Points, Reader};

use super::{LiveDashboard, zoom_panel};
use crate::data::Panel;
use crate::live_projection::{FILES_LINES, overview_cpu_panel};
use crate::time_range::Anchor;

#[cfg(test)]
#[path = "live_files_chart_tests.rs"]
mod tests;

impl LiveDashboard {
    /// Draws the Overview's CPU chart from the files of `recording` while the page follows the
    /// newest second.
    pub(crate) fn draw_cpu_from_files(&mut self, recording: PathBuf) {
        self.files_chart = Some(FilesChart::new(recording));
    }

    /// Reads the files and draws the chart again where they hold a new second.
    pub(super) fn files_chart_tick(&mut self, cx: &mut Context<Self>) {
        if !self.files_chart_drawn() {
            return;
        }
        let Some(chart) = &mut self.files_chart else {
            return;
        };

        match chart.read(SystemTime::now()) {
            Ok(false) => {}
            Ok(true) => {
                self.rebuild();
                cx.notify();
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    /// Puts the chart the files drew in place of the page's own, over the range the page shows
    /// laid against the files' newest second.
    pub(crate) fn files_chart_splice(&mut self) {
        if !self.files_chart_drawn() {
            return;
        }
        let Some(panel) = self
            .files_chart
            .as_ref()
            .and_then(|chart| chart.panel.as_ref())
        else {
            return;
        };

        let mut panel = Rc::clone(panel);
        if let Some(window) = panel.window {
            let newest = window.first + window.span - 1;
            let anchor = Anchor {
                selected: newest,
                context_last: newest,
            };
            zoom_panel(&mut panel, self.range.window(anchor));
        }
        // A page draws no chart before its first reading or while it shows placeholders.
        if let Some(place) = self.panels.iter_mut().find(|place| place.id == panel.id) {
            *place = panel;
        }
    }

    /// Whether the page draws its CPU chart from the files: Overview while it follows the newest
    /// second, which is all the files' chart draws. A held second is a second the page names,
    /// so a page that holds one draws its own.
    fn files_chart_drawn(&self) -> bool {
        self.request.route == "overview" && self.follows_live_mac()
    }
}

/// The files the chart reads, what it read of them and the chart it drew.
pub(super) struct FilesChart {
    recording: PathBuf,
    reader: Reader,
    points: Points,
    /// The chart of the last read, none before it.
    panel: Option<Rc<Panel>>,
}

impl FilesChart {
    fn new(recording: PathBuf) -> Self {
        Self {
            recording,
            reader: Reader::new(),
            points: Points::new(&FILES_LINES),
            panel: None,
        }
    }

    /// Reads the seconds of the files a chart draws in full detail up to `now`, and draws the
    /// chart of them. Whether the chart changed.
    fn read(&mut self, now: SystemTime) -> Result<bool, String> {
        let now_second = now
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("Clock unavailable: {error}"))?
            .as_secs();
        let seconds = (now_second + 1).saturating_sub(viewer::CHARTED_SECONDS)..now_second + 1;
        self.reader
            .read(&self.recording, seconds, &mut self.points)
            .map_err(read_error)?;

        let panel = overview_cpu_panel(&self.points)?;
        let changed = self.panel.as_ref() != Some(&panel);
        self.panel = Some(panel);
        Ok(changed)
    }
}

/// What the page shows of a read of the files that failed.
fn read_error(error: ReadError) -> String {
    match error {
        ReadError::Refused => "The recording's files hold bytes that fail their checks".into(),
        ReadError::Unreadable(kind) => format!("The recording's files could not be read: {kind}"),
    }
}
