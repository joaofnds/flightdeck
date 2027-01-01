//! The strip under the board's bar, which shows how busy the Mac was over the whole recording and
//! where in it the charts stand, and moves them by a drag.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, Context, CursorStyle, Div, Hitbox, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Path, PathBuilder, Pixels, Task, WeakEntity,
    Window, canvas, div, point, prelude::*, px, rgb, rgba, size,
};
use num_traits::ToPrimitive;
#[cfg(feature = "automation")]
use serde_json::{Value, json};

use super::board_time::{Held, View, followed_length};
use super::files_chart::FilesError;
use super::{LiveDashboard, Presence};
use crate::chart_axes::{TimeWindow, interval_dated, paint_time_labels, tick_labels, time_ticks};
use crate::live_board::ink;
use crate::live_board_bar::today_or;
use crate::recording_strip::{GRIP_REACH, Grip, Strip, StripDrag, grip_at, grips, range_place};

#[cfg(test)]
#[path = "live_board_strip_outline_tests.rs"]
mod tests;

/// How much of the window the strip takes, with the room under it.
pub(crate) const HEIGHT: f32 = 52.0;
const ROOM_BELOW: f32 = 8.0;
const BAND_HEIGHT: f32 = 26.0;
const BAND_CORNER: f32 = 4.0;
/// The room the busiest part leaves above it.
const BAND_TOP: f32 = 3.0;
const CAPTION_WIDTH: f32 = 108.0;
const EDGE_ROOM: f32 = 12.0;
/// A time label closer to the strip's end than this would stand past it.
const LABEL_ROOM: f32 = 20.0;
/// How far the time labels' own room above them reaches into the band.
const LABEL_RISE: f32 = 4.5;
const RANGE_FILL: u32 = 0xffff_ff12;
const RANGE_EDGE: u32 = 0xdfe2_e9ff;
/// How far the pointer goes before a press beside the range means a drag.
const DRAG_TRAVEL_MIN: f64 = 4.0;
/// How long the pointer that holds the strip stands still before it rests.
pub(super) const REST: Duration = Duration::from_millis(120);
/// The seconds until a strip that read nothing is read again.
const EMPTY_REFRESH_SECONDS: u64 = 2;

/// The strip as it was last read, and the press that holds it.
#[derive(Default)]
pub(crate) struct StripState {
    shown: Option<Rc<Strip>>,
    /// The newest second the last read was asked for.
    asked: Option<u64>,
    reading: Option<Task<()>>,
    error: Option<String>,
    held: Option<StripHeld>,
    /// Where the last frame drew the band.
    band: Rc<Cell<Bounds<Pixels>>>,
    drawn: Rc<RefCell<Option<StripDrawn>>>,
}

/// A drag that holds the strip.
struct StripHeld {
    drag: StripDrag,
    /// What the charts showed when it began, which Escape goes back to.
    left: View,
    /// The stretch the charts were last asked to show, none before the pointer moved.
    followed: Option<TimeWindow>,
    /// Ends once the pointer has rested, none while it rests.
    moves: Option<Task<()>>,
}

/// The areas under the readings of a strip as they were drawn in a band. Working them out takes
/// longer than everything else a frame does to the strip, so later frames draw them again.
struct StripDrawn {
    strip: Rc<Strip>,
    band: Bounds<Pixels>,
    areas: Vec<Path<Pixels>>,
}

/// A drag on the strip, by what it takes hold of and the seconds it goes to.
#[cfg(feature = "automation")]
#[derive(Clone, Copy)]
pub(crate) enum StripPull {
    /// The start of the range, to this second.
    Start(u64),
    /// The end of the range, to this second.
    End(u64),
    /// The range, by this many seconds.
    Range(i64),
    /// A stretch beside the range, from one second to another.
    Pick(u64, u64),
    /// No stretch, but a press on this second beside the range.
    Center(u64),
}

impl LiveDashboard {
    /// The recording's first reading as the strip last read it, none before it did.
    pub(super) fn strip_first(&self) -> Option<u64> {
        Some(self.board.strip.shown.as_ref()?.seconds.first)
    }

    /// Reads the strip again on a thread of its own once it lags the recording. It takes a reader
    /// of its own too, since the page's holds the files of the range shown, and shares only the
    /// open minute, which it would otherwise decode from its start each time.
    pub(super) fn strip_refresh(&mut self, cx: &mut Context<Self>) {
        let strip = &self.board.strip;
        if !self.board_shown()
            || matches!(self.presence, Presence::Hidden | Presence::Hiding)
            || strip.reading.is_some()
            || strip.held.is_some()
        {
            return;
        }
        let Some(newest) = self.newest_second() else {
            return;
        };
        let rest =
            (strip.shown.as_ref()).map_or(EMPTY_REFRESH_SECONDS, |strip| strip.refresh_seconds());
        if strip
            .asked
            .is_some_and(|asked| asked.abs_diff(newest) < rest)
        {
            return;
        }

        let Some((recording, mut reader)) = self.files_reader_beside() else {
            return;
        };
        let reach = self.range_reach_seconds().min(newest + 1);
        let seconds = TimeWindow {
            first: newest + 1 - reach,
            span: reach,
        };
        let worker = (cx.background_executor())
            .spawn(async move { Strip::read(&mut reader, &recording, seconds) });
        self.board.strip.asked = Some(newest);
        self.board.strip.reading = Some(cx.spawn(async move |view, cx| {
            let read = worker.await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| {
                    page.strip_ready(
                        read.map_err(|error| FilesError::Read(error).to_string()),
                        cx,
                    );
                });
            }
        }));
    }

    /// Keeps the strip read before where the files refuse this read, and says so.
    pub(super) fn strip_ready(
        &mut self,
        read: Result<Option<Strip>, String>,
        cx: &mut Context<Self>,
    ) {
        self.board.strip.reading = None;
        match read {
            Ok(read) => {
                self.board.strip.error = None;
                self.board.strip.shown = read.map(Rc::new);
            }
            Err(error) => {
                if self.board.strip.error.as_ref() != Some(&error) {
                    eprintln!("strip of the recording: {error}");
                }
                self.board.strip.error = Some(error);
            }
        }
        cx.notify();
    }

    /// The stretch a drag on the strip leaves shown when it is let go, none while none holds it.
    pub(crate) fn strip_stretch(&self) -> Option<TimeWindow> {
        Some(self.board.strip.held.as_ref()?.drag.stretch())
    }

    /// Lets go of the strip and leaves the charts as they were. False where nothing holds it.
    pub(super) fn strip_let_go(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(held) = self.board.strip.held.take() else {
            return false;
        };
        if held.followed.is_some() {
            self.view_show(held.left, cx);
        }
        true
    }

    fn strip_press(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let (Some(strip), Some(shown)) = (self.board.strip.shown.clone(), self.asked_window())
        else {
            return;
        };
        let band = self.board.strip.band.get();
        let from = strip_offset(strip.seconds, band, x);
        let grip = grip_at(
            strip.seconds,
            shown,
            band.size.width.into(),
            (x - band.left()).into(),
        );
        self.board.strip.held = Some(StripHeld {
            drag: StripDrag {
                grip,
                strip: strip.seconds,
                shown,
                from,
                to: from,
                moved: false,
            },
            left: self.view(),
            followed: None,
            moves: None,
        });
        cx.notify();
    }

    fn strip_move(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let band = self.board.strip.band.get();
        let Some(StripHeld { drag, moves, .. }) = &mut self.board.strip.held else {
            return;
        };
        let to = strip_offset(drag.strip, band, x);
        let travel = (to - drag.from).abs() / drag.strip.span.to_f64().unwrap_or(1.0)
            * f64::from(band.size.width);
        drag.moved |= travel > DRAG_TRAVEL_MIN;
        drag.to = to;
        // The one before it ends with it, so only the last move finds the pointer at rest.
        *moves = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(REST).await;
            if let Some(view) = view.upgrade() {
                view.update(cx, Self::strip_rests);
            }
        }));
        cx.notify();
        self.strip_follow(cx);
    }

    /// Has the charts read in full what the pointer came to rest at.
    fn strip_rests(&mut self, cx: &mut Context<Self>) {
        if let Some(held) = &mut self.board.strip.held {
            held.moves = None;
        }
        cx.notify();
    }

    /// Whether the pointer moves the range or an end of it over the strip.
    pub(super) fn strip_moves(&self) -> bool {
        let held = self.board.strip.held.as_ref();
        held.is_some_and(|held| held.moves.is_some())
    }

    /// Has the charts show the stretch the drag that holds the strip reached. A pointer moves
    /// faster than the files are read, so each stretch waits for the read of the one before it,
    /// and the charts leave out those the pointer passed meanwhile. What a read left for another is
    /// of a stretch the pointer may have left, so a page asks here first.
    pub(super) fn strip_follow(&mut self, cx: &mut Context<Self>) {
        let loading = self.files_loading();
        let held = self.board.strip.held.as_mut();
        let Some(held) = held.filter(|held| held.drag.moved) else {
            return;
        };
        let stretch = held.drag.stretch();
        if held.followed == Some(stretch) {
            return;
        }
        if loading {
            self.files_list_let_go();
            return;
        }

        held.followed = Some(stretch);
        let (drag, picked) = (held.drag, held.left.held.clone());
        if let Some(view) = self.strip_view(&drag, picked.as_ref()) {
            self.view_show(view, cx);
        }
    }

    fn strip_release(&mut self, cx: &mut Context<Self>) {
        let Some(StripHeld {
            drag,
            left,
            followed,
            ..
        }) = self.board.strip.held.take()
        else {
            return;
        };
        cx.notify();
        if !drag.moved && drag.grip != Grip::Strip {
            return;
        }
        if followed != Some(drag.stretch())
            && let Some(view) = self.strip_view(&drag, left.held.as_ref())
        {
            self.view_show(view, cx);
        }
        self.view_left(left);
    }

    /// What the charts show once `drag` lets go of the strip, where `held` was held before it.
    fn strip_view(&self, drag: &StripDrag, held: Option<&Held>) -> Option<View> {
        let TimeWindow { first, span } = drag.stretch();
        if !drag.reaches_newest() {
            let first = match drag.grip {
                Grip::Range => self.following_first(first, span),
                Grip::Start | Grip::End | Grip::Strip => first,
            };
            return self.view_of_seconds(first, span, held);
        }
        if first == drag.strip.first {
            return self.view_of_everything();
        }
        Some(View::following(followed_length(span)))
    }

    pub(super) fn board_strip(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let strip = self.board.strip.shown.clone();
        let shown = self.strip_stretch().or_else(|| self.asked_window());
        let seconds = self.strip_seconds_label();
        let label = shown.map_or_else(
            || format!("Processor, {seconds}"),
            |shown| {
                let span = shown.seconds();
                let ends = interval_dated(&span, today_or(span.end));
                format!("Processor, {seconds}, showing {ends}")
            },
        );
        div()
            .id("board-strip")
            .debug_selector(|| "board-strip".into())
            .role(gpui::Role::Image)
            .aria_label(label)
            .flex()
            .flex_shrink_0()
            .h(px(HEIGHT - ROOM_BELOW))
            .mb(px(ROOM_BELOW))
            .px(px(EDGE_ROOM))
            .child(strip_caption(&seconds))
            .child(self.strip_band(strip, shown, cx))
            .child(self.board_condense_picker(cx))
    }

    /// What the strip draws beside its name: which seconds, or that the files refused them, since
    /// an empty band alone would read as a recording without readings.
    pub(super) fn strip_seconds_label(&self) -> String {
        if self.board.strip.error.is_some() {
            return "Cannot be read".to_owned();
        }
        // A recording kept for longer than the charts reach back shows its newest days alone.
        self.files_reach_cut().map_or_else(
            || "Whole recording".to_owned(),
            |days| format!("Last {days} days"),
        )
    }

    fn strip_band(
        &self,
        strip: Option<Rc<Strip>>,
        shown: Option<TimeWindow>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let band = Rc::clone(&self.board.strip.band);
        let drawn = Rc::clone(&self.board.strip.drawn);
        let held = self.board.strip.held.as_ref().map(|held| held.drag.grip);
        let view = cx.weak_entity();
        let band_view = canvas(
            move |bounds, window, _| {
                let place = Bounds::new(bounds.origin, size(bounds.size.width, px(BAND_HEIGHT)));
                band.set(place);
                // An end of the range that stands at an end of the band is held from both sides.
                let reach = Bounds::new(
                    point(place.left() - px(GRIP_REACH), place.top()),
                    size(place.size.width + px(GRIP_REACH * 2.0), place.size.height),
                );
                let surface = window.insert_hitbox(reach, HitboxBehavior::Normal);
                let on_strip = strip.as_ref().map(|strip| strip.seconds).zip(shown);
                let range = on_strip.map(|(strip, shown)| strip_range(strip, shown, place));
                let parts = on_strip.map_or_else(Vec::new, |(strip, shown)| {
                    strip_parts(strip, shown, place, window)
                });
                (place, strip, range, surface, parts)
            },
            move |_, (place, strip, range, surface, parts), window, cx| {
                window
                    .paint_quad(gpui::fill(place, rgb(ink::MODULE)).corner_radii(px(BAND_CORNER)));
                if let Some(strip) = &strip {
                    let mut drawn = drawn.borrow_mut();
                    paint_strip_areas(StripDrawn::of(&mut drawn, strip, place), window);
                    paint_strip_times(strip, place, window, cx);
                }
                if let Some(range) = range {
                    window.paint_quad(gpui::quad(
                        range,
                        px(3.0),
                        rgba(RANGE_FILL),
                        px(1.5),
                        rgba(RANGE_EDGE),
                        gpui::BorderStyle::default(),
                    ));
                }
                strip_cursors(held, &surface, &parts, window);
                strip_pointer(&view, surface, held.is_some(), window);
            },
        )
        .flex_1()
        .h_full();
        div()
            .debug_selector(|| "board-strip-band".into())
            .flex()
            .flex_1()
            .child(band_view)
    }

    #[cfg(test)]
    pub(crate) fn strip_counts(&self) -> Option<(usize, usize)> {
        Some(self.board.strip.shown.as_ref()?.counts())
    }

    /// Where the pointer presses the strip and where it lets go to make `pull`.
    #[cfg(feature = "automation")]
    pub(crate) fn strip_pull(&self, pull: StripPull) -> Result<[gpui::Point<Pixels>; 2], String> {
        if !self.board_shown() {
            return Err("this page has no strip of the recording".into());
        }
        let (Some(strip), Some(shown)) = (&self.board.strip.shown, self.asked_window()) else {
            return Err("the strip holds no reading yet".into());
        };
        let strip = strip.seconds;
        let band = self.board.strip.band.get();
        let width = f32::from(band.size.width);
        let (left, wide) = range_place(strip, shown, width);
        let at = |second: u64| {
            let offset = second
                .checked_sub(strip.first)
                .filter(|offset| *offset <= strip.span);
            let offset = offset.and_then(|offset| offset.to_f32());
            let span = strip.span.to_f32().unwrap_or(1.0);
            offset.map(|offset| offset / span * width)
        };
        let inside = |second| at(second).ok_or("second outside the strip");
        let (grip, from, to) = match pull {
            StripPull::Start(second) => (
                Grip::Start,
                left,
                left + inside(second)? - inside(shown.first)?,
            ),
            StripPull::End(second) => {
                let right = left + wide;
                let end = at(shown.first + shown.span).unwrap_or(width);
                (Grip::End, right, right + inside(second + 1)? - end)
            }
            StripPull::Range(offset) => {
                let middle = left + wide / 2.0;
                let span = strip.span.to_f32().unwrap_or(1.0);
                let travel = offset.to_f32().unwrap_or(0.0) / span * width;
                (Grip::Range, middle, middle + travel)
            }
            StripPull::Pick(first, last) => (Grip::Strip, inside(first)?, inside(last + 1)?),
            StripPull::Center(second) => (Grip::Strip, inside(second)?, inside(second)?),
        };
        let taken = grip_at(strip, shown, width, from);
        if taken != grip {
            return Err(format!(
                "a press there takes hold of {taken:?} and not {grip:?}"
            ));
        }
        let height = band.top() + band.size.height / 2.0;
        Ok([from, to].map(|x| point(band.left() + px(x), height)))
    }

    /// What the strip shows and where the range stands on it.
    #[cfg(feature = "automation")]
    pub(crate) fn strip_report(&self) -> Value {
        if !self.board_shown() {
            return Value::Null;
        }
        let strip = &self.board.strip;
        let band = strip.band.get();
        let shown = strip.shown.as_ref().map(|shown| {
            let (held, missing) = shown.counts();
            let width = f32::from(band.size.width);
            let range = self
                .asked_window()
                .map(|window| range_place(shown.seconds, window, width));
            json!({
                "first_second": shown.seconds.first,
                "last_second": shown.seconds.first + shown.seconds.span - 1,
                "refresh_seconds": shown.refresh_seconds(),
                "readings": held,
                "missing": missing,
                "range_x": range.map(|(left, _)| f32::from(band.left()) + left),
                "range_width": range.map(|(_, width)| width),
            })
        });
        json!({
            "shown": shown,
            "error": strip.error,
            "band": {
                "x": f32::from(band.left()),
                "y": f32::from(band.top()),
                "width": f32::from(band.size.width),
                "height": f32::from(band.size.height),
            },
        })
    }
}

/// What the strip draws, and of which `seconds`.
fn strip_caption(seconds: &str) -> Div {
    div()
        .flex_shrink_0()
        .w(px(CAPTION_WIDTH))
        .text_size(px(12.0))
        .line_height(px(15.0))
        .child(div().text_color(rgb(ink::VALUE)).child("Processor"))
        .child(div().text_color(rgb(ink::LABEL)).child(seconds.to_owned()))
}

/// The seconds from the strip's first to the place `x` stands for, past either end where the
/// pointer is.
fn strip_offset(strip: TimeWindow, band: Bounds<Pixels>, x: Pixels) -> f64 {
    let width = f64::from(band.size.width).max(1.0);
    f64::from(x - band.left()) / width * strip.span.to_f64().unwrap_or(0.0)
}

fn strip_range(strip: TimeWindow, shown: TimeWindow, band: Bounds<Pixels>) -> Bounds<Pixels> {
    let (left, width) = range_place(strip, shown, band.size.width.into());
    Bounds::new(
        point(band.left() + px(left), band.top()),
        size(px(width), band.size.height),
    )
}

/// The parts of the range a press takes hold of, for the pointer to say so over each.
fn strip_parts(
    strip: TimeWindow,
    shown: TimeWindow,
    band: Bounds<Pixels>,
    window: &mut Window,
) -> Vec<(Grip, Hitbox)> {
    grips(strip, shown, band.size.width.into())
        .into_iter()
        .map(|(grip, [start, end])| {
            let place = Bounds::new(
                point(band.left() + px(start), band.top()),
                size(px(end - start), band.size.height),
            );
            (grip, window.insert_hitbox(place, HitboxBehavior::Normal))
        })
        .collect()
}

fn strip_cursors(
    held: Option<Grip>,
    surface: &Hitbox,
    parts: &[(Grip, Hitbox)],
    window: &mut Window,
) {
    if let Some(grip) = held {
        window.set_window_cursor_style(match grip {
            Grip::Start | Grip::End => CursorStyle::ResizeLeftRight,
            Grip::Range => CursorStyle::ClosedHand,
            Grip::Strip => CursorStyle::Crosshair,
        });
        return;
    }
    window.set_cursor_style(CursorStyle::Crosshair, surface);
    for (grip, part) in parts {
        let style = match grip {
            Grip::Start | Grip::End => CursorStyle::ResizeLeftRight,
            Grip::Range => CursorStyle::OpenHand,
            Grip::Strip => CursorStyle::Crosshair,
        };
        window.set_cursor_style(style, part);
    }
}

/// Tells the page of a press on the band, and of the pointer wherever it goes until it lets go.
fn strip_pointer(
    view: &WeakEntity<LiveDashboard>,
    surface: Hitbox,
    held: bool,
    window: &mut Window,
) {
    let page = view.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if !phase.bubble() || event.button != MouseButton::Left || !surface.is_hovered(window) {
            return;
        }
        strip_tell(&page, cx, |page, cx| page.strip_press(event.position.x, cx));
        cx.stop_propagation();
    });
    if !held {
        return;
    }
    let page = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase.capture() {
            strip_tell(&page, cx, |page, cx| page.strip_move(event.position.x, cx));
            cx.stop_propagation();
        }
    });
    let page = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase.capture() && event.button == MouseButton::Left {
            strip_tell(&page, cx, |page, cx| {
                page.strip_move(event.position.x, cx);
                page.strip_release(cx);
            });
            cx.stop_propagation();
        }
    });
}

fn strip_tell(
    view: &WeakEntity<LiveDashboard>,
    cx: &mut App,
    tell: impl FnOnce(&mut LiveDashboard, &mut Context<LiveDashboard>),
) {
    // The window outlives its page by no event, so a page that is gone hears none.
    if let Some(page) = view.upgrade() {
        page.update(cx, tell);
    }
}

impl StripDrawn {
    /// The areas of `strip` in `band`, those of `last` where it drew the same.
    fn of<'last>(
        last: &'last mut Option<Self>,
        strip: &Rc<Strip>,
        band: Bounds<Pixels>,
    ) -> &'last [Path<Pixels>] {
        let same = |last: &Self| Rc::ptr_eq(&last.strip, strip) && last.band == band;
        if !last.as_ref().is_some_and(same) {
            *last = None;
        }
        let drawn = last.get_or_insert_with(|| {
            let columns = strip.columns(f32::from(band.size.width).floor().to_usize().unwrap_or(0));
            Self {
                strip: Rc::clone(strip),
                band,
                areas: strip_areas(&columns, band),
            }
        });
        &drawn.areas
    }
}

fn paint_strip_areas(areas: &[Path<Pixels>], window: &mut Window) {
    for area in areas {
        window.paint_path(area.clone(), rgb(ink::LABEL));
    }
}

fn paint_strip_times(strip: &Strip, band: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let width = f32::from(band.size.width);
    let mut ticks = time_ticks(strip.seconds, width);
    ticks.retain(|(share, _)| {
        let x = share * width;
        x > LABEL_ROOM && x < width - LABEL_ROOM
    });
    let below = point(band.left(), band.bottom() - px(LABEL_RISE));
    paint_time_labels(tick_labels(&ticks), below, band.size.width, window, cx);
}

/// The areas under `columns`, each a point wide, one for each stretch without a missing part.
fn strip_areas(columns: &[Option<f32>], band: Bounds<Pixels>) -> Vec<Path<Pixels>> {
    let width = f32::from(band.size.width);
    let place = |[x, height]: [f32; 2]| point(band.left() + px(x), band.bottom() - px(height));
    let mut areas = Vec::new();
    for outline in strip_outlines(columns, width) {
        let mut path = PathBuilder::fill();
        path.move_to(place(outline[0]));
        for corner in &outline[1..] {
            path.line_to(place(*corner));
        }
        path.close();
        match path.build() {
            Ok(path) => areas.push(path),
            Err(error) => eprintln!("strip path: {error}"),
        }
    }
    areas
}

/// The outline of each stretch of `columns` that holds readings, as places across the band and
/// heights above its bottom: along the readings, then back along the band's own edge.
fn strip_outlines(columns: &[Option<f32>], width: f32) -> Vec<Vec<[f32; 2]>> {
    let top = columns.iter().flatten().copied().fold(1.0, f32::max);
    let edge = |x: f32| strip_edge(x, width);
    let mut outlines = Vec::new();
    let mut start = 0;
    for run in columns.chunk_by(|left, right| left.is_some() == right.is_some()) {
        let first = start;
        start += run.len();
        let at = |index: usize| (first + index).to_f32().unwrap_or(f32::MAX);
        let heights: Vec<f32> = (run.iter().flatten())
            // A measured idle Mac still shows a line, which a missing reading does not.
            .map(|reading| (reading / top * (BAND_HEIGHT - BAND_TOP)).max(1.0))
            .collect();
        let (Some(oldest), Some(newest)) = (heights.first(), heights.last()) else {
            continue;
        };
        let along = (heights.iter().enumerate()).map(|(index, height)| (at(index) + 0.5, *height));
        let along = std::iter::once((at(0), *oldest))
            .chain(along)
            .chain([(at(run.len()), *newest)])
            .map(|(x, height)| [x, height.max(edge(x))]);
        // Only the band's rounded corners bend its edge, so the rest of it needs no place.
        let back = (0..=run.len())
            .rev()
            .filter(|index| {
                let x = at(*index);
                *index == 0 || *index == run.len() || x.min(width - x) < BAND_CORNER + 1.0
            })
            .map(|index| [at(index), edge(at(index))]);
        outlines.push(along.chain(back).collect());
    }
    outlines
}

/// How far above the band's bottom its rounded corners stand at `x`, nothing between them.
fn strip_edge(x: f32, width: f32) -> f32 {
    let inward = BAND_CORNER - x.min(width - x).clamp(0.0, BAND_CORNER);
    BAND_CORNER - (BAND_CORNER.powi(2) - inward.powi(2)).max(0.0).sqrt()
}
