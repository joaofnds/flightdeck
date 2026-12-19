//! The CPU page's heatmap and bars from the recording's files.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::lines::Line;
use recording_files::read::{Place, Points};
use serde_json::json;

use super::{
    CPUHistory, CPUHistoryRow, CPUHistoryWire, CPUObservation, CPUS_MAX, CPUSample, NS,
    OBSERVATIONS_MAX, PAGE_CPUS,
};
use crate::live_cpu::CPUActivity;

/// Read the CPU count alongside the busy shares so a recording with more
/// logical CPUs than the initial page can request all its lines.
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

impl CPUHistory {
    /// Draw only readings in the chart window. The points can also hold the
    /// preceding tick, which gives the first reading its busy interval.
    pub(crate) fn from_files(
        points: &Points,
        window: &Range<u64>,
        cpus: u32,
    ) -> Result<CoreRead<Option<Self>>, String> {
        let indices = files_indices(points, window)?;
        if indices.is_empty() {
            return Ok(CoreRead::Shown(None));
        }
        let end_ns = window
            .end
            .checked_mul(NS)
            .ok_or("CPU history context clock overflow")?;
        let observations = files_samples(points, &indices)?;
        // A run's first reading names no CPU, so the heatmap is read for the newest reading that
        // names some, and the readings after it draw as gaps.
        let named = observations
            .iter()
            .rev()
            .find(|sample| sample.cpu_count > 0);
        let Some(selected) = named.or(observations.last()) else {
            unreachable!("the window contains at least one reading");
        };
        let observation = selected.observation.clone();
        let total = observations
            .iter()
            .map(|sample| sample.cpu_count)
            .max()
            .unwrap_or(0);
        if total > cpus {
            return Ok(CoreRead::Short(total));
        }
        let cpus = files_rows(points, &indices, &observations, total);
        let wire = Box::new(CPUHistoryWire {
            observation,
            first_ns: window.start * NS,
            end_ns,
            observations,
            cpus,
            intervals: Vec::new(),
            selected_index: 0,
            names: indices
                .iter()
                .map(|&index| points.place(index).name())
                .collect(),
        });
        Self::from_wire(wire).map(|history| CoreRead::Shown(Some(history)))
    }
}

/// Both the heatmap and bars can discover more cores than the reader requested.
pub(crate) enum CoreRead<T> {
    Shown(T),
    Short(u32),
}

/// The bars of reading `index` of `points`, which hold `cores_lines` of `cpus` logical CPUs.
pub(crate) fn files_bars(
    points: &Points,
    index: usize,
    cpus: u32,
) -> Result<CoreRead<CPUActivity>, String> {
    let Some(sample) = files_samples(points, &[index])?.pop() else {
        unreachable!("a sample of each reading asked for");
    };
    if sample.cpu_count > cpus {
        return Ok(CoreRead::Short(sample.cpu_count));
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
    sample.activity(&busy).map(CoreRead::Shown)
}

/// Order ticks within a wall second by their clocks, then by run and tick.
/// The reader orders them by run alone.
fn files_indices(points: &Points, window: &Range<u64>) -> Result<Vec<usize>, String> {
    let mut indices = (0..points.count())
        .filter(|&index| window.contains(&points.wall_second(index)))
        .collect::<Vec<_>>();
    indices.sort_by_key(|&index| {
        let place = points.place(index);
        (place.wall_ns, place.run, place.boot, place.tick)
    });
    if indices.len() <= OBSERVATIONS_MAX {
        return Ok(indices);
    }

    // Repeated clock changes can put several hours of ticks in one hour.
    // Keep the latest tick of every second and, if it read fewer cores,
    // the last tick that read the most. Each keeps its own predecessor.
    let mut kept = Vec::with_capacity(OBSERVATIONS_MAX);
    for group in indices.chunk_by(|&a, &b| points.wall_second(a) == points.wall_second(b)) {
        let mut widest = group[0];
        let mut count = 0;
        for &index in group {
            let cpus = files_cpu_count(points, index, None)?;
            if cpus >= count {
                widest = index;
                count = cpus;
            }
        }
        kept.push(widest);
        let last = group[group.len() - 1];
        if widest != last {
            kept.push(last);
        }
    }
    assert!(kept.len() <= OBSERVATIONS_MAX);
    Ok(kept)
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
            .filter(|&count| count <= CPUS_MAX)
            .ok_or_else(|| "Invalid logical CPU count".into()),
        // A reading that read no CPU has an empty domain.
        None => Ok(0),
    }
}

/// The rows of all `total` logical CPUs in the window, each with the busy
/// share of each of `samples`, the readings of `points` at `indices`, read where its interval is
/// available and it read the CPU.
fn files_rows(
    points: &Points,
    indices: &[usize],
    samples: &[CPUSample],
    total: u32,
) -> Vec<CPUHistoryRow> {
    (0..total)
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

/// The identity of the reading that stands at `place`.
fn observation_of(place: &Place) -> CPUObservation {
    CPUObservation {
        run: format!("{:032x}", u128::from_be_bytes(place.run)),
        boot: format!("{:032x}", place.boot),
        run_tick: place.tick,
        wall_ns: place.wall_ns,
    }
}

#[cfg(test)]
#[path = "live_cpu_history_files_tests.rs"]
mod tests;
