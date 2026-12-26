//! The seconds the recorder told of last, which the menu bar's bars, rings and numbers show.
use std::collections::VecDeque;
use std::time::Duration;

use collector::files::told::{Cores, Readings};
use recording_files::lines::Line;

use crate::menu_bar_popover::NOW_SECONDS;

/// What the last seconds read. A reading of one second jumps about, so what shows it as now takes
/// the mean of these.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Recent {
    /// By their ticks, the oldest first, of the last `NOW_SECONDS` ticks.
    readings: VecDeque<Readings>,
    /// How busy each core was in those of the ticks that told it.
    cores: VecDeque<Cores>,
    /// The moment the newest was told.
    told: Duration,
}

impl Recent {
    /// Takes what the recorder told `now`.
    pub(crate) fn take(&mut self, now: Duration, readings: &Readings) {
        let goes_on = |last: &Readings| last.tick < readings.tick;
        if !self.readings.back().is_none_or(goes_on) {
            self.readings.clear();
            self.cores.clear();
        }
        self.readings.push_back(*readings);
        self.readings
            .retain(|held| readings.tick - held.tick < NOW_SECONDS);
        self.cores
            .retain(|held| readings.tick - held.tick < NOW_SECONDS);
        self.told = now;
    }

    /// Takes how busy each core was in the second told last, whose readings come first.
    pub(crate) fn take_cores(&mut self, cores: &Cores) {
        let newest = self.readings.back();
        let of_newest = newest.is_some_and(|newest| newest.tick == cores.tick);
        let taken = self
            .cores
            .back()
            .is_some_and(|last| last.tick == cores.tick);
        if of_newest && !taken {
            self.cores.push_back(*cores);
        }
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

    /// The share each core was busy for over the seconds that read it, none for one that none did.
    pub(crate) fn cores(&self) -> Vec<Option<f64>> {
        let told = self.cores.iter().map(|cores| cores.busy_percents().len());
        let share = |core: usize| {
            let seconds = self.cores.iter();
            let read = seconds.filter_map(|cores| *cores.busy_percents().get(core)?);
            let (sum, count) = read.fold((0.0, 0_u32), |(sum, count), percent| {
                (sum + f64::from(percent), count + 1)
            });
            (count > 0).then(|| sum / f64::from(count) / 100.0)
        };
        (0..told.max().unwrap_or(0)).map(share).collect()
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
