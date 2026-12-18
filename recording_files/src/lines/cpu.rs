//! The lines of the CPUs: their busy share, each level's, each CPU's and their count, from each
//! CPU's tick counts, and each level's clock, from each core's time in each frequency state.
use super::{CpuLevel, Sample, SecondReadings, readings_of, share_percent};
use crate::convert::{f64_from_u64, u32_from_usize, usize_from_u32};
use crate::machine::{CORE_STATE_STRIDE, STATES_MAX, code};
use crate::second::{Label, MachineValue, Series};

/// The four tick readings of a CPU, user, system, nice and idle, busy first.
pub(super) const CPU_TICKS: [u16; 4] = [
    code("cpu_user_ticks"),
    code("cpu_system_ticks"),
    code("cpu_nice_ticks"),
    code("cpu_idle_ticks"),
];
/// How many of `CPU_TICKS`, from the first, count a CPU busy, so idle alone does not.
const CPU_TICKS_BUSY_COUNT: usize = 3;
const _: () = assert!(CPU_TICKS_BUSY_COUNT + 1 == CPU_TICKS.len());

/// The busy share of every CPU's ticks.
pub(super) fn line_value_cpu_busy(second: &SecondReadings<'_>) -> Option<f64> {
    let cpus = line_value_cpus(second)?;
    let (busy, total) = cpus.busy_and_total(0..cpus.count())?;
    share_percent(busy, total)
}

/// The busy share of the CPU numbered `cpu`.
pub(super) fn line_value_logical_cpu_busy(second: &SecondReadings<'_>, cpu: u32) -> Option<f64> {
    let cpus = line_value_cpus(second)?;
    let index = cpus.readings[0]
        .binary_search_by_key(&cpu, |value| value.series.instance)
        .ok()?;
    let (busy, total) = cpus.busy_and_total(index..index.strict_add(1))?;
    share_percent(busy, total)
}

/// Each CPU's busy share added up.
pub(super) fn line_value_cpu_busy_sum(second: &SecondReadings<'_>) -> Option<f64> {
    let cpus = line_value_cpus(second)?;
    // A second that read no CPU holds no sum, as it holds no count.
    if cpus.count() == 0 {
        return None;
    }

    let mut sum = 0.0;
    for cpu in 0..cpus.count() {
        let (busy, total) = cpus.busy_and_total(cpu..cpu.strict_add(1))?;
        sum += share_percent(busy, total)?;
    }
    Some(sum)
}

/// The count of CPUs the second read.
pub(super) fn line_value_logical_cpus(second: &SecondReadings<'_>) -> Option<f64> {
    let cpus = line_value_cpus(second)?;
    // A second that read no CPU holds no count, since every Mac has one.
    let count = u32_from_usize(cpus.count());
    (count > 0).then(|| f64::from(count))
}

/// Each CPU's four tick changes in `second`, by the CPUs the second names, none where a CPU
/// lacks one of them or the tick has no elapsed time.
fn line_value_cpus<'second>(second: &SecondReadings<'second>) -> Option<CpusTicks<'second>> {
    // A rate needs the elapsed time since the tick before, which a run's first tick and a tick
    // after a missed one lack, so the line breaks there.
    second.tick.elapsed_ns?;
    let readings = CPU_TICKS.map(|reading| readings_of(second.machine, reading));
    let count = readings[0].len();
    for values in &readings {
        if values.len() != count {
            return None;
        }
        for (value, first) in values.iter().zip(readings[0]) {
            if value.series.instance != first.series.instance {
                return None;
            }
        }
    }
    Some(CpusTicks { readings })
}

/// The four tick readings of the CPUs one second names, each in the order of its CPUs.
struct CpusTicks<'second> {
    readings: [&'second [MachineValue]; 4],
}

impl CpusTicks<'_> {
    fn count(&self) -> usize {
        self.readings[0].len()
    }

    /// Whether the CPUs named are CPU 0 onward with none left out, so a CPU's place among them
    /// is its number.
    fn numbered_from_zero(&self) -> bool {
        self.readings[0]
            .iter()
            .enumerate()
            .all(|(index, value)| usize_from_u32(value.series.instance) == index)
    }

    /// The busy and the total ticks of the CPUs `cpus`, indices into the CPUs named, which
    /// `line_value_cpus` checked each reading names alike. None where a change is negative,
    /// which no counter's change is.
    fn busy_and_total(&self, cpus: std::ops::Range<usize>) -> Option<(u64, u64)> {
        let mut busy = 0_u64;
        let mut total = 0_u64;
        for (index, values) in self.readings.iter().enumerate() {
            for value in &values[cpus.clone()] {
                let ticks = u64::try_from(value.value).ok()?;
                total = total.checked_add(ticks)?;
                if index < CPU_TICKS_BUSY_COUNT {
                    busy = busy.checked_add(ticks)?;
                }
            }
        }
        Some((busy, total))
    }
}

/// The mean busy share of the CPUs of `level`, where the second's levels count each level's
/// CPUs, the fastest first, and the slower level's CPUs take the lowest indices, as macOS numbers
/// them. None where the levels do not cover the CPUs named, since no CPU can then be placed in a
/// level.
pub(super) fn line_value_cpu_level_busy(
    second: &SecondReadings<'_>,
    level: CpuLevel,
) -> Option<f64> {
    let cpus = line_value_cpus(second)?;
    let levels = second.levels?;
    let [fastest, slower] = levels.map(usize_from_u32);
    let covered = fastest.checked_add(slower) == Some(cpus.count()) && cpus.numbered_from_zero();
    if covered {
        let [fastest_count, slower_count] = levels;
        let (indices, count) = match level {
            CpuLevel::Fastest => (slower..cpus.count(), fastest_count),
            CpuLevel::Slower => (0..slower, slower_count),
        };
        let mut sum = 0.0;
        for cpu in indices {
            let (busy, total) = cpus.busy_and_total(cpu..cpu.strict_add(1))?;
            sum += share_percent(busy, total)?;
        }
        // A level of no CPUs has no mean.
        (count > 0).then(|| sum / f64::from(count))
    } else {
        None
    }
}

/// The mean clock of the active cores of `level`, in GHz: each frequency state's clock weighted
/// by the time the level's cores gained in it, as the viewer's `level_ghz_mean` reads it. A core
/// takes the level its number falls in, the slower level's cores first, as the second's levels
/// count them. None where a state the second holds for the level's cores has no clock or no
/// single one, whatever time it gained, as the viewer refuses it, where a change is negative, or
/// where the level gained no time without full clock evidence.
pub(super) fn line_value_cpu_frequency(
    second: &SecondReadings<'_>,
    level: CpuLevel,
) -> Option<Sample> {
    // A clock is weighted by the time gained since the tick before, which a run's first tick and
    // a tick after a missed one lack.
    let elapsed_ns = second.tick.elapsed_ns?;
    let [fastest, slower] = second.levels?;
    let cores = fastest.checked_add(slower)?;
    let reading = code("core_state_active_ns");
    // Each state's time gained across the level's cores, and its clock in kHz.
    let mut states: [Option<(u64, Option<u64>)>; STATES_MAX_COUNT] = [None; STATES_MAX_COUNT];
    let mut count = 0_usize;
    for value in readings_of(second.machine, reading) {
        let core = value.series.instance / CORE_STATE_STRIDE;
        let state = usize_from_u32(value.series.instance % CORE_STATE_STRIDE);
        if core >= cores || state >= STATES_MAX_COUNT {
            return None;
        }
        let of_level = if core < slower {
            CpuLevel::Slower
        } else {
            CpuLevel::Fastest
        };
        if of_level == level {
            count = count.strict_add(1);
            let gained = u64::try_from(value.value).ok()?;
            let clock = line_value_cpu_frequency_clock(second.labels, value.series);
            states[state] = Some(match states[state] {
                None => (gained, clock),
                Some((sum, before)) => {
                    (sum.checked_add(gained)?, clock.filter(|_| before == clock))
                }
            });
        }
    }
    let mut weighted = 0.0;
    let mut total = 0.0;
    for (gained, clock) in states.into_iter().flatten() {
        weighted += f64_from_u64(gained) * f64_from_u64(clock?);
        total += f64_from_u64(gained);
    }
    if total > 0.0 {
        return Some(Sample::Value(weighted / total / 1e6));
    }

    let level_cores = match level {
        CpuLevel::Slower => 0..slower,
        CpuLevel::Fastest => slower..cores,
    };
    // The collector numbers each core's states from zero. Since each series
    // occurs at most once, a full rectangle accounts for every core and state.
    let state_count = states.iter().rposition(Option::is_some)?.strict_add(1);
    let core_count = usize_from_u32(level_cores.end.strict_sub(level_cores.start));
    let expected = core_count.checked_mul(state_count)?;
    if elapsed_ns == 0 || expected != count {
        return None;
    }

    line_value_cpu_frequency_idle(second.labels, level_cores, count)
}

/// Each distinct series above had a matching clock. An extra label therefore
/// names a missing counter, even when every core omitted the same state.
fn line_value_cpu_frequency_idle(
    labels: &[Label],
    cores: std::ops::Range<u32>,
    count: usize,
) -> Option<Sample> {
    let before = |core| {
        labels.partition_point(|label| {
            (
                label.series.reading,
                label.series.instance / CORE_STATE_STRIDE,
            ) < (code("core_state_active_ns"), core)
        })
    };
    let clocks = &labels[before(cores.start)..before(cores.end)];

    (clocks.len() == count && clocks.iter().all(|label| label.number > 0)).then_some(Sample::Idle)
}

/// The most frequency states a core names, `STATES_MAX`, as a count of slots.
const STATES_MAX_COUNT: usize = 64;
const _: () = assert!(STATES_MAX == 64);

/// The clock in kHz the label of `series` names, among `labels`, sorted by series.
fn line_value_cpu_frequency_clock(labels: &[Label], series: Series) -> Option<u64> {
    let index = labels
        .binary_search_by_key(&series, |label| label.series)
        .ok()?;
    Some(labels[index].number)
}
