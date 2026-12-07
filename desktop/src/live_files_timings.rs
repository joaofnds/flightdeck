//! How long each second the files' chart drew took to reach it, which a timed run reports.
use std::collections::VecDeque;
use std::time::Duration;

use serde_json::{Value, json};

#[cfg(test)]
#[path = "live_files_timings_tests.rs"]
mod tests;

/// The drawn seconds the report keeps, more than a minute's run draws.
pub const DRAWS_MAX: usize = 64;

/// The latest seconds the files' chart drew, and how long each took to reach it.
pub struct FilesTimings {
    /// Oldest first.
    latest: VecDeque<FilesTiming>,
    /// Every second drawn since the app started, so a reader can tell how many it missed.
    count: u64,
}

/// One second the files' chart drew.
pub struct FilesTiming {
    /// The wall second the recording read it in.
    pub second: u64,
    /// From the tick that took the second's readings to the watch seeing it appended, none where
    /// the chart drew it before the watch saw it.
    pub append: Option<Duration>,
    /// From the watch seeing the second appended to the frame that drew it, none where the chart
    /// drew it before the watch saw it.
    pub draw: Option<Duration>,
}

impl FilesTimings {
    pub fn new() -> Self {
        Self {
            latest: VecDeque::with_capacity(DRAWS_MAX),
            count: 0,
        }
    }

    pub fn push(&mut self, timing: FilesTiming) {
        if self.latest.len() == DRAWS_MAX {
            assert!(self.latest.pop_front().is_some());
        }
        self.latest.push_back(timing);
        assert!(self.latest.len() <= DRAWS_MAX);
        self.count += 1;
    }

    /// The latest drawn seconds, oldest first, with each time in milliseconds.
    pub fn report(&self) -> Value {
        let milliseconds = |time: Option<Duration>| time.map(|time| time.as_secs_f64() * 1000.0);
        let latest: Vec<Value> = self
            .latest
            .iter()
            .map(|timing| {
                json!({"second": timing.second, "append_ms": milliseconds(timing.append),
                    "draw_ms": milliseconds(timing.draw)})
            })
            .collect();
        json!({"count": self.count, "latest": latest})
    }
}
