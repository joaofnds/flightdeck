//! The lines of the disks: each counter summed over every disk per second, and each direction's
//! mean time per operation, all of them only where the second read every disk.
use super::{Sample, SecondReadings, change_of, rate, reading_value, readings_of};
use crate::convert::f64_from_u64;
use crate::machine::{DisksScan, code};
use crate::second::MachineValue;

impl SecondReadings<'_> {
    /// The scan state and whether it reported any physical disks.
    pub(crate) fn disk_scan(&self) -> Option<(DisksScan, bool)> {
        let scan = code("disks_scan_state");
        if self.refused.contains(&scan) || self.refused.contains(&code("disk_failed")) {
            return None;
        }
        let value = u64::try_from(reading_value(self.machine, scan)?).ok()?;
        let state = [
            DisksScan::Complete,
            DisksScan::Failed,
            DisksScan::Exhausted,
            DisksScan::Partial,
        ]
        .into_iter()
        .find(|state| state.value() == value)?;
        let present = !readings_of(self.machine, code("disk_failed")).is_empty();
        Some((state, present))
    }
}

/// The readings of a disk line that sums `counter` of every disk: the scan's state, each disk's
/// failure and the counter.
pub(super) const fn sum_readings(counter: &str) -> [u16; 3] {
    [code("disks_scan_state"), code("disk_failed"), code(counter)]
}

/// The readings of a latency line: the scan's state, each disk's failure, its `operations` and
/// their `time`.
const fn latency_readings(operations: &str, time: &str) -> [u16; 4] {
    [
        code("disks_scan_state"),
        code("disk_failed"),
        code(operations),
        code(time),
    ]
}

/// The readings of the line of bytes read and written: the scan's state, each disk's failure, and
/// both directions' bytes.
pub(super) const READ_WRITTEN: [u16; 4] = [
    code("disks_scan_state"),
    code("disk_failed"),
    code("disk_read_bytes"),
    code("disk_written_bytes"),
];

/// The readings of the read latency and the write latency.
pub(super) const READ_LATENCY: [u16; 4] = latency_readings("disk_reads", "disk_read_ns");
pub(super) const WRITE_LATENCY: [u16; 4] = latency_readings("disk_writes", "disk_write_ns");

/// The change per second of a counter summed over every disk, where `readings` are the line's
/// `sum_readings`.
pub(super) fn line_value_disks_sum(readings: &[u16], second: &SecondReadings<'_>) -> Option<f64> {
    let &[_, _, counter] = readings else {
        unreachable!("a disk sum reads the scan, the failures and its counter");
    };
    rate(line_value_disks_change(second, counter)?, second)
}

/// The bytes every disk read and wrote per second.
pub(super) fn line_value_disks_read_written(second: &SecondReadings<'_>) -> Option<f64> {
    let &[_, _, read, written] = &READ_WRITTEN;
    let read = line_value_disks_change(second, read)?;
    let written = line_value_disks_change(second, written)?;
    rate(read.checked_add(written)?, second)
}

/// The change of reading `counter` summed over every disk, none where a disk lacks it or the sum
/// passes a `u64`.
fn line_value_disks_change(second: &SecondReadings<'_>, counter: u16) -> Option<u64> {
    let changes = line_value_disks_every(second.machine, counter)?;
    changes
        .iter()
        .try_fold(0_u64, |sum, value| sum.checked_add(change_of(value)?))
}

/// The mean time of the disks' operations of one direction, in milliseconds, where `readings` are
/// the line's `latency_readings`.
pub(super) fn line_value_disks_latency(
    readings: &[u16],
    second: &SecondReadings<'_>,
) -> Option<Sample> {
    let &[_, _, operations, time] = readings else {
        unreachable!("a latency reads the scan, the failures, the operations and their time");
    };
    // A latency is a ratio of changes, which only a tick that follows another holds.
    let elapsed = second.tick.elapsed_ns?;
    let operations = line_value_disks_every(second.machine, operations)?;
    let times = line_value_disks_every(second.machine, time)?;
    let mut operations_sum = 0_u64;
    let mut time_sum = 0_u64;
    for (operation, time) in operations.iter().zip(times) {
        let (operation, time) = (change_of(operation)?, change_of(time)?);
        // A duration without a count would be charged to another disk's operations.
        // A count without a duration would dilute their latency.
        if (operation == 0) != (time == 0) {
            return None;
        }
        operations_sum = operations_sum.checked_add(operation)?;
        time_sum = time_sum.checked_add(time)?;
    }
    if operations_sum > 0 && time_sum > 0 {
        Some(Sample::Value(
            f64_from_u64(time_sum) / f64_from_u64(operations_sum) / 1e6,
        ))
    } else if elapsed > 0 && operations_sum == 0 && time_sum == 0 {
        Some(Sample::Idle)
    } else {
        None
    }
}

/// The values of `counter` of every disk, none where the scan did not complete, a disk failed,
/// or a disk lacks the counter's change, since the sum of some disks is not the Mac's.
fn line_value_disks_every(machine: &[MachineValue], counter: u16) -> Option<&[MachineValue]> {
    let state = reading_value(machine, code("disks_scan_state"))?;
    if u64::try_from(state) != Ok(DisksScan::Complete.value()) {
        return None;
    }
    let disks = readings_of(machine, code("disk_failed"));
    let changes = readings_of(machine, counter);
    if disks.is_empty() || disks.len() != changes.len() {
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
