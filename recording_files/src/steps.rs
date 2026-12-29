//! The steps the recorder keeps its readings to (docs/recording-format.md, Steps). A counter of
//! nanoseconds, nanojoules or instructions carries digits no page shows, and they take most of
//! the room it is stored in, since no two seconds share them.
//!
//! A counter's change is taken between its two totals, each rounded down to a step, and not from
//! the change itself. What one second's rounding leaves out so counts in the next, and any run of
//! changes adds up to within one step of the counter's own, with nothing kept from tick to tick.
use crate::convert::u32_from_u64;
use crate::machine::{Kind, code};
use crate::second::{
    COALITION_CPU_NS, COALITION_ENERGY_NJ, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES,
    COALITION_GPU_NS, COALITION_READINGS, CYCLES, ENERGY_NJ, FASTEST_NS, FOOTPRINT_BYTES,
    INSTRUCTIONS, PROCESS_READINGS, SYSTEM_NS, USER_NS,
};
use crate::summary::{AppSummary, MEASURES};

#[cfg(test)]
mod tests;

/// A tenth of a millisecond of CPU or GPU time, a hundredth of a percent of a second.
pub const TIME_STEP_NS: i64 = 100_000;
/// A microsecond of a disk's time, since a page divides it by the reads or writes of the second,
/// which can be one that took a few tens of them.
pub const DISK_TIME_STEP_NS: i64 = 1_000;
/// A tenth of a millijoule, a tenth of a milliwatt over a second.
pub const ENERGY_STEP_NJ: i64 = 100_000;
/// A million instructions or cycles, under a thousandth of what a core runs in a second.
pub const INSTRUCTIONS_STEP: i64 = 1_000_000;
/// The page macOS hands out memory in.
pub const MEMORY_STEP_BYTES: i64 = 16_384;
/// The steps in a degree.
const CELSIUS_STEPS: f32 = 10.0;

/// What a change that rounds to nothing is kept as, so a counter that moved never reads as one
/// that stood still. Under every step, it names no amount.
pub const SOME: i64 = 1;

/// The step of each reading of a process. Resident memory needs none, since macOS counts it in
/// pages, and neither do bytes on disk, which it counts in blocks.
pub const PROCESS_STEPS: [i64; PROCESS_READINGS] = {
    let mut steps = [1; PROCESS_READINGS];
    steps[USER_NS] = TIME_STEP_NS;
    steps[SYSTEM_NS] = TIME_STEP_NS;
    steps[ENERGY_NJ] = ENERGY_STEP_NJ;
    steps[INSTRUCTIONS] = INSTRUCTIONS_STEP;
    steps[FASTEST_NS] = TIME_STEP_NS;
    steps[CYCLES] = INSTRUCTIONS_STEP;
    steps[FOOTPRINT_BYTES] = MEMORY_STEP_BYTES;
    steps
};

/// The step of each total of a coalition.
pub const COALITION_STEPS: [i64; COALITION_READINGS] = {
    let mut steps = [1; COALITION_READINGS];
    steps[COALITION_CPU_NS] = TIME_STEP_NS;
    steps[COALITION_GPU_NS] = TIME_STEP_NS;
    steps[COALITION_ENERGY_NJ] = ENERGY_STEP_NJ;
    steps[COALITION_FASTEST_NS] = TIME_STEP_NS;
    steps[COALITION_FOOTPRINT_BYTES] = MEMORY_STEP_BYTES;
    steps
};

/// The step of each measure of an App, the one of every reading it adds up.
pub const MEASURE_STEPS: [i64; MEASURES.len()] = {
    const SAVED: &[crate::summary::Measure] = &MEASURES;
    let mut steps = [1; MEASURES.len()];
    let mut index = 0;
    while index < steps.len() {
        let measure = &SAVED[index];
        steps[index] = PROCESS_STEPS[measure.readings[0]];
        steps_shared(measure.readings, &PROCESS_STEPS, steps[index]);
        steps_shared(measure.coalition_readings, &COALITION_STEPS, steps[index]);
        index += 1;
    }
    steps
};

/// Fails the build where one of `readings`, whose steps `steps` gives, is kept to another than
/// `shared`.
const fn steps_shared(readings: &[usize], steps: &[i64], shared: i64) {
    let mut left = readings;
    while let [reading, rest @ ..] = left {
        assert!(steps[*reading] == shared);
        left = rest;
    }
}

/// The step of whole-Mac reading `reading`, one for a reading kept as it was read.
#[must_use]
pub fn machine_step(reading: u16) -> i64 {
    const GPU_ENERGY: u16 = code("gpu_energy_nj");
    const GPU_STATE: u16 = code("gpu_state_active_ns");
    const CORE_STATE: u16 = code("core_state_active_ns");
    const DISK_READ: u16 = code("disk_read_ns");
    const DISK_WRITE: u16 = code("disk_write_ns");
    const RECORDING_CPU: u16 = code("recording_cpu_ns");
    match reading {
        GPU_ENERGY => ENERGY_STEP_NJ,
        GPU_STATE | CORE_STATE | RECORDING_CPU => TIME_STEP_NS,
        DISK_READ | DISK_WRITE => DISK_TIME_STEP_NS,
        _ => 1,
    }
}

/// A counter's `change` as the change between its two totals, each rounded down to `step`, and
/// `SOME` where it moved within one step. `left_before` is what rounding the total before left
/// out, its remainder by `step`.
#[must_use]
pub fn change_kept(change: i64, left_before: i64, step: i64) -> i64 {
    assert!(change >= 0);
    assert!(step > 0);
    assert!((0..step).contains(&left_before));
    // A change within a step of the largest `i64` is kept as the last step under it.
    let moved = change.saturating_add(left_before);
    let kept = moved.strict_sub(moved.strict_rem(step));
    if kept == 0 {
        change.signum().strict_mul(SOME)
    } else {
        kept
    }
}

/// A gauge `value` to its nearest `step`, and to one step where it is less than half of one, since
/// a gauge of zero says there is nothing there.
#[must_use]
pub fn gauge_kept(value: i64, step: i64) -> i64 {
    assert!(step > 0);
    if value <= 0 || step == 1 {
        return value;
    }
    let left = value.strict_rem(step);
    let up = left >= step.strict_sub(left);
    let steps = value.strict_div(step).strict_add(i64::from(up));
    // The last step an `i64` holds stands for the values past it.
    steps.max(1).min(i64::MAX.strict_div(step)).strict_mul(step)
}

/// The sum `value` of changes kept to `step` as one of them is kept, so the `SOME` of a member
/// that moved within a step does not make a digit of the sum's.
#[must_use]
pub fn sum_kept(value: i64, step: i64) -> i64 {
    assert!(step > 0);
    let kept = value.strict_sub(value.strict_rem(step));
    if kept == 0 {
        value.signum().strict_mul(SOME)
    } else {
        kept
    }
}

/// `summary` of measure number `measure` with its sum and its highest in the measure's steps. The
/// sums of a file an older version wrote come to within a step for each ten seconds they are merged
/// from.
#[must_use]
pub fn summary_kept(summary: &AppSummary, measure: usize) -> AppSummary {
    let step = MEASURE_STEPS[measure];
    let mut kept = *summary;
    if step == 1 {
        return kept;
    }
    kept.sum = sum_kept(summary.sum, step);
    if let Some(high) = &mut kept.high {
        high.reading.value = match MEASURES[measure].kind {
            Kind::Counter => sum_kept(high.reading.value, step),
            Kind::Gauge | Kind::Float => gauge_kept(high.reading.value, step),
        };
    }
    kept
}

/// The bits of a line's mean or highest that an hour or day file keeps, the top half of its
/// float's, rounded to the nearest, which is a part in two million.
const LINE_BITS_LEFT_OUT: u32 = 32;

/// What an hour or day file keeps of `value`, a line's mean or highest over a span.
#[must_use]
pub fn line_kept(value: f64) -> u32 {
    let bits = value.to_bits();
    let half = 1_u64.strict_shl(LINE_BITS_LEFT_OUT.strict_sub(1));
    // The nearest to the largest floats is past them, so those round down.
    let rounded = f64::from_bits(bits.saturating_add(half));
    let kept = if rounded.is_finite() {
        rounded.to_bits()
    } else {
        bits
    };
    u32_from_u64(kept.strict_shr(LINE_BITS_LEFT_OUT))
}

/// The value of which an hour or day file kept `kept`.
#[must_use]
pub fn line_value_kept(kept: u32) -> f64 {
    f64::from_bits(u64::from(kept).strict_shl(LINE_BITS_LEFT_OUT))
}

/// A temperature to a tenth of a degree, the last digit a page shows, and to one tenth where it is
/// less than half of one, since a zero is what a sensor that gave nothing reads. The recorder
/// takes no reading at or below zero from a sensor.
#[must_use]
pub fn celsius_kept(celsius: f32) -> f32 {
    assert!(celsius > 0.0);
    (celsius * CELSIUS_STEPS).round().max(1.0) / CELSIUS_STEPS
}
