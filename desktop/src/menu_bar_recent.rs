//! The seconds the recorder told of last, which the menu bar shows.
use std::collections::VecDeque;
use std::time::Duration;

use collector::files::told::{Apps, Cores, Readings};
use recording_files::lines::Line;
use recording_files::work::AppHash;

use crate::menu_bar_popover::NOW_SECONDS;

/// The seconds held, which are more than any graph of the menu bar draws from.
pub(crate) const HELD_SECONDS: u64 = 600;

/// What the last seconds read. A reading of one second jumps about, so what shows it as now takes
/// the mean of the last `NOW_SECONDS`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Recent {
    /// By their ticks, the oldest first, of the last `HELD_SECONDS` ticks.
    readings: VecDeque<Readings>,
    /// What the Apps did in those of the ticks that told it.
    apps: VecDeque<Worked>,
    /// How busy each core was in those of the last `NOW_SECONDS` ticks that told it.
    cores: VecDeque<Cores>,
    /// The moment the newest was told.
    told: Duration,
}

/// A second of which the recorder told all that it tells.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WholeSecond {
    pub readings: Readings,
    pub apps: Worked,
}

/// What the Apps of a second did, by as many of its lines as came.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Worked {
    pub tick: u64,
    /// The continuous nanoseconds since the tick before it, in which they worked.
    pub elapsed_ns: u64,
    /// The Apps that all of its lines tell of.
    pub told_apart: usize,
    /// Those that the lines which came tell of.
    pub apps: Vec<(AppHash, i64)>,
    /// What the Apps did together that no line tells apart.
    pub others_ns: i64,
}

impl Recent {
    /// Takes what the recorder told `now`.
    pub(crate) fn take(&mut self, now: Duration, readings: &Readings) {
        let goes_on = |last: &Readings| last.tick < readings.tick;
        if !self.readings.back().is_none_or(goes_on) {
            self.readings.clear();
            self.apps.clear();
            self.cores.clear();
        }
        self.readings.push_back(*readings);
        let_go(&mut self.readings, |held| {
            readings.tick - held.tick >= HELD_SECONDS
        });
        let_go(&mut self.apps, |held| {
            readings.tick - held.tick >= HELD_SECONDS
        });
        let_go(&mut self.cores, |held| {
            readings.tick - held.tick >= NOW_SECONDS
        });
        self.told = now;
    }

    /// Takes a line of what the Apps did in the second told last, whose readings come first.
    pub(crate) fn take_apps(&mut self, apps: &Apps) {
        let newest = self.readings.back();
        if newest.is_none_or(|newest| newest.tick != apps.tick) {
            return;
        }
        let last = self.apps.back_mut();
        if let Some(last) = last.filter(|last| last.tick == apps.tick) {
            last.take(apps);
        } else {
            self.apps.push_back(Worked::of(apps));
        }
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
        let read = self.now().filter_map(|readings| readings.value(line));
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
        self.now().find_map(|readings| readings.value(line))
    }

    /// The last seconds that stand for now, the newest first.
    fn now(&self) -> impl Iterator<Item = &Readings> {
        let newest = self.readings.back().map_or(0, |newest| newest.tick);
        let newest_first = self.readings.iter().rev();
        newest_first.take_while(move |held| newest - held.tick < NOW_SECONDS)
    }

    /// The last seconds up to `tick`, `count` at most and the oldest first, that it was told whole
    /// and without a break. None before a tick the recorder missed, a line the pipe had no room
    /// for or a clock that was set, and none at all while `tick` is not told whole.
    pub(crate) fn last(&self, tick: u64, count: usize) -> Vec<WholeSecond> {
        let newest_first = self.readings.iter().rev().zip(self.apps.iter().rev());
        let mut told: Vec<WholeSecond> = Vec::with_capacity(count);
        for (readings, apps) in newest_first.take(count) {
            let follows = told.last().map_or(readings.tick == tick, |next| {
                let next = next.readings;
                next.tick == readings.tick + 1 && next.wall_second == readings.wall_second + 1
            });
            if !follows || apps.tick != readings.tick || !apps.is_whole() {
                break;
            }
            told.push(WholeSecond {
                readings: *readings,
                apps: apps.clone(),
            });
        }
        told.reverse();

        // A clock set back names seconds again, and only the files hold both readings of those.
        let before = self.readings.iter().take(self.readings.len() - told.len());
        let named = before.map(|readings| readings.wall_second).max();
        told.retain(|one| named.is_none_or(|named| named < one.readings.wall_second));
        told
    }
}

impl Worked {
    /// By the first of its lines to come.
    fn of(line: &Apps) -> Self {
        Self {
            tick: line.tick,
            elapsed_ns: line.elapsed_ns,
            told_apart: line.told_apart,
            apps: line.apps().to_vec(),
            others_ns: line.others_ns,
        }
    }

    /// Takes another of its lines.
    fn take(&mut self, line: &Apps) {
        if self.apps.len() + line.apps().len() <= self.told_apart {
            self.apps.extend_from_slice(line.apps());
        }
    }

    /// Whether all of its lines came. In one that lacks some, an App that worked looks at rest.
    fn is_whole(&self) -> bool {
        self.apps.len() == self.told_apart
    }
}

/// Lets go of the oldest of `held` that are `past`.
fn let_go<T>(held: &mut VecDeque<T>, past: impl Fn(&T) -> bool) {
    let count = held.iter().take_while(|one| past(one)).count();
    held.drain(..count);
}

#[cfg(test)]
#[path = "menu_bar_recent_tests.rs"]
pub(crate) mod tests;
