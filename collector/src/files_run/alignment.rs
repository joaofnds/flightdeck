//! Where in the second the ticks fall due. What the SMC shows of the Mac's power is the mean of
//! the second before it renewed it, while the work of every process is counted up to the tick, so a
//! tick long after a renewal would stand the power of one second beside the work of the next. A
//! recorder starts at any place of the second, since a window that opens waits for its first
//! tick, and moves its ticks to just after a renewal once it has seen one.
use std::io;

use collector::clock::{ObservationTimes, Timebase};
use collector::schedule::Schedule;

use super::{TICK_PERIOD_NS, TickRecorded, wall_due};

/// How long after a renewal was seen the ticks are to fall due.
const AFTER_RENEWAL_NS: u64 = 20_000_000;
/// How far from there they may stay. The renewals came within 4 ms of their place, which leaves
/// every tick after one.
const NEAR_NS: u64 = 15_000_000;
const _: () = assert!(NEAR_NS + 4_000_000 < AFTER_RENEWAL_NS);
/// The most one tick moves, so a live chart that expects a reading a second never waits long.
const SLIDE_NS_MAX: u64 = 100_000_000;
/// The ticks between two looks for a renewal.
const LOOK_TICKS: u64 = 600;
/// The ticks missed at once that tell a sleep from a slow tick, since the SMC's seconds may have
/// another place among the recorder's after one.
const SLEPT_TICKS: u64 = 10;

pub(super) struct Alignment {
    timebase: Timebase,
    /// The `_NS` lengths above, in clock ticks.
    after_renewal: u64,
    near: u64,
    slide_max: i64,
    /// A moment the ticks are on their way to, or `None` once they are there.
    moment: Option<u64>,
    /// The tick from which to look for a renewal again.
    look_from: u64,
}

impl Alignment {
    pub(super) fn new(timebase: Timebase) -> io::Result<Self> {
        Ok(Self {
            timebase,
            after_renewal: timebase.ticks(AFTER_RENEWAL_NS)?,
            near: timebase.ticks(NEAR_NS)?,
            slide_max: timebase.ticks(SLIDE_NS_MAX)?.cast_signed(),
            moment: None,
            look_from: LOOK_TICKS,
        })
    }

    /// Moves the ticks after `tick` a step nearer to just after a renewal, given the clock at one
    /// seen since the last call and the clocks at `times`, which are past the deadline of `tick`.
    /// Each step looks at the wall clock again, since a user can set it on the way.
    pub(super) fn ease(
        &mut self,
        schedule: &mut Schedule,
        tick: u64,
        renewed_at: Option<u64>,
        times: &ObservationTimes,
    ) -> io::Result<()> {
        if let Some(renewed_at) = renewed_at {
            self.moment = Some(renewed_at + self.after_renewal);
        }
        let Some(moment) = self.moment else {
            return Ok(());
        };

        let wall_ns = wall_due(times, self.timebase.nanoseconds(schedule.deadline(tick))?);
        let into_second = self.timebase.ticks(wall_ns % TICK_PERIOD_NS)?;
        let slide = schedule.slide_to(moment, into_second, self.near);
        let step = slide.clamp(-self.slide_max, self.slide_max);
        schedule.slide(step);
        if step == slide {
            self.moment = None;
        }
        Ok(())
    }

    /// Whether to look for a renewal once `recorded` stood for tick `requested`.
    pub(super) fn looks(&mut self, recorded: &TickRecorded, requested: u64) -> bool {
        let slept = recorded.following - requested > SLEPT_TICKS;
        if !slept && recorded.tick < self.look_from {
            return false;
        }

        self.look_from = recorded.tick + LOOK_TICKS;
        true
    }
}

#[cfg(test)]
mod tests;
