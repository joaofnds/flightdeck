//! Private recordings only. An event page needs the actual sample part and
//! the sweep that brackets its exits. Discovery can fill and recycle blocks
//! while the appender determines both.
use super::fill::{ProcessesRead, Room, SecondFill};
use super::journal::{Journal, PAGES_MAX};
use crate::collector::{Collector, SweptChunk};
use crate::identity::{IdentityObservation, ProgramReference};
use crate::processes::Process;
use crate::tracker::staging::Records;
use crate::tracker::stream::{BLOCK_EVENTS, Blocks, Interval, Publication};
use recording_files::lifecycle::{AppendPosition, AppenderStart, Recording};
use recording_files::open_file::Programs;
use recording_files::second::{Second, Tick};
use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, TryLockError};
use std::thread::{self, JoinHandle};

mod pending;
#[cfg(test)]
mod tests;

const SWEEPS: usize = 2;

pub struct Writer {
    sender: Option<SyncSender<Box<Sweep>>>,
    free: Receiver<Box<Sweep>>,
    handle: Option<JoinHandle<io::Result<()>>>,
    names: Arc<Mutex<Names>>,
    submitted: u64,
    pages: usize,
}

// At a part boundary only reclaim if every older sweep has finished. The
// tracker pins all later names. Missing one reclaim is safe and keeps the
// sampling clock independent of disk latency.
struct Names {
    tick: u64,
    held: Vec<bool>,
}

pub struct Prepared {
    sweep: Box<Sweep>,
    interval: Interval,
}

struct Sweep {
    boundary: Option<Boundary>,
    processes: Vec<Process>,
    identities: Vec<IdentityObservation>,
    listing: Vec<i32>,
    swept: Vec<SweptChunk>,
}

struct Boundary {
    position: AppendPosition,
    interval: Interval,
    tick: Tick,
}

struct Worker {
    pending: pending::Pending,
    publication: Publication,
    journal: Journal,
    page: Second,
    fill: SecondFill,
    previous: Option<Tick>,
    through: u64,
    incoming: Receiver<Box<Sweep>>,
    release: SyncSender<Box<Sweep>>,
    names: Arc<Mutex<Names>>,
}

impl Writer {
    pub fn start(
        recording: &Arc<Recording>,
        start: &AppenderStart<'_>,
        collector: &Collector,
        blocks: Blocks,
    ) -> io::Result<Self> {
        Self::spawn(
            recording,
            start,
            collector.capacities().processes,
            collector.shared_programs(),
            blocks,
        )
    }

    fn spawn(
        recording: &Arc<Recording>,
        start: &AppenderStart<'_>,
        processes: usize,
        programs: impl Programs + Send + 'static,
        blocks: Blocks,
    ) -> io::Result<Self> {
        let journal = Journal::new(recording, start)?;
        let (sender, incoming) = mpsc::sync_channel(SWEEPS);
        let (release, free) = mpsc::sync_channel(SWEEPS);
        let names = Arc::new(Mutex::new(Names {
            tick: 0,
            held: vec![false; recording_files::bounds::RUN_PROGRAMS_MAX],
        }));
        for _ in 0..SWEEPS {
            let sweep = Sweep {
                boundary: None,
                processes: Vec::with_capacity(processes),
                identities: Vec::with_capacity(processes),
                listing: Vec::with_capacity(processes),
                swept: Vec::with_capacity(processes),
            };
            assert!(release.try_send(Box::new(sweep)).is_ok());
        }
        let mut fill = SecondFill::with_room(
            Room {
                cpus: 1,
                coalitions: 1,
                processes,
            },
            0,
        );
        fill.enable_exit_evidence();
        let worker = Worker {
            publication: blocks.publication(),
            pending: pending::Pending::start(recording.trial_directory(), blocks)?,
            journal,
            page: Second::new(),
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
                worker.run(&programs)
            })?;
        Ok(Self {
            sender: Some(sender),
            free,
            handle: Some(handle),
            submitted: 0,
            names,
            pages: 0,
        })
    }

    /// Reserve even a possible rollover before the ordinary append. Otherwise
    /// a new part alone could make the entire previous history unreadable.
    pub fn prepare(
        &mut self,
        collector: &Collector,
        last_part: Option<u32>,
        sample: &mut Second,
    ) -> io::Result<Prepared> {
        let interval = *collector
            .event_interval()
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.reserve(&interval, last_part)?;
        let mut sweep = self.acquire()?;
        sweep.processes.clear();
        sweep.identities.clear();
        sweep.listing.clear();
        sweep.swept.clear();
        let processes = &collector.processes.readings;
        let identities = collector.identities.observations();
        let listing = collector.listed_pids();
        assert!(processes.len() <= sweep.processes.capacity());
        assert!(identities.len() <= sweep.identities.capacity());
        assert!(listing.len() <= sweep.listing.capacity());
        sweep.processes.extend_from_slice(processes);
        sweep.identities.extend_from_slice(identities);
        sweep.listing.extend_from_slice(listing);
        for &(last_pid, number) in collector.stream_sweep() {
            if number < interval.before || number > interval.through {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let count = usize::try_from(number - interval.before)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            crate::push_without_growing(
                &mut sweep.swept,
                SweptChunk {
                    last_pid,
                    events_admitted: count,
                },
            );
        }
        sample.events.clear();
        Ok(Prepared { sweep, interval })
    }

    fn reserve(&mut self, interval: &Interval, last_part: Option<u32>) -> io::Result<()> {
        let events = interval
            .through
            .checked_sub(interval.before)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let parts = last_part.map_or(0, |n| crate::usize_from_u32(n) + 1);
        let pages = self.pages + events.div_ceil(BLOCK_EVENTS).max(1);
        if pages + parts + 1 > PAGES_MAX {
            return Err(io::Error::other(
                "the trial incident reader's part limit was reached",
            ));
        }
        self.pages = pages;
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
            mut sweep,
            interval,
        } = prepared;
        if position.part.is_none() {
            return Err(io::Error::other("the event sweep has no recorded sample"));
        }
        if reclaim {
            self.reclaim(collector, sample, fill)?;
        }
        sweep.boundary = Some(Boundary {
            position,
            interval,
            tick: sample.tick,
        });
        self.send(sweep)?;
        self.submitted = sample.tick.tick;
        Ok(())
    }

    fn acquire(&self) -> io::Result<Box<Sweep>> {
        self.free.try_recv().map_err(|error| match error {
            TryRecvError::Empty => io::ErrorKind::WouldBlock.into(),
            TryRecvError::Disconnected => io::ErrorKind::BrokenPipe.into(),
        })
    }

    fn send(&self, sweep: Box<Sweep>) -> io::Result<()> {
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

impl Worker {
    fn run(mut self, programs: &impl Programs) -> io::Result<()> {
        let result = self.publish(programs);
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

    fn publish(&mut self, programs: &impl Programs) -> io::Result<()> {
        for _ in 0..u64::MAX {
            match self.incoming.try_recv() {
                Ok(mut sweep) => {
                    let boundary = sweep.boundary.take().ok_or(io::ErrorKind::InvalidData)?;
                    self.write(&sweep, &boundary, programs)?;
                    self.release
                        .try_send(sweep)
                        .map_err(|_| io::ErrorKind::BrokenPipe)?;
                }
                Err(TryRecvError::Empty) => thread::park(),
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        unreachable!("event writer exceeded its wake bound")
    }

    fn write(
        &mut self,
        sweep: &Sweep,
        boundary: &Boundary,
        programs: &impl Programs,
    ) -> io::Result<()> {
        let interval = boundary.interval;
        let tick = boundary.tick;
        if tick.tick <= self.previous.map_or(0, |prior| prior.tick)
            || boundary.position.part.is_none()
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
        self.page.processes.clear();
        self.write_pages(&read, boundary, programs)?;
        self.fill
            .finish_sweep(&read, tick.tick, &ProgramReference::number);
        self.journal.publish(
            boundary.position,
            &tick,
            total,
            self.previous.map_or(0, |tick| tick.tick),
        )?;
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
            page.processes.clear();
            if page.events.first().map(|event| event.number) != Some(first) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.journal.append(boundary.position, page, programs)?;
            self.through += count;
            page.events.clear();
        }
        if self.through != end {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}
