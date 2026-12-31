//! What each button of the window's bar does, and the key that does the same.
use gpui::Window;

use crate::live_dashboard::{LiveDashboard, Move};

/// A button of the bar that a key does the same as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarControl {
    Edit,
    EditDone,
    Follow,
    Range,
    Settings,
    Time(Move),
}

impl LiveDashboard {
    /// What a press on `control` does now.
    pub(crate) fn bar_control_name(&self, control: BarControl) -> &'static str {
        match control {
            BarControl::Edit => "Edit",
            BarControl::EditDone => "Done",
            BarControl::Follow if self.request.second.is_some() => "Go to latest reading",
            BarControl::Follow => "Pause",
            BarControl::Range => "Time range",
            BarControl::Settings => "Settings",
            BarControl::Time(Move::Back) => "Back to the range before",
            BarControl::Time(Move::Forward) => "Forward to the range after",
            BarControl::Time(Move::Earlier) => "Earlier",
            BarControl::Time(Move::Later) => "Later",
            BarControl::Time(Move::Narrower) => "Zoom in",
            BarControl::Time(Move::Wider) => "Zoom out",
        }
    }

    /// The key that does now what a press on `control` does, none where it does something else.
    pub(crate) fn bar_control_key(
        &self,
        control: BarControl,
        window: &Window,
    ) -> Option<&'static str> {
        // From a second picked on a chart the arrow keys step on, and they move a graph chosen in an
        // edit.
        let charts = self.inspection_focus.as_ref();
        let stepping = charts.is_some_and(|focus| focus.is_focused(window));
        let arrows = !stepping && self.edit_chosen(window).is_none();
        match control {
            BarControl::Edit | BarControl::EditDone => Some("E"),
            BarControl::Follow => Some("Space"),
            BarControl::Range => Some("T"),
            BarControl::Settings => Some("⌘,"),
            BarControl::Time(Move::Back) => Some("⌘Z"),
            BarControl::Time(Move::Forward) => Some("⇧⌘Z"),
            BarControl::Time(Move::Earlier) => arrows.then_some("←"),
            BarControl::Time(Move::Later) => arrows.then_some("→"),
            BarControl::Time(Move::Narrower) => Some("+"),
            BarControl::Time(Move::Wider) => Some("−"),
        }
    }
}
