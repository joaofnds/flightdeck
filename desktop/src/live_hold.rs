//! A second the page holds. The page keeps the charts it showed when the second was held, which
//! keep the window they were drawn in, and shows the held second over them from the files' read
//! of it until the user lets go.

use gpui::Context;

use super::LiveDashboard;
use crate::live_hover::{Preview, Target};
use crate::live_request::Request;

/// The held second's reading, and where the charts were drawn when it was held.
pub(crate) struct Hold {
    /// The last second of the window the charts were drawn in when the second was held, which
    /// no window passes while the hold lasts.
    pub(crate) last: u64,
    /// The second the range is laid against while the hold lasts: the held second when the
    /// hold began or a range was picked, which a later click or step inside the window leaves
    /// as it was, so neither moves the window.
    pub(crate) anchor_second: u64,
    /// The held second's readings, which the page shows wherever no hover shows another's.
    pub(crate) reading: Preview,
}

impl LiveDashboard {
    /// Holds `target` over the charts the page shows, whose window ends at `last`, from the hover
    /// of it where one shows it. A second held while another is keeps the window that one showed.
    pub(super) fn hold_target(&mut self, target: Target, last: u64, cx: &mut Context<Self>) {
        assert!(target.second <= last);
        let anchor_second = self
            .hold
            .as_ref()
            .map_or(target.second, |hold| hold.anchor_second.min(last));
        self.inspect_target_request(&target);
        let reading = self.hold_reading(target);

        self.hold = Some(Hold {
            last,
            anchor_second,
            reading,
        });
        self.rebuild();
        cx.notify();
    }

    /// The last second of the window the charts are drawn in, which a hold keeps. While a read goes
    /// on, the charts of the view before it can end past the newest second the new view knows of.
    pub(crate) fn live_window_last(&self) -> Option<u64> {
        let newest = self.range_anchor()?.context_last;
        let drawn = self.view_window()?.seconds();
        Some(newest.max(drawn.end - 1))
    }

    /// The held second's reading of `target`: the hover's of it, where the pointer shows
    /// it on the same page, so the hold keeps what the files read for the hover, and otherwise a
    /// new one, which the files complete as they read it.
    fn hold_reading(&mut self, target: Target) -> Preview {
        let mut fresh = Preview::of(&self.request, target);
        fresh.source = crate::live_chart_view::SELECTION_SOURCE.into();
        match self.preview.take() {
            Some(hovered) => {
                self.hover_ended(&hovered);
                hold_adopt(hovered, fresh, &self.request)
            }
            None => fresh,
        }
    }

    /// The reading the page shows of a second its readings do not show: a hover's, or else the
    /// held second's.
    pub(crate) fn shown_preview(&self) -> Option<&Preview> {
        self.preview
            .as_ref()
            .or(self.hold.as_ref().map(|hold| &hold.reading))
    }

    /// The held second's reading, while the page holds a second of the live Mac.
    pub(crate) fn held_reading(&self) -> Option<&Preview> {
        self.hold.as_ref().map(|hold| &hold.reading)
    }

    /// Whether the page holds a second of the live Mac.
    pub(crate) fn holds_second(&self) -> bool {
        self.hold.is_some()
    }

    /// Lets go of the held second. Every way out of a hold lets go here.
    pub(crate) fn hold_let_go(&mut self) {
        self.hold = None;
    }

    /// Asserts that the request names the held second, since the paused status reads the
    /// second from the request while the charts mark the hold's.
    pub(super) fn hold_assert_in_step(&self) {
        let Some(hold) = &self.hold else {
            return;
        };

        assert_eq!(self.request.second, Some(hold.reading.target.second));
    }
}

/// The held second's reading: the hover's of it, where the hover shows the same second of the
/// same page as `request`, and otherwise `fresh`. It takes `fresh`'s source, since the
/// hold shows it from now on.
fn hold_adopt(hovered: Preview, fresh: Preview, request: &Request) -> Preview {
    if hovered.target != fresh.target {
        return fresh;
    }
    if hovered.base_request.route != request.route {
        return fresh;
    }

    Preview {
        source: fresh.source,
        base_request: request.clone(),
        hover_start: None,
        ..hovered
    }
}
