use gpui::{
    AnyElement, Context, Div, IntoElement, MouseButton, PathBuilder, Pixels, Point, canvas,
    deferred, div, point, prelude::*, px, rgb,
};
use std::rc::Rc;

use crate::charts::{self, BLUE, GREEN, MUTED, PANEL, TEXT};
use crate::live_dashboard::{LiveDashboard, NAVIGATION};
use crate::live_routes::ROUTES;
use crate::live_source_mode::SourceMode;

/// The window bar's height, which also places the macOS window buttons inside it.
pub const BRAND_HEIGHT: f32 = 48.0;
pub(crate) const SIDEBAR_WIDTH: f32 = 164.0;

#[path = "live_board_bar.rs"]
pub(crate) mod board_bar;
#[path = "live_board_ranges.rs"]
mod board_ranges;

const SELECTED: u32 = 0x0057_94f2;
const RAISED: u32 = 0x002c_2f35;
const ICON_SIZE: f32 = 16.0;

/// The prototype's subtitle under each page title. The Computer page's subtitle names the Mac it
/// describes by where its readings come from.
#[must_use]
pub fn route_subtitle(route: &str, source: SourceMode) -> &'static str {
    match (route, source) {
        ("overview", _) => "System behavior, resource pressure and the apps behind it.",
        ("cpu", _) => "Activity by cluster and core, frequency and scheduling demand.",
        ("apps", _) => "Follow an app across CPU, memory, disk I/O and energy.",
        ("gpu", _) => "Busy time, memory and measured component power.",
        ("memory", _) => "Separate memory quantity, pressure, compression and paging.",
        ("energy", _) => "Whole-machine power, process energy, cooling and thermal state.",
        ("storage", _) => "Throughput, operations and reported mean I/O time.",
        ("network", _) => "Machine traffic, packets and errors.",
        ("battery", _) => "Charge, power flow, health and cycle count.",
        ("computer", SourceMode::Live) => "Hardware and system information for this Mac.",
        ("computer", SourceMode::Recorded) => {
            "Hardware and system information for the Mac that recorded the readings."
        }
        ("self", _) => "Recording integrity, collection cost and Flightdeck pipeline diagnostics.",
        _ => "",
    }
}

/// The note at the right of the window bar, which names where the readings come from. The
/// prototype's wording describes a captured file, so it is not used for a live collector.
fn chrome_note(route: &str, source: SourceMode) -> &'static str {
    match (route, source) {
        ("computer", SourceMode::Live) => "Live system information",
        ("computer", SourceMode::Recorded) => "Saved system information",
        ("self", SourceMode::Live) => "Live Flightdeck diagnostics",
        ("self", SourceMode::Recorded) => "Saved Flightdeck diagnostics",
        (_, SourceMode::Live) => "Live data from the collector",
        (_, SourceMode::Recorded) => "Saved recording",
    }
}

pub(crate) fn reading_age(age: std::time::Duration) -> String {
    match age.as_secs() {
        0 => "<1 s ago".into(),
        seconds @ 1..60 => format!("{seconds} s ago"),
        seconds => format!("{} min ago", seconds / 60),
    }
}

impl LiveDashboard {
    /// The colour of the dot beside the source pill: green where the page follows the newest
    /// reading with one in hand, and muted otherwise.
    pub(crate) fn source_pill_dot(&self) -> u32 {
        if !self.displayed_pause() && self.newest_reading_in_hand() {
            return GREEN;
        }
        MUTED
    }

    /// Whether the page holds a reading of the newest second it follows, one the files read.
    fn newest_reading_in_hand(&self) -> bool {
        self.files_anchor().is_some()
    }

    /// The window bar, which holds the macOS window buttons and moves the window when dragged.
    pub fn brandbar(&self) -> impl IntoElement {
        let source = chrome_note(&self.request.route, self.source());

        div()
            .id("window-bar")
            .h(px(BRAND_HEIGHT))
            .flex_shrink_0()
            .pl(px(81.0))
            .pr(px(18.0))
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(charts::alpha(TEXT, 0.12))
            .on_mouse_down(MouseButton::Left, move_window)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Flightdeck"),
            )
            .children((!self.settings.open).then(|| {
                div()
                    .debug_selector(|| format!("source-sidebar:{source}"))
                    .text_size(px(11.0))
                    .text_color(rgb(MUTED))
                    .child(source)
            }))
    }

    pub fn navigation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut routes = div()
            .id("navigation-routes")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(3.0));
        for (index, group) in NAVIGATION.iter().enumerate() {
            if index > 0 {
                routes = routes.child(div().h(px(1.0)).m(px(12.0)).bg(charts::alpha(TEXT, 0.12)));
            }
            for route in *group {
                routes = routes.child(self.navigation_item(route, cx));
            }
        }
        div()
            .flex()
            .flex_col()
            .w(px(SIDEBAR_WIDTH))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .px(px(12.0))
            .py(px(20.0))
            .gap(px(3.0))
            .border_r_1()
            .border_color(charts::alpha(TEXT, 0.12))
            .child(routes)
            .child(self.navigation_settings(cx))
    }

    fn navigation_item(&self, route: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let title = route_title(route);
        let selected = if self.settings.open {
            false
        } else {
            self.request.route == route
        };

        div()
            .id(route)
            .debug_selector(move || format!("navigation:{route}"))
            .accessibility_id(format!("flightdeck.navigation.{route}"))
            .role(gpui::Role::Button)
            .aria_label(title)
            .aria_selected(selected)
            .flex()
            .items_center()
            .min_h(px(44.0))
            .px(px(12.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .when(selected, |item| {
                item.bg(charts::alpha(SELECTED, 0.15)).text_color(rgb(BLUE))
            })
            .when(!selected, |item| item.hover(|style| style.bg(rgb(RAISED))))
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(route, cx)))
            .child(title)
    }

    fn navigation_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings")
            .debug_selector(|| "navigation:settings".into())
            .accessibility_id("flightdeck.navigation.settings")
            .flex_shrink_0()
            .role(gpui::Role::Button)
            .aria_label("Settings")
            .aria_selected(self.settings.open)
            .flex()
            .items_center()
            .min_h(px(44.0))
            .px(px(12.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .when(self.settings.open, |item| {
                item.bg(charts::alpha(SELECTED, 0.15)).text_color(rgb(BLUE))
            })
            .when(!self.settings.open, |item| {
                item.hover(|style| style.bg(rgb(RAISED)))
            })
            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)))
            .child("Settings")
    }

    pub fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let route = self.request.route.as_str();
        // The files hold what the recording process spent, not the collector's diagnostics.
        let subtitle = if route == "self" {
            "What the recording process costs."
        } else {
            route_subtitle(route, self.source())
        };
        let header = div().px(px(24.0)).pt(px(24.0)).pb(px(8.0)).child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.0))
                .justify_between()
                .items_start()
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .child(
                            div()
                                .debug_selector(|| "reading-title".into())
                                .text_size(px(23.0))
                                .line_height(px(30.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(route_title(route)),
                        )
                        .child(
                            div()
                                .debug_selector(|| format!("page-subtitle:{subtitle}"))
                                .mt(px(3.0))
                                .text_color(rgb(MUTED))
                                .child(subtitle),
                        ),
                )
                .child(self.header_controls(cx)),
        );
        // The line spans the header under the controls, so how it wraps depends on the page's
        // width alone and not on the controls, whose width changes as the first reading lands.
        let header = header.children(crate::live_unrecorded::unrecorded_line(route).map(|line| {
            div()
                .debug_selector(|| format!("unrecorded:{line}"))
                .mt(px(3.0))
                .text_color(rgb(MUTED))
                .child(line)
        }));
        self.header_geometry(header)
    }

    fn header_geometry(&self, header: Div) -> impl IntoElement {
        let height = self
            .preview
            .as_ref()
            .and_then(|preview| preview.header_height);
        let measured = Rc::clone(&self.header_height);
        header
            .id("reading-header")
            .relative()
            .when_some(height, |header, height| {
                header.h(height).overflow_y_scroll()
            })
            .child(
                canvas(
                    move |bounds, _, _| measured.set(bounds.size.height),
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    fn header_controls(&self, cx: &mut Context<Self>) -> Div {
        let controls = div()
            .debug_selector(|| "reading-controls".into())
            .relative()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .min_h(px(44.0))
            .min_w_0()
            .max_w_full()
            .child(self.source_pill());

        // Computer shows no recorded second, so the prototype gives it no time selection.
        if self.request.route == "computer" {
            return controls;
        }
        let latest = self.latest_button(cx).into_any_element();
        controls.child(self.time_controls(self.range_buttons(latest, cx).into_any_element(), cx))
    }

    /// Returns to the latest reading, and is disabled while the charts already follow it.
    fn latest_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // A failed or pending pin can still be cancelled. Once cancelled,
        // another click must not pause while the live result is loading.
        let paused = self.request.second.is_some();
        let label = self.source().following_label(true);
        icon_button("Go to latest reading", Icon::Latest, !paused).when(paused, |button| {
            button
                .debug_selector(move || format!("source-follow:{label}"))
                .on_click(cx.listener(|this, _, _, cx| this.pause(cx)))
        })
    }

    /// What the window shows of its source, which is drawn again when it changes. A board's bar
    /// shows no age, and one here would draw the whole board again each second.
    pub(crate) fn source_status_at(&self, now: std::time::SystemTime) -> (String, Option<String>) {
        let status = self.status_at(now);
        let aged = self.chart_hover.is_none() && !self.board_shown();
        let age = match status.as_str() {
            "Live" | "Waiting" if aged => self.latest_age(now),
            _ => None,
        };
        let label = age.map(reading_age);
        (status, label)
    }

    fn source_pill(&self) -> impl IntoElement {
        let (status, age) = self.source_status_at(std::time::SystemTime::now());
        let dot = self.source_pill_dot();

        div()
            .debug_selector(|| format!("source-status:{status}"))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .text_size(px(11.0))
            .text_color(rgb(MUTED))
            .child(div().size(px(6.0)).rounded_full().bg(rgb(dot)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(50.0))
                    .child(status.clone())
                    .children(age),
            )
    }

    /// The prototype's range picker and go-to-latest button. The picker opens a menu that also
    /// holds the native inspection and recording controls the prototype has no room for.
    fn time_controls(&self, trailing: AnyElement, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self
            .time_picker()
            .min_w_0()
            .gap(px(8.0))
            .min_h(px(44.0))
            .px(px(12.0))
            .rounded(px(5.0))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(charts::alpha(TEXT, 0.12))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(RAISED)))
            .on_click(cx.listener(|page, _, _, cx| page.toggle_time_menu(cx)))
            .child(icon(Icon::Calendar))
            .child(div().min_w_0().child(self.range_label()))
            .child(icon(Icon::Chevron));

        div()
            .relative()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .max_w_full()
            .child(picker)
            .child(trailing)
            .children(
                self.native
                    .time_menu_open
                    .then(|| self.time_menu(cx).into_any_element()),
            )
    }

    /// The control that opens the time menu, for its page to dress.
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
        if self.native.time_menu_open {
            self.native.close_time_menu();
        } else {
            self.native.time_menu_open = true;
            self.prepare_time_navigation(cx);
        }
        cx.notify();
    }

    fn time_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // The controls wrap below the title in a narrow window.
        let top = self.native.time_picker_bounds.get().bottom() + px(8.0);
        let menu = div()
            .id("time-menu")
            .debug_selector(|| "time-menu".into())
            .occlude()
            .w(px(320.0))
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .rounded(px(7.0))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(charts::alpha(TEXT, 0.12))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                // The picker toggles on click. Closing here would reopen it on release.
                if this
                    .native
                    .time_picker_bounds
                    .get()
                    .contains(&event.position)
                {
                    return;
                }
                this.native.close_time_menu();
                cx.notify();
            }))
            .max_h((self.viewport_size.height - top - px(12.0)).max(px(100.0)))
            .overflow_y_scroll()
            .child(menu_heading("Quick ranges"))
            .child(self.range_choices(cx).flex_none())
            .children(self.time_navigation(cx).map(gpui::Styled::flex_none))
            .child(self.time_menu_range())
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(11.0))
                    .line_height(px(16.5))
                    .text_color(rgb(MUTED))
                    .child(if self.files_read_spans() {
                        "Drag to zoom. Use the arrow keys to step between summaries. \
                         Pin a time to inspect the recorded second."
                    } else {
                        "Drag to compare readings. Shift-drag to zoom. Hover or \
                         use the arrow keys to inspect a second. Click or press Return to \
                         pin it across pages. Use the latest reading button to follow Live."
                    }),
            );

        deferred(
            div()
                .absolute()
                .top(gpui::relative(1.0))
                .mt(px(8.0))
                .right(px(48.0))
                .child(menu),
        )
        .with_priority(1)
    }

    fn time_menu_range(&self) -> impl IntoElement {
        let second = self.shown_second();
        let view = self.view_window();
        let entry = |label: &'static str, value: String| {
            div()
                .flex()
                .justify_between()
                .gap(px(12.0))
                .child(div().text_color(rgb(MUTED)).child(label))
                .child(value)
        };
        let clock = |second: Option<u64>| {
            second.map_or_else(
                || "Unavailable".into(),
                |second| {
                    let time = crate::chart_axes::clock(second, true);
                    if self.range_reach_seconds() > crate::time_range::LOADED_SECONDS {
                        format!("{} {time}", crate::chart_axes::date_with_zone(second))
                    } else {
                        time
                    }
                },
            )
        };
        let date = second.map_or_else(|| "Unavailable".into(), crate::chart_axes::date_with_zone);

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(8.0))
            .mt(px(4.0))
            .pt(px(12.0))
            .border_t_1()
            .border_color(charts::alpha(TEXT, 0.12))
            .text_size(px(12.0))
            .line_height(px(18.0))
            .child(entry("From", clock(view.map(|window| window.first))))
            .child(entry(
                "To",
                clock(view.map(|window| window.first + window.span - 1)),
            ))
            .child(entry("Date", date))
    }
}

/// Moves the window by a press on its bar, or zooms it by a double one, as macOS does.
fn move_window(event: &gpui::MouseDownEvent, window: &mut gpui::Window, _: &mut gpui::App) {
    if event.click_count == 2 {
        window.titlebar_double_click();
    } else {
        window.start_window_move();
    }
}

fn route_title(route: &str) -> &'static str {
    ROUTES
        .iter()
        .find(|(candidate, _)| *candidate == route)
        .map_or("Flightdeck", |(_, title)| *title)
}

fn menu_heading(label: &'static str) -> impl IntoElement {
    div()
        .px(px(8.0))
        .pt(px(4.0))
        .text_size(px(12.0))
        .text_color(rgb(MUTED))
        .child(label)
}

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Back,
    Calendar,
    Chevron,
    Earlier,
    Follow,
    Forward,
    Later,
    Latest,
    Pause,
    Settings,
    ZoomOut,
}

/// The prototype's select control: the choice made, and the arrow of a menu, in a box of the
/// given width.
pub(crate) fn select(label: &str, width: f32) -> gpui::Stateful<Div> {
    div()
        .id(gpui::SharedString::from(label.to_owned()))
        .role(gpui::Role::Button)
        .aria_label(label.to_owned())
        .flex()
        .items_center()
        .justify_between()
        .w(px(width))
        .h(px(44.0))
        .px(px(12.0))
        .rounded(px(5.0))
        .bg(rgb(RAISED))
        .border_1()
        .border_color(charts::alpha(TEXT, 0.12))
        .text_size(px(13.0))
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus(crate::charts::focus_ring)
        .child(div().truncate().child(label.to_owned()))
        .child(icon(Icon::Chevron))
}

fn icon_button(label: &'static str, shape: Icon, disabled: bool) -> gpui::Stateful<Div> {
    div()
        .id(label)
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .size(px(44.0))
        .rounded(px(5.0))
        .bg(rgb(PANEL))
        .border_1()
        .border_color(charts::alpha(TEXT, 0.12))
        .when(disabled, |button| button.opacity(0.4))
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|style| style.bg(rgb(RAISED)))
        })
        .child(icon(shape))
}

/// Draws the prototype's 16-pixel stroked icons, whose paths are given on a 24-unit grid.
pub(crate) fn icon(shape: Icon) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let unit = bounds.size.width / 24.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut path = PathBuilder::stroke(px(1.5));
            match shape {
                Icon::Back => icon_turn(&mut path, at, unit),
                Icon::Forward => icon_turn(&mut path, |x, y| at(24.0 - x, y), -unit),
                Icon::Earlier => {
                    icon_line(&mut path, [at(14.5, 6.5), at(9.0, 12.0), at(14.5, 17.5)]);
                }
                Icon::Later => icon_line(&mut path, [at(9.5, 6.5), at(15.0, 12.0), at(9.5, 17.5)]),
                Icon::Calendar => icon_calendar(&mut path, at),
                Icon::Chevron => {
                    path.move_to(at(7.0, 10.0));
                    path.line_to(at(12.0, 15.0));
                    path.line_to(at(17.0, 10.0));
                }
                Icon::Follow => {
                    path.add_polygon(&[at(8.0, 5.0), at(19.0, 12.0), at(8.0, 19.0)], true);
                }
                Icon::Pause => {
                    for x in [9.0, 15.0] {
                        path.move_to(at(x, 6.0));
                        path.line_to(at(x, 18.0));
                    }
                }
                Icon::Settings => icon_settings(&mut path, at, unit),
                Icon::ZoomOut => icon_zoom_out(&mut path, at, unit),
                Icon::Latest => icon_latest(&mut path, at, unit),
            }
            match path.build() {
                Ok(path) => window.paint_path(path, rgb(TEXT)),
                Err(error) => eprintln!("icon path: {error}"),
            }
        },
    )
    .size(px(ICON_SIZE))
    .flex_shrink_0()
    .into_any_element()
}

fn icon_line(path: &mut PathBuilder, points: [Point<Pixels>; 3]) {
    path.move_to(points[0]);
    path.line_to(points[1]);
    path.line_to(points[2]);
}

/// An arrow that turns back to the left, or to the right where `unit` is negative and `at`
/// mirrors.
fn icon_turn(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    icon_line(path, [at(9.0, 4.5), at(4.5, 9.0), at(9.0, 13.5)]);
    path.move_to(at(5.0, 9.0));
    path.line_to(at(15.0, 9.0));
    let radii = point(unit.abs() * 4.5, unit.abs() * 4.5);
    path.arc_to(radii, px(0.0), false, unit > px(0.0), at(15.0, 18.0));
    path.line_to(at(10.5, 18.0));
}

fn icon_calendar(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>) {
    path.add_polygon(
        &[at(3.0, 5.0), at(21.0, 5.0), at(21.0, 21.0), at(3.0, 21.0)],
        true,
    );
    for (start, end) in [
        ((16.0, 3.0), (16.0, 7.0)),
        ((8.0, 3.0), (8.0, 7.0)),
        ((3.0, 11.0), (21.0, 11.0)),
    ] {
        path.move_to(at(start.0, start.1));
        path.line_to(at(end.0, end.1));
    }
}

/// Two sliders, the knob of the upper at its right and of the lower at its left.
fn icon_settings(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    let radii = point(unit * 2.5, unit * 2.5);
    for (row, knob) in [(8.0, 15.5), (16.0, 8.5)] {
        path.move_to(at(3.5, row));
        path.line_to(at(knob - 2.5, row));
        path.arc_to(radii, px(0.0), false, true, at(knob + 2.5, row));
        path.arc_to(radii, px(0.0), false, true, at(knob - 2.5, row));
        path.move_to(at(knob + 2.5, row));
        path.line_to(at(20.5, row));
    }
}

/// A magnifying glass of radius 7 holding a minus.
fn icon_zoom_out(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    let radii = gpui::point(unit * 7.0, unit * 7.0);
    path.move_to(at(3.0, 10.0));
    path.arc_to(radii, px(0.0), false, true, at(17.0, 10.0));
    path.arc_to(radii, px(0.0), false, true, at(3.0, 10.0));
    for (start, end) in [((15.0, 15.0), (21.0, 21.0)), ((7.0, 10.0), (13.0, 10.0))] {
        path.move_to(at(start.0, start.1));
        path.line_to(at(end.0, end.1));
    }
}

/// A counter-clockwise arrow: most of a circle of radius 9 ending in an arrowhead at its start.
fn icon_latest(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    path.move_to(at(3.0, 11.0));
    path.arc_to(
        gpui::point(unit * 9.0, unit * 9.0),
        px(0.0),
        true,
        true,
        at(5.4, 18.0),
    );
    path.move_to(at(3.0, 4.0));
    path.line_to(at(3.0, 11.0));
    path.line_to(at(10.0, 11.0));
}
