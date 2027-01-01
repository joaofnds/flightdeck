//! When in each second the SMC renews what it shows of the Mac's power. Its total and the adapter's
//! power come together, each the mean of the second that ends with the renewal, so a tick's power
//! stands beside its other readings only where the tick comes right after one. On an M5 Pro on its
//! adapter the renewals came at the same place of every second, within 4 ms either way.
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::{Controller, FloatKey, ReadError, SYSTEM_POWER};
use crate::clock::{self, Timebase};
use crate::diagnostics;

/// How long the watch rests between two looks.
const LOOK: Duration = Duration::from_millis(5);
/// The looks of one watch, which take longer than two seconds, and so than two renewals.
const LOOKS_MAX: u32 = 500;
const _: () = assert!(LOOK.saturating_mul(LOOKS_MAX).as_millis() > 2_000);
/// The most time between the two looks a renewal came between. One seen after a longer time, as on
/// a busy Mac or one that slept, could have come at any moment of it.
const APART_NS_MAX: u64 = 20_000_000;

/// Watches for a renewal each time it is asked, on a thread of its own, since a look at the SMC
/// from the thread that reads the ticks would miss the renewals that come while it reads one.
pub struct RenewalWatch {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

struct Shared {
    asked: AtomicBool,
    stopped: AtomicBool,
    /// The clock at the last renewal seen, 0 once taken or with none.
    renewed_at: AtomicU64,
}

impl RenewalWatch {
    /// Starts the thread, already asked for a first renewal.
    pub fn start(timebase: Timebase) -> io::Result<Self> {
        let apart_max = timebase.ticks(APART_NS_MAX)?;
        let shared = Arc::new(Shared {
            asked: AtomicBool::new(true),
            stopped: AtomicBool::new(false),
            renewed_at: AtomicU64::new(0),
        });
        let watched = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("power renewals".to_owned())
            .stack_size(128 * 1024)
            .spawn(move || watch(&watched, apart_max))?;

        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    /// Asks for the next renewal, which `take` gives about a second later.
    pub fn ask(&self) {
        self.shared.asked.store(true, Ordering::Release);
        self.wake();
    }

    /// The clock at a renewal seen since the last call, or `None` without one.
    #[must_use]
    pub fn take(&self) -> Option<u64> {
        Some(self.shared.renewed_at.swap(0, Ordering::AcqRel)).filter(|&clock| clock > 0)
    }

    fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
}

impl Drop for RenewalWatch {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        self.wake();
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                diagnostics::error(format_args!("collector: power renewal watch panicked"));
            }
        }
    }
}

fn watch(shared: &Shared, apart_max: u64) {
    let running = || !shared.stopped.load(Ordering::Acquire);
    let mut smc = None;
    for _ in 0..u64::MAX {
        if !running() {
            return;
        }
        if !shared.asked.swap(false, Ordering::AcqRel) {
            thread::park();
            continue;
        }

        match watch_once(&mut smc, running, apart_max) {
            Ok(Some(renewed_at)) => shared.renewed_at.store(renewed_at, Ordering::Release),
            Ok(None) => {}
            Err(error) => diagnostics::error(format_args!(
                "collector: power renewal watch failed: {error:?}"
            )),
        }
    }
    unreachable!("the watch ran past its bound");
}

/// Watches through `smc`, which it opens where the watch before left none, as the first does and
/// one that failed.
fn watch_once(
    smc: &mut Option<(Controller, FloatKey)>,
    running: impl Fn() -> bool,
    apart_max: u64,
) -> Result<Option<u64>, ReadError> {
    let (controller, power) = if let Some(opened) = smc.take() {
        opened
    } else {
        let controller = Controller::open()?;
        let power = controller.float_key(SYSTEM_POWER)?;
        (controller, power)
    };

    let renewed_at = renewal_seen(
        || controller.read_float(power),
        || {
            thread::sleep(LOOK);
            running()
        },
        clock::now,
        apart_max,
    )?;
    *smc = Some((controller, power));
    Ok(renewed_at)
}

/// The clock `now` gives once `read` shows another power than it did no more than `apart_max`
/// before, or `None` where it shows none within `LOOKS_MAX` looks or `rest`, which waits between
/// two, ends the watch.
fn renewal_seen(
    mut read: impl FnMut() -> Result<f32, ReadError>,
    mut rest: impl FnMut() -> bool,
    mut now: impl FnMut() -> u64,
    apart_max: u64,
) -> Result<Option<u64>, ReadError> {
    let mut shown = read()?;
    let mut looked_at = now();
    for _ in 0..LOOKS_MAX {
        if !rest() {
            return Ok(None);
        }

        let power = read()?;
        let looked_before = std::mem::replace(&mut looked_at, now());
        if power.to_bits() != shown.to_bits() && looked_at - looked_before <= apart_max {
            return Ok(Some(looked_at));
        }
        shown = power;
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
