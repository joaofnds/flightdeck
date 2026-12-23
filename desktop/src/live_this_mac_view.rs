//! The module of This Mac: its facts at the second the page shows.
use gpui::{AnyElement, Context, Pixels, SharedString};

use super::board_cells::{Cells, Order};
use crate::live_dashboard::LiveDashboard;
use crate::live_this_mac::facts;

pub(crate) const THIS_MAC_TITLE: &str = "This Mac";

/// The least room a fact takes.
const COLUMN_WIDTH_MIN: f32 = 205.0;

impl LiveDashboard {
    /// The module of the Mac's facts, in a module `width` wide.
    pub(super) fn this_mac(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        // The facts wait for the first reading, as the graphs do.
        let facts = self.files_summary().into_iter().flat_map(facts);
        let cells = Cells {
            title: THIS_MAC_TITLE,
            detail: self.board_when(),
            listed: facts
                .map(|(name, reading)| (SharedString::new_static(name), reading))
                .collect(),
            order: Order::Down,
            column_width_min: COLUMN_WIDTH_MIN,
            scroll: self.board.this_mac.clone(),
        };
        self.board_cells(cells, width, cx)
    }

    /// What the module says, for a command that reads it.
    #[cfg(feature = "automation")]
    pub(super) fn this_mac_report(&self) -> serde_json::Value {
        let facts = self.files_summary().map(|summary| {
            let facts = facts(summary).into_iter();
            facts
                .map(|(name, reading)| serde_json::json!({"name": name, "reading": reading}))
                .collect::<Vec<_>>()
        });
        serde_json::json!(facts)
    }
}
