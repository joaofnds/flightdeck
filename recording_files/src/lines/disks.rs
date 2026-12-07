//! The lines of the disks: each counter summed over every disk per second, and each direction's
//! mean time per operation, all of them only where the second read every disk.
use super::{Line, SecondReadings, change_of, rate, reading_value, readings_of};
use crate::convert::f64_from_u64;
use crate::machine::code;
use crate::second::MachineValue;

/// Each disk line that sums one counter of every disk, with the readings it reads: the scan's
/// state, each disk's failure and the counter.
static SUMS: [(Line, [u16; 3]); 6] = [
    (Line::DiskRead, sum_readings("disk_read_bytes")),
    (Line::DiskWritten, sum_readings("disk_written_bytes")),
    (Line::DiskReads, sum_readings("disk_reads")),
    (Line::DiskWrites, sum_readings("disk_writes")),
    (Line::DiskReadErrors, sum_readings("disk_read_errors")),
    (Line::DiskWriteErrors, sum_readings("disk_write_errors")),
];

/// Each latency line with the readings it reads: the scan's state, each disk's failure, its
/// operations and their time.
static LATENCIES: [(Line, [u16; 4]); 2] = [
    (
        Line::DiskReadLatency,
        latency_readings("disk_reads", "disk_read_ns"),
    ),
    (
        Line::DiskWriteLatency,
        latency_readings("disk_writes", "disk_write_ns"),
    ),
];

const fn sum_readings(counter: &str) -> [u16; 3] {
    [code("disks_scan_state"), code("disk_failed"), code(counter)]
}

const fn latency_readings(operations: &str, time: &str) -> [u16; 4] {
    [
        code("disks_scan_state"),
        code("disk_failed"),
        code(operations),
        code(time),
    ]
}

/// What the disk line `line` reads of `second`.
pub(super) fn line_value_disks(line: Line, second: &SecondReadings<'_>) -> Option<f64> {
    if let Some(&(_, [_, _, counter])) = SUMS.iter().find(|(sum, _)| *sum == line) {
        let changes = line_value_disks_every(second.machine, counter)?;
        let sum = changes
            .iter()
            .try_fold(0_u64, |sum, value| sum.checked_add(change_of(value)?))?;
        return rate(sum, second);
    }
    let Some(&(_, [_, _, operations, time])) =
        LATENCIES.iter().find(|(latency, _)| *latency == line)
    else {
        unreachable!("{line:?} is no line of the disks");
    };
    // A latency is a ratio of changes, which only a tick that follows another holds.
    second.tick.elapsed_ns?;
    let operations = line_value_disks_every(second.machine, operations)?;
    let times = line_value_disks_every(second.machine, time)?;
    let mut operations_sum = 0_u64;
    let mut time_sum = 0_u64;
    for (operation, time) in operations.iter().zip(times) {
        let (operation, time) = (change_of(operation)?, change_of(time)?);
        // Operations that took no time are a count the disk did not time, as the viewer's
        // point_rates_mean refuses them.
        if operation > 0 && time == 0 {
            return None;
        }
        operations_sum = operations_sum.checked_add(operation)?;
        time_sum = time_sum.checked_add(time)?;
    }
    if operations_sum > 0 && time_sum > 0 {
        Some(f64_from_u64(time_sum) / f64_from_u64(operations_sum) / 1e6)
    } else {
        None
    }
}

/// The values of `counter` of every disk, none where the scan did not complete, a disk failed,
/// or a disk lacks the counter's change, since the sum of some disks is not the Mac's.
fn line_value_disks_every(machine: &[MachineValue], counter: u16) -> Option<&[MachineValue]> {
    // A complete scan is state 0, as the collector writes ScanState::Complete.
    if reading_value(machine, code("disks_scan_state"))? != 0 {
        return None;
    }
    let disks = readings_of(machine, code("disk_failed"));
    let changes = readings_of(machine, counter);
    if disks.len() != changes.len() {
        return None;
    }
    for (disk, change) in disks.iter().zip(changes) {
        if disk.value != 0 {
            return None;
        }
        if disk.series.instance != change.series.instance {
            return None;
        }
    }
    Some(changes)
}

/// The whole-Mac readings the disk line `line` reads of a second.
pub(super) fn line_readings_disks(line: Line) -> &'static [u16] {
    if let Some((_, readings)) = SUMS.iter().find(|(sum, _)| *sum == line) {
        return readings;
    }
    let Some((_, readings)) = LATENCIES.iter().find(|(latency, _)| *latency == line) else {
        unreachable!("{line:?} is no line of the disks");
    };
    readings
}
