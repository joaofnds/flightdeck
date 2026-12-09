//! The CPU page's heatmap and bars of the recording's files, which a test build given `--files`
//! shows in place of those of its other readings.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::lines::Line;
use recording_files::read::{Place, Points};
use serde_json::json;

use super::{
    CONTEXT_SECONDS, CPUHistory, CPUHistoryRow, CPUHistoryWire, CPUObservation, CPUS_MAX,
    CPUSample, NS, OBSERVATIONS_MAX, PAGE_CPUS,
};
use crate::live_cpu::CPUActivity;

/// The lines the heatmap and the bars read of the files: the count of logical CPUs each reading
/// read, and the busy share of each of the first `cpus` logical CPUs, at least the heatmap's page
/// of them. The bars show each logical CPU the reading read, which may be more than a page.
///
/// # Panics
///
/// Where `cpus` is more than a Mac may have.
pub(crate) fn cores_lines(cpus: u32) -> Vec<Line> {
    assert!(
        cpus <= CPUS_MAX,
        "a Mac has at most {CPUS_MAX} logical CPUs"
    );
    let mut lines = vec![Line::LogicalCpus];
    lines.extend((0..cpus.max(PAGE_CPUS)).map(Line::LogicalCpuBusy));
    lines
}

/// The wall seconds the heatmap reads of the files up to `now_second`: its 900 seconds, and a
/// lead-in second before them that holds the reading the first of them runs from.
pub(crate) fn history_seconds(now_second: u64) -> Range<u64> {
    let end = now_second.strict_add(1);
    end.saturating_sub(CONTEXT_SECONDS + 1)..end
}

impl CPUHistory {
    /// The heatmap of the 900 seconds that end at the newest reading `points` hold, which read
    /// `cores_lines` over `history_seconds`, none where they hold no reading, read for the newest
    /// reading that names its CPUs. A reading's interval runs from the reading of the tick before
    /// it in its run, so a reading whose interval the files do not hold, or the heatmap cannot
    /// draw, shows no busy share.
    pub(crate) fn from_files(points: &Points) -> Result<Option<Self>, String> {
        let Some(newest) = points.count().checked_sub(1) else {
            return Ok(None);
        };
        let last_second = points.wall_second(newest);
        let end_ns = last_second
            .checked_add(1)
            .and_then(|end| end.checked_mul(NS))
            .ok_or("CPU history context clock overflow")?;
        let first_second = last_second.saturating_sub(CONTEXT_SECONDS - 1);
        let Some(first) =
            (0..points.count()).find(|&index| points.wall_second(index) >= first_second)
        else {
            unreachable!("the newest reading lies in the seconds that end at it");
        };
        if points.count() - first > OBSERVATIONS_MAX {
            return Err("CPU history exceeds 4096 observations".into());
        }

        let indices = files_indices(points, first);
        let observations = files_samples(points, &indices)?;
        // A run's first reading names no CPU, so the heatmap is read for the newest reading that
        // names some, and the readings after it draw as gaps.
        let named = observations
            .iter()
            .rev()
            .find(|sample| sample.cpu_count > 0);
        let Some(selected) = named.or(observations.last()) else {
            unreachable!("the newest reading lies in the seconds that end at it");
        };
        let observation = selected.observation.clone();
        let total = selected.cpu_count;
        let cpus = files_rows(points, &indices, &observations, total);
        let wire = Box::new(CPUHistoryWire {
            observation,
            first_ns: first_second * NS,
            end_ns,
            offset: 0,
            total,
            restoration_error: None,
            observations,
            cpus,
            context_seconds: CONTEXT_SECONDS,
            intervals: Vec::new(),
            selected_index: 0,
            #[cfg(debug_assertions)]
            names: indices
                .iter()
                .map(|&index| points.place(index).name())
                .collect(),
        });
        Self::from_wire(wire).map(Some)
    }
}

/// The bars of a reading the files hold.
pub(crate) enum FilesBars {
    /// The busy share of each logical CPU the reading read, where its interval is available.
    Shown(CPUActivity),
    /// The reading read more logical CPUs than the points hold the lines of, this many.
    Short(u32),
}

/// The bars of reading `index` of `points`, which hold `cores_lines` of `cpus` logical CPUs.
pub(crate) fn files_bars(points: &Points, index: usize, cpus: u32) -> Result<FilesBars, String> {
    let Some(sample) = files_samples(points, &[index])?.pop() else {
        unreachable!("a sample of each reading asked for");
    };
    if sample.cpu_count > cpus {
        return Ok(FilesBars::Short(sample.cpu_count));
    }

    let busy = (0..sample.cpu_count)
        .map(|cpu| {
            let busy_percent = if sample.interval_available {
                points.value(index, Line::LogicalCpuBusy(cpu))
            } else {
                None
            };
            json!({"cpu":cpu,"busy_percent":busy_percent})
        })
        .collect::<Vec<_>>();
    sample.activity(&busy).map(FilesBars::Shown)
}

/// The indices of the readings of `points` from `first` on, in the heatmap's order: by wall clock,
/// then by run and tick, since `points` order two runs' readings of one wall second by run alone.
fn files_indices(points: &Points, first: usize) -> Vec<usize> {
    let mut indices = (first..points.count()).collect::<Vec<_>>();
    indices.sort_by_key(|&index| {
        let place = points.place(index);
        (place.wall_ns, place.run, place.boot, place.tick)
    });
    indices
}

/// The readings of `points` at `indices`, each with the reading of the tick before it in its run
/// where `points` hold it. An interval is available where the heatmap can draw it, which takes
/// the reading before it to have read as many logical CPUs, so a reading that read none, or whose
/// count the files lost, draws as a gap beside the readings that read some.
fn files_samples(points: &Points, indices: &[usize]) -> Result<Vec<CPUSample>, String> {
    let ticks = (0..points.count())
        .map(|index| {
            let place = points.place(index);
            ((place.run, place.tick), index)
        })
        .collect::<BTreeMap<_, _>>();
    let tick_index = |index: usize, step: fn(u64) -> Option<u64>| {
        let place = points.place(index);
        step(place.tick).and_then(|tick| ticks.get(&(place.run, tick)).copied())
    };
    let mut samples = Vec::with_capacity(indices.len());
    for &index in indices {
        let before = tick_index(index, |tick| tick.checked_sub(1));
        let cpu_count =
            files_cpu_count(points, index, tick_index(index, |tick| tick.checked_add(1)))?;
        let before_cpu_count = before
            .map(|before| files_cpu_count(points, before, Some(index)))
            .transpose()?;
        let mut sample = CPUSample {
            observation: observation_of(points.place(index)),
            previous_observation: before.map(|before| observation_of(points.place(before))),
            interval_available: true,
            cpu_count,
        };
        sample.interval_available =
            sample.validate_interval().is_ok() && before_cpu_count == Some(cpu_count);
        samples.push(sample);
    }
    Ok(samples)
}

/// The count of logical CPUs reading `index` of `points` read: those it names, or where it names
/// none, those reading `next`, the reading of the next tick in its run, names, none where `points`
/// hold no such reading. The files keep a CPU's ticks as their change since the tick before, so a
/// reading with no tick before it, such as a run's first, keeps none, and the changes of the
/// reading after it name the CPUs it read.
fn files_cpu_count(points: &Points, index: usize, next: Option<usize>) -> Result<u32, String> {
    let count = points
        .value(index, Line::LogicalCpus)
        .or_else(|| points.value(next?, Line::LogicalCpus));
    match count {
        Some(count) => count
            .to_u32()
            .ok_or_else(|| "Invalid logical CPU count".into()),
        // A reading that read no CPU has an empty domain.
        None => Ok(0),
    }
}

/// The heatmap's rows of the first `total` logical CPUs, up to a page of them, each with the busy
/// share of each of `samples`, the readings of `points` at `indices`, read where its interval is
/// available and it read the CPU.
fn files_rows(
    points: &Points,
    indices: &[usize],
    samples: &[CPUSample],
    total: u32,
) -> Vec<CPUHistoryRow> {
    (0..total.min(PAGE_CPUS))
        .map(|cpu| CPUHistoryRow {
            cpu,
            busy_percent: samples
                .iter()
                .zip(indices)
                .map(|(sample, &index)| {
                    if sample.interval_available && cpu < sample.cpu_count {
                        points.value(index, Line::LogicalCpuBusy(cpu))
                    } else {
                        None
                    }
                })
                .collect(),
        })
        .collect()
}

/// The identity of the reading that stands at `place`, which names no publication.
fn observation_of(place: &Place) -> CPUObservation {
    CPUObservation {
        run: format!("{:032x}", u128::from_be_bytes(place.run)),
        boot: format!("{:032x}", place.boot),
        publication: None,
        run_tick: place.tick,
        wall_ns: place.wall_ns,
    }
}

#[cfg(test)]
#[path = "live_cpu_history_files_tests.rs"]
mod tests;
