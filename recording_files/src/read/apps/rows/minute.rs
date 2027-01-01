//! Owners added up from the rows of a sealed minute, one owner after another, so each reads its own
//! processes' rows alone.
use std::sync::Arc;

use super::super::{FileOwners, Observed, read_apps_name};
use super::{RowNumbers, RowOwners, UnnamedOwners, coalition_row_add, tick_span};
use crate::apps::AppGrouping;
use crate::bounds::SECONDS_MAX;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::{OwnerRows, Row};
use crate::open_file::OpenTables;
use crate::read::question::{Question, Ranking};
use crate::read::{SECOND_NS, minute_seconds};
use crate::second::{Attribution, Tick};
use crate::summary::{AppSummary, Measure};
use crate::{ReadError, Refusal};

/// What an owner counts in a file, by its number in the file's tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        let counted = self.numbers.minute_counted();
        self.numbers.minute_owners(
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
        self.numbers.minute_owners(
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

    /// What each owner counts, by owner.
    pub(in crate::read) fn minute_counted(&self) -> Vec<(u32, Counts)> {
        self.numbers.minute_counted()
    }
}

impl UnnamedOwners {
    /// These owners of the minute whose tables are `tables`, which `grouping` last grouped, and
    /// whose rows are `rows` for `question`, which ranks the biggest, with those that did little
    /// counted together.
    pub(in crate::read) fn minute_folded(
        self,
        question: &Arc<Question>,
        (grouping, tables): (&AppGrouping, &OpenTables),
        rows: &OwnerRows,
    ) -> Result<RowOwners, Refusal> {
        assert!(question.ranks_biggest());
        let mut read = Vec::new();
        for ranking in Question::rankings(question) {
            let measure = ranking.measured();
            if rows.hold(measure) {
                read.push(self.minute_folded_sums(tables, rows, measure)?);
            }
        }
        Ok(self.named_biggest(question, &read, (grouping, tables)))
    }

    /// What each owner read of `measure` over the minute, but for the seconds a counter has no
    /// change in. Goes over the processes in the file's order, in which their rows lie.
    fn minute_folded_sums(
        &self,
        tables: &OpenTables,
        rows: &OwnerRows,
        measure: &Measure,
    ) -> Result<Vec<i64>, Refusal> {
        let counter = measure.kind == Kind::Counter;
        let mut seconds = 0_u128;
        for (second, tick) in tables.ticks.iter().enumerate() {
            if !counter || tick.elapsed_ns.is_some() {
                seconds |= 1 << second;
            }
        }
        let of_process = (measure.readings, measure.without_last);
        let of_coalition = (measure.coalition_readings, measure.without_last);
        let takes = |attribution| {
            !counter || self.numbers.process_attribution(attribution) == Attribution::App
        };

        let mut sums = vec![0_i64; self.count()];
        for (owner, counts) in self.numbers.counted() {
            let read = match counts {
                Counts::Process(process) => {
                    (rows.processes).sum(process, of_process, (seconds, takes))?
                }
                Counts::Coalition(_) if measure.coalition_readings.is_empty() => 0,
                Counts::Coalition(coalition) => {
                    (rows.coalitions).sum(coalition, of_coalition, (seconds, |_| true))?
                }
            };
            let sum = &mut sums[usize_from_u32(owner)];
            *sum = sum.checked_add(read).ok_or(Refusal)?;
        }
        Ok(sums)
    }
}

impl RowNumbers {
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
                Counts::Process(process) => {
                    let readings = (measure.readings, measure.without_last);
                    (rows.processes).each(process, readings, |second, row| {
                        let one = &mut seconds[second];
                        match row {
                            Row::Whole(read) => one.second.read_add(read),
                            Row::Withheld(usage, attribution) => {
                                self.process_add(one, usage, attribution, measure)
                            }
                        }
                    })?;
                }
                Counts::Coalition(_) if measure.coalition_readings.is_empty() => {}
                Counts::Coalition(coalition) => {
                    let readings = (measure.coalition_readings, measure.without_last);
                    (rows.coalitions).each(coalition, readings, |second, row| {
                        let one = &mut seconds[second];
                        match row {
                            Row::Whole(read) => one.second.read_add(read),
                            Row::Withheld(usage, _) => coalition_row_add(one, usage, measure),
                        }
                    })?;
                }
            }
        }
        Ok(())
    }

    /// What the owners count, each thing with its owner, the processes before the coalitions and
    /// each in the file's order.
    fn counted(&self) -> impl Iterator<Item = (u32, Counts)> {
        fn of(
            owners: &[Option<u32>],
            counts: fn(u32) -> Counts,
        ) -> impl Iterator<Item = (u32, Counts)> {
            (0_u32..)
                .zip(owners)
                .filter_map(move |(number, &owner)| Some((owner?, counts(number))))
        }
        let processes = of(&self.processes, Counts::Process);
        processes.chain(of(&self.coalitions, Counts::Coalition))
    }

    /// What each owner counts, by owner, its processes before its coalitions and each in the
    /// file's order. A minute of builds has over a hundred thousand of them, which took a sort a
    /// seventh of the read's time.
    fn minute_counted(&self) -> Vec<(u32, Counts)> {
        // Where the next thing each owner counts goes.
        let mut places: Vec<usize> = Vec::new();
        for (owner, _) in self.counted() {
            let owner = usize_from_u32(owner);
            if owner >= places.len() {
                places.resize(owner.strict_add(1), 0);
            }
            places[owner] = places[owner].strict_add(1);
        }
        let mut total = 0;
        for place in &mut places {
            let count = std::mem::replace(place, total);
            total = total.strict_add(count);
        }

        let mut counted = vec![(0, Counts::Process(0)); total];
        for (owner, counts) in self.counted() {
            let place = &mut places[usize_from_u32(owner)];
            counted[*place] = (owner, counts);
            *place = place.strict_add(1);
        }
        counted
    }
}

#[cfg(test)]
mod tests;
