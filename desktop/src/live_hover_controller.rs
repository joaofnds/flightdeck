use std::time::Instant;

use gpui::{Context, SharedString};

use super::timings::{HoverTiming, HoverTimings};
use super::{Origin, Preview, Target};
use crate::live_dashboard::{ChartHover, LiveDashboard};

/// Where the pointer was last seen. A hover listener trusts a hit test only `InsideWindow`, and
/// the next move of the pointer inside the window makes it so again. GPUI keeps the last pointer
/// position after the pointer leaves the window, and a frame reports a plot a closed dialog
/// uncovers as hovered although the pointer did not move onto it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerPlace {
    InsideWindow,
    OutsideWindow,
    /// Still where it was when a pick laid something new under it and chose a second: a pick in
    /// a dialog that closed the dialog and held the second, or a rank link that opened an App's
    /// page at the second it names.
    AtPick,
}

impl LiveDashboard {
    /// Shows the readings of the second the pointer hovers, and times the hover from
    /// `hovered_at`, when the app began handling what put the pointer over that second.
    pub(crate) fn hover_reading_target(
        &mut self,
        source: SharedString,
        target: Target,
        hovered_at: Instant,
        cx: &mut Context<Self>,
    ) {
        if !self.set_reading_target(source, target, Origin::Pointer, cx) {
            return;
        }

        if let Some(preview) = &mut self.preview {
            preview.hover_start = Some(self.hover_timings.start(hovered_at));
        }
        self.hover_timed();
    }

    /// Shows the readings of `target`, and answers whether the target changed.
    pub(crate) fn set_reading_target(
        &mut self,
        source: SharedString,
        target: Target,
        origin: Origin,
        cx: &mut Context<Self>,
    ) -> bool {
        // The files bring the hovered second's readings, so a page they draw none of shows none.
        if self.files_shown_recording().is_none() {
            return false;
        }

        let changed = !self.preview.as_ref().is_some_and(|preview| {
            preview.target == target && preview.base_request == self.request
        });
        let ownership_changed = !self
            .preview
            .as_ref()
            .is_some_and(|preview| preview.source == source && preview.origin == origin);
        if !changed && !ownership_changed {
            return false;
        }
        if changed {
            if let Some(replaced) = &self.preview {
                hover_unfinished(&mut self.hover_timings, replaced);
            }
            self.preview_retarget(&source, target);
        }
        if let Some(preview) = &mut self.preview {
            preview.source = source;
            preview.origin = origin;
            self.chart_hover = match origin {
                Origin::Pointer => Some(std::rc::Rc::new(ChartHover {
                    second: preview.target.second,
                    fraction: std::cell::Cell::new(None),
                })),
                Origin::Keyboard => None,
            };
        }
        if changed {
            self.rebuild();
        }
        cx.notify();
        changed
    }

    /// Ends the hover's timing once the page holds its second's complete readings, or once the
    /// read of them failed.
    pub(crate) fn hover_timed(&mut self) {
        let Some(preview) = &mut self.preview else {
            return;
        };
        if !preview.complete {
            return;
        }
        let Some(start) = preview.hover_start.take() else {
            return;
        };

        let complete = if preview.failure.is_some() {
            None
        } else {
            Some(start.at.elapsed())
        };
        self.hover_timings.push(HoverTiming {
            id: start.id,
            route: preview.base_request.route.clone(),
            second: preview.target.second,
            complete,
        });
    }

    pub(crate) fn clear_reading_target(&mut self, source: &SharedString, cx: &mut Context<Self>) {
        if self.reading_origin() == Some(Origin::Keyboard) {
            return;
        }

        if self.reading_target_source() == Some(source) {
            self.end_reading_preview(cx);
        }
    }

    /// A timeline or heatmap advances in whole cells. When a line slides
    /// past the pointer these plots mark the reading in their own cells.
    pub(crate) fn chart_hover_for(&self, source: &str) -> Option<std::rc::Rc<ChartHover>> {
        self.chart_hover
            .clone()
            .filter(|_| self.reading_target_source().map(SharedString::as_ref) == Some(source))
    }

    /// Whether a hover listener may trust its hit test.
    pub(crate) fn pointer_inside_window(&self) -> bool {
        self.pointer == PointerPlace::InsideWindow
    }

    /// Ends a pointer hover when the pointer leaves the window. GPUI keeps the last pointer
    /// position, so until the pointer moves again the next frame would hover the plot under
    /// that stale position.
    pub(crate) fn pointer_left_window(&mut self, cx: &mut Context<Self>) {
        self.pointer = PointerPlace::OutsideWindow;
        if self.reading_origin() == Some(Origin::Pointer) {
            self.end_reading_preview(cx);
        }
    }

    pub(crate) fn end_reading_preview(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.take() else {
            return;
        };

        self.hover_ended(&preview);
        self.rebuild_anchored(preview.layout);
        cx.notify();
    }

    /// Takes the cursor of `preview`, which the page no longer shows, off the charts, and records
    /// its hover as ended before the page held its readings where its timing still runs.
    pub(crate) fn hover_ended(&mut self, preview: &Preview) {
        hover_unfinished(&mut self.hover_timings, preview);
        self.chart_hover = None;
    }

    /// Whether a hover still waits on a read of its second, whether that read is out or waits
    /// to be sent.
    pub(crate) fn preview_awaiting_reply(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|preview| !preview.complete)
    }

    /// Ends a preview of a page the user has since changed, as by opening another App. The
    /// files' read of the previewed second completes it as the page draws its next frame.
    pub(crate) fn preview_tick(&mut self, cx: &mut Context<Self>) {
        let changed = self
            .preview
            .as_ref()
            .is_some_and(|preview| preview.base_request != self.request);
        if changed {
            self.end_reading_preview(cx);
        }
    }

    pub(crate) fn install_cpu_focus(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.cpu_history_focus.is_some() {
            return;
        }

        let focus = cx.focus_handle();
        self.list
            .set_scroll_handler(cx.listener(|_, _, window, cx| {
                cx.defer_in(window, |this, _, _| this.reading_layout_scrolled());
            }));
        cx.on_blur(&focus, window, |this, _, cx| {
            if this.reading_origin() == Some(Origin::Keyboard) {
                if this.reading_target_source().map(SharedString::as_ref)
                    == Some("cpu-history-plot")
                {
                    this.cpu_inspection = None;
                    this.end_reading_preview(cx);
                }
            }
        })
        .detach();
        self.cpu_history_focus = Some(focus);
    }

    /// Shows the preview of `target`, holding the hovered plot where the hover before it held it.
    fn preview_retarget(&mut self, source: &SharedString, target: Target) {
        let layout = self
            .preview
            .as_ref()
            .and_then(|preview| preview.layout.clone())
            .or_else(|| self.reading_layout(source));
        let header_height = self
            .preview
            .as_ref()
            .and_then(|preview| preview.header_height)
            .or_else(|| Some(self.header_height.get()));
        let mut preview = Preview::of(&self.request, target);
        preview.layout = layout;
        preview.header_height = header_height;
        self.preview = Some(preview);
    }
}

/// Records the hover of `preview` as ended before the page held its readings, where its timing
/// still runs.
fn hover_unfinished(timings: &mut HoverTimings, preview: &Preview) {
    let Some(start) = preview.hover_start else {
        return;
    };

    timings.push(HoverTiming {
        id: start.id,
        route: preview.base_request.route.clone(),
        second: preview.target.second,
        complete: None,
    });
}
