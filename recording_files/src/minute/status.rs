//! What a row withholds, its absent readings with their reasons and why its App takes none of its
//! changes, as one value (docs/recording-format.md, What a row withholds). Most rows withhold
//! nothing, and a minute's others withhold in the same few ways, such as every counter of a
//! process first read, so a file says once what each way withholds.
use std::io;

use crate::Refusal;
use crate::convert::u64_from_usize;
use crate::second::{Absence, Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::sparse::Codes;

#[cfg(test)]
mod tests;

/// The bits of a reading's absence, whose reasons are 1 to 7, and 0 for a reading that is there.
const ABSENCE_BITS: usize = 3;
const ABSENCE: u64 = (1 << ABSENCE_BITS) - 1;
/// Where the attribution lies, past the readings.
const ATTRIBUTION: usize = PROCESS_READINGS;
const _: () = assert!((ATTRIBUTION + 1) * ABSENCE_BITS < 64);
const _: () = assert!(COALITION_READINGS < PROCESS_READINGS);

/// How far each reading's absence lies from the lowest bit, then the attribution.
const SHIFTS: [u32; PROCESS_READINGS + 1] = {
    let mut shifts = [0; PROCESS_READINGS + 1];
    let mut index = 1;
    while index < shifts.len() {
        shifts[index] = shifts[index - 1] + 3;
        index += 1;
    }
    shifts
};
const _: () = assert!(ABSENCE_BITS == 3);

/// What one row withholds, zero where that is nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowStatus(u64);

impl RowStatus {
    /// What a process's row withholds. Refuses a reading absent for no reason, and one that is
    /// there and has a reason not to be.
    pub(super) fn of(
        usage: &Usage<PROCESS_READINGS>,
        attribution: Attribution,
    ) -> Result<Self, Refusal> {
        let absences = Self::of_coalition(usage)?;
        let attribution = u64::from(attribution.code()).strict_shl(SHIFTS[ATTRIBUTION]);
        Ok(Self(absences.0 | attribution))
    }

    /// The same of a coalition's row, which has no attribution.
    pub(super) fn of_coalition<const READINGS: usize>(
        usage: &Usage<READINGS>,
    ) -> Result<Self, Refusal> {
        const { assert!(READINGS <= PROCESS_READINGS) };
        let mut status = 0;
        for (reading, absence) in usage.absences.iter().enumerate() {
            if absence.is_none() != usage.has(reading) {
                return Err(Refusal);
            }
            let code = absence.map_or(0, Absence::code);
            status |= u64::from(code).strict_shl(SHIFTS[reading]);
        }
        Ok(Self(status))
    }

    /// Whether the row holds every reading and its App takes its changes.
    pub(crate) fn whole(self) -> bool {
        self.0 == 0
    }

    /// Whether the row holds reading `reading`.
    pub(crate) fn has(self, reading: usize) -> bool {
        self.code(reading) == 0
    }

    pub(crate) fn absence(self, reading: usize) -> Option<Absence> {
        assert!(reading < ATTRIBUTION);
        Absence::from_code(self.code(reading))
    }

    pub(crate) fn attribution(self) -> Attribution {
        let Some(attribution) = Attribution::from_code(self.code(ATTRIBUTION)) else {
            unreachable!("each value of three bits is an attribution");
        };
        attribution
    }

    /// Takes reading `reading` out of the row, for `absence`.
    pub(super) fn withhold(&mut self, reading: usize, absence: Absence) {
        assert!(self.has(reading));
        self.0 |= u64::from(absence.code()).strict_shl(SHIFTS[reading]);
    }

    /// Takes reading `reading` out, which the file is too old to hold, whatever its bits say of it.
    /// `cpu` are the row's readings of CPU time where the reading is a part of that time.
    pub(super) fn withhold_part(&mut self, reading: usize, cpu: &[usize]) {
        let absence = Absence::of_part(cpu.iter().map(|&reading| self.absence(reading)));
        self.0 &= !ABSENCE.strict_shl(SHIFTS[reading]);
        self.withhold(reading, absence);
    }

    /// Says why the row's App takes none of its changes.
    pub(super) fn attribute(&mut self, attribution: Attribution) {
        assert_eq!(self.code(ATTRIBUTION), 0);
        self.0 |= u64::from(attribution.code()).strict_shl(SHIFTS[ATTRIBUTION]);
    }

    fn code(self, reading: usize) -> u8 {
        let code = self.0.strict_shr(SHIFTS[reading]) & ABSENCE;
        let Ok(code) = u8::try_from(code) else {
            unreachable!("three bits fit a byte");
        };
        code
    }
}

/// The statuses a column names again by a number: the last it gave whole.
const RECENT: usize = 16;
/// The code before a status given whole.
const WHOLE: u64 = 17;
const _: () = assert!(RECENT + 1 == 17);

/// The statuses given whole so far, which a column's writer and its reader keep alike.
#[derive(Clone, Copy, Default)]
struct Recent {
    statuses: [RowStatus; RECENT],
    given: usize,
}

impl Recent {
    fn give(&mut self, status: RowStatus) {
        self.statuses[self.given] = status;
        self.given = self.given.strict_add(1).strict_rem(RECENT);
    }
}

/// Turns a column's statuses into its codes: 0 for a row that withholds nothing, a number for one
/// that withholds what a row before it does, and the status itself after `WHOLE`.
#[derive(Default)]
pub(super) struct StatusWriter(Recent);

impl StatusWriter {
    pub(super) fn write(
        &mut self,
        status: RowStatus,
        push: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<()> {
        if status.whole() {
            return push(0);
        }
        if let Some(place) = self.0.statuses.iter().position(|&recent| recent == status) {
            return push(u64_from_usize(place).strict_add(1));
        }
        self.0.give(status);
        push(WHOLE)?;
        push(status.0)
    }
}

/// Turns a column's codes back into the statuses of rows of `READINGS` readings.
#[derive(Clone, Default)]
pub(super) struct StatusReader<const READINGS: usize>(Recent);

impl<const READINGS: usize> StatusReader<READINGS> {
    /// The next row's status. Refuses a number no status had, one given whole that withholds
    /// nothing, and one that withholds what its rows do not hold.
    pub(super) fn read(&mut self, codes: &mut Codes<'_>) -> Result<RowStatus, Refusal> {
        let code = codes.next()?;
        if code == 0 {
            return Ok(RowStatus::default());
        }
        if code == WHOLE {
            let status = RowStatus(codes.next()?);
            // Only a process's row has an attribution, whose bits follow its readings'.
            let fields = if READINGS == PROCESS_READINGS {
                READINGS.strict_add(1)
            } else {
                READINGS
            };
            let bits = SHIFTS[fields.strict_sub(1)].strict_add(3);
            if status.whole() || status.0.strict_shr(bits) != 0 {
                return Err(Refusal);
            }
            self.0.give(status);
            return Ok(status);
        }
        let place = usize::try_from(code.strict_sub(1)).map_err(|_| Refusal)?;
        let status = *self.0.statuses.get(place).ok_or(Refusal)?;
        if status.whole() {
            Err(Refusal)
        } else {
            Ok(status)
        }
    }
}
