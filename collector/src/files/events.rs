//! An event page needs the actual sample part and
//! the sweep that brackets its exits. Discovery can fill and recycle blocks
//! while the appender determines both.
use self::sweeps::{Pool, Rows, Sweep};
use super::fill::{JournalFill, ProcessesRead, SecondFill};
use super::journal::{Journal, PAGES_MAX};
use crate::collector::Collector;
use crate::identity::ProgramReference;
use crate::tracker::staging::Records;
use crate::tracker::stream::{BLOCK_EVENTS, Blocks, Interval, Publication};
use recording_files::bounds::SECOND_EVENTS_MAX;
use recording_files::directory::Directory;
use recording_files::lifecycle::Shared;
use recording_files::lifecycle::{AppendPosition, Appender, AppenderStart, Outcome, Recording};
use recording_files::names::Name;
use recording_files::open_file::Programs;
use recording_files::second::{Second, Tick};
use std::fs::File;
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};

mod pending;
mod sweeps;
#[cfg(test)]
mod tests;

pub struct Writer {
    sender: Option<SyncSender<Sweep>>,
    pool: Pool,
    handle: Option<JoinHandle<io::Result<()>>>,
    names: Arc<Mutex<Names>>,
    submitted: u64,
    trial_pages: Option<usize>,
}

// At a part boundary only reclaim if every older sweep has finished. The
// tracker pins all later names. Missing one reclaim is safe and keeps the
// sampling clock independent of disk latency.
struct Names {
    tick: u64,
    held: Vec<bool>,
}

pub struct Prepared {
    sample: Option<File>,
    sweep: Sweep,
    interval: Interval,
}

struct Boundary {
    sample: Option<File>,
    position: AppendPosition,
    interval: Interval,
    tick: Tick,
}

struct Ordinary {
    shared: Arc<Shared>,
    open: Directory,
}

impl Drop for Ordinary {
    fn drop(&mut self) {
        self.shared.events_finished(None);
    }
}

struct Worker {
    ordinary: Option<Ordinary>,
    pending: pending::Pending,
    publication: Publication,
    journal: Journal,
    page: Second,
    fill: JournalFill,
    previous: Option<Tick>,
    through: u64,
    incoming: Receiver<Sweep>,
    release: SyncSender<Sweep>,
    names: Arc<Mutex<Names>>,
}

impl Writer {
    pub fn start(
        recording: &Arc<Recording>,
        start: &AppenderStart<'_>,
        collector: &Collector,
        blocks: Blocks,
        ordinary: Option<Arc<Shared>>,
    ) -> io::Result<Self> {
        Self::spawn(
            recording,
            start,
            collector.capacities().processes,
            collector.shared_programs(),
            blocks,
            ordinary,
        )
    }

    fn spawn(
        recording: &Arc<Recording>,
        start: &AppenderStart<'_>,
        processes: usize,
        programs: impl Programs + Send + 'static,
        blocks: Blocks,
        shared: Option<Arc<Shared>>,
    ) -> io::Result<Self> {
        let trial_pages = shared.is_none().then_some(0);
        let (journal, fill, ordinary) = if let Some(shared) = shared {
            let open = recording
                .event_directory()
                .open_real_directory(&Name::text("open"))?;
            let journal = Journal::overflow(recording, start)?;
            (
                journal,
                JournalFill::for_overflow(processes),
                Some(Ordinary { shared, open }),
            )
        } else {
            (
                Journal::new(recording, start)?,
                JournalFill::for_journal(processes),
                None,
            )
        };
        let (pool, release) = Pool::new(processes);
        let (sender, incoming) = mpsc::sync_channel(pool.capacity());
        let names = Arc::new(Mutex::new(Names {
            tick: 0,
            held: vec![false; recording_files::bounds::RUN_PROGRAMS_MAX],
        }));
        let rows = Rows::new(processes);
        let worker = Worker {
            ordinary,
            publication: blocks.publication(),
            pending: pending::Pending::start(journal.directory(), blocks)?,
            journal,
            page: event_page(),
            fill,
            previous: None,
            through: 0,
            incoming,
            release,
            names: Arc::clone(&names),
        };
        // If a sync hangs beyond the shutdown deadline the worker still
        // owns the recording lock until it exits.
        let guard = Arc::clone(recording);
        let handle = thread::Builder::new()
            .name("event writer".to_owned())
            .spawn(move || {
                let _guard = guard;
                worker.run(rows, &programs)
            })?;
        Ok(Self {
            sender: Some(sender),
            pool,
            handle: Some(handle),
            submitted: 0,
            names,
            trial_pages,
        })
    }

    /// Reserve even a possible rollover before the ordinary append. Otherwise
    /// a new part alone could make the entire previous history unreadable.
    pub fn append(
        &mut self,
        collector: &Collector,
        last_part: Option<u32>,
        sample: &mut Second,
        appender: &mut Appender,
    ) -> io::Result<(Outcome, Prepared)> {
        let interval = *collector
            .event_interval()
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.reserve(&interval, last_part)?;
        let sweep = self.pool.capture(
            &collector.processes.readings,
            collector.identities.observations(),
            collector.listed_pids(),
            collector.stream_sweep(),
            &interval,
        )?;
        let programs = collector.programs()?;
        let (outcome, saved) = if self.trial_pages.is_some() {
            // The dedicated event trial writes even quiet ticks separately.
            let inline = std::mem::take(&mut sample.events);
            let outcome = appender.append_from(sample, programs);
            sample.events = inline;
            (outcome, None)
        } else {
            let count = interval.through.strict_sub(interval.before);
            let limit = crate::u64_from_usize(SECOND_EVENTS_MAX);
            if crate::u64_from_usize(sample.events.len()) != count.min(limit) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let outcome = appender.append_from(sample, programs);
            let saved = (count > limit && outcome == Outcome::Written)
                .then(|| appender.event_sample(sample.tick.tick))
                .transpose()?;
            (outcome, saved)
        };
        Ok((
            outcome,
            Prepared {
                sweep,
                interval,
                sample: saved,
            },
        ))
    }

    fn reserve(&mut self, interval: &Interval, last_part: Option<u32>) -> io::Result<()> {
        let Some(reserved) = &mut self.trial_pages else {
            return Ok(());
        };
        let events = interval
            .through
            .checked_sub(interval.before)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let parts = last_part.map_or(0, |n| crate::usize_from_u32(n) + 1);
        let pages = *reserved + events.div_ceil(BLOCK_EVENTS).max(1);
        if pages + parts + 1 > PAGES_MAX {
            return Err(io::Error::other(
                "the trial incident reader's part limit was reached",
            ));
        }
        *reserved = pages;
        Ok(())
    }

    pub fn submit(
        &mut self,
        prepared: Prepared,
        collector: &mut Collector,
        position: AppendPosition,
        sample: &Second,
        fill: &SecondFill,
        reclaim: bool,
    ) -> io::Result<()> {
        let Prepared {
            sample: saved,
            mut sweep,
            interval,
        } = prepared;
        if position.part.is_none() && self.trial_pages.is_some() {
            return Err(io::Error::other("the event sweep has no recorded sample"));
        }
        if reclaim {
            self.reclaim(collector, sample, fill)?;
        }
        sweep.boundary = Some(Boundary {
            sample: saved,
            position,
            interval,
            tick: sample.tick,
        });
        self.send(sweep)?;
        self.submitted = sample.tick.tick;
        Ok(())
    }

    fn send(&self, sweep: Sweep) -> io::Result<()> {
        let sender = self.sender.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        sender
            .try_send(sweep)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.handle
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .thread()
            .unpark();
        Ok(())
    }

    fn reclaim(
        &self,
        collector: &mut Collector,
        sample: &Second,
        fill: &SecondFill,
    ) -> io::Result<()> {
        let names = match self.names.try_lock() {
            Ok(names) => names,
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err(io::ErrorKind::Other.into()),
        };
        if names.tick != self.submitted {
            return Ok(());
        }
        let held = (0_u32..)
            .zip(&names.held)
            .filter_map(|(number, &keep)| keep.then_some(number));
        collector.reclaim_with(sample, fill, held)
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.join()
    }

    fn join(&mut self) -> io::Result<()> {
        drop(self.sender.take());
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            for _ in 0..100 {
                if handle.is_finished() {
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            if !handle.is_finished() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            handle
                .join()
                .map_err(|_| io::Error::other("event writer panicked"))??;
        }
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Err(error) = self.join() {
            crate::diagnostics::error(format_args!("collector: event writer stopped with {error}"));
        }
    }
}

// Process rows and machine readings stay in the ordinary sample.
fn event_page() -> Second {
    Second {
        tick: Tick {
            tick: 0,
            wall_ns: 0,
            continuous_ns: 0,
            awake_ns: 0,
            elapsed_ns: None,
            sources: 0,
        },
        machine: Vec::new(),
        labels: Vec::new(),
        label_text: Vec::new(),
        processes: Vec::new(),
        starters: Vec::new(),
        network: Vec::new(),
        coalitions: Vec::new(),
        events: Vec::with_capacity(BLOCK_EVENTS),
    }
}

impl Worker {
    fn run(mut self, mut rows: Rows, programs: &impl Programs) -> io::Result<()> {
        let result = self.publish(&mut rows, programs);
        match (result, self.pending.finish()) {
            (Err(error), Err(other)) if error.kind() != io::ErrorKind::UnexpectedEof => {
                Err(io::Error::other(format!(
                    "event publication failed ({error}), recycling failed ({other})"
                )))
            }
            (_, Err(error)) | (Err(error), _) => Err(error),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn publish(&mut self, rows: &mut Rows, programs: &impl Programs) -> io::Result<()> {
        for _ in 0..u64::MAX {
            match self.incoming.try_recv() {
                Ok(mut sweep) => {
                    let boundary = sweep.boundary.take().ok_or(io::ErrorKind::InvalidData)?;
                    rows.gather(&sweep);
                    self.release
                        .try_send(sweep)
                        .map_err(|_| io::ErrorKind::BrokenPipe)?;
                    self.write(rows, &boundary, programs)?;
                }
                Err(TryRecvError::Empty) => thread::park(),
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        unreachable!("event writer exceeded its wake bound")
    }

    fn write(
        &mut self,
        sweep: &Rows,
        boundary: &Boundary,
        programs: &impl Programs,
    ) -> io::Result<()> {
        let interval = boundary.interval;
        let tick = boundary.tick;
        if tick.tick <= self.previous.map_or(0, |prior| prior.tick)
            || (self.ordinary.is_none() && boundary.position.part.is_none())
            || interval.before != self.through
            || interval.dropped_starts != 0
            || interval.dropped_execs != 0
            || interval.dropped_exits != 0
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let total = interval
            .through
            .checked_sub(self.through)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let read = ProcessesRead {
            processes: &sweep.processes,
            identities: &sweep.identities,
            listing: &sweep.listing,
            swept: &sweep.swept,
            events: &[],
            event_identities: &[],
            before_awake_ns: self.previous.map(|previous| previous.awake_ns),
        };
        self.page.tick = tick;
        self.fill
            .begin_sweep(&mut self.page, &read, tick.tick, &ProgramReference::number);
        self.write_pages(&read, boundary, programs)?;
        self.fill
            .finish_sweep(&read, tick.tick, &ProgramReference::number);
        if let Some(ordinary) = &self.ordinary {
            // Even a refused append advances identity tracking, but it has
            // no owning sample and cannot publish any detached pages.
            if let Some(sample) = &boundary.sample {
                self.journal
                    .publish_overflow(interval.before, total, sample, &ordinary.open)?;
                ordinary.shared.events_finished(boundary.position.part);
            }
        } else {
            self.journal.publish(
                boundary.position,
                &tick,
                total,
                self.previous.map_or(0, |tick| tick.tick),
            )?;
        }
        self.previous = Some(tick);
        let mut names = self.names.lock().map_err(|_| io::ErrorKind::Other)?;
        names.held.fill(false);
        for program in self.fill.retained_programs() {
            if program != recording_files::second::PROGRAM_UNREAD {
                names.held[crate::usize_from_u32(program)] = true;
            }
        }
        names.tick = tick.tick;
        self.publication.acknowledge(interval.through);
        Ok(())
    }

    fn write_pages(
        &mut self,
        read: &ProcessesRead<'_>,
        boundary: &Boundary,
        programs: &impl Programs,
    ) -> io::Result<()> {
        let tick = boundary.tick.tick;
        let end = boundary.interval.through;
        let page = &mut self.page;
        let fill = &mut self.fill;
        for _ in 0..PAGES_MAX {
            if self.through == end {
                break;
            }
            let first = self.through.strict_add(1);
            let count = (end - self.through).min(crate::u64_from_usize(BLOCK_EVENTS));
            self.pending.next(first, |records| {
                if crate::u64_from_usize(records.lengths.len()) != count {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                fill.receive_staged(page, read, tick, records, &ProgramReference::number)
                    .map_err(|_| io::ErrorKind::InvalidData.into())
            })?;
            if page.events.first().map(|event| event.number) != Some(first) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if self.ordinary.is_none() || boundary.sample.is_some() {
                self.journal.append(boundary.position, page, programs)?;
            }
            self.through += count;
            page.events.clear();
        }
        if self.through != end {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}
