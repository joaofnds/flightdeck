//! The clock the seal thread's pace keeps to.
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector::cost::thread_cpu_ns;
use recording_files::build_process::Clock;
use recording_files::lifecycle::Shared;

use super::STOP_LOOK;

/// The seals run on one thread, so that thread's CPU is all of theirs.
pub(super) struct SealClock {
    run: Arc<Shared>,
    started: Instant,
}

impl SealClock {
    pub(super) fn new(run: Arc<Shared>) -> Self {
        Self {
            run,
            started: Instant::now(),
        }
    }
}

impl Clock for SealClock {
    fn cpu_ns(&self) -> io::Result<u64> {
        thread_cpu_ns()
    }

    fn awake_ns(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Ends early once something waits for the sealer, such as the stop of the run.
    fn rest(&self, rest_ns: u64) -> io::Result<()> {
        let mut left = Duration::from_nanos(rest_ns);
        while !left.is_zero() && !self.run.sealer_awaited() {
            let look = left.min(STOP_LOOK);
            std::thread::sleep(look);
            left -= look;
        }
        Ok(())
    }
}
