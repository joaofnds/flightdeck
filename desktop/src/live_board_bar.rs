//! The window's bar: the dashboards at the left and time at the right, so the modules get the
//! rest of the window.

use std::rc::Rc;
use std::time::SystemTime;

use gpui::{
    Context, Div, IntoElement, MouseButton, SharedString, Stateful, canvas, div, prelude::*, px,
    rgb,
};

use crate::chart_axes::TimeWindow;
use crate::charts;
use crate::live_board::ink;
use crate::live_dashboard::{Ending, LiveDashboard, Move, STATUS_LIVE};
use crate::live_dashboards::DASHBOARDS;
use crate::live_icons::{Icon, icon};
use crate::live_simple::SIMPLE_ROUTE;
use crate::time_range::Range;

pub(crate) const HEIGHT: f32 = 46.0;
const CONTROL_HEIGHT: f32 = 28.0;
/// The room the macOS window buttons take.
const WINDOW_BUTTONS_WIDTH: f32 = 84.0;
/// How much of a tab the bar cuts fades out.
const TABS_FADE_WIDTH: f32 = 24.0;
const RANGE_WIDTH_MIN: f32 = 236.0;
const FOLLOW_WIDTH_MIN: f32 = 92.0;
/// The window's width under which the tabs stand closer, the range gives its name alone and
/// Settings its icon, so the tabs still fit beside the time.
const CLOSE_WIDTH: f32 = 1290.0;
/// The window's width under which every control stands closer still.
const CLOSER_WIDTH: f32 = 1100.0;
/// The longest range whose ends read to the second.
pub(crate) const SECONDS_SPAN_MAX: u64 = 600;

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
            .child(self.board_tabs(cx))
            // Beside the page it arranges, where no change of the range moves it.
            .children(self.board_shown().then(|| self.board_edit(cx)))
            .child(window_handle().flex_1())
            .children(self.board_shown().then(|| self.board_time(cx)))
            .child(self.board_settings(cx))
    }

    /// The tabs of the pages, which scroll under each other where the window is too narrow, and
    /// fade out at the end more of them stand past.
    fn board_tabs(&self, cx: &mut Context<Self>) -> Div {
        let (offset, offset_max) = (self.board.tabs.offset().x, self.board.tabs.max_offset().x);
        let before = offset < px(0.0);
        let after = offset + offset_max > px(0.0);
        div()
            .relative()
            .flex()
            .min_w_0()
            .child(self.board_tabs_listed(cx))
            .children(before.then(|| tabs_fade("tabs-fade-before", 270.0).left_0()))
            .children(after.then(|| tabs_fade("tabs-fade-after", 90.0).right_0()))
    }

    fn board_tabs_listed(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let dashboards = DASHBOARDS.iter().map(|page| (page.title, page.route));
        let pages = std::iter::once(("Simple", SIMPLE_ROUTE)).chain(dashboards);
        let padding = match self.viewport_size.width {
            _ if self.bar_close() => 5.0,
            width if width < px(CLOSE_WIDTH) => 6.0,
            _ => 10.0,
        };
        div()
            .id("board-tabs")
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.board.tabs)
            .flex()
            .gap(px(2.0))
            .children(pages.map(|(label, route)| {
                let tab = tab(route, label).px(px(padding));
                // Settings and the processes stand over a dashboard, whose tab then leads back.
                if route == self.request.route && !self.settings.open {
                    return tab
                        .aria_selected(true)
                        // Its weight stays, since a wider name would move every tab after it.
                        .bg(rgb(ink::MODULE))
                        .text_color(rgb(ink::TEXT))
                        .when(self.inspecting_processes(), |tab| {
                            tab.on_click(
                                cx.listener(|page, _, window, cx| page.process_back(window, cx)),
                            )
                        });
                }
                tab.text_color(rgb(ink::LABEL))
                    .on_click(cx.listener(move |page, _, _, cx| page.navigate(route, cx)))
            }))
    }

    fn board_time(&self, cx: &mut Context<Self>) -> Div {
        let wide = self.viewport_size.width >= px(CLOSE_WIDTH);
        let ends = self.board_range_ends().filter(|_| wide);
        let picker = self
            .time_picker()
            .h(px(CONTROL_HEIGHT))
            .when(wide, |picker| picker.min_w(px(RANGE_WIDTH_MIN)))
            .px(px(self.bar_padding()))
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
            .children(ends.map(|ends| div().ml_auto().text_color(rgb(ink::LABEL)).child(ends)));
        let ranges = self.board_ranges(cx);
        let follow = self.board_follow(cx);

        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.0))
            // They look like an undo and a redo, so they stand here only once there is one to do,
            // and never while the user arranges the page. The controls past them hold still.
            .children(
                [Move::Back, Move::Forward]
                    .into_iter()
                    .filter(|step| self.edit().is_none() && self.time_move_leads(*step))
                    .map(|step| self.board_move(step, cx)),
            )
            .child(self.board_move(Move::Earlier, cx))
            .child(div().relative().child(picker).children(ranges))
            .child(self.board_move(Move::Later, cx))
            .child(self.board_move(Move::Wider, cx))
            .child(follow)
            .child(self.bar_rule())
    }

    /// Whether the window is so narrow that the bar's controls stand as close as they may.
    fn bar_close(&self) -> bool {
        self.viewport_size.width < px(CLOSER_WIDTH)
    }

    /// The room either side of what a control says.
    fn bar_padding(&self) -> f32 {
        if self.bar_close() { 6.0 } else { 10.0 }
    }

    /// The line between two groups of the bar's controls.
    fn bar_rule(&self) -> Div {
        let margin = if self.bar_close() { 3.0 } else { 6.0 };
        let rule = div().w(px(1.0)).h(px(18.0)).mx(px(margin));
        rule.flex_shrink_0().bg(rgb(ink::EDGE))
    }

    fn board_settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let wide = self.viewport_size.width >= px(CLOSE_WIDTH);
        control("board-settings", "Settings")
            .px(px(if wide { 10.0 } else { 6.0 }))
            .when(self.settings.open, |button| {
                button.bg(rgb(ink::MODULE)).text_color(rgb(ink::TEXT))
            })
            .on_click(cx.listener(|page, _, _, cx| {
                if page.settings.open {
                    page.leave_settings(cx);
                } else {
                    page.open_settings(cx);
                }
            }))
            .child(if wide {
                "Settings".into_any_element()
            } else {
                icon(Icon::Settings)
            })
    }

    /// What begins an edit of the dashboard shown, or ends the one under way, behind a rule that
    /// tells it from the tabs. Empty on a page nobody can arrange.
    fn board_edit(&self, cx: &Context<Self>) -> Div {
        let buttons = self.board_edit_buttons(cx);
        let edit = div().flex().flex_shrink_0().items_center().gap(px(4.0));
        if buttons.is_empty() {
            return edit;
        }
        edit.child(self.bar_rule()).children(buttons)
    }

    fn board_edit_buttons(&self, cx: &Context<Self>) -> Vec<Stateful<Div>> {
        if !self.edit_offered() {
            return Vec::new();
        }
        if self.edit().is_none() {
            let button = control("board-edit", "Edit").px(px(self.bar_padding()));
            let button = button.child("Edit");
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
        let status = self.status_at(SystemTime::now());
        let paused = self.displayed_pause();
        let label = if paused {
            "Go to latest reading"
        } else {
            "Pause"
        };
        let dot = if status == STATUS_LIVE {
            ink::LIVE
        } else {
            ink::LABEL
        };
        control("board-follow", label)
            .when(!self.bar_close(), |button| {
                button.min_w(px(FOLLOW_WIDTH_MIN))
            })
            .px(px(self.bar_padding()))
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

    /// The control that opens the list of ranges.
    fn time_picker(&self) -> gpui::Stateful<Div> {
        let trigger = Rc::clone(&self.native.time_picker_bounds);
        div()
            .id("time-range")
            .debug_selector(|| "time-range".into())
            .role(gpui::Role::Button)
            .aria_label("Time range and inspection")
            .aria_expanded(self.native.time_menu_open)
            .relative()
            .child(
                canvas(move |bounds, _, _| trigger.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .flex()
            .items_center()
            .focusable()
            .tab_stop(true)
    }

    pub(crate) fn toggle_time_menu(&mut self, cx: &mut Context<Self>) {
        let open = !self.native.time_menu_open;
        self.native.close_time_menu();
        if open {
            self.native.time_menu_open = true;
            self.prepare_time_navigation(cx);
        }
        cx.notify();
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
        let last = window.first + window.span - 1;
        let last_named = (!self.following_live_charts()).then_some(last);
        Some(board_stretch_text(window, last_named))
    }
}

/// The ends of `window`, the last being the second `last` or now where it is none. To the minute
/// it ends where that second does, so fifteen minutes read as fifteen.
pub(crate) fn board_stretch_text(window: TimeWindow, last: Option<u64>) -> String {
    let seconds = window.span <= SECONDS_SPAN_MAX;
    let today = today_or(window.first + window.span - 1);
    let end = last.map(|last| if seconds { last } else { last + 1 });
    crate::chart_axes::stretch_text(window.first, end, today, seconds)
}

/// The clock's second, or `last` under a clock set before 1970, which has no day.
pub(crate) fn today_or(last: u64) -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(last, |now| now.as_secs())
}

/// The times `span`, the wall seconds a reading is a mean over, starts and ends at, to the second
/// where it does not begin and end with a minute.
pub(crate) fn board_span_text(span: &std::ops::Range<u64>) -> String {
    let minutes = span.start.is_multiple_of(60) && span.end.is_multiple_of(60);
    let seconds = !minutes && span.end - span.start <= SECONDS_SPAN_MAX;
    crate::chart_axes::stretch_text(span.start, Some(span.end), today_or(span.end), seconds)
}

/// Moves the window by a press on its bar, or zooms it by a double one, as macOS does.
fn move_window(event: &gpui::MouseDownEvent, window: &mut gpui::Window, _: &mut gpui::App) {
    if event.click_count == 2 {
        window.titlebar_double_click();
    } else {
        window.start_window_move();
    }
}

/// A stretch of the bar that moves the window.
fn window_handle() -> Div {
    div().h_full().on_mouse_down(MouseButton::Left, move_window)
}

/// Fades a tab toward the end of the bar at `angle` that cuts it, so it reads as one to scroll to.
fn tabs_fade(selector: &'static str, angle: f32) -> Div {
    let window: gpui::Hsla = rgb(ink::WINDOW).into();
    div()
        .debug_selector(move || selector.into())
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(TABS_FADE_WIDTH))
        .bg(gpui::linear_gradient(
            angle,
            gpui::linear_color_stop(window.opacity(0.0), 0.0),
            gpui::linear_color_stop(window, 1.0),
        ))
}

fn tab(route: &str, label: &'static str) -> Stateful<Div> {
    control(format!("board-tab-{route}"), label)
        .flex_shrink_0()
        .text_size(px(13.0))
        .whitespace_nowrap()
        .child(label)
}

fn control(id: impl Into<SharedString>, label: &'static str) -> Stateful<Div> {
    control_still(id, label).hover(|style| style.bg(rgb(ink::RAISED)))
}

/// A control whose look under the pointer is its caller's to give.
fn control_still(id: impl Into<SharedString>, label: &'static str) -> Stateful<Div> {
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(px(CONTROL_HEIGHT))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .focusable()
        .tab_stop(true)
        .focus_visible(charts::focus_ring)
}
