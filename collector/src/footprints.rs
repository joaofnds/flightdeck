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
    /// Earliest start of the current snapshot, on the continuous clock.
    started_ns: Option<u64>,
    /// The last time the current snapshot was still unfinished, on the same clock.
    unfinished_ns: u64,
    output: Box<[u8]>,
    output_length: usize,
    /// Processes seen before the pending snapshot, in order of pid.
    asked: Vec<Footprint>,
    /// The last complete snapshot for those processes, in order of pid.
    held: Vec<Footprint>,
    /// The failure since the last listing read.
    failed: Option<Error>,
    /// The CPU time of the runs that ended.
    cpu_ns: u64,
    /// A floor until wait4 supplies this child's final total.
    live_ns: u64,
    wait_failed: bool,
}

/// How far the program is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Ended,
    Listing(i32),
    Between(i32),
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

/// A program that prints one process listing after another until it is stopped.
pub trait ListingProgram {
    fn start(&mut self) -> Result<i32, Error>;
    /// How the program finished, none while it runs.
    fn ended(&mut self) -> Result<Option<Finished>, Error>;
    /// Moves what the program printed since the last call into `room`, giving its length, zero
    /// where there is nothing more yet.
    fn read(&mut self, room: &mut [u8]) -> Result<usize, Error>;
    /// Tells the program to stop, without waiting for it.
    fn stop(&mut self) -> Result<(), Error>;
}

/// Top sleeps this long between snapshots, which `native::ARGUMENTS` gives it in seconds. It is
/// two seconds over the minute the recorder's CPU is limited over, so no minute pays for two
/// listings of one run.
pub const READ_INTERVAL_NS: u64 = 62_000_000_000;

/// How long a run may take, some thirty times what one takes on a quiet Mac.
const RUN_NS_MAX: u64 = 10_000_000_000;

const LEAD_NS: u64 = 5_000_000_000;
const _: () = assert!(LEAD_NS + RUN_NS_MAX < READ_INTERVAL_NS);

/// The most reads that empty the pipe. It holds 64 KiB, and one read takes most of that.
const DRAIN_READS_MAX: usize = 64;

/// Room for a pid, memory with its change sign, CPU time and spacing.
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
            unfinished_ns: 0,
            output: vec![0; HEADING_BYTES_MAX + process_limit * LINE_BYTES_MAX].into_boxed_slice(),
            output_length: 0,
            asked: Vec::with_capacity(process_limit),
            held: Vec::with_capacity(process_limit),
            failed: None,
            cpu_ns: 0,
            live_ns: 0,
            wait_failed: false,
        }
    }

    /// Takes what the run under way printed, or starts one for the processes `swept` was refused
    /// where the last began `READ_INTERVAL_NS` ago. A failure forgets the footprints held, so none
    /// stands for longer than that and the run after it.
    pub fn refresh(&mut self, now_ns: u64, swept: &[IdentityObservation]) -> Result<(), Error> {
        let refreshed = match self.run {
            Run::Ended => self.refresh_ended(now_ns, swept),
            Run::Listing(child) => self.refresh_listing(now_ns, child, swept),
            Run::Between(child) => self.between(now_ns, child, swept),
            Run::Stopping => self.refresh_stopping(),
        };
        if let Err(error) = refreshed {
            self.held.clear();
            self.failed = Some(error);
            if matches!(error, Error::Wait(_)) {
                self.run = Run::Ended;
            } else if matches!(self.run, Run::Listing(_) | Run::Between(_)) {
                self.run = Run::Stopping;
                self.program.stop()?;
            }
        }
        refreshed
    }

    /// During a run include only the CPU the child has already reported.
    #[must_use]
    pub fn live_ns(&self) -> u64 {
        self.live_ns
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn wait_failed(&self) -> bool {
        self.wait_failed
    }

    /// A failed wait leaves the run's total unknown even if later listings succeed.
    #[must_use]
    pub fn cpu_settled(&self) -> bool {
        self.run == Run::Ended && !self.wait_failed
    }

    /// Settle the listing before the run report measures all reaped children.
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.run == Run::Ended {
            return Ok(());
        }
        self.program.stop()?;
        self.run = Run::Stopping;
        for _ in 0..native::DROP_WAITS_MAX {
            self.refresh_stopping()?;
            if self.run == Run::Ended {
                return Ok(());
            }
            std::thread::sleep(native::DROP_WAIT);
        }
        Err(Error::TimedOut)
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

    /// The program under way, none once it was told to stop.
    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn child(&self) -> Option<i32> {
        match self.run {
            Run::Listing(child) | Run::Between(child) => Some(child),
            Run::Ended | Run::Stopping => None,
        }
    }

    /// Whether the program sleeps, with its next listing at least `LEAD_NS` away.
    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn resting(&self) -> bool {
        matches!(self.run, Run::Between(_))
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
        self.ask(swept);
        if self.asked.is_empty() {
            self.held.clear();
            return Ok(());
        }
        self.started_ns = Some(now_ns);
        self.unfinished_ns = now_ns;
        for _ in 0..DRAIN_READS_MAX {
            if self.program.read(&mut self.output)? == 0 {
                self.run = Run::Listing(self.program.start()?);
                return Ok(());
            }
        }
        Err(Error::TooLong)
    }

    fn ask(&mut self, swept: &[IdentityObservation]) {
        self.output_length = 0;
        self.asked.clear();
        for observation in swept {
            if let Some(footprint) = asked_of(observation) {
                push_without_growing(&mut self.asked, footprint);
            }
        }
        assert!(self.asked.is_sorted_by_key(|asked| asked.pid));
    }

    /// Top sleeps after printing. Arm before the next possible sample. A sweep
    /// taken later could already name a new occupant of a listed pid.
    fn between(
        &mut self,
        now_ns: u64,
        child: i32,
        swept: &[IdentityObservation],
    ) -> Result<(), Error> {
        if let Some(status) = self.ended()? {
            self.run = Run::Ended;
            if status != 0 {
                return Err(Error::Ended(status));
            }
            return self.refresh_ended(now_ns, swept);
        }
        let started_ns = self.started_ns.ok_or(Error::TimeReversed)?;
        let elapsed = elapsed_ns(started_ns, now_ns)?;
        if elapsed < READ_INTERVAL_NS - LEAD_NS {
            return Ok(());
        }
        if elapsed >= READ_INTERVAL_NS {
            return Err(Error::TimedOut);
        }
        // Also refuse an early wake or extra output already in the pipe.
        if self.program.read(&mut self.output)? != 0 {
            return Err(Error::Layout);
        }
        self.ask(swept);
        if self.asked.is_empty() {
            self.held.clear();
            self.run = Run::Stopping;
            return self.program.stop();
        }
        let started_ns = started_ns
            .checked_add(READ_INTERVAL_NS)
            .ok_or(Error::TimeReversed)?;
        self.started_ns = Some(started_ns);
        self.unfinished_ns = started_ns;
        self.run = Run::Listing(child);
        Ok(())
    }

    fn refresh_listing(
        &mut self,
        now_ns: u64,
        child: i32,
        swept: &[IdentityObservation],
    ) -> Result<(), Error> {
        let started_ns = self.started_ns.ok_or(Error::TimeReversed)?;
        let finished = self.ended()?;
        if let Some(status) = finished {
            self.run = Run::Ended;
            if status != 0 {
                return Err(Error::Ended(status));
            }
        }
        let output = &mut self.output;
        while self.output_length < output.len() {
            let length = self.program.read(&mut output[self.output_length..])?;
            if length == 0 {
                break;
            }
            self.output_length += length;
            assert!(self.output_length <= output.len());
        }
        if self.output_length == output.len() {
            return Err(Error::TooLong);
        }
        if now_ns < started_ns {
            if self.output_length != 0 || finished.is_some() {
                return Err(Error::TimeReversed);
            }
            // A newer sweep still precedes every row in the coming snapshot.
            self.ask(swept);
            return Ok(());
        }
        if elapsed_ns(started_ns, now_ns)? >= RUN_NS_MAX {
            return Err(Error::TimedOut);
        }
        let live = listing::read(&output[..self.output_length], child, |pid, bytes| {
            if let Ok(index) = self.asked.binary_search_by_key(&pid, |asked| asked.pid) {
                self.asked[index].bytes = Some(bytes);
            }
        })?;
        let Some(cpu_ns) = live else {
            if finished.is_some() {
                return Err(Error::Layout);
            }
            self.unfinished_ns = now_ns;
            return Ok(());
        };
        if finished.is_none() {
            if cpu_ns < self.live_ns {
                return Err(Error::Layout);
            }
            self.live_ns = cpu_ns;
            self.run = Run::Between(child);
        }
        // Top sleeps from the moment it finishes, so count the next wait from here and a series
        // of any length stays on time.
        self.started_ns = Some(self.unfinished_ns);
        std::mem::swap(&mut self.asked, &mut self.held);
        self.failed = None;
        Ok(())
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
        let finished = self.program.ended().inspect_err(|_| {
            self.live_ns = 0;
            self.wait_failed = true;
        })?;
        if let Some(finished) = finished {
            if finished.cpu_ns < self.live_ns {
                self.wait_failed = true;
            }
            self.cpu_ns = self.cpu_ns.saturating_add(finished.cpu_ns);
            self.live_ns = 0;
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
