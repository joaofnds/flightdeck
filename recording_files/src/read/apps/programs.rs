//! The programs of every App together, added up from the sums the files keep of each App's own. The
//! rows of a day's minutes say the same, and take a hundred times as long to add up.
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs::File;

use super::packed::Key;
use super::{FileOwners, Ranking, check_span, owners_asked_group_key, read_apps_span_start};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::minute::SpanTotals;
use crate::period::PeriodFile;
use crate::read::biggest::{Folded, biggest};
use crate::read::question::Question;
use crate::summary::{AppSummary, Name};
use crate::{ReadError, Refusal};

/// The programs a file keeps sums of, and the one each of its process groups counts for.
pub(in super::super) struct Programs {
    /// Sorted, each once.
    pub(super) keys: Vec<Key>,
    /// By process group, the index in `keys`.
    pub(super) owner_of: Vec<u32>,
}

impl Programs {
    /// The programs of `groups`, each an App's index in `apps` and an executable's name.
    pub(super) fn of(apps: &[Key], groups: &[(u32, Vec<u8>)]) -> Self {
        let named: Vec<Key> = (groups.iter())
            .map(|(app, name)| owners_asked_group_key(apps[usize_from_u32(*app)].0, name))
            .collect();
        let mut keys = named.clone();
        keys.sort_unstable();
        keys.dedup();
        let owner_of = named.iter().map(|key| {
            let Ok(index) = keys.binary_search(key) else {
                unreachable!("every group's program has a key");
            };
            u32_from_usize(index)
        });
        Self {
            owner_of: owner_of.collect(),
            keys,
        }
    }

    /// The programs of the hour or day file `file`, which `reader` last read, with those that did
    /// little under every measure of `question` counted together.
    pub(in super::super) fn of_period(
        reader: &mut PeriodFile,
        file: &File,
        question: &Question,
    ) -> Result<Self, ReadError> {
        let apps = reader.apps(file)?;
        let groups = reader.groups(file)?;
        let programs = Self::of(&apps, &groups);
        let coarsest = reader.period().levels()[0];
        let mut read = Vec::new();
        for &measure in question.measures() {
            let mut sums = vec![0_i64; programs.keys.len()];
            let mut added = Ok(());
            reader.owner_summaries_rows(
                file,
                coarsest,
                (measure, true),
                0..groups.len(),
                |group, _span, summary| {
                    let sum = &mut sums[usize_from_u32(programs.owner_of[group])];
                    match sum.checked_add(summary.sum) {
                        Some(more) => *sum = more,
                        None => added = Err(Refusal),
                    }
                },
            )?;
            added?;
            read.push(sums);
        }

        let rankings = read.iter().map(|sums| (0_u32..).zip(sums.iter().copied()));
        let apart = biggest(programs.keys.len(), rankings);
        let keys = (programs.keys.into_iter()).zip(apart);
        let folded = Folded::of(keys.map(|(key, apart)| apart.then_some(key)));
        Ok(Self {
            owner_of: (programs.owner_of.iter())
                .map(|&owner| folded.owner_of[usize_from_u32(owner)])
                .collect(),
            keys: folded.keys,
        })
    }

    /// These under `ranking`, a point for each span of `drawn` that holds a second, from the
    /// file's spans of `level` from wall second `start`, whose totals are `totals`. `decode` hands
    /// the summary of each process group over each span to the function it is given. Refuses a
    /// summary whose peak `named` finds in no reading, and what `FileOwners::spans` refuses.
    pub(in super::super) fn spans(
        &self,
        ranking: Ranking<'_>,
        (start, level, totals): (u64, Level, &[SpanTotals]),
        drawn: Level,
        named: impl Fn(Name) -> bool,
        decode: impl FnOnce(&mut dyn FnMut(usize, usize, &AppSummary)) -> Result<(), ReadError>,
    ) -> Result<FileOwners, ReadError> {
        assert!(level <= drawn);
        let kind = ranking.kind();
        let mut together = BTreeMap::<(u32, usize), AppSummary>::new();
        let mut added = Ok(());
        let mut add = |group: usize, span: usize, summary: &AppSummary| {
            if summary.high.is_some_and(|high| !named(high.name)) {
                return Err(Refusal);
            }
            // Only a file a hand or a fault made counts a group in a span that holds no second.
            if totals[span].seconds == 0 {
                return Err(Refusal);
            }
            check_span(kind, totals[span], summary)?;
            match together.entry((self.owner_of[group], span)) {
                Entry::Vacant(first) => {
                    first.insert(*summary);
                    Ok(())
                }
                Entry::Occupied(mut held) => held.get_mut().merge_beside(kind, summary),
            }
        };
        decode(&mut |group, span, summary| {
            if added.is_ok() {
                added = add(group, span, summary);
            }
        })?;
        added?;

        let point_of = |span| {
            let second = read_apps_span_start(start, level, span);
            second.strict_sub(second.strict_rem(drawn.span_seconds()))
        };
        let mut held = BTreeMap::<u64, SpanTotals>::new();
        for (span, total) in totals.iter().enumerate() {
            if total.seconds > 0 {
                held.entry(point_of(span)).or_default().add(*total)?;
            }
        }
        let readings = (together.into_iter())
            .map(|((owner, span), summary)| (owner, point_of(span), summary))
            .collect();
        FileOwners::spans(ranking, self.keys.clone(), held, readings)
    }
}
