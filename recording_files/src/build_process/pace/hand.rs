//! A clock a test moves by hand, which passes the time of a rest at once.
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::Clock;

/// Room for the rests of a pass whose allocations a test counts.
const RESTS_ROOM: usize = 1_024;

/// Keeps the rests asked of it, in their order.
#[derive(Default)]
pub(crate) struct Hand {
    cpu_ns: AtomicU64,
    awake_ns: AtomicU64,
    /// The CPU the work uses between two looks at it.
    cpu_per_look_ns: AtomicU64,
    rests: Mutex<Vec<u64>>,
    /// Whether a rest finds that nobody waits for the work.
    alone: AtomicBool,
}

impl Hand {
    pub(crate) fn at(cpu_ns: u64, awake_ns: u64) -> Arc<Self> {
        let hand = Self {
            rests: Mutex::new(Vec::with_capacity(RESTS_ROOM)),
            ..Self::default()
        };
        hand.move_to(cpu_ns, awake_ns);
        Arc::new(hand)
    }

    /// A clock on which the work uses 2 ms of CPU, a step, between two looks.
    pub(crate) fn busy() -> Arc<Self> {
        let hand = Self::at(0, 0);
        hand.use_per_look(super::STEP_NS);
        hand
    }

    pub(crate) fn move_to(&self, cpu_ns: u64, awake_ns: u64) {
        self.cpu_ns.store(cpu_ns, Ordering::Relaxed);
        self.awake_ns.store(awake_ns, Ordering::Relaxed);
    }

    /// The work uses `cpu_ns` more, in no time.
    pub(crate) fn use_more(&self, cpu_ns: u64) {
        self.cpu_ns.fetch_add(cpu_ns, Ordering::Relaxed);
    }

    pub(crate) fn use_per_look(&self, cpu_ns: u64) {
        self.cpu_per_look_ns.store(cpu_ns, Ordering::Relaxed);
    }

    pub(crate) fn leave_alone(&self) {
        self.alone.store(true, Ordering::Relaxed);
    }

    pub(crate) fn rests(&self) -> Vec<u64> {
        self.rests.lock().unwrap().clone()
    }
}

impl Clock for Arc<Hand> {
    fn cpu_ns(&self) -> io::Result<u64> {
        let used_ns = self.cpu_per_look_ns.load(Ordering::Relaxed);
        Ok(self.cpu_ns.fetch_add(used_ns, Ordering::Relaxed) + used_ns)
    }

    fn awake_ns(&self) -> u64 {
        self.awake_ns.load(Ordering::Relaxed)
    }

    fn rest(&self, rest_ns: u64) -> io::Result<()> {
        if self.alone.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.rests.lock().unwrap().push(rest_ns);
        self.awake_ns.fetch_add(rest_ns, Ordering::Relaxed);
        Ok(())
    }
}
