//! The module of what keeps coming back: a lane of time for each thing that does, with a bar for
//! each time it did in the color of the App that did most of it, or a lane for each App.
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, MouseMoveEvent, Pixels, SharedString, Size,
    Stateful, anchored, canvas, deferred, div, fill, point, prelude::*, px, rgb, size,
};
use num_traits::ToPrimitive;

use super::board_view::{board_notice, module_heading, swatch_area};
use super::edit_view::REMOVE_ROOM;
use crate::chart_axes::{
    TIME_LABEL_TOP, TimeWindow, clock_dated, day_name, paint_time_labels, span_text, stretch_text,
    tick_labels, tick_times, time_label_width, time_ticks,
};
use crate::charts;
use crate::charts::facts::share;
use crate::live_board::{MODULE_PADDING, ink, names_fit, text_width};
use crate::live_board_table::{rows_fade, scroll_keeps_wheel};
use crate::live_controls::{Ground, Lit, NameCut};
use crate::live_dashboard::{LaneOf, LiveDashboard, Pointed, Span, Told, days_before};
use crate::live_happened::{APP_NOT_RECORDED, length_text};
use crate::live_icons::{Icon, icon};
use crate::live_projection::{AppKeyed, app_name};
use crate::live_purpose::view::Explained;
use crate::live_repeats::{AppTimes, Kind, KindTimes, Repeats, Time, seconds_in};
use crate::live_request::app_key_bytes_hex;
use crate::live_simple::capitalized;
use crate::live_simple::flow::NOT_RECORDED;
use crate::live_week::Did;
use crate::live_words::{IN_ALL, IN_ALL_PRESSURE};

pub(crate) const REPEATS_TITLE: &str = "What keeps coming back";

const TOP: f32 = 34.0;
const AXIS_HEIGHT: f32 = 20.0;
const TEXT_SIZE: f32 = 12.0;
const LINE: f32 = 24.0;
const LANE_HEIGHT: f32 = 22.0;
/// A lane of one day of a week.
const DAY_HEIGHT: f32 = 12.0;
const DAY_GAP: f32 = 3.0;
const DAY_NAME_WIDTH: f32 = 50.0;
/// The narrowest a time is drawn, so that one of a minute in a day is found.
const BAR_WIDTH_MIN: f32 = 3.0;
/// How far from a bar the pointer still means it.
const BAR_REACH: f32 = 5.0;
/// How solid the other bars stay while one App's stand out.
const BAR_DIM: f32 = 0.16;
const CORNER: f32 = 3.0;
const ROW_PADDING: f32 = 8.0;
const APP_NAME_WIDTH: f32 = 212.0;
const APP_NAME_WIDTH_CLOSE: f32 = 132.0;
/// The module's width under which its names give way to its lanes.
const CLOSE: f32 = 760.0;
const COUNT_WIDTH: f32 = 48.0;
const LENGTH_WIDTH: f32 = 60.0;
const SWATCH_ROOM: f32 = 15.0;
/// The narrowest the key cuts a name to, about seventeen characters, such as `WebKit.WebContent`.
/// The Apps it has no room for are counted at its end, so it leaves one out before it cuts two to
/// names that read alike.
const KEY_NAME_WIDTH_MIN: f32 = 124.0;
const CHIP_PADDING: f32 = 4.0;
const CHIP_GAP: f32 = 8.0;
/// What a key counts after the Apps it names, those it has no room for and the times without one.
const OTHERS: &str = "others";
const UNKNOWN: &str = "not recorded";
const CARD_WIDTH: f32 = 288.0;
const CARD_GAP: f32 = 12.0;
/// The times listed under an open row. More than these are found by their bars.
const TIMES_MAX: usize = 60;
const WHEN_WIDTH: f32 = 100.0;
const LASTED_WIDTH: f32 = 56.0;
const WHO_WIDTH: f32 = 196.0;

/// Where the lanes stand across the module: the room left of them, that of the day's name with it,
/// and right of them.
#[derive(Clone, Copy)]
struct Room {
    left: f32,
    right: f32,
}

impl Room {
    fn of(told: Told, span: Span, width: Pixels) -> Self {
        let names = match told {
            Told::Kinds => 0.0,
            Told::Apps => app_name_width(width),
        };
        let days = match span {
            Span::Day => 0.0,
            Span::Week => DAY_NAME_WIDTH,
        };
        let numbers = match told {
            Told::Kinds => 0.0,
            Told::Apps => COUNT_WIDTH + LENGTH_WIDTH,
        };
        Self {
            left: MODULE_PADDING + names + days,
            right: MODULE_PADDING + numbers,
        }
    }
}

fn app_name_width(module: Pixels) -> f32 {
    if module < px(CLOSE) {
        APP_NAME_WIDTH_CLOSE
    } else {
        APP_NAME_WIDTH
    }
}

/// The stretches of time that each stand in a line of their own: the day, or each day of the week.
fn lines(repeats: &Repeats, span: Span) -> Vec<Range<u64>> {
    match span {
        Span::Day => vec![repeats.window.clone()],
        Span::Week => {
            let mut days = days_before(repeats.window.end);
            // Those before the recording began would say nothing in every row.
            if let Some(first) = repeats.recorded.first() {
                days.retain(|day| day.end > first.start);
            }
            // The day that goes on has the room of a whole one, so that its hours stand under
            // those of the others.
            if let Some(today) = days.last_mut() {
                today.end = today.end.max(today.start + crate::live_week::DAY);
            }
            days
        }
    }
}

impl LiveDashboard {
    pub(super) fn repeats(&self, module: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.board.repeats;
        let shown = state.shown();
        let notice = self.repeats_notice().map(|text| {
            let room = module.height - px(TOP + MODULE_PADDING);
            let area = Bounds::new(point(px(0.0), px(TOP)), size(module.width, room));
            board_notice(text, area)
        });
        let listed = shown.filter(|repeats| !repeats.recorded.is_empty());
        let body = listed.map(|repeats| self.repeats_body(repeats, module, cx));

        div()
            .size_full()
            .text_size(px(TEXT_SIZE))
            .child(self.repeats_heading(shown, module.width, cx))
            .children(body)
            .children(notice)
            .children(shown.and_then(|repeats| self.repeats_card(repeats)))
            .into_any_element()
    }

    /// What the module says in place of the times, none where it lists them.
    pub(crate) fn repeats_notice(&self) -> Option<&'static str> {
        let state = &self.board.repeats;
        match state.shown() {
            None if state.failed() => Some("The recording could not be read"),
            None => state.waits_long().then_some("Counting"),
            // It counts whole minutes, so the first of them can go by with every graph live.
            Some(repeats) => repeats
                .recorded
                .is_empty()
                .then_some("Nothing to count until a whole minute is recorded"),
        }
    }

    fn repeats_heading(
        &self,
        shown: Option<&Repeats>,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.board.repeats;
        let editing = self.edit().is_some();
        let told = Told::ALL.map(|told| {
            choice(told.name(), state.told == told)
                .on_click(cx.listener(move |page, _, _, cx| page.repeats_told(told, cx)))
        });
        let spans = Span::ALL.map(|span| {
            choice(span.name(), state.span == span)
                .on_click(cx.listener(move |page, _, _, cx| page.repeats_span(span, cx)))
        });
        let taken: f32 = Told::ALL
            .map(Told::name)
            .iter()
            .chain(&Span::ALL.map(Span::name))
            .map(|name| text_width(name, TEXT_SIZE) + 2.0 * CHIP_PADDING + 2.0)
            .sum();
        let taken = taken + text_width(REPEATS_TITLE, 13.0) + 60.0 + 2.0 * MODULE_PADDING;
        let when = shown.map(repeats_when);
        let when = when.filter(|when| taken + text_width(when, TEXT_SIZE) <= f32::from(width));
        let group = |id: &'static str, choices: [Stateful<Div>; 2]| {
            div()
                .id(id)
                .role(gpui::Role::TabList)
                .flex()
                .flex_shrink_0()
                .gap(px(2.0))
                .children(choices)
        };
        module_heading(REPEATS_TITLE)
            .when(editing, |heading| heading.right(px(REMOVE_ROOM)))
            .children(when.map(|when| {
                let selector = format!("repeats-when:{when}");
                div()
                    .debug_selector(move || selector)
                    .text_color(rgb(ink::LABEL))
                    .child(when)
            }))
            .child(div().flex_1())
            .child(group("repeats-told", told))
            .child(div().w(px(10.0)).flex_shrink_0())
            .child(group("repeats-span", spans))
    }

    fn repeats_body(&self, repeats: &Repeats, module: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let state = &self.board.repeats;
        let room = Room::of(state.told, state.span, module.width);
        let rows = match state.told {
            Told::Kinds => self.repeats_kinds(repeats, module.width, cx),
            Told::Apps => self.repeats_apps(repeats, module.width, cx),
        };
        let scroll = state.scroll.clone();
        let list = div()
            .id("repeats-rows")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&state.scroll)
            .on_scroll_wheel(cx.listener(
                move |_: &mut Self, event: &gpui::ScrollWheelEvent, window, cx| {
                    scroll_keeps_wheel(&scroll, event, window, cx);
                },
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .pb(px(MODULE_PADDING))
                    .children(rows),
            );

        div()
            .absolute()
            .top(px(TOP))
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .flex_col()
            .child(repeats_axis(repeats, state.span, room))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(rows_fade(state.scroll.clone())),
            )
    }

    fn repeats_kinds(
        &self,
        repeats: &Repeats,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (came, never): (Vec<&KindTimes>, Vec<&KindTimes>) = repeats
            .kinds
            .iter()
            .partition(|kind| !kind.times.is_empty());
        let mut rows = Vec::with_capacity(came.len() + 1);
        for kind in came {
            rows.push(self.repeats_kind((repeats, kind), width, cx));
        }
        if !never.is_empty() {
            let kinds: Vec<Kind> = never.iter().map(|own| own.kind).collect();
            let said = repeats_never(&kinds).into_iter().map(|said| {
                let selector = format!("repeats-never:{said}");
                div().debug_selector(move || selector).child(said)
            });
            let row = repeats_row(false).text_color(rgb(ink::LABEL));
            rows.push(row.children(said).into_any_element());
        }
        rows
    }

    fn repeats_kind(
        &self,
        (repeats, own): (&Repeats, &KindTimes),
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = own.kind;
        let state = &self.board.repeats;
        let open = state.open == Some(kind);
        let count = times_text(own.times.len());
        let lasted = length_text(seconds_in(&own.times, &repeats.window));
        let lasted = format!("{lasted} in all");
        let label = format!("{}, {count}, {lasted}", kind.title());
        let word = kind.word();
        let turn = if open { Icon::Chevron } else { Icon::Later };
        let heading = div()
            .id(word)
            .debug_selector(move || format!("repeats-kind:{word}"))
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(label))
            .aria_expanded(open)
            .h(px(LINE))
            .ml(px(-CHIP_PADDING))
            .pr(px(CHIP_PADDING))
            .flex()
            .items_center()
            .gap(px(4.0))
            .rounded(px(5.0))
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .lit(Ground::Module)
            .on_click(cx.listener(move |page, _, _, cx| page.repeats_open(kind, cx)))
            .child(div().text_color(rgb(ink::LABEL)).child(icon(turn)))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(ink::TEXT))
                    .child(kind.title()),
            )
            .child(div().ml(px(4.0)).text_color(rgb(ink::VALUE)).child(count))
            .child(div().flex_1())
            .child(repeats_lasted(kind, lasted.into()));
        let lanes = self.repeats_lanes((repeats, &own.times), LaneOf::Kind(kind), cx);
        let key = self.repeats_key(own, f32::from(width) - 2.0 * MODULE_PADDING, cx);
        let times = open.then(|| self.repeats_times(own, repeats, cx));

        repeats_row(true)
            .child(heading)
            .child(lanes)
            .child(key)
            .children(times)
            .into_any_element()
    }

    /// In how many of its times each App did most, or that nobody records the Apps of its kind.
    fn repeats_key(&self, own: &KindTimes, room: f32, cx: &mut Context<Self>) -> Div {
        let leaders = own.leaders();
        if leaders.is_empty() {
            return div()
                .h(px(LINE))
                .line_height(px(LINE))
                .text_color(rgb(ink::LABEL))
                .child(repeats_key_none(own.kind));
        }
        let known: usize = leaders.iter().map(|(_, count)| count).sum();
        let unknown = own.times.len() - known;
        let (shown, name_max) = repeats_key_fit(&leaders, unknown, room);
        let others: usize = leaders[shown..].iter().map(|(_, count)| count).sum();
        let counts = [(OTHERS, others), (UNKNOWN, unknown)].into_iter();
        let counts = counts.filter(|(_, count)| *count > 0).map(|(name, count)| {
            let said = format!("{name} {count}");
            let selector = format!("repeats-key:{}:{said}", own.kind.word());
            div()
                .debug_selector(move || selector)
                .line_height(px(LINE))
                .text_color(rgb(ink::LABEL))
                .child(said)
        });
        let chips = leaders[..shown]
            .iter()
            .map(|(app, count)| self.repeats_key_chip(own.kind, (app, *count), name_max, cx));
        div()
            .h(px(LINE))
            .mt(px(2.0))
            .ml(px(-CHIP_PADDING))
            .flex()
            .gap(px(CHIP_GAP))
            .whitespace_nowrap()
            .overflow_hidden()
            .children(chips)
            .children(counts)
    }

    /// An App of the key, a press on which makes its times stand out.
    fn repeats_key_chip(
        &self,
        kind: Kind,
        (app, count): (&AppKeyed, usize),
        name_max: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let name = app_name(app.0, &app.1);
        let label = format!("{name}, {count}");
        let id = repeats_app_id(kind, app);
        let selector = id.clone();
        let picked = self.board.repeats.apart.as_ref() == Some(app);
        let color = self.repeats_app_color(Some(app));
        let app = app.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(label))
            .aria_selected(picked)
            .h(px(LINE))
            .px(px(CHIP_PADDING))
            .flex()
            .items_center()
            .gap(px(6.0))
            .rounded(px(5.0))
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .map(|chip| {
                if picked {
                    chip.bg(rgb(ink::SELECTED))
                } else {
                    chip.lit(Ground::Module)
                }
            })
            .explained(&app, cx.weak_entity())
            .on_click(cx.listener(move |page, _, _, cx| page.repeats_apart(&app, cx)))
            .child(swatch_area(color))
            .child(
                div()
                    .max_w(px(name_max))
                    .name_cut()
                    .text_color(rgb(ink::VALUE))
                    .child(name),
            )
            .child(div().text_color(rgb(ink::TEXT)).child(count.to_string()))
    }

    /// The times of `own`, the newest first, each of which leads to the graphs. Where one App
    /// stands out they are those it led.
    fn repeats_times(&self, own: &KindTimes, repeats: &Repeats, cx: &mut Context<Self>) -> Div {
        let last = repeats.window.end - 1;
        let listed = self.repeats_listed(own);
        let left = listed.len().saturating_sub(TIMES_MAX);
        let left = (left > 0).then(|| {
            div()
                .h(px(LINE))
                .line_height(px(LINE))
                .px(px(CHIP_PADDING))
                .text_color(rgb(ink::LABEL))
                .child(format!("and {left} before them"))
        });
        let named = own.times.iter().any(|time| time.leader().is_some());
        let shown = listed.into_iter().take(TIMES_MAX).enumerate();
        let rows = shown.map(|(place, time)| {
            let id = format!("repeats-time:{}:{place}", own.kind.word());
            self.repeats_time(id, (time, named), last, cx)
        });
        div()
            .mt(px(4.0))
            .mx(px(-CHIP_PADDING))
            .flex()
            .flex_col()
            .children(rows)
            .children(left)
    }

    /// One time of a list that names an App beside some of its times where `named`. It names its
    /// day where that is not the day of `last`.
    fn repeats_time(
        &self,
        id: String,
        (time, named): (&Time, bool),
        last: u64,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let seconds = time.seconds.clone();
        let began = clock_dated(seconds.start, last, false);
        let lasted = length_text(seconds.end - seconds.start);
        let leader = time.leader().map(|(kind, key)| app_name(*kind, key));
        let label = format!(
            "{began}, {lasted}, {}, {}",
            leader.as_deref().unwrap_or(APP_NOT_RECORDED),
            time.said_beside_leader()
        );
        let color = if leader.is_some() {
            ink::VALUE
        } else {
            ink::LABEL
        };
        let who = leader.or_else(|| named.then(|| NOT_RECORDED.to_owned()));
        let who = who.map(|who| {
            let text = div().min_w_0().name_cut().text_color(rgb(color));
            fixed(WHO_WIDTH)
                .pr(px(10.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(swatch_area(self.repeats_app_color(time.leader())))
                .child(text.child(who))
        });
        let said = div().flex_1().min_w_0().truncate();
        let text = time.said_beside_leader().to_owned();
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(label))
            .h(px(LINE))
            .px(px(CHIP_PADDING))
            .flex()
            .items_center()
            .rounded(px(5.0))
            .whitespace_nowrap()
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .lit(Ground::Module)
            .on_click(cx.listener(move |page, _, _, cx| page.repeats_show(&seconds, cx)))
            .child(fixed(WHEN_WIDTH).text_color(rgb(ink::VALUE)).child(began))
            .child(
                fixed(LASTED_WIDTH)
                    .text_color(rgb(ink::LABEL))
                    .child(lasted),
            )
            .children(who)
            .child(said.text_color(rgb(ink::LABEL)).child(text))
    }

    /// The times of `own` its open row lists, the newest first.
    pub(crate) fn repeats_listed<'a>(&self, own: &'a KindTimes) -> Vec<&'a Time> {
        let apart = self.board.repeats.apart.as_ref();
        let led = |time: &&Time| time.leader() == apart;
        // An App that led none of them leaves them all.
        let apart = apart.is_some() && own.times.iter().any(|time| led(&time));
        let times = own.times.iter().rev();
        times.filter(|time| !apart || led(time)).collect()
    }

    fn repeats_apps(
        &self,
        repeats: &Repeats,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = Vec::with_capacity(repeats.apps.len() + 2);
        let mut last = None;
        for (place, own) in repeats.apps.iter().enumerate() {
            if last != Some(own.did) {
                last = Some(own.did);
                rows.push(repeats_apps_heading(own.did).into_any_element());
            }
            rows.push(self.repeats_app((repeats, place, own), width, cx));
        }
        if rows.is_empty() {
            let said = "No app came back three times";
            let row = repeats_row(false).text_color(rgb(ink::LABEL));
            let row = row.debug_selector(|| "repeats-none".into());
            rows.push(row.child(said).into_any_element());
        }
        rows
    }

    fn repeats_app(
        &self,
        (repeats, place, own): (&Repeats, usize, &AppTimes),
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (kind, key) = &own.app;
        let name = app_name(*kind, key);
        let count = own.times.len();
        let lasted = length_text(seconds_in(&own.times, &repeats.window));
        let selector = format!("repeats-row:{name}:{count}:{lasted}");
        let id = SharedString::from(selector.clone());
        let names = app_name_width(width);
        let color = self.repeats_app_color(Some(&own.app));
        let lanes = self.repeats_lanes((repeats, &own.times), LaneOf::App(place), cx);
        let number = |width: f32, said: String, color: u32| {
            fixed(width)
                .h(px(LANE_HEIGHT))
                .line_height(px(LANE_HEIGHT))
                .text_right()
                .text_color(rgb(color))
                .child(said)
        };

        div()
            .debug_selector(move || selector)
            .px(px(MODULE_PADDING))
            .py(px(4.0))
            .flex()
            .whitespace_nowrap()
            .child(
                fixed(names)
                    .id(id)
                    .explained(&own.app, cx.weak_entity())
                    .h(px(LANE_HEIGHT))
                    .pr(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(swatch_area(color))
                    .child(
                        div()
                            .min_w_0()
                            .name_cut()
                            .text_color(rgb(ink::TEXT))
                            .child(name),
                    ),
            )
            .child(div().flex_1().min_w_0().child(lanes))
            .child(number(COUNT_WIDTH, count.to_string(), ink::TEXT))
            .child(number(LENGTH_WIDTH, lasted, ink::LABEL))
            .into_any_element()
    }

    /// The lanes of `times`, one for each stretch that stands in a line of its own.
    fn repeats_lanes(
        &self,
        (repeats, times): (&Repeats, &[Time]),
        of: LaneOf,
        cx: &mut Context<Self>,
    ) -> Div {
        let span = self.board.repeats.span;
        let apart = self.board.repeats.apart.as_ref();
        let bars: Rc<[Bar]> = times
            .iter()
            .map(|time| {
                let leader = time.leader();
                let app = match of {
                    LaneOf::Kind(_) => leader.cloned(),
                    LaneOf::App(place) => repeats.apps.get(place).map(|own| own.app.clone()),
                };
                let kinds = matches!(of, LaneOf::Kind(_));
                Bar {
                    seconds: time.seconds.clone(),
                    color: self.repeats_app_color(app.as_ref()),
                    dim: kinds && apart.is_some_and(|apart| leader != Some(apart)),
                }
            })
            .collect();
        let recorded: Rc<[Range<u64>]> = repeats.recorded.clone().into();
        let lanes = lines(repeats, span).into_iter().map(|line| {
            let day = (span == Span::Week).then(|| {
                fixed(DAY_NAME_WIDTH)
                    .text_size(px(11.0))
                    .line_height(px(DAY_HEIGHT))
                    .text_color(rgb(ink::LABEL))
                    .child(day_name(line.start))
            });
            let height = match span {
                Span::Day => LANE_HEIGHT,
                Span::Week => DAY_HEIGHT,
            };
            let lane = Self::repeats_lane((&bars, &recorded), (of, line, height), cx);
            div().flex().children(day).child(lane)
        });
        div().flex().flex_col().gap(px(DAY_GAP)).children(lanes)
    }

    fn repeats_lane(
        (bars, recorded): (&Rc<[Bar]>, &Rc<[Range<u64>]>),
        (of, line, height): (LaneOf, Range<u64>, f32),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let place: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let drawn = (Rc::clone(bars), Rc::clone(recorded), line.clone());
        let measured = Rc::clone(&place);
        let id = match &of {
            LaneOf::Kind(kind) => format!("repeats-lane:{}:{}", kind.word(), line.start),
            LaneOf::App(place) => format!("repeats-lane:app-{place}:{}", line.start),
        };
        let selector = id.clone();
        let pointed = {
            let (of, line) = (of, line.clone());
            move |position: gpui::Point<Pixels>| {
                let bounds = place.get();
                let width = f32::from(bounds.size.width).max(1.0);
                let part = (f32::from(position.x - bounds.left()) / width).clamp(0.0, 1.0);
                let length = charts::facts::seconds_f32(line.end - line.start);
                Pointed {
                    lane: of,
                    second: line.start + (part * length).to_u64().unwrap_or(0),
                    reach: (BAR_REACH / width * length).ceil().to_u64().unwrap_or(0),
                    position,
                }
            }
        };
        let pressed = pointed.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .flex_1()
            .min_w_0()
            .h(px(height))
            .on_mouse_move(cx.listener(move |page, event: &MouseMoveEvent, _, cx| {
                page.repeats_point(Some(pointed(event.position)), cx);
            }))
            .on_hover(cx.listener(|page, inside: &bool, _, cx| {
                if !inside {
                    page.repeats_point(None, cx);
                }
            }))
            .on_click(cx.listener(move |page, event: &gpui::ClickEvent, _, cx| {
                let pointed = pressed(event.position());
                let shown = page.board.repeats.shown();
                let time = shown.and_then(|repeats| time_at(repeats, &pointed));
                if let Some(seconds) = time.map(|time| time.seconds.clone()) {
                    page.repeats_show(&seconds, cx);
                }
            }))
            .child(
                canvas(
                    move |bounds, _, _| measured.set(bounds),
                    move |bounds, (), window, _| {
                        let (bars, recorded, line) = &drawn;
                        paint_lane((bars, recorded), line, bounds, window);
                    },
                )
                .size_full(),
            )
    }

    /// The color of `app` in every graph, and a gray where nobody records which App it was.
    pub(super) fn repeats_app_color(&self, app: Option<&AppKeyed>) -> u32 {
        let color = app.and_then(|app| self.files_app_colors_own()?.board_color_own(app));
        color.map_or(ink::OTHER_APPS, charts::color)
    }

    /// What the pointer is on: the time under it, or that nobody recorded then.
    pub(crate) fn repeats_pointed(&self) -> Option<PointedAt<'_>> {
        let state = &self.board.repeats;
        let repeats = state.shown()?;
        let pointed = state.pointed.as_ref()?;
        if let Some(time) = time_at(repeats, pointed) {
            return Some(PointedAt::Time(time));
        }
        let recorded = |seconds: &Range<u64>| seconds.contains(&pointed.second);
        let known = repeats.recorded.iter().any(recorded) || pointed.second >= repeats.window.end;
        (!known).then_some(PointedAt::Unrecorded)
    }

    /// The card at the pointer.
    fn repeats_card(&self, repeats: &Repeats) -> Option<AnyElement> {
        let pointed = self.board.repeats.pointed.as_ref()?;
        let last = repeats.window.end - 1;
        let card = div()
            .debug_selector(|| "repeats-card".into())
            .w(px(CARD_WIDTH))
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(8.0))
            .shadow_md()
            .bg(rgb(ink::RAISED))
            .border_1()
            .border_color(rgb(ink::EDGE))
            .line_height(px(18.0));
        let card = match self.repeats_pointed()? {
            PointedAt::Unrecorded => {
                let when = clock_dated(pointed.second, last, false);
                card.child(
                    div()
                        .text_color(rgb(ink::VALUE))
                        .child(format!("Nothing was recorded at {when}")),
                )
            }
            PointedAt::Time(time) => {
                let lasted = length_text(time.seconds.end - time.seconds.start);
                let ahead = time.ahead.iter().map(|ahead| {
                    let (kind, key) = &ahead.app;
                    let color = self.repeats_app_color(Some(&ahead.app));
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(swatch_area(color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .name_cut()
                                .text_color(rgb(ink::VALUE))
                                .child(app_name(*kind, key)),
                        )
                        .child(div().text_color(rgb(ink::TEXT)).child(ahead.did.clone()))
                });
                card.child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(ink::TEXT))
                                .child(span_text(&time.seconds, last)),
                        )
                        .child(div().flex_1())
                        .child(div().text_color(rgb(ink::LABEL)).child(lasted)),
                )
                .child(div().text_color(rgb(ink::VALUE)).child(time.said.clone()))
                .children(ahead)
            }
        };
        let card = div().p(px(CARD_GAP)).child(card);
        let place = anchored().position(pointed.position).child(card);
        Some(deferred(place).with_priority(1).into_any_element())
    }
}

#[cfg(feature = "automation")]
impl LiveDashboard {
    /// What the module shows, for a command that reads it, null on a page without it.
    pub(super) fn repeats_report(&self) -> serde_json::Value {
        if !self.repeats_stand() {
            return serde_json::Value::Null;
        }
        let state = &self.board.repeats;
        let shown = state
            .shown()
            .map(|repeats| self.repeats_report_shown(repeats));
        serde_json::json!({
            "span": state.span.name(),
            "told": state.told.name(),
            "open": state.open.map(crate::live_repeats::Kind::word),
            "apart": state.apart.as_ref().map(|(kind, key)| app_name(*kind, key)),
            "failed": state.failed(),
            "notice": self.repeats_notice(),
            "card": self.repeats_pointed().zip(state.shown()).map(|(pointed, repeats)| {
                match pointed {
                    PointedAt::Unrecorded => serde_json::json!("Nothing was recorded"),
                    PointedAt::Time(time) => repeats_report_time(time, repeats),
                }
            }),
            "shown": shown,
        })
    }

    fn repeats_report_shown(&self, repeats: &Repeats) -> serde_json::Value {
        let lasted = |times: &[Time]| length_text(seconds_in(times, &repeats.window));
        let color = |app: &AppKeyed| format!("#{:06x}", self.repeats_app_color(Some(app)));
        let times = |times: &[Time]| {
            let times = times.iter().map(|time| repeats_report_time(time, repeats));
            times.collect::<Vec<_>>()
        };
        let kinds = repeats.kinds.iter().map(|own| {
            let leaders = own.leaders().into_iter().map(|(app, count)| {
                serde_json::json!({
                    "app": app_name(app.0, &app.1), "count": count, "color": color(&app),
                })
            });
            serde_json::json!({
                "kind": own.kind.word(),
                "title": own.kind.title(),
                "count": own.times.len(),
                "lasted": lasted(&own.times),
                "leaders": leaders.collect::<Vec<_>>(),
                "times": times(&own.times),
            })
        });
        let apps = repeats.apps.iter().map(|own| {
            serde_json::json!({
                "app": app_name(own.app.0, &own.app.1),
                "did": repeats_apps_title(own.did),
                "color": color(&own.app),
                "count": own.times.len(),
                "lasted": lasted(&own.times),
                "times": times(&own.times),
            })
        });
        serde_json::json!({
            "when": repeats_when(repeats),
            "window": [repeats.window.start, repeats.window.end],
            "recorded": repeats.recorded.iter().map(|seconds| [seconds.start, seconds.end])
                .collect::<Vec<_>>(),
            "kinds": kinds.collect::<Vec<_>>(),
            "apps": apps.collect::<Vec<_>>(),
        })
    }
}

#[cfg(feature = "automation")]
fn repeats_report_time(time: &Time, repeats: &Repeats) -> serde_json::Value {
    let ahead = time.ahead.iter().map(|ahead| {
        let (kind, key) = &ahead.app;
        serde_json::json!({"app": app_name(*kind, key), "did": ahead.did})
    });
    serde_json::json!({
        "first": time.seconds.start,
        "when": span_text(&time.seconds, repeats.window.end - 1),
        "lasted": length_text(time.seconds.end - time.seconds.start),
        "said": time.said,
        "ahead": ahead.collect::<Vec<_>>(),
    })
}

/// What the key of `kind` says where it names no App. The Apps of some kinds were recorded from a
/// later Flightdeck on.
const fn repeats_key_none(kind: Kind) -> &'static str {
    match kind {
        Kind::Graphics => "Flightdeck doesn't record which app it was for yet",
        _ => "Flightdeck didn't record which app it was for then",
    }
}

/// How many Apps a key as wide as `room` names, and how wide a name may be. It also says how many
/// times have no App, where `unknown` is not zero.
pub(crate) fn repeats_key_fit(
    leaders: &[(AppKeyed, usize)],
    unknown: usize,
    room: f32,
) -> (usize, f32) {
    let counted = |name: &str, count| text_width(&format!("{name} {count}"), TEXT_SIZE) + CHIP_GAP;
    let room = if unknown == 0 {
        room
    } else {
        room - counted(UNKNOWN, unknown)
    };
    let name_widths = leaders.iter().map(|((kind, key), _)| {
        let name = app_name(*kind, key);
        text_width(&name, TEXT_SIZE)
    });
    let name_widths: Vec<f32> = name_widths.collect();
    let beside = leaders.iter().map(|(_, count)| {
        let count = text_width(&count.to_string(), TEXT_SIZE);
        SWATCH_ROOM + 6.0 + count + 2.0 * CHIP_PADDING + CHIP_GAP
    });
    let beside: Vec<f32> = beside.collect();
    let all = names_fit(&name_widths, &beside, room, KEY_NAME_WIDTH_MIN);
    if all.0 == leaders.len() {
        return all;
    }

    let times: usize = leaders.iter().map(|(_, count)| count).sum();
    let room = room - counted(OTHERS, times);
    names_fit(&name_widths, &beside, room, KEY_NAME_WIDTH_MIN)
}

/// What the pointer is on in a lane.
pub(crate) enum PointedAt<'a> {
    Time(&'a Time),
    Unrecorded,
}

/// The time of the lane `pointed` is on that is nearest the pointer, none where none is near.
pub(crate) fn time_at<'a>(repeats: &'a Repeats, pointed: &Pointed) -> Option<&'a Time> {
    let times = match &pointed.lane {
        LaneOf::Kind(kind) => {
            let mut kinds = repeats.kinds.iter();
            &kinds.find(|own| own.kind == *kind)?.times
        }
        LaneOf::App(place) => &repeats.apps.get(*place)?.times,
    };
    let away = |time: &&Time| {
        let before = time.seconds.start.saturating_sub(pointed.second);
        before.max(pointed.second.saturating_sub(time.seconds.end - 1))
    };
    let nearest = times.iter().min_by_key(away)?;
    (away(&nearest) <= pointed.reach).then_some(nearest)
}

/// A time as a lane draws it.
struct Bar {
    seconds: Range<u64>,
    color: u32,
    dim: bool,
}

/// Fills `bounds`, which stand for `line`, where somebody recorded, and draws each of `bars` in it.
fn paint_lane(
    (bars, recorded): (&[Bar], &[Range<u64>]),
    line: &Range<u64>,
    bounds: Bounds<Pixels>,
    window: &mut gpui::Window,
) {
    let across = |seconds: &Range<u64>| {
        let length = charts::facts::seconds_f32(line.end - line.start);
        let start = seconds.start.clamp(line.start, line.end);
        let end = seconds.end.clamp(line.start, line.end);
        let part = |second: u64| {
            bounds.size.width * share(charts::facts::seconds_f32(second - line.start), length)
        };
        (end > start).then(|| (part(start), part(end)))
    };
    let mut paint = |(start, end): (Pixels, Pixels), color: gpui::Hsla, corner: f32| {
        let corner_at = point(bounds.left() + start, bounds.top());
        let area = Bounds::new(corner_at, size(end - start, bounds.size.height));
        window.paint_quad(fill(area, color).corner_radii(px(corner)));
    };
    for seconds in recorded {
        if let Some(place) = across(seconds) {
            paint(place, rgb(ink::RAISED).into(), CORNER);
        }
    }
    for bar in bars {
        let Some((start, end)) = across(&bar.seconds) else {
            continue;
        };
        let end = end.max(start + px(BAR_WIDTH_MIN)).min(bounds.size.width);
        let start = start.min(end - px(BAR_WIDTH_MIN));
        let color: gpui::Hsla = rgb(bar.color).into();
        let color = if bar.dim {
            color.opacity(BAR_DIM)
        } else {
            color
        };
        paint((start, end), color, 1.5);
    }
}

/// The times over the lanes, which stand for one day each in a week.
fn repeats_axis(repeats: &Repeats, span: Span, room: Room) -> Div {
    let line = lines(repeats, span)
        .pop()
        .unwrap_or_else(|| repeats.window.clone());
    let labels = canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let times = repeats_times(&line, span, f32::from(bounds.size.width));
            let origin = point(bounds.left(), bounds.top() - px(TIME_LABEL_TOP - 2.0));
            paint_time_labels(times, origin, bounds.size.width, window, cx);
        },
    );
    div()
        .h(px(AXIS_HEIGHT))
        .flex_shrink_0()
        .pl(px(room.left))
        .pr(px(room.right))
        .child(labels.size_full())
}

/// The times over the lanes `width` wide of a page that shows `span`, each lane of which is as long
/// as `line`, and how far along they stand.
pub(crate) fn repeats_times(line: &Range<u64>, span: Span, width: f32) -> Vec<(f32, String)> {
    let line = TimeWindow {
        first: line.start,
        span: line.end - line.start,
    };
    let ticks = time_ticks(line, width);
    let mut times = match span {
        Span::Day => tick_labels(&ticks),
        Span::Week => tick_times(&ticks),
    };
    // The first keeps to the lane, whose edge is the module's.
    if let Some((share, time)) = times.first_mut() {
        *share = share.max(time_label_width(time) / 2.0 / width.max(1.0));
    }
    times
}

/// The stretch counted over, and since when somebody recorded where that is later.
fn repeats_when(repeats: &Repeats) -> String {
    let Range { start, end } = repeats.window;
    let first = repeats.recorded.first().map(|seconds| seconds.start);
    match first.filter(|first| *first > start + 60) {
        Some(first) => {
            format!("recorded since {}", clock_dated(first, end - 1, false))
        }
        None => stretch_text(start, Some(end), end - 1, false),
    }
}

/// What the Apps listed together did.
fn repeats_apps_title(did: Did) -> &'static str {
    match did {
        Did::Processor => "Used over 5% of the processor",
        Did::Disk => "Moved over 50 MB/s to or from the disk",
        Did::Network => "Received and sent over 3 MB/s",
        Did::Memory => unreachable!("no App is listed by its memory"),
    }
}

/// What the page says of the `kinds` that never came back. The graphs may still show seconds of
/// what is told by the minute.
fn repeats_never(kinds: &[Kind]) -> Vec<String> {
    let named = |by_minute: bool, before_last: &str| {
        let kinds = kinds.iter().filter(|kind| kind.by_minute() == by_minute);
        let named: Vec<&str> = kinds.map(|kind| kind.never()).collect();
        let (last, rest) = named.split_last()?;
        if rest.is_empty() {
            return Some((*last).to_owned());
        }
        Some(format!("{} {before_last} {last}", rest.join(", ")))
    };
    let minutes = named(true, "or").map(|named| format!("No minute had {named}"));
    let verdicts = named(false, "and").map(|named| format!("{} never rose", capitalized(&named)));
    minutes.into_iter().chain(verdicts).collect()
}

fn repeats_apps_heading(did: Did) -> Div {
    let number = |width: f32, title: &'static str| {
        fixed(width)
            .text_right()
            .text_color(rgb(ink::LABEL))
            .child(title)
    };
    repeats_row(true)
        .flex()
        .items_center()
        .whitespace_nowrap()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(ink::TEXT))
                .child(repeats_apps_title(did)),
        )
        .child(number(COUNT_WIDTH, "Times"))
        .child(
            number(LENGTH_WIDTH, "In all")
                .id(repeats_apps_title(did))
                .explained_in("In all".into(), Some(IN_ALL)),
        )
}

/// How long the times of `kind` lasted together, and what counts as one of them. Memory that grew
/// lasted from its lowest to its highest, which its name says.
fn repeats_lasted(kind: Kind, lasted: SharedString) -> impl IntoElement {
    let says = match kind {
        Kind::Memory => None,
        kind if kind.by_minute() => Some(IN_ALL),
        _ => Some(IN_ALL_PRESSURE),
    };
    div()
        .id("repeats-lasted")
        .debug_selector(move || format!("repeats-lasted:{}", kind.word()))
        .explained_in(lasted.clone(), says)
        .text_color(rgb(ink::LABEL))
        .child(lasted)
}

/// A row across the module, under a line where another stands over it.
fn repeats_row(ruled: bool) -> Div {
    div()
        .px(px(MODULE_PADDING))
        .py(px(ROW_PADDING))
        .when(ruled, |row| {
            row.border_t_1().border_color(rgb(ink::HAIRLINE))
        })
}

fn fixed(width: f32) -> Div {
    div().w(px(width)).flex_shrink_0()
}

fn times_text(count: usize) -> String {
    if count == 1 {
        "once".into()
    } else {
        format!("{count} times")
    }
}

fn choice(name: &'static str, picked: bool) -> Stateful<Div> {
    div()
        .id(name)
        .debug_selector(move || format!("repeats-choice:{name}"))
        .role(gpui::Role::Tab)
        .aria_label(name)
        .aria_selected(picked)
        .h(px(LINE))
        .line_height(px(LINE))
        .px(px(CHIP_PADDING + 3.0))
        .rounded(px(5.0))
        .focusable()
        .tab_stop(true)
        .focus_visible(charts::focus_ring)
        .text_color(rgb(ink::LABEL))
        .map(|tab| {
            if picked {
                tab.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
            } else {
                tab.lit_words(Ground::Module)
            }
        })
        .child(name)
}

/// What tells the button of `app` in the key of `kind` from the others. Two Apps can share a name,
/// as a bundle and a tool outside any do.
pub(crate) fn repeats_app_id(kind: Kind, (key_kind, key): &AppKeyed) -> String {
    let key = app_key_bytes_hex(key);
    format!("repeats-app:{}:{key_kind:?}:{key}", kind.word())
}
