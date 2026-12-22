//! The board's window bar: the pages at the left and time at the right, in place of the sidebar
//! and header the older pages have, so the modules get the whole window.
use gpui::{Context, Div, IntoElement, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::{Icon, icon, move_window};
use crate::charts;
use crate::live_board::ink;
use crate::live_dashboard::LiveDashboard;
use crate::live_presentation::clock;
use crate::time_range::Range;

const HEIGHT: f32 = 46.0;
const CONTROL_HEIGHT: f32 = 28.0;
/// The room the macOS window buttons take.
const WINDOW_BUTTONS_WIDTH: f32 = 84.0;
const RANGE_WIDTH_MIN: f32 = 236.0;
const FOLLOW_WIDTH_MIN: f32 = 92.0;
/// The longest range whose ends read to the second.
const SECONDS_SPAN_MAX: u64 = 600;
/// The older page the bar's second tab opens, whose sidebar leads to the others.
const OTHER_PAGES_ROUTE: &str = "overview";

impl LiveDashboard {
    pub(crate) fn board_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("board-bar")
            .h(px(HEIGHT))
            .flex_shrink_0()
            .pr(px(12.0))
            .flex()
            .items_center()
            .text_color(rgb(ink::VALUE))
            .child(window_handle().w(px(WINDOW_BUTTONS_WIDTH)))
            .child(board_tabs(cx))
            .child(window_handle().flex_1())
            .child(self.board_time(cx))
    }

    fn board_time(&self, cx: &mut Context<Self>) -> Div {
        let picker = self
            .time_picker(cx)
            .h(px(CONTROL_HEIGHT))
            .min_w(px(RANGE_WIDTH_MIN))
            .px(px(10.0))
            .gap(px(10.0))
            .rounded(px(6.0))
            .bg(rgb(ink::MODULE))
            .hover(|style| style.bg(rgb(ink::RAISED)))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(ink::TEXT))
                    .child(self.range_label()),
            )
            .children(
                self.board_range_ends()
                    .map(|ends| div().ml_auto().text_color(rgb(ink::LABEL)).child(ends)),
            );
        let reset = self.range_resets().then(|| {
            control("board-range-reset", "Reset range")
                .w(px(CONTROL_HEIGHT))
                .justify_center()
                .on_click(cx.listener(|page, _, _, cx| page.reset_range(cx)))
                .child(icon(Icon::ZoomOut))
        });

        div()
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.0))
            .child(picker)
            .children(reset)
            .child(self.board_follow(cx))
            .child(div().w(px(1.0)).h(px(18.0)).mx(px(6.0)).bg(rgb(ink::EDGE)))
            .child(
                control("board-settings", "Settings")
                    .px(px(10.0))
                    .on_click(cx.listener(|page, _, _, cx| page.open_settings(cx)))
                    .child("Settings"),
            )
            .children(self.native.time_menu_open.then(|| self.time_menu(cx)))
    }

    /// Whether the charts follow the newest second, which a press starts or stops.
    fn board_follow(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let (status, _) = self.source_status_at(std::time::SystemTime::now());
        let paused = self.displayed_pause();
        let label = if paused {
            "Go to latest reading"
        } else {
            "Pause"
        };
        let dot = if self.source_pill_dot() == charts::GREEN {
            ink::LIVE
        } else {
            ink::LABEL
        };
        control("board-follow", label)
            .min_w(px(FOLLOW_WIDTH_MIN))
            .px(px(10.0))
            .gap(px(7.0))
            .when(paused, |button| button.bg(rgb(ink::SELECTED)))
            .text_color(rgb(ink::TEXT))
            .on_click(cx.listener(|page, _, _, cx| page.pause(cx)))
            .child(div().size(px(7.0)).rounded_full().bg(rgb(dot)))
            .child(status)
            .child(
                div()
                    .ml_auto()
                    .child(icon(if paused { Icon::Follow } else { Icon::Pause })),
            )
    }

    /// The ends of the range beside its name, none where its name already gives them.
    fn board_range_ends(&self) -> Option<String> {
        if matches!(self.displayed_range(), Range::Between { .. }) {
            return None;
        }
        self.board_range_text()
    }

    /// The first and last second the charts show.
    pub(crate) fn board_range_text(&self) -> Option<String> {
        let window = self.view_window()?;
        let seconds = window.span <= SECONDS_SPAN_MAX;
        let first = clock(window.first, seconds);
        if self.following_live_charts() {
            return Some(format!("{first} – now"));
        }
        Some(format!(
            "{first} – {}",
            clock(window.first + window.span - 1, seconds)
        ))
    }
}

fn board_tabs(cx: &mut Context<LiveDashboard>) -> Div {
    div()
        .flex()
        .gap(px(2.0))
        .child(
            tab("board-tab-everything", "Everything")
                .aria_selected(true)
                .bg(rgb(ink::MODULE))
                .text_color(rgb(ink::TEXT))
                .font_weight(gpui::FontWeight::SEMIBOLD),
        )
        .child(
            tab("board-tab-other", "Other pages")
                .text_color(rgb(ink::LABEL))
                .on_click(cx.listener(|page, _, _, cx| {
                    page.navigate(OTHER_PAGES_ROUTE, cx);
                })),
        )
}

/// A stretch of the bar that moves the window.
fn window_handle() -> Div {
    div().h_full().on_mouse_down(MouseButton::Left, move_window)
}

fn tab(id: &'static str, label: &'static str) -> Stateful<Div> {
    control(id, label)
        .px(px(10.0))
        .text_size(px(13.0))
        .whitespace_nowrap()
        .child(label)
}

fn control(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(px(CONTROL_HEIGHT))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .focusable()
        .tab_stop(true)
        .focus(charts::focus_ring)
        .hover(|style| style.bg(rgb(ink::RAISED)))
}
