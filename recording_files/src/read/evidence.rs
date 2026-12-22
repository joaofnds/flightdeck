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

/// What the owners of a chart or a ranking lost before a row named one of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Losses {
    /// Losses that can be any owner's, such as a dropped row or a damaged file.
    pub(crate) anyone: Evidence,
    /// The processes macOS refused. The recording counts them without their Apps, so they shorten
    /// what all Apps add up to and mark no App for another's process.
    pub(crate) processes_refused: u64,
}

impl Losses {
    /// The losses of the ticks whose saved row over every process is `row`. Its refusals are all
    /// refused processes, since a seal takes no second with a count it could not read.
    pub(crate) fn of_row(row: &Evidence) -> Self {
        Self {
            anyone: Evidence { refused: 0, ..*row },
            processes_refused: row.refused,
        }
    }

    pub(crate) fn incomplete(&self) -> bool {
        self.anyone.incomplete() || self.processes_refused > 0
    }

    pub(crate) fn merge(&mut self, other: &Self) -> Result<(), Refusal> {
        self.anyone.merge(&other.anyone)?;
        self.processes_refused = self
            .processes_refused
            .checked_add(other.processes_refused)
            .ok_or(Refusal)?;
        Ok(())
    }

    /// The losses of all owners together.
    pub(crate) fn total(&self) -> Result<Evidence, Refusal> {
        let mut total = self.anyone;
        total.merge(&Evidence {
            refused: self.processes_refused,
            ..Evidence::default()
        })?;
        Ok(total)
    }
}
