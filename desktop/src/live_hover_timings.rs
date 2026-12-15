use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[cfg(test)]
#[path = "live_hover_timings_tests.rs"]
pub(crate) mod tests;

/// The hovers the report keeps, more than one scrub across a chart moves through.
pub const HOVERS_MAX: usize = 64;

/// The latest hovers of the page's charts and how long each took, which the app measures
/// itself, since a reader outside it waits for the app's tick to see a hover at all.
pub struct HoverTimings {
    /// Oldest first.
    latest: VecDeque<HoverTiming>,
    /// Every hover recorded since the app started, so a reader can tell how many it missed.
    count: u64,
    /// Assigned at the start, since another input can interrupt a pending read.
    started: u64,
}

#[derive(Clone, Copy)]
pub struct HoverStart {
    pub id: u64,
    pub at: Instant,
}

/// One hover of a chart by the pointer.
pub struct HoverTiming {
    pub id: u64,
    pub route: String,
    pub second: u64,
    /// From the app handling the pointer move to the page holding the hovered second's complete
    /// readings, or none where the hover ended, or its read failed, first.
    pub complete: Option<Duration>,
}

impl HoverTimings {
    pub fn new() -> Self {
        Self {
            latest: VecDeque::with_capacity(HOVERS_MAX),
            count: 0,
            started: 0,
        }
    }

    pub fn start(&mut self, at: Instant) -> HoverStart {
        self.started = self.started.strict_add(1);
        HoverStart {
            id: self.started,
            at,
        }
    }

    #[cfg(feature = "automation")]
    pub fn started(&self) -> u64 {
        self.started
    }

    pub fn push(&mut self, timing: HoverTiming) {
        if self.latest.len() == HOVERS_MAX {
            assert!(self.latest.pop_front().is_some());
        }
        self.latest.push_back(timing);
        assert!(self.latest.len() <= HOVERS_MAX);
        self.count += 1;
    }

    /// The latest hovers, oldest first, with each time in milliseconds.
    pub fn report(&self) -> Value {
        let latest: Vec<Value> = self
            .latest
            .iter()
            .map(|timing| {
                let complete_ms = timing
                    .complete
                    .map(|complete| complete.as_secs_f64() * 1000.0);
                json!({
                    "hover_id": timing.id,
                    "route": timing.route,
                    "second": timing.second,
                    "complete_ms": complete_ms,
                })
            })
            .collect();
        json!({"count": self.count, "latest": latest})
    }
}
