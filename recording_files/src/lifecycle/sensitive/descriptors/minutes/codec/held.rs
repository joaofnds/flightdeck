//! The processes of a tick, built from those of the tick before it. Each goes by the number of the
//! entry that brought it into the minute.
use super::owners::Owners;
use super::{Error, ProcessIdentity};
use crate::convert::usize_from_u32;
use crate::lifecycle::sensitive::descriptors::read_count;

/// Past `skipped` processes of the tick before, a tick keeps `kept` of them, then holds `added` of
/// its own. It holds none of those left after its last step.
#[derive(Clone, Copy)]
pub(super) struct Step {
    pub(super) skipped: u32,
    pub(super) kept: u32,
    pub(super) added: u32,
}

impl Step {
    pub(super) const BYTES: usize = 3 * size_of::<u32>();

    pub(super) fn encoded(self) -> [u8; Self::BYTES] {
        let mut bytes = [0; Self::BYTES];
        bytes[..4].copy_from_slice(&self.skipped.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.kept.to_le_bytes());
        bytes[8..].copy_from_slice(&self.added.to_le_bytes());

        bytes
    }

    pub(super) fn read(input: &mut &[u8]) -> Result<Self, Error> {
        Ok(Self {
            skipped: read_count(input)?,
            kept: read_count(input)?,
            added: read_count(input)?,
        })
    }

    pub(super) fn held(self) -> usize {
        usize_from_u32(self.kept).strict_add(usize_from_u32(self.added))
    }

    /// How many processes of the tick before it goes past.
    pub(super) fn passed(self) -> usize {
        usize_from_u32(self.skipped).strict_add(usize_from_u32(self.kept))
    }
}

#[derive(Default)]
pub(super) struct Held {
    before: Vec<u32>,
    now: Vec<u32>,
    /// How many processes of the tick before the steps have passed.
    passed: usize,
    released: Vec<u32>,
    first_added: u32,
    owners: Owners,
}

impl Held {
    pub(super) fn begin_tick(&mut self) {
        std::mem::swap(&mut self.before, &mut self.now);
        self.now.clear();
        self.released.clear();
        self.passed = 0;
        self.first_added = self.owners.next();
    }

    /// The caller adds the step's own processes after it.
    pub(super) fn step(&mut self, step: Step) -> Result<(), Error> {
        let rest = &self.before[self.passed..];
        let (skipped, rest) = rest
            .split_at_checked(usize_from_u32(step.skipped))
            .ok_or(Error::Damaged)?;
        let kept = rest
            .get(..usize_from_u32(step.kept))
            .ok_or(Error::Damaged)?;

        self.released.extend_from_slice(skipped);
        self.now.extend_from_slice(kept);
        self.passed = self.passed.strict_add(skipped.len()).strict_add(kept.len());
        Ok(())
    }

    pub(super) fn add(&mut self, identity: &ProcessIdentity) -> Result<(), Error> {
        self.now.push(self.owners.add(identity)?);
        Ok(())
    }

    /// The entries this tick holds, in its order. It releases the processes it no longer holds
    /// before it holds its own, so a pid can pass from one to the other between two ticks.
    pub(super) fn end_tick(&mut self) -> Result<&[u32], Error> {
        self.released.extend_from_slice(&self.before[self.passed..]);
        for &entry in &self.released {
            self.owners.release(entry);
        }
        for entry in self.first_added..self.owners.next() {
            self.owners.hold(entry)?;
        }

        Ok(&self.now)
    }

    pub(super) fn count(&self) -> usize {
        self.now.len()
    }
}
