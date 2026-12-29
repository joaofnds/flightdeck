//! The memory footprints of the processes macOS refuses to the collector, read from the listing
//! `/usr/bin/top` prints. macOS lets that program read every process, and gives the collector no
//! call that reads another user's, nor a coalition's memory.
//!
//! A run of the program outlasts a tick's room, so a refresh starts one and later refreshes take
//! what it printed, and no tick waits for it.
use crate::identity::{IdentityObservation, ProcessCreation, UsageAvailability};
use crate::push_without_growing;
use crate::recording::child::Finished;

mod listing;
mod native;
#[cfg(test)]
mod tests;

pub struct Footprints {
    program: Box<dyn ListingProgram>,
    run: Run,
    /// When the last run began, on the continuous clock.
    started_ns: Option<u64>,
    output: Box<[u8]>,
    output_length: usize,
    /// The processes the run under way was started for, in order of pid.
    asked: Vec<Footprint>,
    /// What the last finished run read of the processes it was started for, in order of pid.
    held: Vec<Footprint>,
    /// The failure since the last listing read.
    failed: Option<Error>,
    /// The CPU time of the runs that ended.
    cpu_ns: u64,
}

/// How far the program is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Ended,
    Listing,
    /// Told to stop, which macOS has yet to finish.
    Stopping,
}

#[derive(Clone, Copy)]
struct Footprint {
    pid: i32,
    creation: ProcessCreation,
    /// None while no listing gave it.
    bytes: Option<u64>,
}

/// Every failure keeps its native status, so reporting one allocates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Open(Option<i32>),
    Start(i32),
    Read(Option<i32>),
    Wait(Option<i32>),
    Stop(Option<i32>),
    /// The status the program ended with.
    Ended(i32),
    TimedOut,
    TooLong,
    /// The listing is not laid out as this code reads it.
    Layout,
    TimeReversed,
}

/// A program that prints the footprint of every process and ends.
pub trait ListingProgram {
    fn start(&mut self) -> Result<(), Error>;
    /// How the program finished, none while it runs.
    fn ended(&mut self) -> Result<Option<Finished>, Error>;
    /// Moves what the program printed since the last call into `room`, giving its length, zero
    /// where there is nothing more yet.
    fn read(&mut self, room: &mut [u8]) -> Result<usize, Error>;
    /// Tells the program to stop, without waiting for it.
    fn stop(&mut self) -> Result<(), Error>;
}

/// How long a footprint stands for its process. A run takes 0.35 s of CPU, so one a minute takes
/// 0.6% of a core, and the memory of macOS's own processes moves over minutes and hours.
pub const READ_INTERVAL_NS: u64 = 60_000_000_000;

/// How long a run may take, some thirty times what one takes on a quiet Mac.
const RUN_NS_MAX: u64 = 10_000_000_000;

const _: () = assert!(RUN_NS_MAX < READ_INTERVAL_NS);

/// The most reads that empty the pipe. It holds 64 KiB, and one read takes most of that.
const DRAIN_READS_MAX: usize = 64;

/// The most bytes the listing gives a process, over twice what a line takes.
const LINE_BYTES_MAX: usize = 32;
/// The most bytes the listing gives the whole Mac above its processes, some six times what it
/// takes.
const HEADING_BYTES_MAX: usize = 4_096;

impl Footprints {
    /// Opens the program's pipe and takes room for the listing of `process_limit` processes once,
    /// here.
    pub fn open(process_limit: usize) -> Result<Self, Error> {
        Ok(Self::from_program(
            Box::new(native::Top::open()?),
            process_limit,
        ))
    }

    #[must_use]
    pub fn from_program(program: Box<dyn ListingProgram>, process_limit: usize) -> Self {
        assert!(process_limit > 0);

        Self {
            program,
            run: Run::Ended,
            started_ns: None,
            output: vec![0; HEADING_BYTES_MAX + process_limit * LINE_BYTES_MAX].into_boxed_slice(),
            output_length: 0,
            asked: Vec::with_capacity(process_limit),
            held: Vec::with_capacity(process_limit),
            failed: None,
            cpu_ns: 0,
        }
    }

    /// Takes what the run under way printed, or starts one for the processes `swept` was refused
    /// where the last began a minute ago. A failure forgets the footprints held, so none stands for
    /// longer than a minute and the run after it.
    pub fn refresh(&mut self, now_ns: u64, swept: &[IdentityObservation]) -> Result<(), Error> {
        let refreshed = match self.run {
            Run::Ended => self.refresh_ended(now_ns, swept),
            Run::Listing => self.refresh_listing(now_ns),
            Run::Stopping => self.refresh_stopping(),
        };
        if let Err(error) = refreshed {
            self.held.clear();
            self.failed = Some(error);
        }
        refreshed
    }

    /// The CPU time of the program's runs that ended.
    #[must_use]
    pub fn cpu_ns(&self) -> u64 {
        self.cpu_ns
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn idle(&self) -> bool {
        self.run == Run::Ended
    }

    /// The last failure, none once a listing was read after it.
    #[must_use]
    pub fn failed(&self) -> Option<Error> {
        self.failed
    }

    /// The footprint of the process `creation` names at `pid` as the last run read it, none where
    /// that process, or the program it runs now, had not started by then.
    #[must_use]
    pub fn of(&self, pid: i32, creation: ProcessCreation) -> Option<u64> {
        let index = self.held.binary_search_by_key(&pid, |held| held.pid).ok()?;
        let held = &self.held[index];
        if held.creation == creation {
            held.bytes
        } else {
            None
        }
    }

    fn refresh_ended(&mut self, now_ns: u64, swept: &[IdentityObservation]) -> Result<(), Error> {
        if let Some(started_ns) = self.started_ns {
            if elapsed_ns(started_ns, now_ns)? < READ_INTERVAL_NS {
                return Ok(());
            }
        }

        self.asked.clear();
        for observation in swept {
            if let Some(footprint) = asked_of(observation) {
                push_without_growing(&mut self.asked, footprint);
            }
        }
        assert!(self.asked.is_sorted_by_key(|asked| asked.pid));
        if self.asked.is_empty() {
            return Ok(());
        }

        self.started_ns = Some(now_ns);
        self.output_length = 0;
        self.refresh_ended_drain()?;
        self.program.start()?;
        self.run = Run::Listing;
        Ok(())
    }

    /// Empties the pipe of what a stopped run left there.
    fn refresh_ended_drain(&mut self) -> Result<(), Error> {
        for _ in 0..DRAIN_READS_MAX {
            if self.program.read(&mut self.output)? == 0 {
                return Ok(());
            }
        }
        Err(Error::TooLong)
    }

    fn refresh_listing(&mut self, now_ns: u64) -> Result<(), Error> {
        let result = self.refresh_listing_read(now_ns);
        match result {
            Ok(None) => return Ok(()),
            Ok(Some(status)) => {
                if status != 0 {
                    return Err(Error::Ended(status));
                }
            }
            Err(error) => {
                // A program nobody can wait for any more is gone.
                if matches!(error, Error::Wait(_)) {
                    self.run = Run::Ended;
                }
                if self.run == Run::Listing {
                    self.run = Run::Stopping;
                    self.program.stop()?;
                }
                return Err(error);
            }
        }

        listing::read(&self.output[..self.output_length], |pid, bytes| {
            if let Ok(index) = self.asked.binary_search_by_key(&pid, |asked| asked.pid) {
                self.asked[index].bytes = Some(bytes);
            }
        })?;
        std::mem::swap(&mut self.asked, &mut self.held);
        self.failed = None;
        Ok(())
    }

    /// Takes all the program printed so far, giving the status it ended with, none while it runs.
    fn refresh_listing_read(&mut self, now_ns: u64) -> Result<Option<i32>, Error> {
        // Asked before the read, so the read after an end takes the last the program printed.
        let status = self.ended()?;
        if status.is_some() {
            self.run = Run::Ended;
        }
        while self.output_length < self.output.len() {
            let length = self.program.read(&mut self.output[self.output_length..])?;
            if length == 0 {
                break;
            }
            self.output_length += length;
            assert!(self.output_length <= self.output.len());
        }
        if self.output_length == self.output.len() {
            return Err(Error::TooLong);
        }

        let started_ns = self.started_ns.ok_or(Error::TimeReversed)?;
        if status.is_none() {
            if elapsed_ns(started_ns, now_ns)? >= RUN_NS_MAX {
                return Err(Error::TimedOut);
            }
        }
        Ok(status)
    }

    /// Lets the next run start once the stopped program is gone, whatever it ended with.
    fn refresh_stopping(&mut self) -> Result<(), Error> {
        let ended = self.ended();
        if ended != Ok(None) {
            self.run = Run::Ended;
        }
        ended.map(|_status| ())
    }

    /// The status the program ended with, none while it runs, counting what the run cost.
    fn ended(&mut self) -> Result<Option<i32>, Error> {
        let finished = self.program.ended()?;
        if let Some(finished) = finished {
            self.cpu_ns = self.cpu_ns.saturating_add(finished.cpu_ns);
        }
        Ok(finished.map(|finished| finished.status))
    }
}

fn elapsed_ns(since_ns: u64, now_ns: u64) -> Result<u64, Error> {
    now_ns.checked_sub(since_ns).ok_or(Error::TimeReversed)
}

/// The process of `observation` where macOS refused its usage and gave its creation, which tells
/// it from another that takes its pid later.
fn asked_of(observation: &IdentityObservation) -> Option<Footprint> {
    if observation.usage != UsageAvailability::Refused {
        return None;
    }
    let creation = observation.creation().copied()?;
    Some(Footprint {
        pid: observation.pid,
        creation,
        bytes: None,
    })
}
