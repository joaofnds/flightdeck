//! The window's bar: the dashboards at the left and time at the right, so the modules get the
//! rest of the window.

use std::rc::Rc;
use std::time::SystemTime;

use gpui::{
    Context, Div, IntoElement, MouseButton, ScrollHandle, SharedString, Stateful, Window, canvas,
    div, prelude::*, px, rgb,
};

use crate::chart_axes::{TO_SECOND_MAX, TimeWindow, clock, other_day, span_text, stretch_text};
use crate::charts;
use crate::live_bar_control::BarControl;
use crate::live_board::ink;
use crate::live_board_table::BoardState;
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::{Ending, LiveDashboard, Move, STATUS_LIVE};
use crate::live_dashboards::{pages, tab_place};
use crate::live_icons::{Icon, icon};
use crate::live_purpose::view::Explained;
use crate::time_range::Range;

pub(crate) const HEIGHT: f32 = 46.0;
const CONTROL_HEIGHT: f32 = 28.0;
/// The room the macOS window buttons take.
const WINDOW_BUTTONS_WIDTH: f32 = 84.0;
/// How much of a tab the bar cuts fades out.
const TABS_FADE_WIDTH: f32 = 24.0;
/// The least room between the tabs and the controls after them.
const TABS_GAP: f32 = 4.0;
const RANGE_WIDTH_MIN: f32 = 236.0;
/// Holds the longest usual name of a range that stands without its dates.
const RANGE_NAME_WIDTH_MIN: f32 = 132.0;
/// Holds its longest usual word, so a pause moves nothing beside it.
const FOLLOW_WIDTH_MIN: f32 = 112.0;
/// The window's width under which the tabs stand a little closer, so they fit beside a range with
/// its dates.
const SNUG_WIDTH: f32 = 1450.0;
/// The window's width under which the tabs stand closer, the range gives its name alone and
/// Settings its icon, so the tabs still fit beside the time.
const CLOSE_WIDTH: f32 = 1380.0;
/// The window's width under which every control stands closer still.
const CLOSER_WIDTH: f32 = 1240.0;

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
            .child(window_handle().w(px(WINDOW_BUTTONS_WIDTH)).flex_shrink_0())
            .child(self.board_tabs(cx))
            // Beside the page it arranges, where no change of the range moves it.
            .children(self.board_shown().then(|| self.board_edit(cx)))
            .child(window_handle().flex_1().min_w(px(TABS_GAP)))
            .children(self.board_shown().then(|| self.board_time(cx)))
            .child(self.board_settings(cx))
    }

    /// The tabs of the pages, which scroll under each other where the window is too narrow, and
    /// fade out at the end more of them stand past.
    fn board_tabs(&self, cx: &mut Context<Self>) -> Div {
        div()
            .relative()
            .flex()
            .min_w_0()
            .child(self.board_tabs_listed(cx))
            .child(tabs_kept_in_sight(&self.board, &self.request.route))
            .child(tabs_fades(self.board.tabs.clone()))
    }

    fn board_tabs_listed(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let padding = match self.viewport_size.width {
            _ if self.bar_close() => 5.0,
            width if width < px(CLOSE_WIDTH) => 6.0,
            width if width < px(SNUG_WIDTH) => 7.0,
            _ => 10.0,
        };
        div()
            .id("board-tabs")
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.board.tabs)
            .flex()
            .gap(px(2.0))
            .children(pages().map(|(label, route)| {
                let tab = tab(route, label).px(px(padding));
                // Settings and the processes stand over a dashboard, whose tab then leads back.
                if route == self.request.route && !self.settings.open {
                    return tab
                        .aria_selected(true)
                        // Its weight stays, since a wider name would move every tab after it.
                        .bg(rgb(ink::RAISED))
                        .text_color(rgb(ink::TEXT))
                        .when(self.inspecting_processes(), |tab| {
                            tab.lit(Ground::Raised).on_click(
                                cx.listener(|page, _, window, cx| page.process_back(window, cx)),
                            )
                        });
                }
                tab.text_color(rgb(ink::LABEL))
                    .lit_words(Ground::Window)
                    .on_hover(cx.listener(move |page, over: &bool, _, cx| {
                        if *over {
                            page.files_ahead(route, cx);
                        } else {
                            page.files_ahead_let_go();
                        }
                    }))
                    // The press itself turns the page, as it does on the tabs of Safari and Finder.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |page, _, _, cx| page.tab_turn_to(route, cx)),
                    )
                    .on_click(cx.listener(move |page, _, _, cx| page.tab_turn_to(route, cx)))
            }))
    }

    /// Turns to the page `route` as its tab does, from the processes that lie over it too.
    pub(crate) fn page_open(&mut self, route: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspecting_processes() && !self.settings.open && self.request.route == route {
            self.process_back(window, cx);
        } else {
            self.tab_turn_to(route, cx);
        }
    }

    /// Turns to the page `route`, which the click a press ends in finds shown.
    fn tab_turn_to(&mut self, route: &str, cx: &mut Context<Self>) {
        if self.request.route != route || self.settings.open {
            self.navigate(route, cx);
        }
    }

    fn board_time(&self, cx: &mut Context<Self>) -> Div {
        let wide = self.viewport_size.width >= px(CLOSE_WIDTH);
        let steps = [Move::Back, Move::Forward]
            .into_iter()
            .filter(|step| self.edit().is_none() && self.time_move_leads(*step))
            .filter(|_| self.board_follows_range());
        let steps: Vec<_> = steps.map(|step| self.board_move(step, cx)).collect();
        // A second step takes the room of the dates in a window the tabs fill.
        let dated = steps.len() < 2 || self.viewport_size.width >= px(SNUG_WIDTH);
        let ends = self.board_range_ends().filter(|_| wide && dated);
        let picker = self
            .time_picker()
            .h(px(CONTROL_HEIGHT))
            .map(|picker| match (wide, self.bar_close()) {
                (true, _) => picker.min_w(px(RANGE_WIDTH_MIN)),
                (false, false) => picker.min_w(px(RANGE_NAME_WIDTH_MIN)),
                (false, true) => picker,
            })
            .px(px(self.bar_padding()))
            .gap(px(10.0))
            .rounded(px(6.0))
            .bg(rgb(ink::MODULE))
            .lit(Ground::Module)
            .on_click(cx.listener(|page, _, window, cx| page.board_ranges_toggle(window, cx)))
            .explained_control(BarControl::Range, cx.weak_entity())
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
            .children(steps)
            .when(self.board_follows_range(), |time| {
                time.child(self.board_move(Move::Earlier, cx))
                    .child(div().relative().child(picker).children(ranges))
                    .child(self.board_move(Move::Later, cx))
                    .child(self.board_move(Move::Wider, cx))
            })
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
        let name = self.bar_control_name(BarControl::Settings);
        control_still("board-settings", name)
            .explained_control(BarControl::Settings, cx.weak_entity())
            .px(px(if wide { 10.0 } else { 6.0 }))
            .map(|button| {
                if self.settings.open {
                    let button = button.bg(rgb(ink::RAISED)).text_color(rgb(ink::TEXT));
                    button.lit(Ground::Raised)
                } else {
                    button.lit_words(Ground::Window)
                }
            })
            .on_click(cx.listener(|page, _, _, cx| {
                if page.settings.open {
                    page.leave_settings(cx);
                } else {
                    page.open_settings(cx);
                }
            }))
            .child(if wide {
                name.into_any_element()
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
            let name = self.bar_control_name(BarControl::Edit);
            let button = control("board-edit", name)
                .px(px(self.bar_padding()))
                .explained_control(BarControl::Edit, cx.weak_entity())
                .on_click(cx.listener(|page, _, _, cx| page.edit_begin(cx)));
            // A window too narrow to arrange a page in leaves its room to the tabs.
            return Vec::from_iter(self.edit_allowed().then(|| button.child(name)));
        }
        let end = |ending| {
            cx.listener(move |page: &mut Self, _: &gpui::ClickEvent, _, cx| {
                page.edit_finish(ending);
                cx.notify();
            })
        };
        let done = self.bar_control_name(BarControl::EditDone);
        vec![
            control("board-edit-cancel", "Cancel")
                .px(px(10.0))
                .on_click(end(Ending::Cancel))
                .child("Cancel"),
            control_still("board-edit-done", done)
                .px(px(12.0))
                .bg(rgb(ink::TEXT))
                .hover(|style| style.bg(rgb(ink::VALUE)))
                .active(|style| style.bg(rgb(ink::LABEL)))
                .text_color(rgb(ink::WINDOW))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .explained_control(BarControl::EditDone, cx.weak_entity())
                .on_click(end(Ending::Done))
                .child(done),
        ]
    }

    /// The square button of one move, faint and out of the keyboard's way where it leads nowhere.
    fn board_move(&self, step: Move, cx: &Context<Self>) -> Stateful<Div> {
        let (id, shape) = match step {
            Move::Back => ("board-back", Icon::Back),
            Move::Forward => ("board-forward", Icon::Forward),
            Move::Earlier => ("board-earlier", Icon::Earlier),
            Move::Later => ("board-later", Icon::Later),
            Move::Wider => ("board-widen", Icon::ZoomOut),
            Move::Narrower => unreachable!("a drag on a chart zooms in"),
        };
        let named = BarControl::Time(step);
        let button = control(id, self.bar_control_name(named))
            .w(px(CONTROL_HEIGHT))
            .justify_center()
            .explained_control(named, cx.weak_entity())
            .child(icon(shape));
        if !self.time_move_leads(step) {
            return button.tab_stop(false).opacity(0.35);
        }
        button.on_click(cx.listener(move |page, _, _, cx| page.time_move(step, cx)))
    }

    /// Whether the charts follow the newest second, which a press starts or stops.
    fn board_follow(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let status = self.status_at(SystemTime::now());
        let paused = self.request.second.is_some();
        let dot = if status == STATUS_LIVE {
            ink::LIVE
        } else {
            ink::LABEL
        };
        control_still("board-follow", self.bar_control_name(BarControl::Follow))
            .explained_control(BarControl::Follow, cx.weak_entity())
            .when(!self.bar_close(), |button| {
                button.min_w(px(FOLLOW_WIDTH_MIN))
            })
            .px(px(self.bar_padding()))
            .gap(px(7.0))
            .map(|button| {
                if paused {
                    button.bg(rgb(ink::RAISED)).lit(Ground::Raised)
                } else {
                    button.lit(Ground::Window)
                }
            })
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
            .aria_label(format!("Time range: {}", self.board_range_label()))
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
            .focus_visible(charts::focus_ring)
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

    /// The range the user asked for last, which the charts still lack while a long read goes on. A
    /// bar that named the range before it would read as a press that did nothing.
    pub(crate) fn board_range_label(&self) -> String {
        if let Some(stretch) = self.strip_stretch() {
            return board_span_text(&stretch.seconds());
        }
        let Some(anchor) = self.range_anchor().filter(|_| !self.shows_everything()) else {
            return self.range_label();
        };
        let range = self.laid_range();
        let today = today_or(anchor.context_last);
        if self.request.second.is_some() {
            return range.length_label(&anchor, today);
        }
        range.label(&anchor, today)
    }

    /// The ends of the range beside its name, none where its name already gives them.
    fn board_range_ends(&self) -> Option<String> {
        if self.strip_stretch().is_some() || matches!(self.laid_range(), Range::Between { .. }) {
            return None;
        }
        let follows = self.live_followed();
        Some(range_text(self.asked_window()?, follows))
    }

    /// The times the charts start and end at, the end being now where they follow the Mac.
    pub(crate) fn board_range_text(&self) -> Option<String> {
        Some(range_text(
            self.view_window()?,
            self.following_live_charts(),
        ))
    }
}

/// The times `window` starts and ends at, the end being now where it `follows` the Mac.
fn range_text(window: TimeWindow, follows: bool) -> String {
    if !follows {
        return board_span_text(&window.seconds());
    }
    // The seconds stay when the start of a range that moves passes a whole minute.
    let to_second = window.span <= TO_SECOND_MAX;
    let today = today_or(window.first + window.span - 1);
    stretch_text(window.first, None, today, to_second)
}

/// The clock's second, or `last` under a clock set before 1970, which has no day.
pub(crate) fn today_or(last: u64) -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(last, |now| now.as_secs())
}

/// A second of the day the times of a list are of where they name none, which it lists from wall
/// second `first` to `last`: their own where they are all of one, since the page names it beside
/// them, and today where they cross midnight.
pub(crate) fn day_unnamed(first: u64, last: u64) -> u64 {
    if other_day(first, last).is_some() {
        today_or(last)
    } else {
        last
    }
}

/// Wall second `second` as a sentence gives it, with its day where that is not today, as in
/// `13:05:09 on 28 Dec`.
pub(crate) fn clock_on_day(second: u64) -> String {
    let time = clock(second, true);
    match other_day(second, today_or(second)) {
        Some(day) => format!("{time} on {day}"),
        None => time,
    }
}

/// The times the wall seconds `span` start and end at.
pub(crate) fn board_span_text(span: &std::ops::Range<u64>) -> String {
    span_text(span, today_or(span.end))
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

/// Keeps the tab of the page `route` in sight as the room of the tabs changes with the window and
/// with the controls beside them.
fn tabs_kept_in_sight(board: &BoardState, route: &str) -> impl IntoElement + use<> {
    let tabs = board.tabs.clone();
    let room = Rc::clone(&board.tabs_room);
    let place = tab_place(route);
    canvas(
        move |bounds, window, _| {
            if room.replace(bounds.size.width) != bounds.size.width {
                // This frame has placed the tabs already, so the next one shows them moved.
                tab_show(&tabs, place);
                window.request_animation_frame();
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Scrolls `tabs` as little as shows the whole of the one at `place`, clear of the fades over its
/// neighbors. Nothing moves before the first frame has placed them.
pub(crate) fn tab_show(tabs: &ScrollHandle, place: usize) {
    let Some(tab) = tabs.bounds_for_item(place) else {
        return;
    };
    let room = tabs.bounds();
    let fade = px(TABS_FADE_WIDTH);
    // A room too narrow for both fades shows where the tab starts.
    let end = room.right() - fade - tab.right();
    let start = room.left() + fade - tab.left();
    let moved = tabs.offset().x.min(end).max(start);
    // The first tab and the last have no neighbor on one side, where the tabs end.
    let moved = moved.max(-tabs.max_offset().x).min(px(0.0));
    tabs.set_offset(gpui::point(moved, tabs.offset().y));
}

/// The fades over the ends that more of the `tabs` stand past, which only the frame that has placed
/// the tabs in the window's width can tell.
fn tabs_fades(tabs: ScrollHandle) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            // As numbers, since tabs scrolled back stand at minus zero, which Pixels count as less.
            let offset = f32::from(tabs.offset().x);
            let before = offset < 0.0;
            let after = offset + f32::from(tabs.max_offset().x) > 0.0;
            let mut fades = div()
                .relative()
                .size_full()
                .children(before.then(|| tabs_fade("tabs-fade-before", 270.0).left_0()))
                .children(after.then(|| tabs_fade("tabs-fade-after", 90.0).right_0()))
                .into_any_element();
            fades.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            fades
        },
        |_, mut fades, window, cx| fades.paint(window, cx),
    )
    .absolute()
    .inset_0()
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
    control_still(format!("board-tab-{route}"), label)
        .flex_shrink_0()
        .text_size(px(13.0))
        .whitespace_nowrap()
        .child(label)
}

fn control(id: impl Into<SharedString>, label: &'static str) -> Stateful<Div> {
    control_still(id, label).lit_words(Ground::Window)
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
