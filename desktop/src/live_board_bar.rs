//! The board's window bar: the pages at the left and time at the right, in place of the sidebar
//! and header the older pages have, so the modules get the whole window.
use gpui::{Context, Div, IntoElement, MouseButton, Stateful, div, prelude::*, px, rgb};

use super::{Icon, icon, move_window};
use crate::charts;
use crate::live_board::ink;
use crate::live_dashboard::{Ending, LiveDashboard, Move};
use crate::live_presentation::clock;
use crate::live_projection::EVERYTHING_ROUTE;
use crate::live_simple::SIMPLE_ROUTE;
use crate::time_range::Range;

pub(crate) const HEIGHT: f32 = 46.0;
const CONTROL_HEIGHT: f32 = 28.0;
/// The room the macOS window buttons take.
const WINDOW_BUTTONS_WIDTH: f32 = 84.0;
const RANGE_WIDTH_MIN: f32 = 236.0;
const FOLLOW_WIDTH_MIN: f32 = 92.0;
/// The longest range whose ends read to the second.
const SECONDS_SPAN_MAX: u64 = 600;
/// The older page the bar's last tab opens, whose sidebar leads to the others.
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
            .child(board_tabs(&self.request.route, cx))
            .child(window_handle().flex_1())
            .child(self.board_time(cx))
    }

    fn board_time(&self, cx: &mut Context<Self>) -> Div {
        let picker = self
            .time_picker()
            .h(px(CONTROL_HEIGHT))
            .min_w(px(RANGE_WIDTH_MIN))
            .px(px(10.0))
            .gap(px(10.0))
            .rounded(px(6.0))
            .bg(rgb(ink::MODULE))
            .hover(|style| style.bg(rgb(ink::RAISED)))
            .on_click(cx.listener(|page, _, window, cx| page.board_ranges_toggle(window, cx)))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(ink::TEXT))
                    .child(self.board_range_label()),
            )
            .children(
                self.board_range_ends()
                    .map(|ends| div().ml_auto().text_color(rgb(ink::LABEL)).child(ends)),
            );
        let ranges = self.board_ranges(cx);
        let follow = self.board_follow(cx);

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.0))
            .child(self.board_move(Move::Back, cx))
            .child(self.board_move(Move::Forward, cx))
            .child(self.board_move(Move::Earlier, cx))
            .child(div().relative().child(picker).children(ranges))
            .child(self.board_move(Move::Later, cx))
            .child(self.board_move(Move::Wider, cx))
            .child(follow)
            .children(self.board_edit(cx))
            .child(div().w(px(1.0)).h(px(18.0)).mx(px(6.0)).bg(rgb(ink::EDGE)))
            .child(
                control("board-settings", "Settings")
                    .px(px(10.0))
                    .on_click(cx.listener(|page, _, _, cx| page.open_settings(cx)))
                    .child("Settings"),
            )
    }

    /// What begins an edit of the dashboard shown, or ends the one under way.
    fn board_edit(&self, cx: &Context<Self>) -> Vec<Stateful<Div>> {
        if !self.edit_offered() {
            return Vec::new();
        }
        if self.edit().is_none() {
            let button = control("board-edit", "Edit").px(px(10.0)).child("Edit");
            if !self.edit_allowed() {
                return vec![button.tab_stop(false).opacity(0.35)];
            }
            return vec![button.on_click(cx.listener(|page, _, _, cx| page.edit_begin(cx)))];
        }
        let end = |ending| {
            cx.listener(move |page: &mut Self, _: &gpui::ClickEvent, _, cx| {
                page.edit_finish(ending);
                cx.notify();
            })
        };
        vec![
            control("board-edit-cancel", "Cancel")
                .px(px(10.0))
                .on_click(end(Ending::Cancel))
                .child("Cancel"),
            control_still("board-edit-done", "Done")
                .px(px(12.0))
                .bg(rgb(ink::TEXT))
                .hover(|style| style.bg(rgb(ink::VALUE)))
                .text_color(rgb(ink::WINDOW))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .on_click(end(Ending::Done))
                .child("Done"),
        ]
    }

    /// The square button of one move, faint and out of the keyboard's way where it leads nowhere.
    fn board_move(&self, step: Move, cx: &Context<Self>) -> Stateful<Div> {
        let (id, label, shape) = match step {
            Move::Back => ("board-back", "Back to the range before", Icon::Back),
            Move::Forward => ("board-forward", "Forward to the range after", Icon::Forward),
            Move::Earlier => ("board-earlier", "Earlier", Icon::Earlier),
            Move::Later => ("board-later", "Later", Icon::Later),
            Move::Wider => ("board-widen", "Zoom out", Icon::ZoomOut),
            Move::Narrower => unreachable!("a drag on a chart zooms in"),
        };
        let button = control(id, label)
            .w(px(CONTROL_HEIGHT))
            .justify_center()
            .child(icon(shape));
        if !self.time_move_leads(step) {
            return button.tab_stop(false).opacity(0.35);
        }
        button.on_click(cx.listener(move |page, _, _, cx| page.time_move(step, cx)))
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

    /// The range the charts show, or the one a drag on the strip would leave them showing.
    fn board_range_label(&self) -> String {
        match self.strip_stretch() {
            Some(stretch) => {
                crate::chart_axes::interval_label(stretch.first, stretch.first + stretch.span - 1)
            }
            None => self.range_label(),
        }
    }

    /// The ends of the range beside its name, none where its name already gives them.
    fn board_range_ends(&self) -> Option<String> {
        if self.strip_stretch().is_some() || matches!(self.displayed_range(), Range::Between { .. })
        {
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

fn board_tabs(shown: &str, cx: &mut Context<LiveDashboard>) -> Div {
    let boards = [
        ("board-tab-simple", "Simple", SIMPLE_ROUTE),
        ("board-tab-everything", "Everything", EVERYTHING_ROUTE),
        ("board-tab-other", "Other pages", OTHER_PAGES_ROUTE),
    ];
    div()
        .flex()
        .gap(px(2.0))
        .children(boards.map(|(id, label, route)| {
            let tab = tab(id, label);
            if route == shown {
                return tab
                    .aria_selected(true)
                    .bg(rgb(ink::MODULE))
                    .text_color(rgb(ink::TEXT))
                    .font_weight(gpui::FontWeight::SEMIBOLD);
            }
            tab.text_color(rgb(ink::LABEL))
                .on_click(cx.listener(move |page, _, _, cx| page.navigate(route, cx)))
        }))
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
    control_still(id, label).hover(|style| style.bg(rgb(ink::RAISED)))
}

/// A control whose look under the pointer is its caller's to give.
fn control_still(id: &'static str, label: &'static str) -> Stateful<Div> {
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
}
