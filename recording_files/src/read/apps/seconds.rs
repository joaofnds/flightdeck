//! Counts of measured and missing members often stay the same even as sums change.
//! Keep the counts once per distinct combination within a file and measure.
use std::collections::{BTreeMap, btree_map::Entry};

use super::{AppSecond, Observed};

pub(super) enum Seconds {
    Full(Box<[Observed]>),
    Indexed {
        sums: Box<[i64]>,
        indexes: Box<[u8]>,
        counts: Box<[[u32; 4]]>,
    },
}

// For a small file, skip building a table. At this size even a full
// table leaves the retained readings under half their original size.
const READINGS_MIN: usize = 2_048;
const _: () = {
    let rows = READINGS_MIN * (size_of::<i64>() + size_of::<u8>());
    let table = 256 * size_of::<[u32; 4]>();
    assert!((rows + table) * 2 < READINGS_MIN * size_of::<Observed>());
};

impl Seconds {
    pub(super) fn new(readings: &[(u32, u32, Observed)]) -> Self {
        if readings.len() >= READINGS_MIN
            && let Some(indexed) = Self::indexed(readings)
        {
            return indexed;
        }

        Self::Full(readings.iter().map(|&(.., second)| second).collect())
    }

    fn indexed(readings: &[(u32, u32, Observed)]) -> Option<Self> {
        let mut table = BTreeMap::new();
        let mut counts = Vec::new();
        let mut indexes = Vec::with_capacity(readings.len());
        for (.., observed) in readings {
            let key = [
                observed.second.known,
                observed.second.unknown,
                observed.refused,
                observed.dropped,
            ];
            let index = match table.entry(key) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let index = u8::try_from(counts.len()).ok()?;
                    counts.push(key);
                    entry.insert(index);
                    index
                }
            };
            indexes.push(index);
        }

        Some(Self::Indexed {
            sums: readings
                .iter()
                .map(|(.., row)| row.second.known_sum)
                .collect(),
            indexes: indexes.into_boxed_slice(),
            counts: counts.into_boxed_slice(),
        })
    }

    pub(super) fn at(&self, index: usize) -> Observed {
        match self {
            Self::Full(rows) => rows[index],
            Self::Indexed {
                sums,
                indexes,
                counts,
            } => {
                let [known, unknown, refused, dropped] = counts[usize::from(indexes[index])];
                Observed {
                    second: AppSecond {
                        known_sum: sums[index],
                        known,
                        unknown,
                    },
                    refused,
                    dropped,
                }
            }
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Full(rows) => rows.len(),
            Self::Indexed { sums, .. } => sums.len(),
        }
    }

    pub(super) fn kept_bytes(&self) -> usize {
        match self {
            Self::Full(rows) => size_of_val(&**rows),
            Self::Indexed {
                sums,
                indexes,
                counts,
            } => size_of_val(&**sums)
                .strict_add(size_of_val(&**indexes))
                .strict_add(size_of_val(&**counts)),
        }
    }
}
