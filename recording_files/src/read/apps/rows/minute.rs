//! Owners added up from the rows of a sealed minute, one owner after another, so each reads its own
//! processes' rows alone.
use super::super::{FileOwners, Observed, read_apps_name};
use super::{RowOwners, coalition_row_add, tick_span};
use crate::bounds::SECONDS_MAX;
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
pub(in crate::read) enum Counts {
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
        let counted = self.minute_counted();
        self.minute_owners(
            &counted,
            rows,
            ranking.measured(),
            |owner, first, seconds| {
                for (index, one) in (first..).zip(seconds) {
                    if one.has_member() && taken(&tables.ticks[index]) {
                        readings.push((owner, u32_from_usize(index), *one));
                    }
                }
                Ok(())
            },
        )?;
        FileOwners::seconds(ranking, self.keys.clone(), tables, readings, retention)
    }

    /// These owners under `ranking` over the spans of `level` in the minute whose tables are
    /// `tables` and whose rows are `rows`, from what `minute_counted` says each of them counts:
    /// each span an owner had a member in, by the owner's index and the span's first wall second.
    pub(in crate::read) fn minute_spans(
        &self,
        tables: &OpenTables,
        (counted, rows): (&[(u32, Counts)], &OwnerRows),
        ranking: Ranking<'_>,
        level: Level,
    ) -> Result<Vec<(u32, u64, AppSummary)>, Refusal> {
        assert!(ranking.question.takes_every_second());
        let kind = ranking.kind();
        let start = minute_seconds(tables.wall_minute).start;
        let mut summaries: Vec<(u32, u64, AppSummary)> = Vec::new();
        self.minute_owners(
            counted,
            rows,
            ranking.measured(),
            |owner, first, seconds| {
                for (tick, one) in tables.ticks[first..].iter().zip(seconds) {
                    if !one.has_member() {
                        continue;
                    }
                    let span = tick_span(tick, level);
                    if (summaries.last()).is_none_or(|last| (last.0, last.1) != (owner, span)) {
                        summaries.push((owner, span, AppSummary::default()));
                    }
                    let last = summaries.len().strict_sub(1);
                    let name = read_apps_name(start, tables.part, tick);
                    one.summary_add(&mut summaries[last].2, kind, tick.elapsed_ns, name)?;
                }
                Ok(())
            },
        )?;
        Ok(summaries)
    }

    /// Hands `each` the seconds of every owner of `counted` under `measure`, from the first to the
    /// last a row of it lies in, with the index of the first. Most processes of a busy minute run
    /// for a second or two of it, so going over all sixty for each would take most of the read.
    fn minute_owners(
        &self,
        counted: &[(u32, Counts)],
        rows: &OwnerRows,
        measure: &Measure,
        mut each: impl FnMut(u32, usize, &[Observed]) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        assert!(rows.hold(measure));
        let coalitions_count = !measure.coalition_readings.is_empty();
        let mut seconds = [Observed::default(); SECONDS_MAX];
        for counted in counted.chunk_by(|one, next| one.0 == next.0) {
            let mut held = 0..0;
            for &(_, counts) in counted {
                let one = match counts {
                    Counts::Process(process) => rows.processes.seconds(process),
                    Counts::Coalition(coalition) if coalitions_count => {
                        rows.coalitions.seconds(coalition)
                    }
                    Counts::Coalition(_) => continue,
                };
                held = match (held.is_empty(), one.is_empty()) {
                    (_, true) => held,
                    (true, false) => one,
                    (false, false) => held.start.min(one.start)..held.end.max(one.end),
                };
            }
            if held.is_empty() {
                continue;
            }
            seconds[held.clone()].fill(Observed::default());
            self.minute_owner(counted, rows, measure, &mut seconds)?;
            each(counted[0].0, held.start, &seconds[held])?;
        }
        Ok(())
    }

    /// Adds the rows of what one owner counts, `counted`, under `measure` to `seconds`.
    fn minute_owner(
        &self,
        counted: &[(u32, Counts)],
        rows: &OwnerRows,
        measure: &Measure,
        seconds: &mut [Observed; SECONDS_MAX],
    ) -> Result<(), Refusal> {
        for &(_, counts) in counted {
            match counts {
                Counts::Process(process) => (rows.processes).each(
                    process,
                    measure.readings,
                    |second, usage, attribution| {
                        self.process_add(&mut seconds[second], usage, attribution, measure)
                    },
                )?,
                Counts::Coalition(_) if measure.coalition_readings.is_empty() => {}
                Counts::Coalition(coalition) => (rows.coalitions).each(
                    coalition,
                    measure.coalition_readings,
                    |second, usage, _| coalition_row_add(&mut seconds[second], usage, measure),
                )?,
            }
        }
        Ok(())
    }

    /// What each owner counts, by owner.
    pub(in crate::read) fn minute_counted(&self) -> Vec<(u32, Counts)> {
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
