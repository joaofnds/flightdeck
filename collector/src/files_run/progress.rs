//! One current report on either side of each append. The seal thread only copies its
//! last result under the lock. Neither a pipe write nor a disk operation holds the lock.
use std::io;
use std::sync::{Arc, Mutex};

use collector::clock::Timebase;
use collector::diagnostics;
use collector::files::told::{self, Progress, Reason};
use recording_files::lifecycle::{ChildBuild, Outcome, Sealer};

use super::{TICK_PERIOD_NS, checkpoint::Position, tell};

#[derive(Default)]
pub(super) struct Seals {
    tick: u64,
    deferred: bool,
    age_ns: u64,
}

impl Seals {
    pub(super) fn observe(&mut self, sealer: &Sealer<ChildBuild>) {
        self.tick = sealer.sealed_tick();
        self.deferred = sealer.has_deferred_seals();
        self.age_ns = sealer.backlog_age_seconds().saturating_mul(TICK_PERIOD_NS);
    }
}

pub(super) struct Reporter {
    pub(super) seals: Arc<Mutex<Seals>>,
    pub(super) current: Progress,
    requested: bool,
    previous: Option<Reason>,
}

impl Reporter {
    pub(super) fn new() -> Self {
        Self {
            seals: Arc::default(),
            current: Progress::default(),
            requested: std::env::var_os(told::PROGRESS_ENV).is_some_and(|value| value == "1"),
            previous: None,
        }
    }

    pub(super) fn writing(
        &mut self,
        tick: u64,
        lost_values: u64,
        interfaces_failed: bool,
        checkpoint: Position,
    ) {
        let skipped = tick.strict_sub(self.current.sampled).strict_sub(1);
        self.current.sampled = tick;
        self.current.lost_ticks = self.current.lost_ticks.strict_add(skipped);
        self.current.lost_values = self.current.lost_values.saturating_add(lost_values);
        self.current.interfaces_failed = interfaces_failed;
        self.current.reason = Reason::Writing;
        self.publish(checkpoint);
    }

    pub(super) fn outcome(
        &mut self,
        outcome: Outcome,
        checkpoint: io::Result<Position>,
    ) -> io::Result<()> {
        let tick = self.current.sampled;
        let reason = match outcome {
            Outcome::Written => Reason::Recording,
            Outcome::Paused => Reason::DiskFull,
            Outcome::ReserveUnavailable => Reason::Reserve,
            Outcome::Backlog => Reason::Backlog,
            Outcome::Gap { .. } => Reason::Gap,
        };
        if outcome == Outcome::Written {
            self.current.appended = tick;
        } else {
            self.current.lost_ticks = self.current.lost_ticks.strict_add(1);
        }
        let position = checkpoint.inspect_err(|_| self.checkpoint_failed())?;
        if self.previous != Some(reason) {
            transition(tick, outcome);
            self.previous = Some(reason);
        }
        self.current.reason = reason;
        self.publish(position);
        Ok(())
    }

    pub(super) fn checkpoint_failed(&mut self) {
        self.current.reason = Reason::Checkpoint;
        self.send();
    }

    pub(super) fn finished(&mut self) {
        self.publish(Position {
            durable: self.current.appended,
            age_ns: 0,
        });
    }

    fn publish(&mut self, checkpoint: Position) {
        let seals = self
            .seals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.current.sealed = seals.tick;
        self.current.deferred = seals.deferred;
        self.current.durable = checkpoint.durable;
        self.current.backlog_ns = checkpoint.age_ns.max(seals.age_ns);
        drop(seals);
        self.send();
    }

    fn send(&self) {
        if self.requested {
            let mut buffer = [0; told::LINE_BYTES_MAX];
            tell(&[self.current.encode(&mut buffer)]);
        }
    }
}

/// Keep the original transition lines for older supervisors. A run of failed writes costs
/// one diagnostic, even if the status pipe stays full for the entire run.
fn transition(tick: u64, outcome: Outcome) {
    let reason = match outcome {
        Outcome::Written => {
            tell(&[told::RECORDING]);
            diagnostics::error(format_args!("collector: tick {tick} records"));
            return;
        }
        Outcome::Paused => "the disk is full",
        Outcome::ReserveUnavailable => "the recording's disk reserve is unavailable",
        Outcome::Backlog => "waiting for room in the open directory",
        Outcome::Gap { error, cleanup } => {
            diagnostics::error(format_args!(
                "collector: tick {tick} is a gap, write failed with {error:?}, cleanup {cleanup:?}"
            ));
            tell(&[told::PAUSED, "writing a sample failed"]);
            return;
        }
    };
    diagnostics::error(format_args!(
        "collector: tick {tick} paused the recording, {reason}"
    ));
    tell(&[told::PAUSED, reason]);
}

#[derive(Default)]
pub(super) struct AppendTimes {
    attempts: u64,
    longest: u64,
    crossed: u64,
    already_late: u64,
}

impl AppendTimes {
    pub(super) fn observe(&mut self, start: u64, end: u64, deadline: u64) {
        self.attempts = self.attempts.strict_add(1);
        self.longest = self.longest.max(end.strict_sub(start));
        if start >= deadline {
            self.already_late = self.already_late.strict_add(1);
        } else if end >= deadline {
            self.crossed = self.crossed.strict_add(1);
        }
    }

    pub(super) fn report(&self, out: &mut impl io::Write, timebase: Timebase) -> io::Result<()> {
        writeln!(
            out,
            "append: {} attempts, longest {} ns, {} crossed next deadline, {} started late",
            self.attempts,
            timebase.nanoseconds(self.longest)?,
            self.crossed,
            self.already_late
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AppendTimes, Position, Reason, Reporter};
    use recording_files::lifecycle::Outcome;

    #[test]
    fn only_a_deadline_reached_during_the_append_counts_against_the_writer() {
        // Goal: a late source read cannot by itself justify a writer queue.
        // Method: bracket the deadline, including an append starting exactly on it.
        let mut times = AppendTimes::default();

        times.observe(1, 9, 10);
        times.observe(19, 20, 20);
        times.observe(29, 34, 30);
        times.observe(40, 50, 40);

        assert_eq!(times.attempts, 4);
        assert_eq!(times.longest, 10);
        assert_eq!(times.crossed, 2);
        assert_eq!(times.already_late, 1);
    }

    #[test]
    fn a_stalled_append_leaves_the_previous_position_visible_until_confirmation() {
        // Goal: a failed checkpoint can never make a pending tick look durable.
        // Method: withhold the second result after a good write. Then fail its checkpoint.
        let mut reporter = Reporter::new();
        let pending = Position {
            durable: 0,
            age_ns: 7,
        };
        reporter.writing(1, 2, false, pending);
        reporter.outcome(Outcome::Written, Ok(pending)).unwrap();

        reporter.writing(
            2,
            1,
            true,
            Position {
                durable: 1,
                age_ns: 0,
            },
        );

        assert_eq!(reporter.current.reason, Reason::Writing);
        assert_eq!(reporter.current.sampled, 2);
        assert_eq!(reporter.current.appended, 1);
        assert_eq!(reporter.current.durable, 1);
        assert_eq!(reporter.current.lost_values, 3);
        assert!(reporter.current.interfaces_failed);
        let failed = reporter.outcome(Outcome::Written, Err(std::io::ErrorKind::TimedOut.into()));
        assert!(failed.is_err());
        assert_eq!(reporter.current.reason, Reason::Checkpoint);
        assert_eq!(reporter.current.appended, 2);
        assert_eq!(reporter.current.durable, 1);
    }
}
