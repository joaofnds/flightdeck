//! Flush open parts independently of the builder. Swap two bounded batches under the lock.
//! Never hold it while waiting for disk, including while closing the duplicated descriptors.
use std::io;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use collector::clock::{ObservationTimes, Timebase};
use collector::cost::{Meter, Source};
use collector::diagnostics;
use collector::files::told;
use collector::recording::observation_times;
use recording_files::directory::Synced;
use recording_files::lifecycle::{Appender, Checkpoint, CheckpointSync, Outcome};
use recording_files::second::Tick;

use super::{TICK_PERIOD_NS, tell};

#[cfg(test)]
mod tests;
mod watchdog;

const LIMIT_NS: u64 = 60 * TICK_PERIOD_NS;
const INTERVAL_NS: u64 = LIMIT_NS / 2;

pub(super) struct Checkpoints {
    pub(super) timebase: Timebase,
    state: Arc<Mutex<State>>,
    worker: JoinHandle<io::Result<Meter>>,
    watchdog: watchdog::Watchdog,
}

struct State {
    pending: Checkpoint,
    pending_since_ns: Option<u64>,
    progress: Progress,
    stopping: bool,
    failed: Option<io::ErrorKind>,
}

#[derive(Default)]
struct Progress {
    sampled: u64,
    appended: u64,
    durable: u64,
    // Tick positions can jump after sleep or a failed write. A batch confirms only the
    // position it took, even when acquisition appends again during the sync.
    appended_tick: u64,
    syncing_tick: u64,
    durable_tick: u64,
    plain: u64,
    /// Includes the batch the worker has taken but has not yet confirmed.
    oldest_ns: Option<u64>,
    appending_ns: Option<u64>,
    longest_ns: u64,
    files: u64,
    directories: u64,
}

impl Checkpoints {
    pub(super) fn start(
        appender: &Appender,
        timebase: Timebase,
        startup: Synced,
    ) -> io::Result<Self> {
        if startup == Synced::Plain {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the recording directories support only a plain fsync",
            ));
        }
        let state = Arc::new(Mutex::new(State::new(appender)?));
        let shared = Arc::clone(&state);
        let batch = Checkpoint::new(appender)?;
        let watchdog = watchdog::Watchdog::start(Arc::clone(&state), timebase)?;
        let worker = thread::Builder::new()
            .name("checkpoint".to_owned())
            .stack_size(128 * 1024)
            .spawn(move || flush(&shared, batch, timebase))?;
        Ok(Self {
            timebase,
            state,
            worker,
            watchdog,
        })
    }

    pub(super) fn sampled(&self, times: &ObservationTimes) -> io::Result<Position> {
        let mut state = self.state.lock().map_err(|_| io::ErrorKind::Other)?;
        state.sampled(times.awake_ns)?;
        if state.progress.oldest_ns.is_none() {
            self.watchdog.wake();
        }
        Ok(state.progress.position(times))
    }

    pub(super) fn observe(
        &self,
        appender: &Appender,
        tick: &Tick,
        outcome: Outcome,
    ) -> io::Result<Position> {
        let mut state = self.state.lock().map_err(|_| io::ErrorKind::Other)?;
        let was_empty = state.pending_since_ns.is_none();
        state.observe(appender, tick, outcome);
        if was_empty && state.pending_since_ns.is_some() {
            self.worker.thread().unpark();
        }
        let now = observation_times(self.timebase)?;
        let observed = state.finish_append(now.awake_ns);
        let position = state.progress.position(&now);
        drop(state);
        if observed.is_err() || self.worker.is_finished() {
            tell(&[told::PAUSED, "waiting for a recording checkpoint"]);
            return Err(io::Error::other("the recording checkpoint failed"));
        }
        Ok(position)
    }

    pub(super) fn finish(self, position: &mut Position) -> io::Result<Meter> {
        self.state
            .lock()
            .map_err(|_| io::ErrorKind::Other)?
            .stopping = true;
        self.worker.thread().unpark();
        // Keep the process free to exit if a device hangs while syncing. The worker holds only
        // duplicate descriptors, never the recording lock, and never writes a file.
        // Leave four seconds of the desktop quit deadline for the final seal and report.
        for _attempt in 0..100 {
            if self.worker.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let flushed = if self.worker.is_finished() {
            self.worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("checkpoint panic")))
        } else {
            Err(io::ErrorKind::TimedOut.into())
        };
        let now = observation_times(self.timebase);
        let state = self.state.lock().map_err(|_| io::ErrorKind::Other)?;
        let progress = &state.progress;
        let pending = progress.appended.strict_sub(progress.durable);
        let age = now
            .as_ref()
            .ok()
            .map(|times| progress.age_ns(times.awake_ns));
        // A strong sync that finished past its deadline still confirmed its own batch.
        position.durable = progress.durable_tick;
        if let Ok(times) = &now {
            *position = progress.position(times);
        }
        let oldest = age.map_or_else(|| "unknown".to_owned(), |ns| format!("{ns} ns"));
        let longest_ns = progress.longest_ns.max(age.unwrap_or_default());
        let flushed = flushed.and_then(|meter| now.map(|_| meter));
        diagnostics::error(format_args!(
            "collector: sampled {}, appended {}, durable {}, pending {pending}, \
             oldest {oldest}, longest {} ns, {} file syncs, {} directory syncs, \
             plain sync only {}",
            progress.sampled,
            progress.appended,
            progress.durable,
            longest_ns,
            progress.files,
            progress.directories,
            progress.plain,
        ));
        if let Err(error) = flushed {
            let reason = format!(
                "checkpoint failed ({error}), {pending} samples unconfirmed, oldest {oldest}, \
                 longest {} ns, plain sync only {}",
                longest_ns, progress.plain
            );
            tell(&[told::PAUSED, &reason]);
            return Err(io::Error::other(reason));
        }
        assert_eq!(pending, 0);
        flushed
    }
}

impl State {
    fn new(appender: &Appender) -> io::Result<Self> {
        Ok(Self {
            pending: Checkpoint::new(appender)?,
            pending_since_ns: None,
            progress: Progress::default(),
            stopping: false,
            failed: None,
        })
    }

    fn sampled(&mut self, awake_ns: u64) -> io::Result<()> {
        self.progress.sampled = self.progress.sampled.strict_add(1);
        self.health()?;
        self.progress.appending_ns = Some(awake_ns);

        Ok(())
    }

    fn observe(&mut self, appender: &Appender, tick: &Tick, outcome: Outcome) {
        if outcome == Outcome::Written {
            self.progress.appended = self.progress.appended.strict_add(1);
            self.progress.appended_tick = tick.tick;
            assert!(self.progress.appended <= self.progress.sampled);
            // Neither observations nor checkpoints run during sleep.
            self.progress.oldest_ns.get_or_insert(tick.awake_ns);
            self.pending_since_ns.get_or_insert(tick.awake_ns);
            if let Err(error) = self.pending.include(appender) {
                self.failed = Some(error.kind());
            }
        }
    }

    fn finish_append(&mut self, now_ns: u64) -> io::Result<()> {
        let age_ns = self.progress.record_age_ns(now_ns);
        self.progress.appending_ns = None;
        if age_ns > LIMIT_NS {
            self.failed.get_or_insert(io::ErrorKind::TimedOut);
        }

        self.health()
    }

    fn health(&self) -> io::Result<()> {
        match self.failed {
            None => Ok(()),
            Some(error) => Err(error.into()),
        }
    }

    fn next(&mut self, now_ns: u64, batch: &mut Checkpoint) -> io::Result<Step> {
        self.health()?;
        let Some(oldest) = self.pending_since_ns else {
            return Ok(if self.stopping {
                Step::End
            } else {
                Step::Wait(Duration::from_nanos(INTERVAL_NS))
            });
        };
        let age_ns = now_ns.saturating_sub(oldest);
        if !self.stopping && age_ns < INTERVAL_NS {
            return Ok(Step::Wait(Duration::from_nanos(INTERVAL_NS - age_ns)));
        }
        assert_eq!(batch.file_count(), 0);
        std::mem::swap(batch, &mut self.pending);
        self.pending_since_ns = None;
        self.progress.syncing_tick = self.progress.appended_tick;
        Ok(Step::Sync(self.progress.appended))
    }

    fn confirmed(
        &mut self,
        through: u64,
        now_ns: u64,
        synced: io::Result<Synced>,
    ) -> io::Result<()> {
        let progress = &mut self.progress;
        assert!(through > progress.durable);
        assert!(through <= progress.appended);
        let age_ns = progress.record_age_ns(now_ns);
        let synced = synced.inspect_err(|error| {
            self.failed = Some(error.kind());
        })?;
        if synced == Synced::Plain {
            progress.plain = through.strict_sub(progress.durable);
            self.failed = Some(io::ErrorKind::Unsupported);
            return Err(io::ErrorKind::Unsupported.into());
        }
        progress.durable = through;
        progress.durable_tick = progress.syncing_tick;
        progress.oldest_ns = self.pending_since_ns;
        if age_ns > LIMIT_NS {
            self.failed = Some(io::ErrorKind::TimedOut);
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Position {
    pub(super) durable: u64,
    pub(super) age_ns: u64,
    pub(super) continuous_ns: u64,
}

impl Progress {
    fn position(&self, times: &ObservationTimes) -> Position {
        Position {
            durable: self.durable_tick,
            age_ns: self.age_ns(times.awake_ns),
            continuous_ns: times.continuous_ns,
        }
    }

    fn synced(&mut self, target: CheckpointSync) {
        let count = match target {
            CheckpointSync::File => &mut self.files,
            CheckpointSync::Directory => &mut self.directories,
        };
        *count = count.strict_add(1);
    }

    fn record_age_ns(&mut self, now_ns: u64) -> u64 {
        let age_ns = self.age_ns(now_ns);
        self.longest_ns = self.longest_ns.max(age_ns);

        age_ns
    }

    fn age_ns(&self, now_ns: u64) -> u64 {
        self.oldest_ns
            .or(self.appending_ns)
            .map_or(0, |oldest| now_ns.saturating_sub(oldest))
    }
}

enum Step {
    Wait(Duration),
    Sync(u64),
    End,
}

fn flush(state: &Mutex<State>, mut batch: Checkpoint, timebase: Timebase) -> io::Result<Meter> {
    let mut meter = Meter::default();
    for _step in 0..u64::MAX {
        let now_ns = observation_times(timebase)?.awake_ns;
        let step = state
            .lock()
            .map_err(|_| io::ErrorKind::Other)?
            .next(now_ns, &mut batch)?;
        match step {
            Step::End => return Ok(meter),
            Step::Wait(duration) => thread::park_timeout(duration),
            Step::Sync(through) => {
                let mut result = None;
                let metered = meter.measure(Source::Appending, || {
                    result = Some(flush_batch(state, &mut batch));
                    Ok(())
                });
                if let Some(synced) = result {
                    let now_ns = observation_times(timebase)?.awake_ns;
                    state
                        .lock()
                        .map_err(|_| io::ErrorKind::Other)?
                        .confirmed(through, now_ns, synced)?;
                }
                metered?;
            }
        }
    }
    unreachable!("the checkpoint thread ran past its step bound");
}

fn flush_batch(state: &Mutex<State>, batch: &mut Checkpoint) -> io::Result<Synced> {
    batch.sync(|target| {
        let mut state = state.lock().map_err(|_| io::ErrorKind::Other)?;
        state.progress.synced(target);
        Ok(())
    })
}
