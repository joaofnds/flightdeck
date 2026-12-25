//! One tracker and one reader transfer whole blocks. Neither waits for the other.
//! A sample cuts the sequence even if every observation was lost or none arrived.
use super::staging::{self, Records};
use super::{Event, EventObservation};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

pub const BLOCK_EVENTS: usize = 4_096;
// Enough for 300,000 observations arriving while the reader holds no other blocks.
const BLOCKS_MAX: usize = 300_000_usize.div_ceil(BLOCK_EVENTS);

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
    free: Receiver<Block>,
    ready: SyncSender<Block>,
    current: Option<Block>,
    interval: Interval,
    last_use: Box<[u64]>,
    progress: Arc<Progress>,
}

pub struct Blocks {
    ready: Receiver<Block>,
    free: SyncSender<Block>,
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

struct Block {
    first: u64,
    lengths: Vec<u8>,
    bytes: Box<[u8]>,
    used: usize,
}

/// Allocate once, including blocks being filled or held by the consumer.
pub fn channel(count: usize) -> io::Result<(Capture, Blocks)> {
    if !(1..=BLOCKS_MAX).contains(&count) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (release, free) = sync_channel(count);
    let (ready, receive) = sync_channel(count);
    for _ in 0..count {
        let block = Block {
            first: 0,
            lengths: Vec::with_capacity(BLOCK_EVENTS),
            bytes: vec![0; BLOCK_EVENTS * staging::BYTES_MAX].into_boxed_slice(),
            used: 0,
        };
        assert!(release.try_send(block).is_ok());
    }
    let progress = Arc::new(Progress::default());
    let capture = Capture {
        free,
        ready,
        current: None,
        interval: Interval::default(),
        last_use: vec![0; recording_files::bounds::RUN_PROGRAMS_MAX].into_boxed_slice(),
        progress: Arc::clone(&progress),
    };
    let blocks = Blocks {
        ready: receive,
        free: release,
        progress,
    };
    Ok((capture, blocks))
}

impl Capture {
    pub(crate) fn observe(&mut self, observation: &EventObservation) -> io::Result<()> {
        self.interval.through += 1;
        if self.current.is_none() {
            match self.free.try_recv() {
                Ok(mut block) => {
                    block.first = self.interval.through;
                    block.lengths.clear();
                    block.used = 0;
                    self.current = Some(block);
                }
                Err(TryRecvError::Empty) => {
                    match observation.event {
                        Event::Start { .. } => self.interval.dropped_starts += 1,
                        Event::Exec { .. } => self.interval.dropped_execs += 1,
                        Event::Exit { .. } => self.interval.dropped_exits += 1,
                    }
                    return Ok(());
                }
                Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        let Some(block) = &mut self.current else {
            unreachable!("an observation has acquired a block");
        };
        let end = block.used + staging::BYTES_MAX;
        let output = &mut block.bytes[block.used..end];
        let length = staging::encode_into(
            &observation.event,
            &observation.identity,
            output.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
        )
        .map_err(|_| io::ErrorKind::InvalidData)?;
        if let Some(number) = observation.program_number() {
            let slot = crate::usize_from_u32(number);
            *self
                .last_use
                .get_mut(slot)
                .ok_or(io::ErrorKind::InvalidData)? = self.interval.through;
        }
        block.used += length;
        block
            .lengths
            .push(u8::try_from(length).map_err(|_| io::ErrorKind::InvalidData)?);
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
        let result = self.take(take)?;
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
        take: impl FnOnce(u64, Records<'_>) -> T,
    ) -> io::Result<Option<(u64, T)>> {
        let block = match self.ready.try_recv() {
            Ok(block) => block,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
        };
        let result = take(
            block.first,
            Records {
                lengths: &block.lengths,
                bytes: &block.bytes[..block.used],
            },
        );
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
