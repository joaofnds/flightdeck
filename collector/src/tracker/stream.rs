//! One tracker and one reader transfer whole blocks. Neither waits for the other.
//! A sample cuts the sequence even if every observation was lost or none arrived.
mod pool;

pub(crate) use self::pool::JOURNAL_BLOCKS;
use self::pool::{Block, Pool};
use super::staging::{self, Records};
use super::{Event, EventObservation};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

pub const BLOCK_EVENTS: usize = 4_096;
pub(crate) const BLOCK_BYTES: usize = BLOCK_EVENTS * (staging::BYTES_MAX + 1);
// Enough for 300,000 observations arriving while the reader holds no other blocks.
const BURST: usize = 300_000;
const BLOCKS_MAX: usize = BURST.div_ceil(BLOCK_EVENTS);

/// The stream covers (before, through]. Losses refer only to this interval.
/// The ordinary sample separately reports what did not fit in its own event list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interval {
    pub before: u64,
    pub through: u64,
    pub dropped_starts: u64,
    pub dropped_execs: u64,
    pub dropped_exits: u64,
}

pub struct Capture {
    pool: Pool,
    ready: SyncSender<Block>,
    current: Option<Block>,
    interval: Interval,
    last_use: Box<[u64]>,
    progress: Arc<Progress>,
}

pub struct Blocks {
    ready: Receiver<Block>,
    free: SyncSender<Block>,
    buffer: Box<[u8]>,
    progress: Arc<Progress>,
}

#[derive(Default)]
struct Progress {
    through: AtomicU64,
    closed: AtomicBool,
    worker: std::sync::OnceLock<std::thread::Thread>,
    #[cfg(test)]
    recycled: AtomicU64,
}

/// The collector's event journal.
#[must_use]
pub fn journal() -> (Capture, Blocks) {
    allocate(JOURNAL_BLOCKS, pool::JOURNAL_CHUNKS)
}

/// Allocate once, including blocks being filled or held by the consumer.
pub fn channel(count: usize) -> io::Result<(Capture, Blocks)> {
    if !(1..=BLOCKS_MAX).contains(&count) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(allocate(count, count * pool::CHUNKS_PER_BLOCK))
}

fn allocate(count: usize, chunks: usize) -> (Capture, Blocks) {
    let (release, free) = sync_channel(count);
    let (ready, receive) = sync_channel(count);
    let progress = Arc::new(Progress::default());
    let capture = Capture {
        pool: Pool::new(free, count, chunks),
        ready,
        current: None,
        interval: Interval::default(),
        last_use: vec![0; recording_files::bounds::RUN_PROGRAMS_MAX].into_boxed_slice(),
        progress: Arc::clone(&progress),
    };
    let blocks = Blocks {
        ready: receive,
        free: release,
        buffer: vec![0; BLOCK_BYTES].into_boxed_slice(),
        progress,
    };
    (capture, blocks)
}

impl Capture {
    pub(crate) fn observe(&mut self, observation: &EventObservation) -> io::Result<()> {
        self.interval.through += 1;
        if !self.current.as_ref().is_some_and(Block::has_room)
            && !self.pool.extend(&mut self.current, self.interval.through)?
        {
            // A gap cannot be represented inside a block. Release its
            // complete prefix before assigning a new sequence number.
            self.publish()?;
            match observation.event {
                Event::Start { .. } => self.interval.dropped_starts += 1,
                Event::Exec { .. } => self.interval.dropped_execs += 1,
                Event::Exit { .. } => self.interval.dropped_exits += 1,
            }
            return Ok(());
        }
        let Some(block) = &mut self.current else {
            unreachable!("an observation has acquired a block");
        };
        if let Some(number) = observation.program_number() {
            let slot = crate::usize_from_u32(number);
            *self
                .last_use
                .get_mut(slot)
                .ok_or(io::ErrorKind::InvalidData)? = self.interval.through;
        }
        block.encode(observation)?;
        if block.lengths.len() == BLOCK_EVENTS {
            self.publish()?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn recycled(&self) -> bool {
        self.progress.recycled.load(Ordering::Acquire) == self.interval.through
    }

    fn publish(&mut self) -> io::Result<()> {
        if let Some(block) = self.current.take() {
            // Each channel holds the entire pool. Owning a block guarantees a slot.
            self.ready
                .try_send(block)
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
            if let Some(worker) = self.progress.worker.get() {
                worker.unpark();
            }
        }
        Ok(())
    }

    pub(crate) fn cut(&mut self) -> io::Result<Interval> {
        self.publish()?;
        // A full block may already have left the tracker before the reader quit.
        if self.progress.closed.load(Ordering::Acquire) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let next = Interval {
            before: self.interval.through,
            through: self.interval.through,
            ..Interval::default()
        };
        Ok(std::mem::replace(&mut self.interval, next))
    }

    pub(super) fn drained(&self) -> bool {
        self.interval.through == self.interval.before
    }

    pub(super) fn through(&self) -> u64 {
        self.interval.through
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(super) fn observed(&self) -> u64 {
        self.interval.through - self.interval.before
    }

    // Only the reader can acknowledge a number, after the callback returns.
    // A name in a partial block needs protection even before the sample ends.
    pub(crate) fn unread_programs(&self) -> impl Iterator<Item = u32> + '_ {
        let read = self.progress.through.load(Ordering::Acquire);
        (0_u32..)
            .zip(self.last_use.iter())
            .filter_map(move |(number, &last)| (last > read).then_some(number))
    }
}

/// Recycling a block and releasing its program names have separate owners.
#[cfg(any(test, feature = "incident-probe"))]
pub(crate) struct Publication(Arc<Progress>);

#[cfg(any(test, feature = "incident-probe"))]
impl Publication {
    pub(crate) fn acknowledge(&self, last: u64) {
        self.0.through.store(last, Ordering::Release);
    }
}

impl Blocks {
    /// Borrow the next contiguous group, starting at its one-based sequence number.
    /// Resolve program references inside the callback, before the dictionary can reuse them.
    /// An empty queue alone says nothing about whether an interval is complete.
    pub fn try_read<T>(
        &mut self,
        take: impl FnOnce(u64, Records<'_>) -> T,
    ) -> io::Result<Option<T>> {
        let result = self.take(|first, buffer, count, used| {
            let (lengths, bytes) = buffer[..used].split_at(count);
            take(first, Records { lengths, bytes })
        })?;
        if let Some((last, value)) = result {
            self.progress.through.store(last, Ordering::Release);
            return Ok(Some(value));
        }
        Ok(None)
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn wake_on_publish(&self) {
        assert!(self.progress.worker.set(std::thread::current()).is_ok());
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn publication(&self) -> Publication {
        Publication(Arc::clone(&self.progress))
    }

    pub(crate) fn take<T>(
        &mut self,
        take: impl FnOnce(u64, &mut Box<[u8]>, usize, usize) -> T,
    ) -> io::Result<Option<(u64, T)>> {
        let block = match self.ready.try_recv() {
            Ok(block) => block,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
        };
        let used = block.pack(&mut self.buffer);
        let result = take(block.first, &mut self.buffer, block.lengths.len(), used);
        let last = block.first + crate::u64_from_usize(block.lengths.len() - 1);
        // The producer can have ended during the callback. Its final records still count.
        if let Err(std::sync::mpsc::TrySendError::Full(_)) = self.free.try_send(block) {
            unreachable!("the borrowed block leaves room for its return");
        }
        #[cfg(test)]
        self.progress.recycled.store(last, Ordering::Release);
        Ok(Some((last, result)))
    }
}

impl Drop for Blocks {
    fn drop(&mut self) {
        self.progress.closed.store(true, Ordering::Release);
    }
}
