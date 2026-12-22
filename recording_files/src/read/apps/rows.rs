//! Owners added up from the rows of each second a file holds, for an open file, which keeps no
//! sums, and for the readings, owners and filters a sealed file keeps none of.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::{FileOwners, Observed, owners_asked_group_key, read_apps_name};
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::minute::members::Member;
use crate::minute::{SpanTotals, coalition_add, member_add};
use crate::open_file::{DecodedCoalition, DecodedFile, DecodedProcess, DecodedSecond, OpenTables};
use crate::read::question::{By, Question, Ranking};
use crate::read::{SECOND_NS, minute_seconds};
use crate::second::Tick;
use crate::summary::{AppSummary, Measure};
use crate::{ReadError, Refusal};

#[cfg(test)]
thread_local! {
    pub(in super::super) static OPEN_ROWS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// The owners a question ranks in one file, and which of them each of the file's processes and
/// coalitions counts for, none where the question leaves it out.
pub(in super::super) struct RowOwners {
    /// Sorted, each once.
    keys: Vec<(KeyKind, Vec<u8>)>,
    processes: Vec<Option<u32>>,
    coalitions: Vec<Option<u32>>,
}

impl RowOwners {
    /// The owners of `question` in the file whose tables are `tables`, which `grouping` last
    /// grouped, by the seal's rule.
    pub(in super::super) fn new(
        question: &Question,
        grouping: &AppGrouping,
        tables: &OpenTables,
    ) -> Self {
        assert_eq!(grouping.process_group.len(), tables.processes.len());
        assert_eq!(grouping.coalition_group.len(), tables.coalitions.len());
        let text = &tables.program_text;
        let group_keys: Vec<Option<(KeyKind, Vec<u8>)>> = (grouping.groups.iter())
            .map(|group| {
                let app = &grouping.apps[usize_from_u32(group.app)];
                let app = (app.kind, slice(text, &app.key));
                new_group_key(question, app, slice(text, &group.name))
            })
            .collect();
        let mut keys: Vec<_> = group_keys.iter().flatten().cloned().collect();
        keys.sort_unstable();
        keys.dedup();
        let group_owner: Vec<Option<u32>> = (group_keys.iter())
            .map(|key| {
                let Ok(place) = keys.binary_search(key.as_ref()?) else {
                    unreachable!("the list holds the key of every group");
                };
                Some(u32_from_usize(place))
            })
            .collect();
        let owner = |group: u32| group_owner[usize_from_u32(group)];
        Self {
            processes: grouping
                .process_group
                .iter()
                .map(|&group| owner(group))
                .collect(),
            coalitions: (grouping.coalition_group.iter())
                .map(|group| group.and_then(owner))
                .collect(),
            keys,
        }
    }

    /// These owners under `ranking`, each second of `decoded` a point. Where the ticks before were
    /// read already, `previous` holds them, and only the later ticks' rows are read.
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
            self.second_read(decoded, second, measure, &mut owner_seconds)?;
            for (owner, one) in (0_u32..).zip(&owner_seconds) {
                if one.second.known.strict_add(one.second.unknown) > 0 {
                    readings.push((owner, tick_index, *one));
                }
            }
        }
        let tables = &decoded.tables;
        assert_eq!(decoded.seconds.len(), tables.ticks.len());
        FileOwners::seconds(ranking, self.keys.clone(), tables, readings, retention)
    }

    /// These owners under `ranking` over the spans of `level` in the sealed minute `decoded`: each
    /// span an owner had a member in, by the owner's index and the span's first wall second.
    pub(in super::super) fn spans(
        &self,
        decoded: &DecodedFile,
        ranking: Ranking<'_>,
        level: Level,
    ) -> Result<Vec<(u32, u64, AppSummary)>, Refusal> {
        let (kind, measure) = (ranking.kind(), ranking.measured());
        let tables = &decoded.tables;
        assert_eq!(decoded.seconds.len(), tables.ticks.len());
        let start = minute_seconds(tables.wall_minute).start;
        let mut summaries: Vec<(u32, u64, AppSummary)> = Vec::new();
        let mut owner_seconds = vec![Observed::default(); self.keys.len()];
        // Where each owner's newest summary lies in the list, so a second finds its span's there.
        let mut newest: Vec<Option<usize>> = vec![None; self.keys.len()];
        for (tick, second) in tables.ticks.iter().zip(&decoded.seconds) {
            let span = tick_span(tick, level);
            self.second_read(decoded, second, measure, &mut owner_seconds)?;
            let name = read_apps_name(start, tables.part, tick);
            for (owner, one) in owner_seconds.iter().enumerate() {
                if one.second.known.strict_add(one.second.unknown) == 0 {
                    continue;
                }
                let summary = one.summary(kind, tick.elapsed_ns, name)?;
                if let Some(at) = newest[owner]
                    && summaries[at].1 == span
                {
                    summaries[at].2.merge(kind, &summary)?;
                } else {
                    newest[owner] = Some(summaries.len());
                    summaries.push((u32_from_usize(owner), span, summary));
                }
            }
        }
        Ok(summaries)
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
        second_processes(
            &decoded.process_rows[rows],
            &self.processes,
            measure,
            seconds,
        )?;
        let rows = usize_from_u32(second.coalitions.start)..usize_from_u32(second.coalitions.end);
        second_coalitions(
            &decoded.coalition_rows[rows],
            &self.coalitions,
            measure,
            seconds,
        )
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

/// The key of the owner that `question` counts the process group for whose App's key is `app` and
/// whose executable's name is `name`, none where it leaves the group out.
fn new_group_key(
    question: &Question,
    app: (KeyKind, &[u8]),
    name: &[u8],
) -> Option<(KeyKind, Vec<u8>)> {
    if question
        .app()
        .is_some_and(|(kind, key)| (*kind, key.as_slice()) != app)
    {
        return None;
    }
    Some(match question.by() {
        By::App => (app.0, app.1.to_vec()),
        By::Executable => owners_asked_group_key(app.0, name),
    })
}

/// Adds one second's process `rows` to the seconds of their owners, which `owner_of` gives.
fn second_processes(
    rows: &[DecodedProcess],
    owner_of: &[Option<u32>],
    measure: &Measure,
    seconds: &mut [Observed],
) -> Result<(), Refusal> {
    for row in rows {
        if let Some(owner) = owner_of[usize_from_u32(row.process)] {
            let one = &mut seconds[usize_from_u32(owner)];
            member_add(&mut one.second, &row.usage, row.attribution, *measure)?;
            one.observe(Member::of(
                measure,
                &row.usage.absences,
                row.attribution,
                false,
            ));
        }
    }
    Ok(())
}

/// Adds one second's coalition `rows` as `second_processes` adds its processes, leaving out a
/// coalition with no owner or no reading of `measure`.
fn second_coalitions(
    rows: &[DecodedCoalition],
    owner_of: &[Option<u32>],
    measure: &Measure,
    seconds: &mut [Observed],
) -> Result<(), Refusal> {
    for row in rows {
        let member = Member::of_coalition(measure, &row.usage.absences, false);
        if let (Some(owner), Some(member)) = (owner_of[usize_from_u32(row.coalition)], member) {
            let one = &mut seconds[usize_from_u32(owner)];
            coalition_add(&mut one.second, &row.usage, measure)?;
            one.observe(member);
        }
    }
    Ok(())
}
