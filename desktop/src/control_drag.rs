//! A drag as a hand makes it, whose moves wait for no frame. Every other command waits for the
//! frame it changed, so a drag made of them stands still between its moves and times the harness.
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use gpui::{App, Entity, Modifiers, MouseButton, MouseMoveEvent, PlatformInput, point, px};
use serde_json::{Value, json};

use super::{REPLY_TIMEOUT, answer, failure, number, word};
use crate::live_dashboard::LiveDashboard;

/// How many milliseconds pass between two moves, about as many as between two a mouse reports.
const MOVE_MS: u64 = 8;
/// How many milliseconds a drag may take.
const TAKES_MS: RangeInclusive<u64> = 1..=20_000;
// The reply comes once the drag ends, and a page that keeps the app busy ends it late.
const _: () = assert!(*TAKES_MS.end() < REPLY_TIMEOUT.as_secs() * 1_000);

/// What the page drew since a drag began.
struct Seen {
    moves: u32,
    /// How many frames the page had drawn.
    renders: u64,
    /// How many times its graphs had changed, and when they last did.
    versions: u64,
    changed: Instant,
    frames: u64,
    /// How often the graphs were found changed.
    graphs: u32,
    /// The longest they stood still.
    still: Duration,
}

/// Moves the pointer with the button down to the point of `drag-on X Y over MILLISECONDS` and
/// answers what the page drew meanwhile. Each move goes where a hand would be by then, so a page
/// that keeps the app busy gets fewer moves and not a longer drag.
pub(super) async fn respond_over(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<String> {
    let (to, takes_ms) = match respond_over_asked(words) {
        Ok(asked) => asked,
        Err(error) => return Some(answer(Err(error))),
    };
    let takes = Duration::from_millis(takes_ms);
    let begun = cx.background_executor().now();
    let (held, from, mut seen) = cx
        .update(|window, cx| {
            let seen = Seen::new(begun, dashboard, cx);
            (holds(dashboard.read(cx)), window.mouse_position(), seen)
        })
        .ok()?;
    if !held {
        return Some(failure("no drag is held; send drag with hold first"));
    }

    for _ in 0..takes_ms.div_ceil(MOVE_MS) {
        let timer = cx
            .background_executor()
            .timer(Duration::from_millis(MOVE_MS));
        timer.await;
        let now = cx.background_executor().now();
        let share = now.duration_since(begun).div_duration_f32(takes).min(1.0);
        let to = PlatformInput::MouseMove(MouseMoveEvent {
            position: from + (to - from) * share,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
        cx.update(|window, cx| {
            window.dispatch_event(to, cx);
            seen.look(now, dashboard, cx);
        })
        .ok()?;
        if share >= 1.0 {
            break;
        }
    }
    Some(answer(Ok(seen.report())))
}

/// Whether the button a command left down holds a stretch of a chart, the strip or a module.
fn holds(page: &LiveDashboard) -> bool {
    page.drag.is_some()
        || page.strip_stretch().is_some()
        || page.edit().is_some_and(|edit| edit.held().is_some())
}

/// Where `words` have the pointer go, and over how many milliseconds.
fn respond_over_asked(words: &[&str]) -> Result<(gpui::Point<gpui::Pixels>, u64), String> {
    let to = point(px(number(words, 1)?), px(number(words, 2)?));
    let takes_ms = word(words, 4)?.parse().ok();
    let takes_ms = takes_ms.filter(|takes| TAKES_MS.contains(takes));
    let (least, most) = (TAKES_MS.start(), TAKES_MS.end());
    let refusal = || format!("a drag takes {least} to {most} milliseconds");
    Ok((to, takes_ms.ok_or_else(refusal)?))
}

impl Seen {
    fn new(now: Instant, dashboard: &Entity<LiveDashboard>, cx: &App) -> Self {
        let page = dashboard.read(cx);
        Self {
            moves: 0,
            renders: page.renders,
            versions: page.plots.versions(),
            changed: now,
            frames: 0,
            graphs: 0,
            still: Duration::ZERO,
        }
    }

    /// Looks at the page at `now`, right after a move.
    fn look(&mut self, now: Instant, dashboard: &Entity<LiveDashboard>, cx: &App) {
        let page = dashboard.read(cx);
        self.moves += 1;
        self.frames = page.renders - self.renders;
        self.still = self.still.max(now.duration_since(self.changed));
        let versions = page.plots.versions();
        if versions != self.versions {
            self.versions = versions;
            self.changed = now;
            self.graphs += 1;
        }
    }

    fn report(&self) -> Value {
        json!({
            "moves": self.moves,
            "frames": self.frames,
            "graphs": self.graphs,
            "graphs_ms_max": u64::try_from(self.still.as_millis()).unwrap_or(u64::MAX),
        })
    }
}
