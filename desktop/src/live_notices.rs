//! What the window says of itself: that the recording has trouble, that it cannot follow the
//! files, or how the last thing the user asked of it ended. It lies over the page's lower edge, so
//! a notice that comes and goes moves no graph.
use gpui::{Context, IntoElement, Stateful, deferred, div, prelude::*, px, rgb};

use crate::charts;
use crate::live_board::ink;
use crate::live_dashboard::LiveDashboard;

/// The widest a notice grows before its words wrap.
const WIDTH_MAX: f32 = 560.0;
/// How far the notices stand from the window's lower edge.
const MARGIN: f32 = 16.0;
const DOT: f32 = 6.0;

impl LiveDashboard {
    /// The notices the window has to give, one under the other, or nothing where it has none.
    pub(crate) fn notices(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let own = self.native.notice.clone();
        let busy = self.native.busy();
        let own = own.map(|text| notices_own(text, busy, cx));
        let unread = self.page_error(cx);
        let unread = unread.map(|text| notices_line("page-error", text, Some(charts::ORANGE)));
        let recording = crate::live_launch::collector_notice(cx);
        let recording = recording.map(|(text, retry)| notices_recording(text, retry, cx));
        let lines: Vec<_> = [recording, unread, own].into_iter().flatten().collect();
        if lines.is_empty() {
            return None;
        }

        let card = div()
            .id("notices")
            .debug_selector(|| "notices".into())
            .occlude()
            .max_w(px(WIDTH_MAX))
            .px(px(12.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(rgb(ink::RAISED))
            .border_1()
            .border_color(rgb(ink::EDGE))
            .shadow_lg()
            .children(lines);
        let place = div()
            .absolute()
            .bottom(px(MARGIN))
            .left(px(MARGIN))
            .right(px(MARGIN))
            .flex()
            .justify_center()
            .child(card);
        Some(deferred(place))
    }
}

/// How the last thing the user asked for goes, or ended, which stays until they close it.
fn notices_own(text: String, busy: bool, cx: &mut Context<LiveDashboard>) -> Stateful<gpui::Div> {
    let line = notices_line("native-notice", text, None);
    if busy {
        return line;
    }
    line.child(
        crate::live_controls::action("Close")
            .bg(rgb(ink::SELECTED))
            .on_click(cx.listener(|page, _, _, cx| {
                page.native.notice = None;
                cx.notify();
            })),
    )
}

fn notices_recording(
    text: String,
    retry: bool,
    cx: &mut Context<LiveDashboard>,
) -> Stateful<gpui::Div> {
    let line = notices_line("collector-status", text, Some(charts::ORANGE));
    if !retry {
        return line;
    }
    line.child(
        crate::live_controls::action("Retry recording")
            .bg(rgb(ink::SELECTED))
            .accessibility_id("flightdeck.retry-collector")
            .on_click(cx.listener(|_, _, _, cx| crate::live_launch::retry_collector(cx))),
    )
}

/// One notice, behind a dot of the color `wrong` where it tells of something wrong.
fn notices_line(id: &'static str, text: String, wrong: Option<u32>) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Status)
        .accessibility_id(gpui::SharedString::from(format!("flightdeck.{id}")))
        .aria_label(text.clone())
        .min_h(px(36.0))
        .py(px(4.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .text_color(rgb(ink::VALUE))
        .children(wrong.map(|color| {
            div()
                .size(px(DOT))
                .flex_shrink_0()
                .rounded_full()
                .bg(rgb(color))
        }))
        .child(div().min_w_0().flex_1().child(text))
}
