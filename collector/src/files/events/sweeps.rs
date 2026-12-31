//! A sweep owns only the blocks its rows occupy. The publisher gathers
//! them in its own workspace and returns them before touching the journal.
use super::{BURST_TICKS, Boundary, Interval};
use crate::collector::SweptChunk;
use crate::identity::IdentityObservation;
use crate::processes::Process;
use crate::push_without_growing;
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};

// At 12,000 processes a typical 900-process sweep fits one block. Bound
// the number of handles even on hosts with a larger process limit.
const BLOCKS_PER_SWEEP: usize = 12;
const ROWS_MIN: usize = 1024;
/// The largest sweeps the pool has room for: those of the ticks a burst is saved over, which wait
/// for it, and two more for a writer that is slower than the ticks.
pub(super) const SWEEPS: usize = BURST_TICKS + 2;

pub(super) struct Pool {
    available: Vec<Rows>,
    empty: Vec<Sweep>,
    returned: Receiver<Sweep>,
    rows: usize,
    processes: usize,
}

pub(super) struct Sweep {
    pub(super) boundary: Option<Boundary>,
    blocks: Vec<Rows>,
}

pub(super) struct Rows {
    pub(super) processes: Vec<Process>,
    pub(super) identities: Vec<IdentityObservation>,
    pub(super) listing: Vec<i32>,
    pub(super) swept: Vec<SweptChunk>,
}

impl Pool {
    pub(super) fn new(processes: usize) -> (Self, SyncSender<Sweep>) {
        assert!(processes > 0);
        let rows = processes.div_ceil(BLOCKS_PER_SWEEP).max(ROWS_MIN);
        let blocks = processes.div_ceil(rows);
        let count = SWEEPS * blocks;
        let (release, returned) = mpsc::sync_channel(count);
        let pool = Self {
            available: (0..count).map(|_| Rows::new(rows)).collect(),
            empty: (0..count)
                .map(|_| Sweep {
                    boundary: None,
                    blocks: Vec::with_capacity(blocks),
                })
                .collect(),
            returned,
            rows,
            processes,
        };
        (pool, release)
    }

    pub(super) fn capacity(&self) -> usize {
        self.available.capacity()
    }

    fn acquire(&mut self, length: usize) -> io::Result<Sweep> {
        assert!(length <= self.processes);
        // Prefer just-returned blocks to touching cold pages. Each sweep
        // consumes at least one block, including an empty sample.
        for _ in 0..self.capacity() {
            match self.returned.try_recv() {
                Ok(mut sweep) => {
                    assert!(sweep.boundary.is_none());
                    assert!(self.available.len() + sweep.blocks.len() <= self.available.capacity());
                    self.available.append(&mut sweep.blocks);
                    push_without_growing(&mut self.empty, sweep);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        let count = length.div_ceil(self.rows).max(1);
        let start = self
            .available
            .len()
            .checked_sub(count)
            .ok_or(io::ErrorKind::WouldBlock)?;
        let mut sweep = self.empty.pop().ok_or(io::ErrorKind::InvalidData)?;
        assert!(count <= sweep.blocks.capacity());
        sweep.blocks.extend(self.available.drain(start..));
        Ok(sweep)
    }

    pub(super) fn capture(
        &mut self,
        processes: &[Process],
        identities: &[IdentityObservation],
        listing: &[i32],
        swept: &[(i32, u64)],
        interval: &Interval,
    ) -> io::Result<Sweep> {
        let length = processes
            .len()
            .max(identities.len())
            .max(listing.len())
            .max(swept.len());
        if swept
            .iter()
            .any(|&(_, number)| number < interval.before || number > interval.through)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut sweep = self.acquire(length)?;
        for (index, block) in sweep.blocks.iter_mut().enumerate() {
            let start = index * self.rows;
            let end = start + self.rows;
            block.clear();
            extend(&mut block.processes, chunk(processes, start, end));
            extend(&mut block.identities, chunk(identities, start, end));
            extend(&mut block.listing, chunk(listing, start, end));
            for &(last_pid, number) in chunk(swept, start, end) {
                let count = usize::try_from(number - interval.before)
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                push_without_growing(
                    &mut block.swept,
                    SweptChunk {
                        last_pid,
                        events_admitted: count,
                    },
                );
            }
        }
        Ok(sweep)
    }
}

fn chunk<T>(slice: &[T], start: usize, end: usize) -> &[T] {
    &slice[start.min(slice.len())..end.min(slice.len())]
}

impl Rows {
    pub(super) fn new(count: usize) -> Self {
        Self {
            processes: Vec::with_capacity(count),
            identities: Vec::with_capacity(count),
            listing: Vec::with_capacity(count),
            swept: Vec::with_capacity(count),
        }
    }

    fn clear(&mut self) {
        self.processes.clear();
        self.identities.clear();
        self.listing.clear();
        self.swept.clear();
    }

    pub(super) fn gather(&mut self, sweep: &Sweep) {
        self.clear();
        for block in &sweep.blocks {
            extend(&mut self.processes, &block.processes);
            extend(&mut self.identities, &block.identities);
            extend(&mut self.listing, &block.listing);
            extend(&mut self.swept, &block.swept);
        }
    }
}

fn extend<T: Copy>(target: &mut Vec<T>, rows: &[T]) {
    assert!(target.len() + rows.len() <= target.capacity());
    target.extend_from_slice(rows);
}

#[cfg(test)]
mod tests;
