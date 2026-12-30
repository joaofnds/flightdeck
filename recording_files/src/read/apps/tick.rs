//! What each App did in one tick, which a reading between two ticks goes on from.
use std::ops::Range;
use std::sync::Arc;

use super::packed::Key;
use super::{FileOwners, FileReadings};
use crate::minute::SpanTotals;
use crate::read::question::Ranking;
use crate::{ReadError, Refusal};

/// What the owners of a tick did in it.
pub(in super::super) struct TickSums<'a> {
    /// Each owner's sum, in the order of their keys.
    pub(in super::super) sums: Vec<(&'a Key, i64)>,
    /// The nanoseconds since the tick before it.
    pub(in super::super) elapsed_ns: u64,
}

impl<'a> TickSums<'a> {
    /// What the owners `ranking` asks of `files` did in tick `tick` of wall seconds `seconds`,
    /// without the names and the order a ranking of them takes. A loss, which names no owner,
    /// says nothing.
    pub(in super::super) fn of(
        ranking: Ranking<'_>,
        files: impl IntoIterator<Item = &'a Arc<FileOwners>>,
        (tick, seconds): (u64, &Range<u64>),
    ) -> Result<Self, ReadError> {
        let mut totals = SpanTotals::default();
        let mut read: Vec<(&Key, i64)> = Vec::new();
        for file in files.into_iter().filter(|file| file.holds(ranking)) {
            let taken = file.taken(seconds);
            let lost = matches!(file.readings, FileReadings::Loss { .. });
            if lost || taken.is_empty() || !file.add_totals(&taken, Some(tick), &mut totals)? {
                continue;
            }
            for (owner, key) in file.keys.iter().enumerate() {
                file.owner_readings(owner, taken.clone(), Some(tick), |_, summary| {
                    read.push((key, summary.sum));
                    Ok(())
                })?;
            }
        }
        // Each file has its owners in order, and one alone holds a tick unless a fault made two.
        read.sort_by_key(|&(key, _)| key);
        let mut sums: Vec<(&Key, i64)> = Vec::with_capacity(read.len());
        for (key, sum) in read {
            match sums.last_mut() {
                Some((last, kept)) if *last == key => {
                    *kept = kept.checked_add(sum).ok_or(Refusal)?;
                }
                _ => sums.push((key, sum)),
            }
        }
        Ok(Self {
            sums,
            elapsed_ns: totals.elapsed_ns,
        })
    }
}
