//! The popover under the menu bar's graph while it stands open. It reads the recording apart from
//! the window, which may be closed, and only while it is open. A press outside it, a second click
//! on the graph or Escape closes it.
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    App, Bounds, Context, DisplayId, FocusHandle, Global, Pixels, Point, Task, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, point, prelude::*, px,
};

use super::background;
use super::collection::collector_notice;
use super::menu_bar::{Schedule, newest_second, since_epoch};
use super::preferences;
use crate::live_board::ink;
use crate::live_minutes::{MinutesError, MinutesRead, MinutesReader};
use crate::live_plot::{Page, Plots, stage};
use crate::menu_bar::{MenuBarItem, Place};
use crate::menu_bar_popover::{self, NOW_SECONDS, PopoverRead};
use notice::Notice;

#[path = "live_popover_notice.rs"]
mod notice;
#[path = "live_popover_view.rs"]
mod view;

/// How far below the menu bar it stands, and the least it stands from the sides of the screen.
const BELOW_BAR: Pixels = px(2.0);
const SIDE_GAP: Pixels = px(8.0);
/// How long it waits to open for the recording to be read, so that it opens whole. Most reads take
/// a small part of that, and one from a busy disk comes after it.
const OPEN_WAIT_MAX: Duration = Duration::from_millis(200);
/// How long after a press outside closed the popover a click on the graph is still that press.
/// macOS may take the keys from the popover as the press begins, and the click comes as it ends,
/// which would open the popover again.
const CLOSED_BY_PRESS: Duration = Duration::from_millis(500);

/// The popover that stands open, and when a press outside closed the last one.
#[derive(Default)]
struct Opened {
    window: Option<WindowHandle<Popover>>,
    pressed_outside: Option<Instant>,
}

impl Global for Opened {}

pub(super) struct Popover {
    clock: Box<dyn Fn() -> SystemTime>,
    /// None while a read has it.
    reader: Option<MinutesReader>,
    schedule: Schedule,
    /// Why the last read failed, so that each reason is reported once.
    failed: Option<MinutesError>,
    plots: Plots,
    /// None before the first read, and where the recording has no reading of these minutes.
    read: Option<PopoverRead>,
    /// How far across the processor's plot the pointer is, none while it is elsewhere.
    pointed: Option<f32>,
    /// What is wrong with the recording, none while nothing is.
    notice: Option<Notice>,
    focus: FocusHandle,
    /// Where it was opened on its screen.
    #[cfg(feature = "automation")]
    place: Bounds<Pixels>,
}

/// What a read gives back: what read, and what it found.
type Read = (MinutesReader, Result<Option<MinutesRead>, MinutesError>);

/// Opens the popover, or closes the open one, as a click on the graph asks.
pub(super) fn toggle(cx: &mut App) {
    let pressed = cx.default_global::<Opened>().pressed_outside.take();
    if close(cx) || pressed.is_some_and(|pressed| pressed.elapsed() < CLOSED_BY_PRESS) {
        return;
    }

    let place = cx.try_global::<MenuBarItem>().and_then(MenuBarItem::place);
    if let Err(error) = open(place, Box::new(SystemTime::now), cx) {
        eprintln!("Flightdeck cannot open its popover: {error}");
    }
}

/// Closes the popover. False where none is open.
pub(super) fn close(cx: &mut App) -> bool {
    let window = cx.default_global::<Opened>().window.take();
    window.is_some_and(|window| {
        let closed = window.update(cx, |_, window, _| window.remove_window());
        closed.is_ok()
    })
}

/// Whether the popover is open, as far as the app was told.
pub(super) fn is_open(cx: &App) -> bool {
    let opened = cx.try_global::<Opened>();
    opened.is_some_and(|opened| opened.window.is_some())
}

/// The popover's window, for a command to drive, none while it is closed.
#[cfg(feature = "automation")]
pub(crate) fn popover_window(cx: &App) -> Option<gpui::AnyWindowHandle> {
    let opened = cx.try_global::<Opened>()?;
    opened.window.map(Into::into)
}

/// What the popover shows: where it stands on its screen, what it says and how its plots stand.
/// None while it is closed.
#[cfg(feature = "automation")]
pub(crate) fn popover_report(cx: &App) -> Option<serde_json::Value> {
    let window = cx.try_global::<Opened>()?.window?;
    let popover = window.read(cx).ok()?;
    let now = cx.background_executor().now();
    let place = popover.place;
    Some(serde_json::json!({
        "x": f32::from(place.left()),
        "y": f32::from(place.top()),
        "width": f32::from(place.size.width),
        "height": f32::from(place.size.height),
        "notice": popover.notice,
        "pointed": popover.pointed_second(now),
        "said": popover.said(now),
        "plots": popover.plots.report(now),
    }))
}

/// Has the open popover say how the recording goes, and read the minutes again where the recorder,
/// whose last tick written is `appended`, wrote another.
pub(super) fn follow(appended: Option<u64>, cx: &mut App) {
    let opened = cx.try_global::<Opened>().and_then(|opened| opened.window);
    let Some(window) = opened else {
        return;
    };
    let followed = window.update(cx, |popover, window, cx| {
        popover.follow_status(window, cx);
        if let Some(appended) = appended {
            popover.follow(appended, cx);
        }
    });
    if let Err(error) = followed {
        eprintln!("Flightdeck's popover closed on its own: {error}");
        cx.global_mut::<Opened>().window = None;
    }
}

/// Opens the popover under the item that stands at `place`, in the middle of the screen where macOS
/// shows it on none.
fn open(
    place: Option<Place>,
    clock: Box<dyn Fn() -> SystemTime>,
    cx: &mut App,
) -> Result<(), String> {
    let now = since_epoch(clock()).as_secs();
    let notice = notice_of(newest_second(cx), now, cx);
    let sides = view::sides(notice.as_ref(), cx);
    let bounds = match &place {
        Some(place) => Bounds::new(corner(place), sides),
        None => Bounds::centered(None, sides, cx),
    };
    let reopening = background::reopening(cx);
    // A command shows the popover of a controlled app, out of the user's way.
    let shows = !reopening.controlled;
    let recording = reopening.files.clone();
    let reader = menu_bar_popover::reader(recording, preferences::colors(cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: place.map(|place| DisplayId::new(place.display)),
        titlebar: None,
        // One that takes the keys without bringing the app forward.
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        show: shows,
        focus: shows,
        ..Default::default()
    };
    let window = cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let mut popover = Popover::new(reader, clock, window, cx);
            popover.notice = notice;
            popover
        })
    });
    let window = window.map_err(|error| error.to_string())?;
    #[cfg(feature = "automation")]
    {
        let placed = window.update(cx, |popover, _, _| popover.place = bounds);
        placed.map_err(|error| error.to_string())?;
    }
    cx.default_global::<Opened>().window = Some(window);
    Ok(())
}

/// Where the upper left corner of the popover stands on the screen: under the item's left edge, or
/// as near to it as leaves the popover whole.
fn corner(place: &Place) -> Point<Pixels> {
    let right = place.screen.width - view::width() - SIDE_GAP;
    let left = place.item.left().min(right).max(SIDE_GAP);
    point(left, place.item.bottom() + BELOW_BAR)
}

/// What is wrong with the recording at the second `now`, where `newest` is its newest reading.
fn notice_of(newest: Option<u64>, now: u64, cx: &App) -> Option<Notice> {
    let status = collector_notice(cx)?;
    let last = newest.filter(|newest| now.saturating_sub(*newest) > NOW_SECONDS);
    Some(Notice::new(status, last, now))
}

impl Popover {
    fn new(
        reader: MinutesReader,
        clock: Box<dyn Fn() -> SystemTime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut plots = Plots::new();
        // A popover without layers has no charts, so this says why.
        match stage::install(window, ink::MODULE) {
            Ok(studio) => plots.draw_with(studio),
            Err(error) => eprintln!("Flightdeck cannot draw its popover's charts: {error}"),
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut popover = Self {
            clock,
            reader: Some(reader),
            schedule: Schedule::new(1),
            failed: None,
            plots,
            read: None,
            pointed: None,
            notice: None,
            focus,
            #[cfg(feature = "automation")]
            place: Bounds::default(),
        };
        Self::close_outside(window, cx);
        popover.read_first(cx);
        popover
    }

    /// Closes it once it loses the keys it had, as it does to a press anywhere else.
    fn close_outside(window: &mut Window, cx: &mut Context<Self>) {
        let mut had_keys = false;
        let watched = cx.observe_window_activation(window, move |_, window, cx| {
            if window.is_window_active() {
                had_keys = true;
            } else if had_keys {
                let opened = cx.default_global::<Opened>();
                opened.window = None;
                opened.pressed_outside = Some(Instant::now());
                window.remove_window();
            }
        });
        watched.detach();
    }

    fn read_first(&mut self, cx: &mut Context<Self>) {
        let Some(reading) = self.reading(cx) else {
            unreachable!("nothing has read yet");
        };
        let waited = cx
            .foreground_executor()
            .block_with_timeout(OPEN_WAIT_MAX, reading);
        match waited {
            Ok(read) => self.show(read, cx),
            Err(reading) => Self::show_once(reading, cx),
        }
    }

    fn follow(&mut self, appended: u64, cx: &mut Context<Self>) {
        if !self.schedule.due(appended) {
            return;
        }
        if let Some(reading) = self.reading(cx) {
            self.schedule.asks(appended);
            Self::show_once(reading, cx);
        }
    }

    /// Says what is wrong with the recording now, in a popover as much taller as that takes.
    fn follow_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = self.read.as_ref().map(|read| read.newest().wall_second);
        let now = since_epoch((self.clock)()).as_secs();
        let notice = notice_of(read.or_else(|| newest_second(cx)), now, cx);
        if notice == self.notice {
            return;
        }
        let before = view::sides(self.notice.as_ref(), cx);
        let had_button = self.notice.as_ref().is_some_and(Notice::retries);
        self.notice = notice;
        let sides = view::sides(self.notice.as_ref(), cx);
        if sides != before {
            window.resize(sides);
        }
        if had_button {
            // The button may have the keys, which would leave with it.
            window.focus(&self.focus, cx);
        }
        #[cfg(feature = "automation")]
        {
            self.place.size = sides;
        }
        cx.notify();
    }

    /// Begins to read the minutes up to now, none while another read goes on.
    fn reading(&mut self, cx: &Context<Self>) -> Option<Task<Read>> {
        let mut reader = self.reader.take()?;
        let end = since_epoch((self.clock)()).as_secs() + 1;
        Some(cx.background_executor().spawn(async move {
            let read = reader.read(end);
            (reader, read)
        }))
    }

    /// Shows what `reading` gives once it is there.
    fn show_once(reading: impl Future<Output = Read> + 'static, cx: &Context<Self>) {
        let shows = cx.spawn(async move |popover, cx| {
            let read = reading.await;
            // One closed meanwhile has nothing to show.
            if let Some(popover) = popover.upgrade() {
                popover.update(cx, |popover, cx| popover.show(read, cx));
            }
        });
        shows.detach();
    }

    /// Shows what was read. A read that failed leaves what stood before it.
    fn show(&mut self, (reader, read): Read, cx: &mut Context<Self>) {
        self.reader = Some(reader);
        let failed = read.as_ref().err().cloned();
        if let Some(failed) = failed.as_ref().filter(|_| failed != self.failed) {
            eprintln!("popover: {failed:?}");
        }
        self.failed = failed;
        if let Ok(read) = read {
            self.schedule.read(read.as_ref().map(|read| read.newest));
            self.read = read.and_then(PopoverRead::of);
        }
        cx.notify();
    }

    /// Brings the live window forward in place of the popover, holding `second` where there is one.
    fn show_window(second: Option<u64>, window: &mut Window, cx: &mut App) {
        cx.default_global::<Opened>().window = None;
        window.remove_window();
        // The window opens once this one is done with the press.
        cx.defer(move |cx| match second {
            Some(second) => background::show_second(second, cx),
            None => background::show(cx),
        });
    }

    /// The second under the pointer at `now`.
    fn pointed_second(&self, now: Instant) -> Option<u64> {
        let axis = self.plots.axis(&view::processor_key(), now)?;
        axis.second_at(self.pointed?)
    }
}

impl Page for Popover {
    fn plots(&self) -> &Plots {
        &self.plots
    }
}

#[cfg(test)]
#[path = "live_popover_tests.rs"]
mod tests;
