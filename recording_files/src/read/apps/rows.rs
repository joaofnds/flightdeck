//! Owners added up from the rows of each second a file holds, for an open file, which keeps no
//! sums, and for the readings, owners and filters a sealed file keeps none of.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::{FileOwners, Observed};
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::members::Member;
use crate::minute::{SpanTotals, coalition_add, member_add};
use crate::open_file::{DecodedCoalition, DecodedFile, DecodedProcess, DecodedSecond};
use crate::read::SECOND_NS;
use crate::read::biggest::{biggest, others};
use crate::read::question::{By, Question, Ranking};
use crate::second::{Attribution, COALITION_READINGS, PROCESS_READINGS, Tick, Usage};
use crate::summary::Measure;
use crate::{ReadError, Refusal};

mod counted;
mod minute;

#[cfg(test)]
thread_local! {
    pub(in super::super) static OPEN_ROWS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// The owners a question ranks in one file, and which of them each of the file's processes and
/// coalitions counts for, none where the question leaves it out.
pub(in super::super) struct RowOwners {
    by: By,
    /// Sorted, each once.
    keys: Vec<(KeyKind, Vec<u8>)>,
    processes: Vec<Option<u32>>,
    coalitions: Vec<Option<u32>>,
}

impl RowOwners {
    /// These owners under `ranking`, each second of the open file `decoded` a point, with the
    /// readings of those `ranking` asks about. Where the ticks before were read already,
    /// `previous` holds them, and only the later ticks' rows are read.
    pub(in super::super) fn seconds(
        &self,
        decoded: &DecodedFile,
        ranking: Ranking<'_>,
        retention: (u64, i64),
        previous: Option<&FileOwners>,
    ) -> Result<FileOwners, ReadError> {
        let measure = ranking.measured();
        let mut readings = Vec::new();
        let first = match previous {
            Some(file) => {
                assert!(file.holds(ranking));
                file.rows_before_append(&self.keys, &mut readings)?
            }
            None => 0,
        };
        let mut owner_seconds = vec![Observed::default(); self.keys.len()];
        for (tick_index, second) in (0_u32..).zip(&decoded.seconds).skip(first) {
            let tick = &decoded.tables.ticks[usize_from_u32(tick_index)];
            if !ranking.question.takes(tick.wall_ns / SECOND_NS) {
                continue;
            }
            self.second_read(decoded, second, measure, &mut owner_seconds)?;
            for (owner, one) in (0_u32..).zip(&owner_seconds) {
                if one.has_member() {
                    readings.push((owner, tick_index, *one));
                }
            }
        }
        let tables = &decoded.tables;
        assert_eq!(decoded.seconds.len(), tables.ticks.len());
        FileOwners::seconds(ranking, self.keys.clone(), tables, readings, retention)
    }

    /// These owners of the open file `decoded` for `question`, which ranks the biggest, with those
    /// that did little counted together, as a sealed minute's rows count them.
    pub(in super::super) fn folded(self, decoded: &DecodedFile, question: &Arc<Question>) -> Self {
        let mut read = Vec::new();
        for ranking in Question::rankings(question) {
            // The ranking itself then says that the seconds of this measure were refused.
            let Ok(sums) = self.folded_sums(decoded, ranking.measured()) else {
                continue;
            };
            read.push(sums);
        }
        let rankings = (read.iter()).map(|sums| (0_u32..).zip(sums.iter().copied()));
        let apart = biggest(self.keys.len(), rankings);
        if !apart.contains(&false) {
            return self;
        }

        let kept = self.keys.iter().zip(&apart);
        let kept = kept
            .filter(|(_, apart)| **apart)
            .map(|(key, _)| key.clone());
        let mut keys: Vec<_> = kept.chain([others()]).collect();
        keys.sort_unstable();
        keys.dedup();
        let number = |key: &(KeyKind, Vec<u8>)| {
            let Ok(index) = keys.binary_search(key) else {
                unreachable!("each owner kept apart and the others have a key");
            };
            u32_from_usize(index)
        };
        let together = number(&others());
        let numbers: Vec<u32> = (self.keys.iter().zip(&apart))
            .map(|(key, apart)| if *apart { number(key) } else { together })
            .collect();
        let renumbered = |owners: Vec<Option<u32>>| {
            let owners = owners.into_iter();
            owners
                .map(|owner| Some(numbers[usize_from_u32(owner?)]))
                .collect()
        };
        Self {
            by: self.by,
            processes: renumbered(self.processes),
            coalitions: renumbered(self.coalitions),
            keys,
        }
    }

    /// What each owner read of `measure` over the seconds of `decoded`, but for those a counter
    /// has no change in.
    fn folded_sums(&self, decoded: &DecodedFile, measure: &Measure) -> Result<Vec<i64>, Refusal> {
        let mut sums = vec![0_i64; self.keys.len()];
        let mut owner_seconds = vec![Observed::default(); self.keys.len()];
        for (tick, second) in decoded.tables.ticks.iter().zip(&decoded.seconds) {
            if measure.kind == Kind::Counter && tick.elapsed_ns.is_none() {
                continue;
            }
            self.second_read(decoded, second, measure, &mut owner_seconds)?;
            for (sum, one) in sums.iter_mut().zip(&owner_seconds) {
                *sum = sum.checked_add(one.second.known_sum).ok_or(Refusal)?;
            }
        }
        Ok(sums)
    }

    pub(in super::super) fn into_keys(self) -> Vec<(KeyKind, Vec<u8>)> {
        self.keys
    }

    /// Adds up the rows of the second `second` of `decoded` into `seconds`, one for each owner.
    fn second_read(
        &self,
        decoded: &DecodedFile,
        second: &DecodedSecond,
        measure: &Measure,
        seconds: &mut [Observed],
    ) -> Result<(), Refusal> {
        seconds.fill(Observed::default());
        let rows = usize_from_u32(second.processes.start)..usize_from_u32(second.processes.end);
        #[cfg(test)]
        OPEN_ROWS.set(OPEN_ROWS.get().strict_add(rows.len()));
        self.second_processes(&decoded.process_rows[rows], measure, seconds)?;
        let rows = usize_from_u32(second.coalitions.start)..usize_from_u32(second.coalitions.end);
        second_coalitions(
            &decoded.coalition_rows[rows],
            &self.coalitions,
            measure,
            seconds,
        )
    }

    /// Adds one second's process `rows` to the seconds of their owners.
    fn second_processes(
        &self,
        rows: &[DecodedProcess],
        measure: &Measure,
        seconds: &mut [Observed],
    ) -> Result<(), Refusal> {
        for row in rows {
            let Some(owner) = self.processes[usize_from_u32(row.process)] else {
                continue;
            };
            let one = &mut seconds[usize_from_u32(owner)];
            self.process_add(one, &row.usage, row.attribution, measure)?;
        }
        Ok(())
    }

    /// Adds a process's row to its owner's second `one`.
    fn process_add(
        &self,
        one: &mut Observed,
        usage: &Usage<PROCESS_READINGS>,
        attribution: Attribution,
        measure: &Measure,
    ) -> Result<(), Refusal> {
        let attribution = match (self.by, attribution) {
            // Its readings are its own, whatever App they count for.
            (By::Process, Attribution::ProgramUnread(_)) => Attribution::App,
            (_, attribution) => attribution,
        };
        member_add(&mut one.second, usage, attribution, *measure)?;
        one.observe(Member::of(measure, &usage.absences, attribution, false));
        Ok(())
    }
}

/// The bytes the owners of `files` that rows answered keep, each file's names charged only where
/// the file before it has not paid for them.
pub(in super::super) fn row_owners_bytes(files: &[Arc<FileOwners>]) -> usize {
    let mut bytes = 0_usize;
    let mut named: Option<&FileOwners> = None;
    for file in files {
        if file.question.saved().is_none() {
            bytes = bytes.strict_add(file.kept_after(named));
        }
        if file.has_shared_keys() {
            named = Some(file);
        }
    }
    bytes
}

/// The seconds of each span of `level` that `ticks` holds one of, by the span's first wall second.
pub(in super::super) fn row_totals(
    ticks: &[Tick],
    level: Level,
) -> Result<BTreeMap<u64, SpanTotals>, Refusal> {
    let mut totals = BTreeMap::<u64, SpanTotals>::new();
    for tick in ticks {
        totals
            .entry(tick_span(tick, level))
            .or_default()
            .add(SpanTotals {
                seconds: 1,
                // A tick with none adds nothing to what a rate is taken over.
                elapsed_ns: tick.elapsed_ns.unwrap_or_default(),
            })?;
    }
    Ok(totals)
}

/// The first wall second of the span of `level` that holds `tick`.
fn tick_span(tick: &Tick, level: Level) -> u64 {
    let second = tick.wall_ns / SECOND_NS; // floors to the second it was taken in
    second.strict_sub(second.strict_rem(level.span_seconds()))
}

/// Adds one second's coalition `rows` as `second_processes` adds its processes, leaving out a
/// coalition with no owner.
fn second_coalitions(
    rows: &[DecodedCoalition],
    owner_of: &[Option<u32>],
    measure: &Measure,
    seconds: &mut [Observed],
) -> Result<(), Refusal> {
    for row in rows {
        if let Some(owner) = owner_of[usize_from_u32(row.coalition)] {
            coalition_row_add(&mut seconds[usize_from_u32(owner)], &row.usage, measure)?;
        }
    }
    Ok(())
}

/// Adds a coalition's row to its owner's second `one`, where the coalition has a reading of
/// `measure`.
fn coalition_row_add(
    one: &mut Observed,
    usage: &Usage<COALITION_READINGS>,
    measure: &Measure,
) -> Result<(), Refusal> {
    if let Some(member) = Member::of_coalition(measure, &usage.absences, false) {
        coalition_add(&mut one.second, usage, measure)?;
        one.observe(member);
    }
    Ok(())
}
