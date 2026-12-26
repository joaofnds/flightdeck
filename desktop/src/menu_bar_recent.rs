//! The seconds the recorder told of last, which the menu bar's bars, rings and numbers show.
use std::collections::VecDeque;
use std::time::Duration;

use collector::files::told::Readings;
use recording_files::lines::Line;

use crate::menu_bar_popover::NOW_SECONDS;

/// What the last seconds read. A reading of one second jumps about, so what shows it as now takes
/// the mean of these.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Recent {
    /// By their ticks, the oldest first, of the last `NOW_SECONDS` ticks.
    readings: VecDeque<Readings>,
    /// The moment the newest was told.
    told: Duration,
}

impl Recent {
    /// Takes what the recorder told `now`.
    pub(crate) fn take(&mut self, now: Duration, readings: &Readings) {
        let goes_on = |last: &Readings| last.tick < readings.tick;
        if !self.readings.back().is_none_or(goes_on) {
            self.readings.clear();
        }
        self.readings.push_back(*readings);
        self.readings
            .retain(|held| readings.tick - held.tick < NOW_SECONDS);
        self.told = now;
    }

    /// Whether what it holds stands for the Mac at `now`.
    pub(crate) fn stands(&self, now: Duration) -> bool {
        !self.readings.is_empty()
            && now.saturating_sub(self.told) <= Duration::from_secs(NOW_SECONDS)
    }

    /// The wall second of the newest, none before the first.
    pub(crate) fn wall_second(&self) -> Option<u64> {
        self.readings.back().map(|newest| newest.wall_second)
    }

    /// The mean of `line` over the seconds that read it, none where none did.
    pub(crate) fn mean(&self, line: Line) -> Option<f64> {
        let read = self
            .readings
            .iter()
            .filter_map(|readings| readings.value(line));
        let (sum, count) = read.fold((0.0, 0_u32), |(sum, count), value| (sum + value, count + 1));
        (count > 0).then(|| sum / f64::from(count))
    }

    /// The newest reading of `line`, none where no second held has one.
    pub(crate) fn newest(&self, line: Line) -> Option<f64> {
        let mut newest_first = self.readings.iter().rev();
        newest_first.find_map(|readings| readings.value(line))
    }
}

#[cfg(test)]
#[path = "menu_bar_recent_tests.rs"]
pub(crate) mod tests;
