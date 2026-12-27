//! The steps the recorder keeps its readings to (docs/recording-format.md, Steps). A counter of
//! nanoseconds, nanojoules or instructions carries digits no page shows, and they take most of
//! the room it is stored in, since no two seconds share them.
//!
//! A counter's change is taken between its two totals, each rounded down to a step, and not from
//! the change itself. What one second's rounding leaves out so counts in the next, and any run of
//! changes adds up to within one step of the counter's own, with nothing kept from tick to tick.
use crate::machine::code;
use crate::second::{
    COALITION_CPU_NS, COALITION_ENERGY_NJ, COALITION_GPU_NS, COALITION_READINGS, CYCLES, ENERGY_NJ,
    FOOTPRINT_BYTES, INSTRUCTIONS, PROCESS_READINGS, SUPER_INSTRUCTIONS, SYSTEM_NS, USER_NS,
};

#[cfg(test)]
mod tests;

/// A tenth of a millisecond of CPU, GPU or disk time, a hundredth of a percent of a second.
pub const TIME_STEP_NS: i64 = 100_000;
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
    steps[SUPER_INSTRUCTIONS] = INSTRUCTIONS_STEP;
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
    steps
};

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
        GPU_STATE | CORE_STATE | DISK_READ | DISK_WRITE | RECORDING_CPU => TIME_STEP_NS,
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

/// A temperature to a tenth of a degree, the last digit a page shows.
#[must_use]
pub fn celsius_kept(celsius: f32) -> f32 {
    (celsius * CELSIUS_STEPS).round() / CELSIUS_STEPS
}
