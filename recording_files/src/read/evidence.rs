//! The observations behind a value. A subtotal can have both contributors and losses.
use crate::Refusal;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    /// Observations with a value, including measured inactivity.
    pub measured: u64,
    /// Expected observations with no reading, such as a counter without a baseline.
    pub missing: u64,
    /// Observations the source or a file check refused.
    pub refused: u64,
    /// Observations lost at a capacity limit.
    pub dropped: u64,
}

impl Evidence {
    #[must_use]
    pub fn incomplete(&self) -> bool {
        self.missing > 0 || self.refused > 0 || self.dropped > 0
    }

    /// Reject overflowing file counts without changing any part of the total.
    pub fn merge(&mut self, other: &Self) -> Result<(), Refusal> {
        *self = Self {
            measured: self.measured.checked_add(other.measured).ok_or(Refusal)?,
            missing: self.missing.checked_add(other.missing).ok_or(Refusal)?,
            refused: self.refused.checked_add(other.refused).ok_or(Refusal)?,
            dropped: self.dropped.checked_add(other.dropped).ok_or(Refusal)?,
        };
        Ok(())
    }
}
