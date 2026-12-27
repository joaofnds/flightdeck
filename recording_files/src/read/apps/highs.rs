//! The highest second each owner read over a range, by the name of the tick that read it. An hour
//! or a day file keeps it of every span, so it is found long after the seconds are gone.
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use super::{FileOwners, Ranking, reading_value};
use crate::ReadError;
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::read::{Evidence, High, ReadingName};
use crate::summary::{Name, Reading};

/// What an owner read in the highest second of a range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnerHigh {
    /// Its reading, a counter's per second, in the measure's unit, and the tick that read it.
    pub high: High,
    /// What the seconds of the point it lies in knew of the owner.
    pub evidence: Evidence,
}

/// What turns the name of a reading within one file into its name across files.
#[derive(Clone, Debug)]
pub(in super::super) struct Origin {
    /// The file's first wall second.
    pub(in super::super) start: u64,
    pub(in super::super) runs: Arc<[[u8; 16]]>,
}

impl Origin {
    /// What names the readings of all the files `origins` are of, none where there are none.
    pub(super) fn over<'a>(origins: impl Iterator<Item = &'a Self> + Clone) -> Option<Self> {
        let start = origins.clone().map(|origin| origin.start).min()?;
        // In order, since of two readings of one second the lower run's is the earlier.
        let runs: BTreeSet<[u8; 16]> = origins
            .flat_map(|origin| origin.runs.iter().copied())
            .collect();
        Some(Self {
            start,
            runs: runs.into_iter().collect(),
        })
    }

    /// The bytes it holds outside itself, the two counts an `Arc` keeps beside what it shares
    /// included.
    pub(super) fn kept_bytes(&self) -> usize {
        size_of::<[usize; 2]>().strict_add(size_of_val(&*self.runs))
    }

    /// The reading `name` names, none where it names a run the file does not hold.
    pub(in super::super) fn name_of(&self, name: Name) -> Option<ReadingName> {
        let &run = self.runs.get(usize_from_u32(name.run))?;
        Some(ReadingName {
            wall_second: self.start.strict_add(u64::from(name.offset)),
            run,
            part: name.part,
            tick: name.tick,
        })
    }

    /// The name within the file of the reading `name` names across files, none where the file does
    /// not hold its run.
    pub(super) fn name_in(&self, name: &ReadingName) -> Option<Name> {
        let run = self.runs.binary_search(&name.run).ok()?;
        Some(Name {
            offset: u32::try_from(name.wall_second.checked_sub(self.start)?).ok()?,
            run: u32_from_usize(run),
            part: name.part,
            tick: name.tick,
        })
    }
}

/// The highest each of `owners` read under `ranking` in one second of the points of `files` that
/// start within wall seconds `seconds`, the earliest where several read as much, none for an owner
/// no second read.
pub(in super::super) fn highs_of<'a>(
    ranking: Ranking<'_>,
    owners: &[(KeyKind, Vec<u8>)],
    files: impl IntoIterator<Item = &'a Arc<FileOwners>>,
    seconds: &Range<u64>,
) -> Result<Vec<Option<OwnerHigh>>, ReadError> {
    let kind = ranking.kind();
    let mut highs: Vec<Option<(Reading, ReadingName, Evidence)>> = vec![None; owners.len()];
    for file in files.into_iter().filter(|file| file.holds(ranking)) {
        let (Some(origin), taken) = (&file.origin, file.taken(seconds)) else {
            continue;
        };
        if taken.is_empty() {
            continue;
        }
        for (index, key) in file.keys.iter().enumerate() {
            let Some(place) = owners.iter().position(|owner| owner == key) else {
                continue;
            };
            let highest = &mut highs[place];
            file.owner_readings(index, taken.clone(), None, |_, summary| {
                let named = summary.high.and_then(|high| {
                    let name = origin.name_of(high.name)?;
                    Some((high.reading, name, summary.evidence))
                });
                let Some(found) = named else {
                    return Ok(());
                };
                let higher =
                    highest.is_none_or(|held| match Reading::compare(kind, found.0, held.0) {
                        Ordering::Greater => true,
                        Ordering::Equal => found.1 < held.1,
                        Ordering::Less => false,
                    });
                if higher {
                    *highest = Some(found);
                }
                Ok(())
            })?;
        }
    }
    let highs = highs.into_iter().map(|highest| {
        highest.map(|(reading, name, evidence)| OwnerHigh {
            high: High {
                value: reading_value(kind, reading),
                name,
            },
            evidence,
        })
    });
    Ok(highs.collect())
}
