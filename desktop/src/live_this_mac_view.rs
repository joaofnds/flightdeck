//! The module of This Mac: its facts at the second the page shows.
use gpui::{AnyElement, Context, Pixels, SharedString};

use super::board_cells::{Cells, Order};
use crate::live_dashboard::LiveDashboard;
use crate::live_source_mode::SourceMode;
use crate::live_this_mac::{FACTS_OF_A_KIND_MAX, facts};
use crate::live_words::words;

/// The machine's own facts, its memory and files, and its heat and power, each in a column.
const KINDS: usize = 3;
/// The least room a fact takes.
const COLUMN_WIDTH_MIN: f32 = 205.0;

impl LiveDashboard {
    /// What the module is called: the facts of a recording the user opened are those of the Mac
    /// that recorded it, which may be another.
    pub(crate) fn this_mac_title(&self) -> &'static str {
        match self.source() {
            SourceMode::Live => "This Mac",
            SourceMode::Recorded => "The Mac that recorded",
        }
    }

    /// The module of the Mac's facts, in a module `width` wide.
    pub(super) fn this_mac(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        // The facts wait for the first reading, as the graphs do.
        let facts = self.files_summary().into_iter().flat_map(facts);
        let cells = Cells {
            title: self.this_mac_title(),
            detail: self.board_readouts_when(),
            listed: facts
                .map(|(name, reading)| (SharedString::new_static(name), reading))
                .collect(),
            words,
            order: Order::Down {
                kinds: KINDS,
                of_a_kind_max: FACTS_OF_A_KIND_MAX,
            },
            column_width_min: COLUMN_WIDTH_MIN,
            scroll: self.board.this_mac.clone(),
        };
        self.board_cells(cells, width, cx)
    }

    /// What the module says, for a command that reads it, null where the page has none.
    #[cfg(feature = "automation")]
    pub(super) fn this_mac_report(&self) -> serde_json::Value {
        let modules = self.board_modules();
        if !modules
            .iter()
            .any(|(module, _)| *module == crate::live_board::Module::ThisMac)
        {
            return serde_json::Value::Null;
        }
        let facts = self.files_summary().map(|summary| {
            let facts = facts(summary).into_iter();
            facts
                .map(|(name, reading)| serde_json::json!({"name": name, "reading": reading}))
                .collect::<Vec<_>>()
        });
        serde_json::json!(facts)
    }
}
