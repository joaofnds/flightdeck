use crate::live_dashboard::LiveDashboard;

impl LiveDashboard {
    /// What the picker reads: the stretch the charts show.
    pub(crate) fn range_label(&self) -> String {
        if self.board_shown() && self.shows_everything() {
            return "Whole recording".into();
        }

        let (range, anchor) = (self.displayed_range(), self.picker_anchor());
        if self.board_shown() && self.displayed_pause() {
            return range.length_label(&anchor);
        }
        range.label(&anchor)
    }

    /// What the picker lays the range against, which is second 0 until the page has a reading.
    pub(crate) fn picker_anchor(&self) -> crate::time_range::Anchor {
        if let Some(window) = self.pending_window() {
            let last = window.first + window.span - 1;
            return crate::time_range::Anchor {
                selected: last,
                context_last: last,
                reach_seconds: self.range_reach_seconds(),
            };
        }
        self.range_anchor().unwrap_or(crate::time_range::Anchor {
            selected: 0,
            context_last: 0,
            reach_seconds: self.range_reach_seconds(),
        })
    }
}
