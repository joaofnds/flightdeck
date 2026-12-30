//! Rests a build in proportion to the CPU it used, so that a long build adds little to any one
//! minute (docs/recording-format.md, Building one).
use std::cell::Cell;
use std::io;

use crate::ReadError;

/// The CPU a build uses before it rests. At the recorder's share a rest then takes about a
/// second, so each second of a build costs much the same.
const STEP_NS: u64 = 2_000_000;
const PPM: u64 = 1_000_000;

/// What a build reads its time from and rests by.
pub trait Clock {
    /// The CPU the build has used.
    fn cpu_ns(&self) -> io::Result<u64>;
    /// The awake time since the build started.
    fn awake_ns(&self) -> u64;
    /// Waits for `rest_ns`, or fails where the build has nobody left to build for.
    fn rest(&self, rest_ns: u64) -> io::Result<()>;
}

/// Holds a build to a share of one core.
pub struct Pace {
    clock: Box<dyn Clock>,
    cpu_ppm: u32,
    /// The CPU used and the time taken as the last rest ended.
    rested: Cell<(u64, u64)>,
}

impl Pace {
    /// A pace that lets a build use `cpu_ppm` millionths of one core. A million never rests.
    #[must_use]
    pub fn new(clock: Box<dyn Clock>, cpu_ppm: u32) -> Self {
        assert!(cpu_ppm > 0);
        assert!(u64::from(cpu_ppm) <= PPM);
        Self {
            clock,
            cpu_ppm,
            rested: Cell::new((0, 0)),
        }
    }

    /// Rests once the build used a step of CPU, until all it used since the last rest is its
    /// share of the time since.
    fn keep(&self) -> io::Result<()> {
        let (cpu_rested_ns, awake_rested_ns) = self.rested.get();
        let cpu_ns = self.clock.cpu_ns()?;
        let used_ns = cpu_ns.saturating_sub(cpu_rested_ns);
        if used_ns < STEP_NS {
            return Ok(());
        }

        let awake_ns = self.clock.awake_ns();
        let owed_ns = used_ns.strict_mul(PPM).div_ceil(u64::from(self.cpu_ppm));
        let rest_ns = owed_ns.saturating_sub(awake_ns.saturating_sub(awake_rested_ns));
        if rest_ns > 0 {
            self.clock.rest(rest_ns)?;
        }

        self.rested.set((cpu_ns, self.clock.awake_ns()));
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
