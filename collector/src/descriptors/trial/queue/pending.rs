//! Each slot owns one complete tick. Only the worker shares lists across ticks,
//! so neither a lost offer nor an acknowledged save can leave a dangling offset.

use super::{BYTES, Buffer, Snapshot, Source, TARGETS, erase};
use crate::descriptors::Span;
use std::collections::HashMap;

// A minute of observations plus the slots offered during its publication.
pub(super) const ROWS: usize = (60 + super::SLOTS) * TARGETS;

pub(super) struct Pending {
    pub(super) data: Buffer,
    pub(super) consumed: usize,
    latest: HashMap<i32, usize>,
    spare: Vec<u8>,
}

impl Pending {
    pub(super) fn new() -> Self {
        Self {
            data: Buffer::new(ROWS),
            consumed: 0,
            latest: HashMap::with_capacity(TARGETS),
            spare: Vec::with_capacity(BYTES),
        }
    }

    pub(super) fn clear(&mut self) {
        self.data.clear();
        self.latest.clear();
    }

    pub(super) fn append(&mut self, source: Source, slot: &mut Buffer, share: bool) {
        let data = &mut self.data;
        assert!(data.snapshots.len() + slot.snapshots.len() <= ROWS);
        for mut row in slot.snapshots.drain(..) {
            let span = row.span(source);
            let bytes = &slot.bytes[span.bytes.clone()];
            let previous = self
                .latest
                .get(&row.identity.pid)
                .map(|&i| &data.snapshots[i]);
            if share
                && let Some(old) = previous
                && row.identity == old.identity
                && data.bytes[old.span(source).bytes.clone()] == *bytes
            {
                row.span_mut(source).bytes = old.span(source).bytes.clone();
            } else {
                row.span_mut(source).copy_into(bytes, &mut data.bytes);
            }
            if share && row.result.is_ok() && row.span(source).gap.is_none() {
                if self.latest.len() == TARGETS && !self.latest.contains_key(&row.identity.pid) {
                    self.latest.clear();
                }
                self.latest.insert(row.identity.pid, data.snapshots.len());
            }
            data.snapshots.push(row);
        }
    }

    pub(super) fn discard(&mut self, source: Source, count: usize) {
        if count == 0 {
            return;
        }
        let data = &mut self.data;
        self.consumed = self.consumed.strict_add(count);
        data.snapshots.drain(..count);
        self.latest.clear();
        // Keep shared ranges intact even if their first use was in the saved prefix.
        // Old offsets name immutable lists, appended in scan order.
        let mut offsets = HashMap::new();
        for (index, row) in data.snapshots.iter_mut().enumerate() {
            let span = row.span_mut(source);
            if span.bytes.is_empty() {
                // Expiry can end at an empty list or just before it.
                let at = self.spare.len();
                span.bytes = at..at;
                continue;
            }
            let range = offsets.entry(span.bytes.start).or_insert_with(|| {
                let start = self.spare.len();
                self.spare
                    .extend_from_slice(&data.bytes[span.bytes.clone()]);
                start..self.spare.len()
            });
            span.bytes = range.clone();
            if self.latest.len() < TARGETS || self.latest.contains_key(&row.identity.pid) {
                self.latest.insert(row.identity.pid, index);
            }
        }
        erase(&mut data.bytes);
        data.bytes.clear();
        std::mem::swap(&mut self.spare, &mut data.bytes);
    }
}

impl Span {
    fn copy_into(&mut self, bytes: &[u8], destination: &mut Vec<u8>) {
        let start = destination.len();
        if bytes.len() <= BYTES - start {
            destination.extend_from_slice(bytes);
        } else {
            self.gap = Some(super::Gap::Full);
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
