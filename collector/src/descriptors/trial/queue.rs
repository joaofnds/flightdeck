//! One producer and one worker per source. Only control requests use a
//! channel. The scanner never waits on the worker.
use super::{Destination, Error, Gap, History, SaveError, Snapshot, Source};
use crate::descriptors::{BYTES, Control, Lifetime, SECOND_NS, SECONDS, erase};
use recording_files::lifecycle::sensitive::HISTORY_SECONDS_MAX;
use recording_files::lifecycle::sensitive::descriptors::Withdrawal;
use recording_files::lifecycle::sensitive::descriptors::minutes::{Caller, PROCESSES_MAX};
use recording_files::retention::ClockReading;
use std::cell::Cell;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod buffer;
use buffer::Buffer;
mod pending;
use pending::Pending;

// Size a minute for 1,024 processes per second on average. A busy tick
// can use the whole format limit without reserving that much for every tick.
const PROCESSES: usize = 1024;
const SLOTS: usize = 4;
const WAIT: Duration = Duration::from_secs(5);
/// How long a test may hold a writer still, since its own steps can outlast `WAIT` on a busy Mac.
#[cfg(test)]
const PAUSE_MAX: Duration = Duration::from_secs(60);
const MAINTENANCE: Duration = Duration::from_millis(500);
const _: () = assert!(MAINTENANCE.as_millis() * 2 == 1_000);
/// The rests of one save between its steps. A save that repeats a step or writes a second minute
/// gets no more, so its end stays near.
const RESTS_MAX: usize = 2;
type Reply = Result<(), SaveError>;

pub(super) struct Writer {
    pub(super) source: Source,
    #[cfg(feature = "process-history")]
    pub(super) granted_ns: u64,
    withdrawal: Withdrawal,
    queue: Arc<Queue>,
    commands: SyncSender<Command>,
    replies: Receiver<Reply>,
    ended: Receiver<()>,
    worker: Option<JoinHandle<()>>,
    accepted: usize,
    overflow: bool,
    cut: Option<Cut>,
    saving: bool,
}

/// Where the next save ends, among the offers the scanner made.
#[derive(Clone, Copy)]
struct Cut {
    end: usize,
    overflow: bool,
}

enum Command {
    Save(ClockReading, Cut),
    Revoke(SyncSender<Result<(), Error>>),
    Stop(ClockReading, SyncSender<Result<(), Error>>),
    Close,
    #[cfg(test)]
    Pause(SyncSender<()>, Receiver<()>),
}

struct Queue {
    control: Arc<Control>,
    permission_lost: AtomicBool,
    saves: Arc<Saves>,
    clock: Box<dyn Fn() -> Option<u64> + Send + Sync>,
    began: u64,
    retention_ns: u64,
    floor: AtomicU64,
    slots: [Mutex<Buffer>; SLOTS],
    sent: AtomicUsize,
    released: AtomicUsize,
    drain_until: AtomicUsize,
    /// Whether another tick like the newest may find no room, so a save under way must end.
    crowded: AtomicBool,
}

// Only the two workers of one trial compete for space to encode a minute.
// Never hold the mutex during I/O or maintenance.
#[derive(Default)]
pub(super) struct Saves {
    turn: Mutex<SavesTurn>,
    changed: Condvar,
    #[cfg(test)]
    waiting: Option<SyncSender<()>>,
    /// The half rests begun.
    #[cfg(test)]
    rested: AtomicUsize,
}

#[derive(Default)]
struct SavesTurn {
    active: bool,
    /// How long half a rest between two steps of a save lasts, where saves rest.
    rest: Option<Duration>,
}

struct Saving<'a> {
    saves: &'a Saves,
    /// Whether the other source's save ended just before this one began.
    waited: bool,
}

impl Saves {
    fn begin(&self, mut maintain: impl FnMut() -> Reply) -> Result<Saving<'_>, SaveError> {
        // A caller timeout leaves the original request outstanding. While
        // waiting, keep the same expiry and withdrawal checks as an idle
        // worker. Even a trial just started expires after this many waits.
        #[cfg(test)]
        let mut waiting = self.waiting.as_ref();
        let mut waited = false;
        for _ in 0..SECONDS * 2 {
            let turn = self.turn();
            waited |= turn.active;
            #[cfg(test)]
            if turn.active
                && let Some(ready) = waiting.take()
            {
                ready.try_send(()).unwrap();
            }
            let (mut turn, _) = self
                .changed
                .wait_timeout_while(turn, MAINTENANCE, |turn| turn.active)
                .map_err(|_| SaveError::Storage(Error::Storage))?;
            if !turn.active {
                turn.active = true;
                return Ok(Saving {
                    saves: self,
                    waited,
                });
            }
            drop(turn);
            maintain()?;
        }
        Err(SaveError::Gap(Gap::Expired))
    }

    fn turn(&self) -> MutexGuard<'_, SavesTurn> {
        let Ok(turn) = self.turn.lock() else {
            unreachable!("save state poisoned while the worker was saving");
        };
        turn
    }

    /// Has each save rest twice `half` between its steps. A half under way that was to last
    /// another time ends.
    fn spread(&self, half: Duration) {
        self.turn().rest = Some(half);
        self.changed.notify_all();
    }

    /// Waits half a rest, and gives whether saves still rest.
    fn rest(&self) -> bool {
        let turn = self.turn();
        let Some(half) = turn.rest else {
            return false;
        };
        #[cfg(test)]
        self.rested.fetch_add(1, Ordering::AcqRel);
        let rested = self
            .changed
            .wait_timeout_while(turn, half, |turn| turn.rest == Some(half));
        let Ok((turn, _)) = rested else {
            unreachable!("save state poisoned while the worker was saving");
        };
        turn.rest.is_some()
    }

    /// Ends every rest, for a caller that waits for a save. No later save rests either, since only
    /// the end of a recording or of a permission has one wait.
    fn hurry(&self) {
        self.turn().rest = None;
        self.changed.notify_all();
    }
}

impl Drop for Saving<'_> {
    fn drop(&mut self) {
        let mut turn = self.saves.turn();
        assert!(turn.active);
        turn.active = false;
        self.saves.changed.notify_one();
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
        self.control
            .lifetime
            .time(self.began, (self.clock)().ok_or(Error::Expired)?)
            .ok_or(Error::Expired)
    }

    fn floor(&self, now: u64) -> u64 {
        let earliest = now.saturating_sub(self.retention_ns.strict_sub(1));
        self.floor
            .fetch_max(earliest, Ordering::AcqRel)
            .max(earliest)
    }

    fn maintain(&self, source: Source, pending: &mut Pending) -> bool {
        let Ok(now) = self.time(source) else {
            pending.clear();
            return false;
        };
        let floor = self.floor(now);
        if self.short() {
            pending.release_expired(floor);
        } else if floor > self.began {
            pending.release_expired_shared(floor);
        }
        true
    }

    /// Whether the ticks since the last cut began every slot.
    fn filled(&self) -> bool {
        let cut = self.drain_until.load(Ordering::Acquire);
        let sent = self.sent.load(Ordering::Relaxed);
        sent.checked_sub(cut).is_some_and(|used| used >= SLOTS)
    }

    fn short(&self) -> bool {
        self.retention_ns < crate::u64_from_usize(SECONDS) * SECOND_NS
    }

    fn push(&self, source: Source, snapshots: &[Snapshot], bytes: &[u8]) -> bool {
        assert!(!snapshots.is_empty());
        if snapshots.len() > PROCESSES_MAX {
            return false;
        }
        assert!(bytes.len() <= BYTES);
        let sent = self.sent.load(Ordering::Relaxed);
        // A save cuts between slots. Never extend the last slot of its
        // prefix. The worker resets the boundary only after draining it.
        if sent > 0
            && sent != self.drain_until.load(Ordering::Acquire)
            && let Ok(mut tail) = self.slots[(sent - 1) % SLOTS].try_lock()
            && !tail.is_empty()
            && tail.try_copy(source, snapshots, bytes)
        {
            // The slot mutex publishes both ticks under one sequence number.
            return true;
        }
        let Ok(mut slot) = self.slots[sent % SLOTS].try_lock() else {
            return false;
        };
        if !slot.is_empty() || !slot.try_copy(source, snapshots, bytes) {
            return false;
        }
        drop(slot);
        self.sent.store(sent.strict_add(1), Ordering::Release);
        true
    }

    fn drain(&self, received: &mut usize, pending: &mut Pending, source: Source) {
        // Read the boundary after the slot count. Seeing a slot published
        // after a save request also makes its boundary visible.
        let sent = self.sent.load(Ordering::Acquire);
        let end = sent.min(self.drain_until.load(Ordering::Acquire));
        // The scanner may have advanced the deadline before publishing
        // these slots. Reclaim pending bytes after observing publication.
        let keep = self.maintain(source, pending);
        assert!(end.strict_sub(*received) <= SLOTS);
        for index in *received..end {
            let Ok(mut slot) = self.slots[index % SLOTS].lock() else {
                unreachable!("scanner dropped a tick");
            };
            if keep {
                let floor = || self.floor.load(Ordering::Acquire);
                let current = floor();
                if !self.short() && current > self.began {
                    pending.append_after_sleep(&slot, current);
                } else {
                    pending.append(&slot, || self.short().then(floor));
                }
            }
            slot.clear();
        }
        *received = end;
    }
}

// The scanner still reports each process at its individual scan time.
fn release_expired(source: Source, rows: &mut [Snapshot], bytes: &mut Vec<u8>, floor: u64) {
    let end = rows.partition_point(|row| row.interval.first_ns < floor);
    release_prefix(rows, bytes, end, |row| &mut row.span_mut(source).bytes);
}

fn release_prefix<T>(
    rows: &mut [T],
    bytes: &mut Vec<u8>,
    end: usize,
    range: impl Fn(&mut T) -> &mut std::ops::Range<usize>,
) {
    if end == 0 {
        return;
    }
    let prefix = range(&mut rows[end - 1]).end;
    if prefix == 0 {
        return;
    }
    bytes.copy_within(prefix.., 0);
    let kept = bytes.len() - prefix;
    erase(&mut bytes[kept..]);
    bytes.truncate(kept);
    for row in &mut rows[..end] {
        *range(row) = 0..0;
    }
    for row in &mut rows[end..] {
        let range = range(row);
        *range = range.start - prefix..range.end - prefix;
    }
}

impl Writer {
    pub(super) fn recheck(&self) {
        if self.queue.enabled(self.source) && !self.withdrawal.authorized() {
            self.queue.control.revoke(self.source);
            self.queue.permission_lost.store(true, Ordering::Release);
        }
    }

    pub(super) fn short(&self) -> bool {
        self.queue.short()
    }

    /// Has saves rest a second between two steps, so that no second pays for all of them.
    pub(super) fn spread_saves(&self) {
        self.queue.saves.spread(MAINTENANCE);
    }

    pub(super) fn floor(&self) -> u64 {
        self.queue
            .time(self.source)
            .map_or(u64::MAX, |now| self.queue.floor(now))
    }

    pub(super) fn maintain(&mut self, history: &mut History) {
        if history.began.is_none() || !self.queue.enabled(self.source) {
            self.expire_queued(u64::MAX);
        } else if self.short() || self.queue.control.lifetime == Lifetime::Settings {
            let floor = self.floor();
            if floor <= self.queue.began {
                return;
            }

            let bytes = match self.source {
                Source::Files => &mut history.files,
                Source::Network => &mut history.network,
            };
            release_expired(self.source, &mut history.snapshots, bytes, floor);
            self.expire_queued(floor);
        }
    }

    // A worker stalled on an earlier save cannot clear the waiting ticks.
    // The slot owns the byte ranges for both ticks.
    fn expire_queued(&self, floor: u64) {
        for slot in &self.queue.slots {
            let Ok(mut slot) = slot.try_lock() else {
                continue;
            };
            slot.expire(floor);
        }
    }

    pub(super) fn start(
        mut destination: Destination,
        control: Arc<Control>,
        saves: Arc<Saves>,
        began: u64,
        clock: impl Fn() -> Option<u64> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let source = destination.store.source();
        #[cfg(feature = "process-history")]
        let granted_ns = destination
            .store
            .granted_ns()
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        let withdrawal = destination
            .store
            .withdrawal()
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let period = destination
            .store
            .retention()
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let queue = Arc::new(Queue {
            permission_lost: AtomicBool::new(false),
            retention_ns: period
                .seconds()
                .min(HISTORY_SECONDS_MAX)
                .strict_mul(SECOND_NS),
            floor: AtomicU64::new(0),
            control,
            saves,
            clock: Box::new(clock),
            began,
            slots: std::array::from_fn(|_| Mutex::new(Buffer::new())),
            sent: AtomicUsize::new(0),
            released: AtomicUsize::new(0),
            drain_until: AtomicUsize::new(usize::MAX),
            crowded: AtomicBool::new(false),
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
        let pending = Pending::new();
        let worker = thread::Builder::new()
            .name("descriptor writer".into())
            .spawn(move || {
                destination.run(&reader, &inbox, &reply, pending);
                drop(done);
            })?;
        Ok(Self {
            source,
            #[cfg(feature = "process-history")]
            granted_ns,
            withdrawal,
            queue,
            commands,
            replies,
            ended,
            worker: Some(worker),
            accepted: 0,
            overflow: false,
            cut: None,
            saving: false,
        })
    }

    pub(super) fn offer(&mut self, snapshots: &mut [Snapshot], bytes: &mut Vec<u8>, start: usize) {
        if !self.queue.enabled(self.source) {
            return;
        }
        let count = snapshots.len();
        let outstanding = self
            .accepted
            .strict_sub(self.queue.released.load(Ordering::Acquire));
        let room = pending::ROWS.strict_sub(outstanding);
        if count <= room && self.queue.push(self.source, snapshots, bytes) {
            self.accepted = self.accepted.strict_add(count);
            let crowded = room - count < count || self.queue.filled();
            self.queue.crowded.store(crowded, Ordering::Release);
            return;
        }
        self.queue.crowded.store(true, Ordering::Release);

        // A lost suffix must never supply a prefix for the next scan.
        self.overflow = true;
        erase(&mut bytes[start..]);
        bytes.truncate(start);
        for snapshot in snapshots {
            let span = match self.source {
                Source::Files => &mut snapshot.files,
                Source::Network => &mut snapshot.network,
            };
            span.gap = Some(Gap::Full);
            span.bytes = start..start;
            span.count = 0;
        }
    }

    #[cfg(feature = "process-history")]
    pub(super) fn pending(&self) -> bool {
        self.queue.enabled(self.source)
            && (self.overflow
                || self.cut.is_some_and(|cut| cut.overflow)
                || self.accepted > self.queue.released.load(Ordering::Acquire))
    }

    /// Ends the next save after the ticks offered so far. The save can start later.
    pub(super) fn cut_save(&mut self) -> Reply {
        if self.saving || self.cut.is_some() {
            return Err(SaveError::Storage(Error::Busy));
        }
        // A later tick has its own byte budget. Leave it in the queue
        // until the worker has released the requested prefix.
        let sent = self.queue.sent.load(Ordering::Relaxed);
        self.queue.drain_until.store(sent, Ordering::Release);
        self.queue.crowded.store(false, Ordering::Release);
        self.cut = Some(Cut {
            end: self.accepted,
            overflow: std::mem::take(&mut self.overflow),
        });
        Ok(())
    }

    /// Saves up to the cut, which is after the ticks offered so far where none was made.
    pub(super) fn start_save(&mut self, now: &ClockReading) -> Reply {
        if self.cut.is_none() {
            self.cut_save()?;
        }
        let Some(cut) = self.cut.take() else {
            unreachable!("a save was just cut");
        };
        if self.commands.try_send(Command::Save(*now, cut)).is_err() {
            self.queue.drain_until.store(usize::MAX, Ordering::Release);
            self.overflow |= cut.overflow;
            return Err(SaveError::Storage(Error::Storage));
        }
        self.saving = true;
        Ok(())
    }

    pub(super) fn poll_save(&mut self) -> Result<bool, SaveError> {
        if !self.saving {
            return Err(SaveError::Gap(Gap::Missed));
        }
        match self.replies.try_recv() {
            Ok(saved) => {
                self.saving = false;
                saved.map(|()| true)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(false),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(SaveError::Storage(Error::Storage))
            }
        }
    }

    pub(super) fn finish_save(&mut self) -> Reply {
        self.finish_save_within(WAIT)
    }

    fn finish_save_within(&mut self, timeout: Duration) -> Reply {
        if !self.saving {
            return Err(SaveError::Gap(Gap::Missed));
        }
        self.queue.saves.hurry();
        let saved = self
            .replies
            .recv_timeout(timeout)
            .map_err(|error| SaveError::Storage(wait_error(error)))?;
        self.saving = false;
        saved
    }

    pub(super) fn revoke(&mut self) -> Result<(), Error> {
        self.revoke_within(WAIT)
    }

    fn revoke_within(&mut self, timeout: Duration) -> Result<(), Error> {
        // A crash while the writer is busy must leave no permission to reopen.
        // Even a failed sync must not prevent the attempt to delete the rows.
        let withdrawn = self.withdrawal.withdraw();
        self.expire_queued(u64::MAX);
        self.queue.saves.hurry();
        let (reply, result) = sync_channel(1);
        self.commands
            .try_send(Command::Revoke(reply))
            .map_err(|_| Error::PendingDeletion)?;
        result
            .recv_timeout(timeout)
            .map_err(|_| Error::PendingDeletion)??;
        if self.saving
            && let Err(error) = self.finish_save()
        {
            // Acknowledged deletion supersedes the pending save.
            crate::diagnostics::error(format_args!("revoked descriptor save: {error:?}"));
        }
        withdrawn
    }

    pub(super) fn stop(&self, now: &ClockReading) -> Result<Receiver<Result<(), Error>>, Error> {
        self.queue.saves.hurry();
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
        self.queue.saves.hurry();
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
    // Losing the grant closes admission immediately. Erasure may still
    // need a retry, even once the store has cleared its access record.
    fn delete_if_due(
        &mut self,
        revoke: bool,
        closing: bool,
        retry: &mut Option<Instant>,
    ) -> Result<(), Error> {
        let result = if revoke {
            self.store.revoke()
        } else if retry.is_some_and(|last| closing || last.elapsed() >= Duration::from_secs(60)) {
            self.store.retry_deletion()
        } else {
            return Ok(());
        };
        *retry = result.as_ref().err().map(|error| {
            crate::diagnostics::error(format_args!("descriptor deletion failed: {error:?}"));
            Instant::now()
        });
        result
    }

    fn run(
        mut self,
        queue: &Queue,
        inbox: &Receiver<Command>,
        reply: &SyncSender<Reply>,
        mut pending: Pending,
    ) {
        let source = self.store.source();
        let mut received = 0;
        let mut retry = None;
        // A flush wakes an idle writer immediately. Between flushes collect
        // new observations twice per second without any producer-side wake.
        for _ in 0..u32::MAX {
            let command = inbox.recv_timeout(MAINTENANCE);
            queue.drain(&mut received, &mut pending, source);
            let closing = matches!(
                command,
                Err(RecvTimeoutError::Disconnected) | Ok(Command::Close | Command::Stop(..))
            );
            let revoke = queue.permission_lost.swap(false, Ordering::AcqRel)
                || matches!(command, Ok(Command::Revoke(_)));
            if revoke {
                pending.clear();
            }
            let deletion = self.delete_if_due(revoke, closing, &mut retry);
            match command {
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) | Ok(Command::Close) => return,
                Ok(Command::Save(now, cut)) => {
                    let result = self.run_save(queue, &mut pending, &now, cut);
                    if matches!(result, Err(SaveError::Storage(Error::PendingDeletion))) {
                        retry = Some(Instant::now());
                    }
                    queue.drain_until.store(usize::MAX, Ordering::Release);
                    queue.released.store(pending.consumed, Ordering::Release);
                    if !self.store.recording() {
                        queue.control.revoke(source);
                    }
                    // The scanner may have begun its last slot while the save ran.
                    queue.drain(&mut received, &mut pending, source);
                    // Even after the caller times out, honor queued deletion.
                    if let Err(error) = reply.try_send(result) {
                        crate::diagnostics::error(format_args!("late descriptor save: {error:?}"));
                    }
                }
                Ok(Command::Revoke(done)) => changed(&done, deletion),
                Ok(Command::Stop(mut now, done)) => {
                    pending.clear();
                    queue.control.revoke(source);
                    let result = self.run_stop(queue, &mut now);
                    if matches!(result, Err(Error::PendingDeletion)) {
                        retry = Some(Instant::now());
                    }
                    changed(&done, deletion.and(result));
                }
                #[cfg(test)]
                Ok(Command::Pause(ready, stalled)) => {
                    ready.send(()).unwrap();
                    assert!(matches!(
                        stalled.recv_timeout(PAUSE_MAX),
                        Err(RecvTimeoutError::Disconnected)
                    ));
                }
            }
        }
        panic!("descriptor trial exceeded its command bound");
    }

    fn run_stop(&mut self, queue: &Queue, now: &mut ClockReading) -> Result<(), Error> {
        let current = (queue.clock)().ok_or(Error::Storage)?;
        now.continuous_ns = now.continuous_ns.max(current);
        self.store.stop(now)
    }

    fn run_save(
        &mut self,
        queue: &Queue,
        pending: &mut Pending,
        now: &ClockReading,
        cut: Cut,
    ) -> Reply {
        let source = self.store.source();
        let saving = queue.saves.begin(|| {
            if queue.maintain(source, pending) {
                Ok(())
            } else if queue.enabled(source) {
                Err(SaveError::Gap(Gap::Expired))
            } else {
                Err(SaveError::Gap(Gap::Off))
            }
        })?;
        let watch = Watch {
            queue,
            source,
            asked_ns: now.continuous_ns,
            oldest_ns: pending.oldest_ns(),
            rests: Cell::new(RESTS_MAX + usize::from(saving.waited)),
        };
        if saving.waited {
            watch.rest();
        }
        let result = self.flush(&watch, pending, now, cut);
        pending.discard(self.next);
        self.next = 0;
        result
    }

    fn flush(
        &mut self,
        watch: &Watch<'_>,
        pending: &Pending,
        now: &ClockReading,
        cut: Cut,
    ) -> Reply {
        if !watch.queue.enabled(watch.source) {
            return Err(SaveError::Gap(Gap::Off));
        }
        if watch.now().is_err() {
            return Err(SaveError::Gap(Gap::Expired));
        }
        let count = cut.end.strict_sub(pending.consumed);
        if count > pending.data.offered() {
            return Err(SaveError::Gap(Gap::Expired));
        }
        if cut.overflow && count == 0 {
            return Err(SaveError::Gap(Gap::Full));
        }
        let saved = self.save(now, &pending.data, count, watch);
        match saved {
            Err(SaveError::Storage(_)) => saved,
            _ if cut.overflow => Err(SaveError::Gap(Gap::Full)),
            _ => saved,
        }
    }
}

/// Watches the permission, the clock and the scanner's room while a save runs.
struct Watch<'a> {
    queue: &'a Queue,
    source: Source,
    asked_ns: u64,
    /// When the oldest tick the save holds began.
    oldest_ns: Option<u64>,
    rests: Cell<usize>,
}

impl Watch<'_> {
    /// Whether nothing needs the save to go on: not the scanner the room it holds, nor the end of
    /// its permission or of its oldest tick's retention, as after the Mac slept.
    fn idle(&self) -> bool {
        let kept = |now| {
            let floor = self.queue.floor(now);
            self.oldest_ns.is_none_or(|oldest_ns| oldest_ns >= floor)
        };
        !self.queue.crowded.load(Ordering::Acquire) && self.queue.time(self.source).is_ok_and(kept)
    }
}

impl Caller for Watch<'_> {
    fn now(&self) -> Result<u64, Error> {
        let time = self.queue.time(self.source)?.max(self.asked_ns);
        self.queue.floor(time);
        Ok(time)
    }

    /// Leaves the second the last step ran in, unless someone waits for the save or something needs
    /// it to go on. A tick of a short retention has to go as it expires, which a resting writer
    /// cannot see to.
    fn rest(&self) {
        let rests = self.rests.get();
        if rests == 0 || self.queue.short() {
            return;
        }
        self.rests.set(rests - 1);

        for _ in 0..2 {
            if !self.idle() || !self.queue.saves.rest() {
                return;
            }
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
