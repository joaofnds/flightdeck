//! The lines a chart draws of the whole Mac, each computed from one second by the one function
//! here, so every reader and every summary of a line reads it the same way
//! (docs/recording-format.md, Summaries).
use crate::convert::{f64_from_u64, usize_from_u32};
use crate::machine::code;
use crate::second::{MachineValue, Tick};

#[cfg(test)]
mod tests;

/// A line a chart draws of the whole Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// The share of every CPU's ticks that were busy, in percent.
    CpuBusy,
    /// The mean busy share of one performance level's CPUs, in percent.
    CpuLevelBusy(CpuLevel),
}

/// One of the chip's two performance levels, as the machine's facts order them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuLevel {
    Fastest,
    Slower,
}

/// What a line reads of one second: its tick, its whole-Mac values sorted by series, and the
/// count of logical CPUs of each performance level, the fastest first, where the facts hold them.
#[derive(Clone, Copy, Debug)]
pub struct SecondReadings<'second> {
    pub tick: &'second Tick,
    pub machine: &'second [MachineValue],
    pub levels: Option<[u32; 2]>,
}

/// What `line` reads of `second`, none where the second does not hold what it is made of.
#[must_use]
pub fn line_value(line: Line, second: &SecondReadings<'_>) -> Option<f64> {
    // A reading's values are found by their series, so values out of that order would read as
    // a gap rather than fail.
    assert!(second.machine.is_sorted_by_key(|value| value.series));
    // A rate needs the elapsed time since the tick before, which a run's first tick and a tick
    // after a missed one lack, so the line breaks there.
    second.tick.elapsed_ns?;
    let cpus = line_value_cpus(second.machine)?;
    match line {
        Line::CpuBusy => line_value_cpu_busy(&cpus),
        Line::CpuLevelBusy(level) => line_value_cpu_level_busy(&cpus, second.levels?, level),
    }
}

/// The whole-Mac readings `line` reads of a second.
#[must_use]
pub fn line_readings(line: Line) -> &'static [u16] {
    match line {
        Line::CpuBusy | Line::CpuLevelBusy(_) => &CPU_TICKS,
    }
}

/// The four tick readings of a CPU, user, system, nice and idle, busy first.
const CPU_TICKS: [u16; 4] = [
    code("cpu_user_ticks"),
    code("cpu_system_ticks"),
    code("cpu_nice_ticks"),
    code("cpu_idle_ticks"),
];
/// How many of `CPU_TICKS`, from the first, count a CPU busy, so idle alone does not.
const CPU_TICKS_BUSY_COUNT: usize = 3;
const _: () = assert!(CPU_TICKS_BUSY_COUNT + 1 == CPU_TICKS.len());

/// Each CPU's four tick changes in `machine`, by the CPUs the second names, none where a CPU
/// lacks one of them.
fn line_value_cpus(machine: &[MachineValue]) -> Option<CpusTicks<'_>> {
    let readings = CPU_TICKS.map(|reading| line_value_cpus_readings(machine, reading));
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

/// The values of `reading` in `machine`, which is sorted by series.
fn line_value_cpus_readings(machine: &[MachineValue], reading: u16) -> &[MachineValue] {
    let start = machine.partition_point(|value| value.series.reading < reading);
    let end = machine.partition_point(|value| value.series.reading <= reading);
    &machine[start..end]
}

fn line_value_cpu_busy(cpus: &CpusTicks<'_>) -> Option<f64> {
    let (busy, total) = cpus.busy_and_total(0..cpus.count())?;
    share_percent(busy, total)
}

/// The mean busy share of the CPUs of `level`, where `levels` count each level's CPUs, the
/// fastest first, and the slower level's CPUs take the lowest indices, as macOS numbers them.
/// None where the levels do not cover the CPUs named, since no CPU can then be placed in a level.
fn line_value_cpu_level_busy(
    cpus: &CpusTicks<'_>,
    levels: [u32; 2],
    level: CpuLevel,
) -> Option<f64> {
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

/// `part` of `whole` in percent, none where `whole` is zero.
fn share_percent(part: u64, whole: u64) -> Option<f64> {
    if whole == 0 {
        return None;
    }
    assert!(part <= whole);
    Some(f64_from_u64(part) * 100.0 / f64_from_u64(whole))
}
