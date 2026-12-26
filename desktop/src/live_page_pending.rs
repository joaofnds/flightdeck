//! What the page shows while its next read goes on: the controls, the second and the readings of
//! the last read, together until a read of what the user chose replaces them all at once.
use super::{Chosen, FilesChart, LastRead, LiveDashboard, ReadingName, Target};
use crate::chart_axes::TimeWindow;
use crate::time_range::Range;

/// The range and hold the page had when it was published. A user's next choice can change these
/// before its readings are ready.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct PageControls {
    range: Range,
    pin: Option<u64>,
    paused: bool,
    /// Whether the user pointed at the second the page is about, or picked it.
    named: bool,
    dragged: bool,
}

impl PageControls {
    pub(super) fn of(page: &LiveDashboard) -> Self {
        let pin = page.pinned_second();
        let named = page.preview.is_some() || pin.is_some();
        Self {
            range: page.laid_range(),
            pin,
            named,
            dragged: matches!(page.range, Range::Between { .. }) && page.hold.is_some() && !named,
            paused: page.request.second.is_some(),
        }
    }

    /// Whether a page asked for these controls lets go of the hold it shows with `shown`.
    pub(super) const fn resumes(self, shown: Self) -> bool {
        shown.paused && !self.paused
    }

    /// Moving onto a chart can name a second without changing its range or hold.
    pub(super) fn same_view(self, asked: Self) -> bool {
        self.range == asked.range && self.pin == asked.pin && self.paused == asked.paused
    }

    /// The second the page is about, none for a range. A drag holds a time anchor, so only a pin
    /// or a hover narrows the page to one reading within the interval.
    pub(super) fn exact_second(self, chart: &FilesChart) -> Option<u64> {
        chart.read_second.filter(|_| !self.dragged)
    }
}

/// The requested selection, and what the user can still inspect while it loads.
pub(super) struct Pending {
    second: Option<u64>,
    name: Option<ReadingName>,
    displayed: Option<Target>,
    shown: Option<ReadingName>,
    pub(super) controls: PageControls,
}

impl Pending {
    pub(super) fn matches(&self, chosen: &Chosen) -> bool {
        self.second == chosen.second && self.name == chosen.name
    }
}

impl FilesChart {
    /// Keeps what the page displays named while the worker reads another second for it, or the
    /// charts of the range `asked` where that is another one, or the newest ones after a hold.
    /// Drawn over the new range, the old readings would shrink into a corner of it for the frames
    /// the read takes.
    pub(super) fn begin_page_update(&mut self, chosen: &Chosen, asked: PageControls) {
        let Some(controls) = self.controls else {
            return;
        };
        let retarget = (self.read_second, self.read_name) != (chosen.second, chosen.name)
            || controls.range != asked.range
            || asked.resumes(controls);
        if !retarget || self.pending.is_some() || self.last_read != LastRead::Succeeded {
            return;
        }
        let named = |second| {
            self.read_name
                .map_or_else(|| Target::of_second(second), Target::of_name)
        };
        self.pending = Some(Pending {
            second: chosen.second,
            name: chosen.name,
            displayed: self.read_second.map(named),
            shown: self.shown(),
            controls,
        });
    }

    pub(super) fn displayed_reading(&self) -> Option<ReadingName> {
        self.pending
            .as_ref()
            .map_or_else(|| self.shown(), |pending| pending.shown)
    }
}

impl LiveDashboard {
    fn page_pending(&self) -> Option<&Pending> {
        self.files_chart_shown()?.pending.as_ref()
    }

    pub(crate) fn page_updating(&self) -> bool {
        self.page_pending().is_some()
    }

    pub(crate) fn displayed_target(&self) -> Option<&Target> {
        if let Some(pending) = self.page_pending() {
            return pending.displayed.as_ref();
        }

        self.shown_preview().map(|preview| &preview.target)
    }

    /// Where the cursor stood when the read that goes on began, none while none goes on. A pause
    /// and a range hold a second nobody named, and it would mark the end of every chart.
    pub(crate) fn pending_cursor(&self) -> Option<u64> {
        let pending = self.page_pending()?;
        let displayed = pending.displayed.as_ref()?;
        pending.controls.named.then_some(displayed.second)
    }

    pub(crate) fn displayed_pin(&self) -> Option<u64> {
        self.page_pending()
            .map_or_else(|| self.pinned_second(), |pending| pending.controls.pin)
    }

    pub(crate) fn displayed_pause(&self) -> bool {
        self.page_pending().map_or_else(
            || self.request.second.is_some(),
            |pending| pending.controls.paused,
        )
    }

    pub(crate) fn displayed_range(&self) -> Range {
        self.page_pending()
            .map_or_else(|| self.laid_range(), |pending| pending.controls.range)
    }

    pub(crate) fn pending_window(&self) -> Option<TimeWindow> {
        let chart = self.files_chart_shown()?;
        let controls = chart.pending.as_ref()?.controls;
        // A live preview keeps the axis at the newest reading. The last span can end later, which
        // would move the pointer to another second and start another preview while this one loads.
        if !controls.paused {
            return Some(controls.range.window(&self.files_anchor()?));
        }
        let seconds = &chart.panels_seconds;
        Some(TimeWindow {
            first: seconds.start,
            span: seconds.end - seconds.start,
        })
    }
}
