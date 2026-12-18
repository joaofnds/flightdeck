//! A second the page holds. The page keeps the charts it showed when the second was held, which
//! keep the window they were drawn in, and shows the held second over them from the files' read
//! of it until the user lets go.

use gpui::Context;

use super::{Interval, LiveDashboard};
use crate::live_hover::{Origin, Preview, Target};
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
            .map_or(target.second, |hold| hold.anchor_second);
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

    /// The last second of the window the charts are drawn in, which a hold keeps.
    pub(crate) fn live_window_last(&self) -> Option<u64> {
        Some(self.range_anchor()?.context_last)
    }

    /// The held second's reading of `target`: the hover's of it, where the pointer or a key shows
    /// it on the same page, so the hold keeps what the files read for the hover, and otherwise a
    /// new one, which the files complete as they read it.
    fn hold_reading(&mut self, target: Target) -> Preview {
        let mut fresh = Preview::of(&self.request, target);
        fresh.source = crate::live_chart_view::SELECTION_SOURCE.into();
        fresh.origin = Origin::Keyboard;
        match self.preview.take() {
            Some(hovered) => {
                self.hover_ended(&hovered);
                hold_adopt(hovered, fresh, &self.request)
            }
            None => fresh,
        }
    }

    /// Makes `target` the request's reading, as a link that names it does. While a second is
    /// held, the page holds `target` in its place over the charts it shows, from the hover of it
    /// where one is shown.
    pub(crate) fn link_target(&mut self, target: &Target) {
        self.request.second = Some(target.second);
        let Some(hold) = &self.hold else {
            return;
        };
        if hold.reading.target == *target {
            return;
        }

        assert!(target.second <= hold.last);
        let reading = self.hold_reading(target.clone());
        if let Some(hold) = &mut self.hold {
            hold.reading = reading;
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
    #[cfg(any(feature = "automation", test))]
    pub(crate) fn held_reading(&self) -> Option<&Preview> {
        self.hold.as_ref().map(|hold| &hold.reading)
    }

    /// Whether the page holds a second of the live Mac.
    pub(crate) fn holds_second(&self) -> bool {
        self.hold.is_some()
    }

    /// Lets go of the held second. Every way out of a hold lets go here.
    pub(crate) fn hold_let_go(&mut self) {
        self.interval = None;
        self.hold = None;
    }

    /// Freeze Live at mouse-down. Keep the hover available for a click on an exact tick.
    pub(crate) fn begin_interval(&mut self, chart: &str, second: u64, cx: &mut Context<Self>) {
        if self.request.second.is_some() || self.interval.is_some() {
            return;
        }

        let preview = self.preview.take();
        self.hold_second(cx);
        self.preview = preview;
        if self.request.second.is_some() {
            self.interval = Some(Interval {
                chart: chart.to_owned(),
                from: second,
                to: second,
                resume: true,
            });
        }
    }

    pub(crate) fn select_interval(
        &mut self,
        chart: &str,
        from: u64,
        to: u64,
        cx: &mut Context<Self>,
    ) {
        self.discard_preview();
        if let Some(interval) = &mut self.interval {
            interval.from = from;
            interval.to = to;
            if interval.chart != chart {
                chart.clone_into(&mut interval.chart);
            }
        } else {
            let resume = self.request.second.is_none();
            self.hold_second(cx);
            self.interval = Some(Interval {
                chart: chart.to_owned(),
                from,
                to,
                resume,
            });
        }
        cx.notify();
    }

    /// Shift with an arrow extends the moving end from the chart's current reading.
    pub(crate) fn extend_interval(&mut self, chart: &str, step: i64, cx: &mut Context<Self>) {
        if self.drag.is_some() || !self.can_compare_chart(chart) {
            return;
        }
        let (from, to) = match &self.interval {
            Some(interval) if interval.chart == chart => (interval.from, interval.to),
            _ => {
                let Some(second) = self.request.second.or_else(|| self.files_newest_second())
                else {
                    return;
                };
                (second, second)
            }
        };
        let Some(next) = to.checked_add_signed(step) else {
            return;
        };
        if !self
            .view_window()
            .is_some_and(|window| window.contains(next))
        {
            return;
        }
        if next == from {
            self.clear_interval(cx);
        } else {
            self.select_interval(chart, from, next, cx);
        }
    }

    pub(crate) fn clear_interval(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(interval) = self.interval.take() else {
            return false;
        };

        if interval.resume {
            self.pause(cx);
        }

        cx.notify();
        true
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
/// same page as `request`, and otherwise `fresh`. It takes `fresh`'s source and origin, since
/// the hold shows it from now on.
fn hold_adopt(hovered: Preview, fresh: Preview, request: &Request) -> Preview {
    if hovered.target != fresh.target {
        return fresh;
    }
    let same_page = hovered.base_request.route == request.route
        && hovered.base_request.app == request.app
        && hovered.base_request.executable == request.executable;
    if !same_page {
        return fresh;
    }

    Preview {
        source: fresh.source,
        origin: fresh.origin,
        base_request: request.clone(),
        layout: None,
        header_height: None,
        hover_start: None,
        ..hovered
    }
}
