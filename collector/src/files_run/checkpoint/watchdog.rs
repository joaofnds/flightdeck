//! Neither a blocked append nor a blocked sync can announce that the disk is late.
//! Sleep until the oldest pending batch reaches its deadline, independently of both.
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::{LIMIT_NS, Progress, State, Timebase, diagnostics, observation_times, tell, told};

pub(super) struct Watchdog {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Watchdog {
    pub(super) fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    pub(super) fn start(state: Arc<Mutex<State>>, timebase: Timebase) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("checkpoint deadline".to_owned())
            .stack_size(128 * 1024)
            .spawn(move || {
                for _ in 0..u64::MAX {
                    if stopped.load(Ordering::Acquire) {
                        return;
                    }
                    let now = observation_times(timebase).map(|times| times.awake_ns);
                    match check(&state, now) {
                        Ok(delay) => thread::park_timeout(delay),
                        Err(error) => {
                            let reason = if error.kind() == io::ErrorKind::TimedOut {
                                "recording checkpoint overdue"
                            } else {
                                "recording checkpoint deadline check failed"
                            };
                            tell(&[told::PAUSED, reason]);
                            diagnostics::error(format_args!(
                                "collector: lost checkpoint confirmation: {error}"
                            ));
                            return;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            if worker.join().is_err() {
                diagnostics::error(format_args!("collector: checkpoint watchdog panicked"));
            }
        }
    }
}

pub(super) fn check(state: &Mutex<State>, now: io::Result<u64>) -> io::Result<Duration> {
    let mut state = state.lock().map_err(|_| io::ErrorKind::Other)?;
    let now = now.inspect_err(|error| {
        state.failed.get_or_insert(error.kind());
    })?;

    let progress = &mut state.progress;
    let Some(delay) = remaining(progress, now) else {
        let pending = progress.appended.strict_sub(progress.durable);
        let age = progress.record_age_ns(now);
        let writing = usize::from(progress.appending_ns.is_some());
        state.failed.get_or_insert(io::ErrorKind::TimedOut);
        drop(state);
        diagnostics::error(format_args!(
            "collector: checkpoint overdue, {pending} pending, {writing} appending, oldest {age} ns"
        ));
        return Err(io::ErrorKind::TimedOut.into());
    };
    Ok(delay)
}

fn remaining(progress: &Progress, now: u64) -> Option<Duration> {
    let age = progress.age_ns(now);
    let remaining = LIMIT_NS.checked_sub(age)?;
    Some(Duration::from_nanos(remaining.strict_add(1)))
}

#[cfg(test)]
mod tests {
    use super::{Duration, LIMIT_NS, Progress, remaining};

    #[test]
    fn the_first_blocked_append_after_a_flush_still_has_a_deadline() {
        // Goal: a blocked first append cannot wait indefinitely before reporting a failure.
        // Method: leave the current sample in progress with no appended data outstanding.
        let progress = Progress {
            sampled: 2,
            appended: 1,
            durable: 1,
            appending_ns: Some(5),
            ..Progress::default()
        };

        assert_eq!(remaining(&progress, LIMIT_NS + 6), None);
    }

    #[test]
    fn a_stalled_writer_needs_no_more_appends_to_trigger_the_deadline() {
        // Goal: a stalled disk is reported even when both writer threads stop responding.
        // Method: freeze the pending state and advance only the independent observer.
        let progress = Progress {
            oldest_ns: Some(5),
            appended: 2,
            ..Progress::default()
        };

        assert_eq!(
            remaining(&progress, LIMIT_NS + 5),
            Some(Duration::from_nanos(1))
        );
        assert_eq!(remaining(&progress, LIMIT_NS + 6), None);
    }
}
