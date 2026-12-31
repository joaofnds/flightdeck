//! Each slot owns complete ticks. Only the worker shares lists across ticks,
//! so neither a lost offer nor an acknowledged save can leave a dangling offset.

use super::super::{Batch, Process, Tick, save_gap};
use super::buffer::{Position, Queued};
use super::{BYTES, Buffer, PROCESSES, erase};
use crate::descriptors::Gap;
use crate::usize_from_u32;
use std::collections::HashMap;

// A minute of observations plus the ticks the slots take during its publication.
pub(super) const ROWS: usize = (super::super::TICKS_PER_MINUTE + LATER) * PROCESSES;
/// The ordinary ticks every slot holds together.
pub(super) const LATER: usize = super::SLOTS * super::buffer::TICKS;

const UNUSED: u32 = u32::MAX;
const _: () = assert!(ROWS < 1 << u32::BITS);

pub(super) struct Pending {
    pub(super) data: Batch,
    pub(super) consumed: usize,
    latest: HashMap<i32, usize>,
    spare: Vec<u8>,
}

impl Pending {
    pub(super) fn new() -> Self {
        Self {
            data: Batch {
                // Reserve one tick per second of the trial. Even at higher
                // cadence each nonempty tick costs at least one of ROWS.
                ticks: Vec::with_capacity(super::SECONDS),
                snapshots: Vec::with_capacity(ROWS),
                indexes: Vec::with_capacity(ROWS),
                bytes: Vec::with_capacity(BYTES),
            },
            consumed: 0,
            latest: HashMap::with_capacity(ROWS),
            spare: Vec::with_capacity(BYTES),
        }
    }

    pub(super) fn clear(&mut self) {
        erase(&mut self.data.bytes);
        self.data.bytes.clear();
        self.data.snapshots.clear();
        self.data.indexes.clear();
        self.data.ticks.clear();
        self.latest.clear();
    }

    pub(super) fn append(&mut self, slot: &Buffer, floor: impl Fn() -> Option<u64>) {
        assert!(self.data.offered() + slot.snapshots.len() <= ROWS);
        for tick in &slot.ticks {
            // The scanner can advance the deadline while we copy the
            // preceding tick, even though we hold the slot lock.
            let cutoff = floor();
            if let Some(expired_before) = cutoff {
                self.release_expired(expired_before);
            }
            self.append_tick(tick, slot, cutoff.is_none());
        }
        if let Some(expired_before) = floor() {
            self.release_expired(expired_before);
        }
    }

    pub(super) fn append_after_sleep(&mut self, slot: &Buffer, floor: u64) {
        assert!(self.data.offered() + slot.snapshots.len() <= ROWS);
        for tick in &slot.ticks {
            self.append_tick(tick, slot, true);
            self.release_expired_shared(floor);
        }
    }

    fn append_tick(&mut self, tick: &Position, slot: &Buffer, share: bool) {
        let data = &mut self.data;
        let mut interval = None;
        let mut gap = None;
        let first = data.indexes.len();
        for row in &slot.snapshots[tick.rows.clone()] {
            match append_process(data, &mut self.latest, row, &slot.bytes, share) {
                Ok(index) => {
                    interval.get_or_insert(row.interval).last_ns = row.interval.last_ns;
                    let Ok(index) = u32::try_from(index) else {
                        unreachable!("process index bounded by ROWS");
                    };
                    data.indexes.push(index);
                }
                Err(reason) => {
                    save_gap(&mut gap, reason);
                }
            }
        }
        data.ticks.push(Tick {
            place: tick.place,
            sampled_ns: tick.sampled_ns,
            interval,
            end: data.offered().strict_add(tick.rows.len()),
            verified: first..data.indexes.len(),
            gap,
        });
    }

    /// When the oldest tick with a verified process began.
    pub(super) fn oldest_ns(&self) -> Option<u64> {
        let interval = self.data.ticks.iter().find_map(|tick| tick.interval)?;
        Some(interval.first_ns)
    }

    // The archive expires a whole tick at its earliest verified observation.
    // Keep metadata so the save still reports expiry, including after a pause.
    pub(super) fn release_expired(&mut self, floor: u64) {
        let data = &mut self.data;
        assert_eq!(data.indexes.len(), data.snapshots.len());
        let end = expired_indexes(data, floor);
        super::release_prefix(&mut data.snapshots, &mut data.bytes, end, |row| {
            &mut row.bytes
        });
    }

    // Sleep can carry the oldest tick past retention while a later tick
    // still names the very same list. Keep only the bytes the suffix uses.
    pub(super) fn release_expired_shared(&mut self, floor: u64) {
        let data = &mut self.data;
        let end = expired_indexes(data, floor);
        if end == 0 || data.bytes.is_empty() {
            return;
        }

        let mut retained = vec![false; data.snapshots.len()];
        for &index in &data.indexes[end..] {
            retained[usize_from_u32(index)] = true;
        }
        for (row, keep) in data.snapshots.iter_mut().zip(retained) {
            if !keep {
                row.bytes = 0..0;
            }
        }

        self.compact();
    }

    pub(super) fn discard(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let data = &mut self.data;
        self.consumed = self.consumed.strict_add(count);
        let ticks = data.ticks.partition_point(|tick| tick.end <= count);
        assert_eq!(data.ticks[ticks - 1].end, count);
        if ticks == data.ticks.len() {
            self.clear();
            return;
        }
        let verified = data.ticks[ticks - 1].verified.end;
        data.ticks.drain(..ticks);
        for tick in &mut data.ticks {
            tick.end -= count;
            tick.verified.start -= verified;
            tick.verified.end -= verified;
        }
        data.indexes.drain(..verified);
        discard_unused(data);
        self.compact();
    }

    fn compact(&mut self) {
        let data = &mut self.data;
        self.latest.clear();
        // Keep shared ranges intact even if their first use was in the saved prefix.
        // Old offsets name immutable lists, appended in scan order.
        let mut offsets = HashMap::new();
        for row in &mut data.snapshots {
            if row.bytes.is_empty() {
                // Expiry can end at an empty list or just before it.
                let at = self.spare.len();
                row.bytes = at..at;
                continue;
            }
            let range = offsets.entry(row.bytes.start).or_insert_with(|| {
                let start = self.spare.len();
                self.spare.extend_from_slice(&data.bytes[row.bytes.clone()]);
                start..self.spare.len()
            });
            row.bytes = range.clone();
        }
        for &index in &data.indexes {
            let index = usize_from_u32(index);
            let pid = data.snapshots[index].identity.pid;
            self.latest.insert(pid, index);
        }
        erase(&mut data.bytes);
        data.bytes.clear();
        std::mem::swap(&mut self.spare, &mut data.bytes);
    }
}

fn expired_indexes(data: &Batch, floor: u64) -> usize {
    data.ticks
        .iter()
        .take_while(|tick| {
            tick.interval
                .is_none_or(|interval| interval.first_ns < floor)
        })
        .last()
        .map_or(0, |tick| tick.verified.end)
}

fn append_process(
    data: &mut Batch,
    latest: &mut HashMap<i32, usize>,
    row: &Queued,
    payload: &[u8],
    share: bool,
) -> Result<usize, Gap> {
    let coverage = row.coverage?;
    let bytes = &payload[row.bytes.clone()];
    let pid = row.identity.pid;
    let previous = latest.get(&pid).copied().filter(|&index| {
        let old = &data.snapshots[index];
        share && row.identity == old.identity && data.bytes[old.bytes.clone()] == *bytes
    });
    let range = if let Some(index) = previous {
        let old = &data.snapshots[index];
        if old.coverage == coverage && old.count == row.count {
            return Ok(index);
        }
        old.bytes.clone()
    } else {
        let start = data.bytes.len();
        if bytes.len() > BYTES - start {
            return Err(Gap::Full);
        }
        data.bytes.extend_from_slice(bytes);
        start..data.bytes.len()
    };
    let index = data.snapshots.len();
    data.snapshots.push(Process {
        identity: row.identity,
        coverage,
        count: row.count,
        bytes: range,
    });
    if share {
        // Each key names a pending snapshot, so ROWS also bounds the
        // index. A new PID must not evict other processes' shared lists.
        latest.insert(pid, index);
    }
    Ok(index)
}

// A suffix can still name any earlier process, even one first seen in
// the acknowledged prefix. Keep the original order of surviving rows.
fn discard_unused(data: &mut Batch) {
    let mut positions = vec![UNUSED; data.snapshots.len()];
    for &index in &data.indexes {
        positions[usize_from_u32(index)] = 0;
    }
    let mut next = 0;
    for (index, position) in positions.iter_mut().enumerate() {
        if *position != UNUSED {
            data.snapshots.swap(index, usize_from_u32(next));
            *position = next;
            next += 1;
        }
    }
    data.snapshots.truncate(usize_from_u32(next));
    for index in &mut data.indexes {
        *index = positions[usize_from_u32(*index)];
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.clear();
    }
}
