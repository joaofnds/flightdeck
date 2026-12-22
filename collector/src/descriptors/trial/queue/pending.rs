//! Each slot owns one complete tick. Only the worker shares lists across ticks,
//! so neither a lost offer nor an acknowledged save can leave a dangling offset.

use super::super::{Batch, Process, Tick};
use super::{BYTES, Buffer, Snapshot, Source, TARGETS, erase};
use crate::descriptors::{Gap, Span};
use std::collections::HashMap;

// A minute of observations plus the slots offered during its publication.
pub(super) const ROWS: usize = (60 + super::SLOTS) * TARGETS;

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
                // A sparse scan can produce a single process per tick.
                ticks: Vec::with_capacity(ROWS),
                snapshots: Vec::with_capacity(ROWS),
                bytes: Vec::with_capacity(BYTES),
            },
            consumed: 0,
            latest: HashMap::with_capacity(TARGETS),
            spare: Vec::with_capacity(BYTES),
        }
    }

    pub(super) fn clear(&mut self) {
        erase(&mut self.data.bytes);
        self.data.bytes.clear();
        self.data.snapshots.clear();
        self.data.ticks.clear();
        self.latest.clear();
    }

    pub(super) fn append(&mut self, source: Source, slot: &mut Buffer, share: bool) {
        let data = &mut self.data;
        assert!(data.snapshots.len() + slot.snapshots.len() <= ROWS);
        for tick in slot.snapshots.chunk_by(|a, b| a.place == b.place) {
            self.append_tick(source, tick, &slot.bytes, share);
        }
        slot.snapshots.clear();
    }

    fn append_tick(&mut self, source: Source, tick: &[Snapshot], payload: &[u8], share: bool) {
        let data = &mut self.data;
        let mut interval = None;
        for row in tick {
            let mut span = row.span(source).clone();
            let bytes = &payload[span.bytes.clone()];
            let previous = self
                .latest
                .get(&row.identity.pid)
                .map(|&i| &data.snapshots[i]);
            if share
                && let Some(old) = previous
                && row.identity == old.identity
                && data.bytes[old.bytes.clone()] == *bytes
            {
                span.bytes = old.bytes.clone();
            } else {
                span.copy_into(bytes, &mut data.bytes);
            }
            let mut coverage = row.result.map_err(Gap::Failed);
            if coverage.is_ok()
                && let Some(reason) = span.gap
            {
                coverage = Err(reason);
            }
            // Only verified scans contribute to this source's time bounds.
            if coverage.is_ok() {
                interval.get_or_insert(row.interval).last_ns = row.interval.last_ns;
            }
            if share && coverage.is_ok() {
                if self.latest.len() == TARGETS && !self.latest.contains_key(&row.identity.pid) {
                    self.latest.clear();
                }
                self.latest.insert(row.identity.pid, data.snapshots.len());
            }
            data.snapshots.push(Process {
                identity: row.identity,
                coverage,
                count: span.count,
                bytes: span.bytes,
            });
        }
        data.ticks.push(Tick {
            place: tick[0].place,
            sampled_ns: tick[0].sampled_ns,
            interval,
            end: data.snapshots.len(),
        });
    }

    // The archive expires a whole tick at its earliest verified observation.
    // Keep metadata so the save still reports expiry, including after a pause.
    pub(super) fn release_expired(&mut self, floor: u64) {
        let data = &mut self.data;
        let end = data
            .ticks
            .iter()
            .take_while(|tick| {
                tick.interval
                    .is_none_or(|interval| interval.first_ns < floor)
            })
            .last()
            .map_or(0, |tick| tick.end);
        super::release_prefix(&mut data.snapshots, &mut data.bytes, end, |row| {
            &mut row.bytes
        });
    }

    pub(super) fn discard(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let data = &mut self.data;
        self.consumed = self.consumed.strict_add(count);
        let ticks = data.ticks.partition_point(|tick| tick.end <= count);
        assert_eq!(data.ticks[ticks - 1].end, count);
        data.ticks.drain(..ticks);
        for tick in &mut data.ticks {
            tick.end -= count;
        }
        data.snapshots.drain(..count);
        self.latest.clear();
        // Keep shared ranges intact even if their first use was in the saved prefix.
        // Old offsets name immutable lists, appended in scan order.
        let mut offsets = HashMap::new();
        for (index, row) in data.snapshots.iter_mut().enumerate() {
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
            if self.latest.len() < TARGETS || self.latest.contains_key(&row.identity.pid) {
                self.latest.insert(row.identity.pid, index);
            }
        }
        erase(&mut data.bytes);
        data.bytes.clear();
        std::mem::swap(&mut self.spare, &mut data.bytes);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Span {
    fn copy_into(&mut self, bytes: &[u8], destination: &mut Vec<u8>) {
        let start = destination.len();
        if bytes.len() <= BYTES - start {
            destination.extend_from_slice(bytes);
        } else {
            self.gap = Some(Gap::Full);
            self.count = 0;
        }
        self.bytes = start..destination.len();
    }
}

impl Buffer {
    pub(super) fn copy_tick(&mut self, source: Source, snapshots: &[Snapshot], bytes: &[u8]) {
        for row in snapshots {
            let mut copy = row.clone();
            let span = copy.span_mut(source);
            span.copy_into(&bytes[span.bytes.clone()], &mut self.bytes);
            self.snapshots.push(copy);
        }
    }
}
