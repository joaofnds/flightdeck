use std::io;

use crate::clock;

/// When each tick of a run falls due: tick 1 at `start`, and each after it `period` clock ticks on.
#[derive(Debug)]
pub struct Schedule {
    start: u64,
    period: u64,
}

impl Schedule {
    /// Starts a schedule whose first tick is due now and the others `period` clock ticks apart, or
    /// an error for a period of 0, which would put every tick at the start.
    pub fn starting_now(period: u64) -> io::Result<Self> {
        if period == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a schedule's period is 0 clock ticks",
            ));
        }

        Ok(Self {
            start: clock::now(),
            period,
        })
    }

    /// Gives the clock reading at which `tick` falls due.
    #[must_use]
    pub fn deadline(&self, tick: u64) -> u64 {
        assert!(self.period > 0);
        assert!(tick > 0);

        self.start + (tick - 1) * self.period
    }

    /// Gives the tick a read of `requested` that began at `started_at` stands for: `requested`, or
    /// the last tick due by then where the read began past its deadline, as after the Mac slept,
    /// so the ticks it missed stay missed rather than one tick spanning them.
    #[must_use]
    pub fn tick_read(&self, requested: u64, started_at: u64) -> u64 {
        requested.max(self.first_ahead_of(started_at).saturating_sub(1))
    }

    /// Gives the first tick whose deadline is past `now`.
    #[must_use]
    pub fn first_ahead_of(&self, now: u64) -> u64 {
        assert!(self.period > 0);

        let tick = if now < self.start {
            1
        } else {
            (now - self.start) / self.period + 2 // The division floors.
        };

        assert!(now < self.deadline(tick));
        if tick > 1 {
            assert!(self.deadline(tick - 1) <= now);
        }
        tick
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_tick_falls_due_as_the_schedule_starts() {
        // Goal: a run reads the Mac as soon as it can, since a window that opens waits for it.
        // Method: read the clock before and after starting a schedule.
        let before = clock::now();

        let schedule = Schedule::starting_now(24).unwrap();

        let after = clock::now();
        assert!(before <= schedule.deadline(1));
        assert!(schedule.deadline(1) <= after);
    }

    #[test]
    fn puts_each_tick_a_period_after_the_one_before() {
        // Goal: tick n falls due n - 1 periods after the first.
        // Method: read the deadlines of ticks 1, 2 and 11 of a schedule of 24-tick periods.
        let schedule = Schedule::starting_now(24).unwrap();
        let start = schedule.deadline(1);

        assert_eq!(
            [start, start + 24, start + 240],
            [1, 2, 11].map(|tick| schedule.deadline(tick))
        );
    }

    #[test]
    fn gives_the_first_tick_whose_deadline_is_still_ahead() {
        // Goal: the tick ahead of a time is the first whose deadline is past it, so a time on
        // a deadline belongs to the tick before.
        // Method: ask at the start, inside the first period, on its end, and three periods on.
        let schedule = Schedule::starting_now(24).unwrap();
        let start = schedule.deadline(1);

        assert_eq!(
            [2, 2, 3, 5],
            [start, start + 23, start + 24, start + 90].map(|now| schedule.first_ahead_of(now))
        );
    }

    #[test]
    fn gives_the_first_tick_before_the_start() {
        // Goal: before the start, the first tick is still ahead, never a later one.
        // Method: ask one clock tick before the start.
        let schedule = Schedule::starting_now(24).unwrap();

        assert_eq!(1, schedule.first_ahead_of(schedule.deadline(1) - 1));
    }

    #[test]
    fn refuses_a_period_of_0() {
        // Goal: a period of 0 clock ticks is an error, since every tick would fall due at the
        // start.
        // Method: start a schedule of 0-tick periods.
        let schedule = Schedule::starting_now(0);

        assert_eq!(io::ErrorKind::InvalidInput, schedule.unwrap_err().kind());
    }
}
