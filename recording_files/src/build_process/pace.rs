//! Rests a build or a seal in proportion to the CPU it used, so that a long one adds little to any
//! one second (docs/recording-format.md, Building one and Which thread seals).
use std::cell::Cell;
use std::io;

use crate::ReadError;

/// The CPU the work uses before it rests. At the recorder's share a rest then takes about a
/// second, so each second of the work costs much the same.
const STEP_NS: u64 = 2_000_000;
const PPM: u64 = 1_000_000;

/// What the work reads its time from and rests by. A sealer moves to its thread with one.
pub trait Clock: Send {
    /// The CPU the work has used.
    fn cpu_ns(&self) -> io::Result<u64>;
    /// The awake time since the clock started.
    fn awake_ns(&self) -> u64;
    /// Waits for `rest_ns`, or fails where nobody is left to work for.
    fn rest(&self, rest_ns: u64) -> io::Result<()>;
}

/// Holds a build or a seal to a share of one core.
pub struct Pace {
    clock: Box<dyn Clock>,
    cpu_ppm: u32,
    /// The CPU used and the time taken as the last rest ended, or none where other work starts.
    rested: Cell<Option<(u64, u64)>>,
}

impl Pace {
    /// A pace that lets the work use `cpu_ppm` millionths of one core. A million never rests.
    #[must_use]
    pub fn new(clock: Box<dyn Clock>, cpu_ppm: u32) -> Self {
        assert!(cpu_ppm > 0);
        assert!(u64::from(cpu_ppm) <= PPM);
        Self {
            clock,
            cpu_ppm,
            rested: Cell::new(Some((0, 0))),
        }
    }

    pub(crate) fn awake_ns(&self) -> u64 {
        self.clock.awake_ns()
    }

    /// Starts other work at the next [`Self::keep_until`], which owes no rest for what the thread
    /// used before it.
    pub(crate) fn restart(&self) {
        self.rested.set(None);
    }

    /// Rests once the work used a step of CPU, until all it used since the last rest is its
    /// share of the time since.
    pub(crate) fn keep(&self) -> io::Result<()> {
        self.keep_until(u64::MAX)
    }

    /// Rests as [`Self::keep`] does, but never past the awake time `end_ns`.
    pub(crate) fn keep_until(&self, end_ns: u64) -> io::Result<()> {
        let cpu_ns = self.clock.cpu_ns()?;
        let Some((cpu_rested_ns, awake_rested_ns)) = self.rested.get() else {
            self.rested.set(Some((cpu_ns, self.clock.awake_ns())));
            return Ok(());
        };
        let used_ns = cpu_ns.saturating_sub(cpu_rested_ns);
        if used_ns < STEP_NS {
            return Ok(());
        }

        let awake_ns = self.clock.awake_ns();
        let owed_ns = used_ns.strict_mul(PPM).div_ceil(u64::from(self.cpu_ppm));
        let rest_ns = owed_ns
            .saturating_sub(awake_ns.saturating_sub(awake_rested_ns))
            .min(end_ns.saturating_sub(awake_ns));
        if rest_ns > 0 {
            self.clock.rest(rest_ns)?;
        }

        self.rested.set(Some((cpu_ns, self.clock.awake_ns())));
        Ok(())
    }
}

/// Keeps `pace` where there is one. A rest that fails ends the build as an input that cannot be
/// read does.
pub(crate) fn pace_keep(pace: Option<&Pace>) -> Result<(), ReadError> {
    pace.map_or(Ok(()), Pace::keep)
        .map_err(|error| ReadError::Unreadable(error.kind()))
}

#[cfg(test)]
pub(crate) mod hand;
#[cfg(test)]
mod tests;
