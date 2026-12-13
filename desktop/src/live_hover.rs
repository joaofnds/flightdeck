use recording_files::read::ReadingName;

use crate::live_dashboard::LiveDashboard;

#[path = "live_hover_controller.rs"]
pub(crate) mod controller;
#[path = "live_hover_layout.rs"]
pub(crate) mod layout;
#[path = "live_hover_rows.rs"]
mod rows;
#[path = "live_hover_timings.rs"]
pub(crate) mod timings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Pointer,
    Keyboard,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub second: u64,
    pub reading: TargetReading,
}

/// Which reading of its second a target names.
#[derive(Clone, Debug, PartialEq)]
pub enum TargetReading {
    /// The second alone, whichever reading of it the page shows.
    SecondAlone,
    /// The reading of the recording's files of this name.
    Name(ReadingName),
}

/// The readings of a second the page shows in place of those it follows: a hover's, a key's
/// step, or a held second's, which the files complete as they read it.
pub struct Preview {
    pub source: gpui::SharedString,
    pub origin: Origin,
    pub target: Target,
    /// The page's request when the preview began, which a change of the page ends it at.
    pub base_request: crate::live_request::Request,
    pub complete: bool,
    pub failure: Option<String>,
    pub layout: Option<layout::Layout>,
    pub header_height: Option<gpui::Pixels>,
    pub retarget_geometry: bool,
    /// When the app began handling what put the pointer over the target, while the hover's
    /// timing runs.
    pub hovered_at: Option<std::time::Instant>,
}

impl Target {
    /// The second alone, whichever reading of it the page shows.
    pub fn of_second(second: u64) -> Self {
        Self {
            second,
            reading: TargetReading::SecondAlone,
        }
    }

    /// The reading of the recording's files `name`, whatever else read its wall second.
    pub fn of_name(name: ReadingName) -> Self {
        Self {
            second: name.wall_second,
            reading: TargetReading::Name(name),
        }
    }

    /// The name of the reading of the files the target names, none where it names a second
    /// alone.
    pub fn name(&self) -> Option<ReadingName> {
        match self.reading {
            TargetReading::Name(name) => Some(name),
            TargetReading::SecondAlone => None,
        }
    }

    /// The reading `peak` names, which read a line's highest, whatever else read its wall second.
    pub fn of_peak(peak: &crate::data::Peak) -> Self {
        Self::of_name(*peak)
    }
}

impl Preview {
    /// The preview of `target` on the page of `request`, which the files complete once they
    /// read it.
    pub fn of(request: &crate::live_request::Request, target: Target) -> Self {
        Self {
            source: gpui::SharedString::default(),
            origin: Origin::Pointer,
            target,
            base_request: request.clone(),
            complete: false,
            failure: None,
            layout: None,
            header_height: None,
            retarget_geometry: false,
            hovered_at: None,
        }
    }
}

impl LiveDashboard {
    pub(crate) fn reading_target(&self) -> Option<&Target> {
        self.shown_preview().map(|preview| &preview.target)
    }

    pub(crate) fn reading_target_source(&self) -> Option<&gpui::SharedString> {
        self.shown_preview().map(|preview| &preview.source)
    }

    pub(crate) fn reading_origin(&self) -> Option<Origin> {
        self.shown_preview().map(|preview| preview.origin)
    }

    /// The process groups of the App the page shows, as the files list them at the shown second.
    pub(crate) fn reading_executables(&self) -> &[crate::live_executables::Executable] {
        self.files_executables().unwrap_or_default()
    }
}
