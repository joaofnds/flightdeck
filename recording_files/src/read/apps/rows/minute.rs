//! Owners added up from the rows of a sealed minute, one owner after another, so each reads its own
//! processes' rows alone.
use super::super::{FileOwners, Observed, read_apps_name};
use super::{RowOwners, coalition_row_add, tick_span};
use crate::convert::u32_from_usize;
use crate::level::Level;
use crate::minute::OwnerRows;
use crate::open_file::OpenTables;
use crate::read::question::Ranking;
use crate::read::{SECOND_NS, minute_seconds};
use crate::second::Tick;
use crate::summary::{AppSummary, Measure};
use crate::{ReadError, Refusal};

/// What an owner counts in a file, by its number in the file's tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Counts {
    Process(u32),
    Coalition(u32),
}

impl RowOwners {
    /// These owners under `ranking`, each second of the minute whose tables are `tables` and whose
    /// rows are `rows` a point, with the readings of those `ranking` asks about.
    pub(in crate::read) fn minute_seconds(
        &self,
        tables: &OpenTables,
        rows: &OwnerRows,
        ranking: Ranking<'_>,
        retention: (u64, i64),
    ) -> Result<FileOwners, ReadError> {
        let mut readings = Vec::new();
        let taken = |tick: &Tick| ranking.question.takes(tick.wall_ns / SECOND_NS);
        self.minute_owners(tables, rows, ranking.measured(), |owner, seconds| {
            for ((tick_index, tick), one) in (0_u32..).zip(&tables.ticks).zip(seconds) {
                if one.has_member() && taken(tick) {
                    readings.push((owner, tick_index, *one));
                }
            }
            Ok(())
        })?;
        FileOwners::seconds(ranking, self.keys.clone(), tables, readings, retention)
    }

    /// These owners under `ranking` over the spans of `level` in the minute whose tables are
    /// `tables` and whose rows are `rows`: each span an owner had a member in, by the owner's index
    /// and the span's first wall second.
    pub(in crate::read) fn minute_spans(
        &self,
        tables: &OpenTables,
        rows: &OwnerRows,
        ranking: Ranking<'_>,
        level: Level,
    ) -> Result<Vec<(u32, u64, AppSummary)>, Refusal> {
        assert!(ranking.question.takes_every_second());
        let kind = ranking.kind();
        let start = minute_seconds(tables.wall_minute).start;
        let mut summaries: Vec<(u32, u64, AppSummary)> = Vec::new();
        self.minute_owners(tables, rows, ranking.measured(), |owner, seconds| {
            for (tick, one) in tables.ticks.iter().zip(seconds) {
                if !one.has_member() {
                    continue;
                }
                let span = tick_span(tick, level);
                let name = read_apps_name(start, tables.part, tick);
                let summary = one.summary(kind, tick.elapsed_ns, name)?;
                match summaries.last_mut() {
                    Some(last) if (last.0, last.1) == (owner, span) => {
                        last.2.merge(kind, &summary)?;
                    }
                    _ => summaries.push((owner, span, summary)),
                }
            }
            Ok(())
        })?;
        Ok(summaries)
    }

    /// Hands `each` every owner's seconds under `measure`, one for each tick of `tables`.
    fn minute_owners(
        &self,
        tables: &OpenTables,
        rows: &OwnerRows,
        measure: &Measure,
        mut each: impl FnMut(u32, &[Observed]) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        assert!(rows.hold(measure));
        let counted = self.minute_counted();
        let mut seconds = vec![Observed::default(); tables.ticks.len()];
        for counted in counted.chunk_by(|one, next| one.0 == next.0) {
            seconds.fill(Observed::default());
            for &(_, counts) in counted {
                match counts {
                    Counts::Process(process) => (rows.processes).each(
                        process,
                        measure.readings,
                        |second, usage, attribution| {
                            self.process_add(&mut seconds[second], usage, attribution, measure)
                        },
                    )?,
                    Counts::Coalition(coalition) => {
                        if measure.coalition_readings.is_empty() {
                            continue;
                        }
                        (rows.coalitions).each(
                            coalition,
                            measure.coalition_readings,
                            |second, usage, _| {
                                coalition_row_add(&mut seconds[second], usage, measure)
                            },
                        )?;
                    }
                }
            }
            each(counted[0].0, &seconds)?;
        }
        Ok(())
    }

    /// What each owner counts, by owner.
    fn minute_counted(&self) -> Vec<(u32, Counts)> {
        fn of(
            owners: &[Option<u32>],
            counts: fn(u32) -> Counts,
        ) -> impl Iterator<Item = (u32, Counts)> {
            (owners.iter().enumerate()).filter_map(move |(number, owner)| {
                owner.map(|owner| (owner, counts(u32_from_usize(number))))
            })
        }
        let mut counted: Vec<_> = of(&self.processes, Counts::Process)
            .chain(of(&self.coalitions, Counts::Coalition))
            .collect();
        counted.sort_unstable();
        counted
    }
}
