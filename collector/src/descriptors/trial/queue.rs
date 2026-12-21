//! One producer and one worker per source. Only control requests use a
//! channel. The scanner tries exactly one slot and never waits on the worker.
use super::{Destination, Error, Gap, History, SaveError, Snapshot, Source};
use crate::descriptors::{BYTES, Control, SECOND_NS, SECONDS, TARGETS, erase, trial_time};
use recording_files::retention::ClockReading;
use std::io;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const SLOTS: usize = 4;
const WAIT: Duration = Duration::from_secs(5);
type Reply = Result<(), SaveError>;

pub(super) struct Writer {
    pub(super) source: Source,
    queue: Arc<Queue>,
    commands: SyncSender<Command>,
    replies: Receiver<Reply>,
    ended: Receiver<()>,
    worker: Option<JoinHandle<()>>,
    expired: usize,
    accepted: usize,
    overflow: bool,
    saving: bool,
}

enum Command {
    Save(ClockReading, usize, bool),
    Revoke(SyncSender<Result<(), Error>>),
    Stop(ClockReading, SyncSender<Result<(), Error>>),
    Close,
    #[cfg(test)]
    Pause(SyncSender<()>, Receiver<()>),
}

struct Queue {
    control: Arc<Control>,
    clock: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    began: u64,
    retention_ns: u64,
    floor: AtomicU64,
    slots: [Mutex<Buffer>; SLOTS],
    sent: AtomicUsize,
}

struct Buffer {
    expired: usize,
    snapshots: Vec<Snapshot>,
    bytes: Vec<u8>,
}

impl Buffer {
    fn new(capacity: usize) -> Self {
        Self {
            expired: 0,
            snapshots: Vec::with_capacity(capacity),
            bytes: Vec::with_capacity(BYTES),
        }
    }

    fn clear(&mut self) {
        erase(&mut self.bytes);
        self.bytes.clear();
        self.expired = 0;
        self.snapshots.clear();
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Queue {
    fn enabled(&self, source: Source) -> bool {
        self.control.choices().enabled(source)
    }

    fn time(&self, source: Source) -> Result<u64, Error> {
        if !self.enabled(source) {
            return Err(Error::Denied);
        }
        trial_time(self.began, (self.clock)().ok_or(Error::Expired)?).ok_or(Error::Expired)
    }

    fn floor(&self, now: u64) -> u64 {
        let earliest = now.saturating_sub(self.retention_ns.strict_sub(1));
        self.floor
            .fetch_max(earliest, Ordering::AcqRel)
            .max(earliest)
    }

    fn maintain(&self, source: Source, history: &mut Buffer) {
        match self.time(source) {
            Ok(now) => expire(
                source,
                &history.snapshots,
                &mut history.bytes,
                &mut history.expired,
                self.floor(now),
            ),
            Err(_) => history.clear(),
        }
    }

    fn push(&self, snapshots: &[Snapshot], suffix: &[u8]) -> bool {
        assert!(!snapshots.is_empty() && snapshots.len() <= TARGETS);
        assert!(suffix.len() <= BYTES);
        let sent = self.sent.load(Ordering::Relaxed);
        let Ok(mut slot) = self.slots[sent % SLOTS].try_lock() else {
            return false;
        };
        if !slot.snapshots.is_empty() {
            return false;
        }
        slot.snapshots.extend_from_slice(snapshots);
        slot.bytes.extend_from_slice(suffix);
        drop(slot);
        self.sent.store(sent.strict_add(1), Ordering::Release);
        true
    }

    fn drain(&self, received: &mut usize, history: &mut Buffer, keep: bool) {
        let end = self.sent.load(Ordering::Acquire);
        assert!(end.strict_sub(*received) <= SLOTS);
        for index in *received..end {
            let Ok(mut slot) = self.slots[index % SLOTS].lock() else {
                unreachable!("scanner dropped a tick");
            };
            if keep {
                assert!(history.bytes.len() + slot.bytes.len() <= BYTES);
                assert!(history.snapshots.len() + slot.snapshots.len() <= SECONDS * TARGETS);
                history.bytes.extend_from_slice(&slot.bytes);
                history.snapshots.append(&mut slot.snapshots);
            }
            slot.clear();
        }
        *received = end;
    }
}

// Ticks arrive in scan order. Only grants shorter than the trial
// can reach this cutoff, and those ticks own disjoint byte ranges.
fn expire(
    source: Source,
    snapshots: &[Snapshot],
    bytes: &mut [u8],
    expired: &mut usize,
    floor: u64,
) {
    for tick in &snapshots[*expired..] {
        if tick.interval.first_ns >= floor {
            break;
        }
        erase(&mut bytes[tick.span(source).bytes.clone()]);
        *expired += 1;
    }
}

impl Writer {
    pub(super) fn short(&self) -> bool {
        self.queue.retention_ns < crate::u64_from_usize(SECONDS) * SECOND_NS
    }

    pub(super) fn floor(&self) -> u64 {
        self.queue
            .time(self.source)
            .map_or(u64::MAX, |now| self.queue.floor(now))
    }

    pub(super) fn maintain(&mut self, history: &mut History) {
        if history.began.is_none() || !self.queue.enabled(self.source) {
            self.expire_queued(u64::MAX);
        } else if self.short() {
            let bytes = match self.source {
                Source::Files => &mut history.files,
                Source::Network => &mut history.network,
            };
            let floor = self.floor();
            expire(
                self.source,
                &history.snapshots,
                bytes,
                &mut self.expired,
                floor,
            );
            self.expire_queued(floor);
        }
    }

    // A worker stalled on an earlier save cannot clear the waiting ticks.
    // Preserve each suffix's length so later offsets remain valid.
    fn expire_queued(&self, floor: u64) {
        for slot in &self.queue.slots {
            let Ok(mut slot) = slot.try_lock() else {
                continue;
            };
            if floor == u64::MAX {
                slot.clear();
            } else if let Some(first) = slot.snapshots.first() {
                let base = first.span(self.source).bytes.start;
                let end = slot
                    .snapshots
                    .iter()
                    .take_while(|row| row.interval.first_ns < floor)
                    .map(|row| row.span(self.source).bytes.end)
                    .last()
                    .unwrap_or(base);
                erase(&mut slot.bytes[..end.strict_sub(base)]);
            }
        }
    }

    pub(super) fn start(
        destination: Destination,
        control: Arc<Control>,
        began: u64,
        clock: impl Fn() -> Option<u64> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let source = destination.store.source();
        let period = destination
            .store
            .retention()
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let queue = Arc::new(Queue {
            retention_ns: period.seconds().strict_mul(SECOND_NS),
            floor: AtomicU64::new(0),
            control,
            clock: Box::new(clock),
            began,
            slots: std::array::from_fn(|_| Mutex::new(Buffer::new(TARGETS))),
            sent: AtomicUsize::new(0),
        });
        // On macOS the first lock allocates the native mutex.
        for slot in &queue.slots {
            drop(slot.lock().map_err(|_| io::ErrorKind::Other)?);
        }
        // A stop or revoke fits alongside an outstanding save.
        let (commands, inbox) = sync_channel(2);
        let (reply, replies) = sync_channel(1);
        let (done, ended) = sync_channel(1);
        let reader = Arc::clone(&queue);
        let worker = thread::Builder::new()
            .name("descriptor writer".into())
            .spawn(move || {
                destination.run(&reader, &inbox, &reply);
                drop(done);
            })?;
        Ok(Self {
            source,
            queue,
            commands,
            replies,
            ended,
            worker: Some(worker),
            expired: 0,
            accepted: 0,
            overflow: false,
            saving: false,
        })
    }

    pub(super) fn offer(&mut self, snapshots: &mut [Snapshot], bytes: &mut Vec<u8>, start: usize) {
        if !self.queue.enabled(self.source) {
            return;
        }
        if self.queue.push(snapshots, &bytes[start..]) {
            self.accepted = self.accepted.strict_add(snapshots.len());
            return;
        }

        // A lost suffix must never supply a prefix for the next scan.
        self.overflow = true;
        erase(&mut bytes[start..]);
        bytes.truncate(start);
        for snapshot in snapshots {
            let span = match self.source {
                Source::Files => &mut snapshot.files,
                Source::Network => &mut snapshot.network,
            };
            span.full = true;
            span.bytes = start..start;
            span.count = 0;
        }
    }

    pub(super) fn start_save(&mut self, now: &ClockReading) -> Reply {
        if self.saving {
            return Err(SaveError::Storage(Error::Busy));
        }
        self.commands
            .try_send(Command::Save(*now, self.accepted, self.overflow))
            .map_err(|_| SaveError::Storage(Error::Storage))?;
        self.overflow = false;
        self.saving = true;
        Ok(())
    }

    pub(super) fn finish_save(&mut self) -> Reply {
        if !self.saving {
            return Err(SaveError::Gap(Gap::Missed));
        }
        let saved = self
            .replies
            .recv_timeout(WAIT)
            .map_err(|error| SaveError::Storage(wait_error(error)))?;
        self.saving = false;
        saved
    }

    pub(super) fn revoke(&mut self) -> Result<(), Error> {
        self.expire_queued(u64::MAX);
        let (reply, result) = sync_channel(1);
        self.commands
            .try_send(Command::Revoke(reply))
            .map_err(|_| Error::PendingDeletion)?;
        result
            .recv_timeout(WAIT)
            .map_err(|_| Error::PendingDeletion)??;
        if self.saving
            && let Err(error) = self.finish_save()
        {
            // Acknowledged deletion supersedes the pending save.
            crate::diagnostics::error(format_args!("revoked descriptor save: {error:?}"));
        }
        Ok(())
    }

    pub(super) fn stop(&self, now: &ClockReading) -> Result<Receiver<Result<(), Error>>, Error> {
        let (reply, result) = sync_channel(1);
        self.commands
            .try_send(Command::Stop(*now, reply))
            .map_err(|_| Error::Storage)?;
        Ok(result)
    }

    pub(super) fn stopped(&mut self, result: Result<Receiver<Result<(), Error>>, Error>) -> Reply {
        result
            .and_then(|reply| reply.recv_timeout(WAIT).map_err(wait_error)?)
            .map_err(SaveError::Storage)?;
        if self.saving {
            return self.finish_save();
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn pause(&self) -> SyncSender<()> {
        let (ready, waiting) = sync_channel(0);
        let (release, stalled) = sync_channel(0);
        assert!(
            self.commands
                .try_send(Command::Pause(ready, stalled))
                .is_ok()
        );
        waiting.recv_timeout(WAIT).unwrap();
        release
    }
}

fn wait_error(error: RecvTimeoutError) -> Error {
    match error {
        RecvTimeoutError::Timeout => Error::Busy,
        RecvTimeoutError::Disconnected => Error::Storage,
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        if self.commands.try_send(Command::Close).is_err() {
            crate::diagnostics::error(format_args!("descriptor writer could not accept close"));
        }
        if self.ended.recv_timeout(WAIT) == Err(RecvTimeoutError::Timeout) {
            self.queue.control.revoke(self.source);
            crate::diagnostics::error(format_args!("descriptor writer still busy at close"));
        } else if worker.join().is_err() {
            crate::diagnostics::error(format_args!("descriptor writer panicked"));
        }
    }
}

impl Destination {
    fn run(mut self, queue: &Queue, inbox: &Receiver<Command>, reply: &SyncSender<Reply>) {
        let source = self.store.source();
        let mut history = Buffer::new(SECONDS * TARGETS);
        let mut received = 0;
        // A flush wakes an idle writer immediately. Between flushes collect
        // new observations twice per second without any producer-side wake.
        for _ in 0..u32::MAX {
            let command = inbox.recv_timeout(Duration::from_millis(500));
            let keep = queue.time(source).is_ok();
            queue.drain(&mut received, &mut history, keep);
            queue.maintain(source, &mut history);
            match command {
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) | Ok(Command::Close) => return,
                Ok(Command::Save(now, end, overflow)) => {
                    let result = self.flush(queue, &history, &now, end, overflow);
                    if !self.store.recording() {
                        queue.control.revoke(source);
                    }
                    queue.maintain(source, &mut history);
                    // Even after the caller times out, honor queued deletion.
                    if let Err(error) = reply.try_send(result) {
                        crate::diagnostics::error(format_args!("late descriptor save: {error:?}"));
                    }
                }
                Ok(Command::Revoke(done)) => {
                    history.clear();
                    changed(&done, self.store.revoke());
                }
                Ok(Command::Stop(mut now, done)) => {
                    history.clear();
                    queue.control.revoke(source);
                    let result = if self.store.recording() {
                        (queue.clock)().ok_or(Error::Storage).and_then(|current| {
                            now.continuous_ns = now.continuous_ns.max(current);
                            self.store.stop(&now)
                        })
                    } else {
                        Ok(())
                    };
                    changed(&done, result);
                }
                #[cfg(test)]
                Ok(Command::Pause(ready, stalled)) => {
                    ready.send(()).unwrap();
                    assert!(matches!(
                        stalled.recv_timeout(WAIT),
                        Err(RecvTimeoutError::Disconnected)
                    ));
                }
            }
        }
        panic!("descriptor trial exceeded its command bound");
    }

    fn flush(
        &mut self,
        queue: &Queue,
        history: &Buffer,
        now: &ClockReading,
        end: usize,
        overflow: bool,
    ) -> Reply {
        let source = self.store.source();
        if !queue.enabled(source) {
            return Err(SaveError::Gap(Gap::Off));
        }
        let current = || {
            let time = queue.time(source)?.max(now.continuous_ns);
            queue.floor(time);
            Ok(time)
        };
        if current().is_err() {
            return Err(SaveError::Gap(Gap::Expired));
        }
        let snapshots = history
            .snapshots
            .get(..end)
            .ok_or(SaveError::Gap(Gap::Expired))?;
        let saved = self.save(now, snapshots, &history.bytes, current);
        match saved {
            Err(SaveError::Storage(_)) => saved,
            _ if overflow => Err(SaveError::Gap(Gap::Full)),
            _ => saved,
        }
    }
}

fn changed(done: &SyncSender<Result<(), Error>>, result: Result<(), Error>) {
    if let Err(std::sync::mpsc::SendError(error)) = done.send(result) {
        crate::diagnostics::error(format_args!("late descriptor change: {error:?}"));
    }
}

#[cfg(test)]
mod tests;
