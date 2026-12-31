//! A slot holds complete ticks of one source. Only the tick needs a
//! recording position, and only the selected source needs a byte range.
use super::super::{Coverage, Interval, Place, ProcessIdentity};
use super::{BYTES, Gap, PROCESSES_MAX, Snapshot, Source, erase};
use std::ops::Range;

pub(super) const TICKS: usize = 2;
// Two ordinary ticks can share a slot. One large tick may fill it alone.
const ROWS: usize = PROCESSES_MAX;

pub(super) struct Buffer {
    pub(super) ticks: Vec<Position>,
    pub(super) snapshots: Vec<Queued>,
    pub(super) bytes: Vec<u8>,
}

pub(super) struct Position {
    pub(super) place: Place,
    pub(super) sampled_ns: u64,
    pub(super) rows: Range<usize>,
}

pub(super) struct Queued {
    pub(super) identity: ProcessIdentity,
    pub(super) interval: Interval,
    pub(super) coverage: Result<Coverage, Gap>,
    pub(super) count: u32,
    pub(super) bytes: Range<usize>,
}

// Keep the row metadata below one MiB per slot.
const _: () = assert!(
    ROWS * size_of::<Queued>() + TICKS * size_of::<Position>() + size_of::<Vec<Position>>()
        <= 1024 * 1024
);

impl Buffer {
    pub(super) fn new() -> Self {
        Self {
            ticks: Vec::with_capacity(TICKS),
            snapshots: Vec::with_capacity(ROWS),
            bytes: Vec::with_capacity(BYTES),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ticks.is_empty()
    }

    pub(super) fn try_copy(
        &mut self,
        source: Source,
        snapshots: &[Snapshot],
        bytes: &[u8],
    ) -> bool {
        assert!(!snapshots.is_empty());
        assert!(snapshots.len() <= PROCESSES_MAX);
        if self.ticks.len() == TICKS || snapshots.len() > ROWS - self.snapshots.len() {
            return false;
        }
        // Unchanged lists can point anywhere in the scanner's history.
        // Count the slices that will actually be copied before writing any.
        let needed = snapshots
            .iter()
            .map(|row| row.span(source).bytes.len())
            .sum::<usize>();
        if needed > BYTES - self.bytes.len() {
            return false;
        }
        let first = self.snapshots.len();
        for row in snapshots {
            assert_eq!(row.place, snapshots[0].place);
            assert_eq!(row.sampled_ns, snapshots[0].sampled_ns);
            let span = row.span(source);
            let start = self.bytes.len();
            self.bytes.extend_from_slice(&bytes[span.bytes.clone()]);
            self.snapshots.push(Queued {
                identity: row.identity,
                interval: row.interval,
                coverage: span.coverage(row.result),
                count: span.count,
                bytes: start..self.bytes.len(),
            });
        }
        self.ticks.push(Position {
            place: snapshots[0].place,
            sampled_ns: snapshots[0].sampled_ns,
            rows: first..self.snapshots.len(),
        });
        true
    }

    pub(super) fn expire(&mut self, floor: u64) {
        if floor == u64::MAX {
            self.clear();
            return;
        }
        let end = self
            .snapshots
            .partition_point(|row| row.interval.first_ns < floor);
        if end > 0 {
            erase(&mut self.bytes[..self.snapshots[end - 1].bytes.end]);
        }
    }

    pub(super) fn clear(&mut self) {
        erase(&mut self.bytes);
        self.bytes.clear();
        self.snapshots.clear();
        self.ticks.clear();
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.clear();
    }
}
