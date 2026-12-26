//! An App at rest reads the same second after second, so a file's readings are kept as runs of
//! one reading repeated. Counts of measured and missing members often stay the same even as sums
//! change, so they are kept once per distinct combination within a file and measure.
use std::collections::{BTreeMap, btree_map::Entry};

use super::{AppSecond, Observed};
use crate::convert::{u32_from_usize, usize_from_u32};

#[derive(Clone)]
pub(super) enum Seconds {
    Full(Box<[Observed]>),
    Runs(Runs),
}

/// Each reading's run, and what the readings of each run say.
#[derive(Clone)]
pub(super) struct Runs {
    length: usize,
    starts: Box<[Starts]>,
    sums: Box<[i64]>,
    indexes: Box<[u16]>,
    counts: Box<[[u32; 4]]>,
}

/// Which of 64 readings start a run, the first in the lowest bit, and the runs that start
/// before them.
#[derive(Clone, Copy, Default)]
struct Starts {
    bits: u64,
    runs_before: u32,
}

/// For a small file, skip building a table.
const READINGS_MIN: usize = 2_048;
/// The readings a file holds for each combination of counts its table may name. A build starts and
/// ends enough processes to give one minute hundreds of combinations among its thousands of
/// readings.
const COMBINATION_READINGS: usize = 8;
// Even a full table of readings that never repeat leaves the retained readings under two thirds of
// their original size.
const _: () = {
    let rows = READINGS_MIN * (size_of::<i64>() + size_of::<u16>());
    let starts = READINGS_MIN.div_ceil(Starts::READINGS) * size_of::<Starts>();
    let table = READINGS_MIN / COMBINATION_READINGS * size_of::<[u32; 4]>();
    assert!((rows + starts + table) * 3 < READINGS_MIN * size_of::<Observed>() * 2);
};

impl Seconds {
    pub(super) fn new(readings: &[(u32, u32, Observed)]) -> Self {
        if readings.len() >= READINGS_MIN
            && let Some(runs) = Runs::new(readings)
        {
            return Self::Runs(runs);
        }

        Self::Full(readings.iter().map(|&(.., second)| second).collect())
    }

    pub(super) fn at(&self, index: usize) -> Observed {
        match self {
            Self::Full(rows) => rows[index],
            Self::Runs(runs) => runs.at(index),
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Full(rows) => rows.len(),
            Self::Runs(runs) => runs.length,
        }
    }

    pub(super) fn kept_bytes(&self) -> usize {
        match self {
            Self::Full(rows) => size_of_val(&**rows),
            Self::Runs(runs) => size_of_val(&*runs.starts)
                .strict_add(size_of_val(&*runs.sums))
                .strict_add(size_of_val(&*runs.indexes))
                .strict_add(size_of_val(&*runs.counts)),
        }
    }
}

impl Runs {
    /// None where the readings have more combinations of counts than the table may name.
    fn new(readings: &[(u32, u32, Observed)]) -> Option<Self> {
        // Floors, so a full table is never larger than the share checked above.
        let combinations_max = readings.len() / COMBINATION_READINGS;
        let mut table = BTreeMap::new();
        let mut counts = Vec::new();
        let mut starts = vec![Starts::default(); readings.len().div_ceil(Starts::READINGS)];
        let mut sums = Vec::new();
        let mut indexes = Vec::new();
        for (place, (.., observed)) in readings.iter().enumerate() {
            let key = [
                observed.second.known,
                observed.second.unknown,
                observed.refused,
                observed.dropped,
            ];
            let index = match table.entry(key) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    if counts.len() == combinations_max {
                        return None;
                    }
                    let index = u16::try_from(counts.len()).ok()?;
                    counts.push(key);
                    entry.insert(index);
                    index
                }
            };
            let word = &mut starts[place / Starts::READINGS]; // floors to the word's first reading
            let bit = place % Starts::READINGS;
            if bit == 0 {
                word.runs_before = u32_from_usize(sums.len());
            }
            let sum = observed.second.known_sum;
            if sums.last() != Some(&sum) || indexes.last() != Some(&index) {
                word.bits |= 1 << bit;
                sums.push(sum);
                indexes.push(index);
            }
        }

        Some(Self {
            length: readings.len(),
            starts: starts.into_boxed_slice(),
            sums: sums.into_boxed_slice(),
            indexes: indexes.into_boxed_slice(),
            counts: counts.into_boxed_slice(),
        })
    }

    fn at(&self, index: usize) -> Observed {
        assert!(index < self.length);
        let run = self.starts[index / Starts::READINGS].run(index % Starts::READINGS);
        let [known, unknown, refused, dropped] = self.counts[usize::from(self.indexes[run])];
        Observed {
            second: AppSecond {
                known_sum: self.sums[run],
                known,
                unknown,
            },
            refused,
            dropped,
        }
    }
}

impl Starts {
    const READINGS: usize = 64;

    /// The run of the reading at `bit`. The first reading of a file starts a run, so at least
    /// one run has started by any reading.
    fn run(self, bit: usize) -> usize {
        assert!(bit < Self::READINGS);
        let through = u64::MAX >> (Self::READINGS - 1).strict_sub(bit);
        let started = (self.bits & through).count_ones();
        usize_from_u32(self.runs_before.strict_add(started).strict_sub(1))
    }
}

#[cfg(test)]
mod tests;
