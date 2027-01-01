//! The bytes each process received and sent on every interface but loopback, from the reports
//! `/usr/bin/nettop` prints. macOS gives the collector no other count of them without root. The
//! sockets `network` reads leave out most of what a browser loads.
//!
//! The program reports once a second, each time what every process moved since its report before,
//! those that exited since then included. It is started so its reports come within the ticks, after
//! a tick drained the exits it noticed and before the second is filled, and a tick waits a little
//! for one that is late. So a report holds all that a process which exited by then ever moved. What
//! it says of a process that started after the tick listed them counts for the second after, which
//! has the first row of that process. A second whose report came at another time is unknown, since
//! nothing says which of its bytes moved within it.
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use recording_files::second::{
    Absence, COALITION_NETWORK_RECEIVED_BYTES, COALITION_NETWORK_SENT_BYTES, EventKind,
    NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, Second, Usage,
};
use recording_files::steps::{COALITION_STEPS, PROCESS_STEPS};

use crate::child_program::{self, PrintingProgram};
use crate::processes::Usage as Used;

mod native;
mod reports;
#[cfg(test)]
mod tests;

use reports::{Bytes, Drained, QUARTER_NS, Reports};

/// How long after a tick's coalitions are read the program is started. Its first report comes some
/// 11 ms after its start and the others whole seconds after that, within 10 ms. Measured on an M5
/// Pro, the exits of a tick were drained 10 to 29 ms after it was due, and the sensors of the SMC,
/// which come after the coalitions, kept it until 62 to 110 ms after.
pub const START_DELAY: Duration = Duration::from_millis(5);
/// How long after the exits are drained a report is to come.
const PLACE_NS: RangeInclusive<i64> = 0..=50_000_000;
/// The same of the reports of a program that is left to run, wider than their place by more than
/// they move after the first.
const REACH_NS: RangeInclusive<i64> = -15_000_000..=80_000_000;
/// How often a tick without a report asks for it, until the end of `REACH_NS`.
const LATE_WAIT: Duration = Duration::from_millis(5);
/// How long the program prints nothing once its report is whole. It writes a line at a time.
const QUIET_WAIT: Duration = Duration::from_millis(1);
/// The most times a tick waits, for a report to come and for its end.
const WAITS_MAX: usize = 100;
/// How far from its tick a report may come and still be that of the tick's second.
const NEAR_NS: u64 = 200_000_000;
/// How far from a second the time a report covers may be and still count as one.
const SPAN_ERROR_NS: u64 = 100_000_000;

/// The ticks a program runs at least before one whose reports come elsewhere is started anew,
/// doubled at each such start until one of them comes at its place, since a busy Mac starts
/// programs slowly.
const RESTART_READS_MIN: u32 = 2;
const RESTART_READS_MAX: u32 = 160;
/// How near two reports in a row stand to the same place where the ticks stay. The recorder moves
/// its ticks for some seconds after its start, a tenth of a second at each but the last, and a
/// program started anew on the way would be left behind too.
const STILL_NS: u64 = 50_000_000;
/// The ticks without a report after which the program is taken to hang.
const SILENT_READS_MAX: u32 = 10;
/// The ticks between a failure and the next start.
const REST_READS: u32 = 60;
/// The memory past which the program is started anew. It takes 3 MB at its start, and keeps up to
/// 740 bytes of every process that ever used the network, so this is some 40,000 of them.
const FOOTPRINT_BYTES_MAX: u64 = 32 << 20;
/// The ticks over which the program's work is limited, few enough to end a burst soon.
const WORK_READS: u32 = 10;
/// The most cycles it may take in them, 2% of a core at full speed
/// (docs/implementation-plan.md, One core at full speed). On an M5 Pro it took 0.2% while nothing
/// much used the network, 1.1% beside 60 programs a second that each started and used it, and 14%
/// beside 900.
const WORK_CYCLES_MAX: u64 = 876_000_000;

const PROCESS_BYTES: [usize; 2] = [NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES];
const COALITION_BYTES: [usize; 2] = [
    COALITION_NETWORK_RECEIVED_BYTES,
    COALITION_NETWORK_SENT_BYTES,
];
// Bytes are kept as they are counted.
const _: () = assert!(PROCESS_STEPS[NETWORK_RECEIVED_BYTES] == 1);
const _: () = assert!(PROCESS_STEPS[NETWORK_SENT_BYTES] == 1);
const _: () = assert!(COALITION_STEPS[COALITION_NETWORK_RECEIVED_BYTES] == 1);
const _: () = assert!(COALITION_STEPS[COALITION_NETWORK_SENT_BYTES] == 1);

pub struct ExternalTraffic {
    program: Box<dyn PrintingProgram>,
    run: Run,
    reports: Reports,
    /// Whether the last tick took a report.
    taken: bool,
    /// Whether that report came once the tick had drained the exits it noticed.
    exits_known: bool,
    /// The ticks since the program started.
    reads: u32,
    /// The ticks after which it is started anew where its reports come elsewhere.
    restart_reads: u32,
    /// Whether a tick took a report of this run.
    run_taken: bool,
    /// The ticks since its work was last limited, and the cycles it had taken by then.
    work_reads: u32,
    work_cycles: u64,
    /// Where the last report came after its tick, none before the first.
    after_ns: Option<i64>,
    /// The ticks since one a report had come by.
    silent_reads: u32,
    /// The ticks to come before the program may start.
    rest_reads: u32,
    /// The failure since a tick last took a report.
    failed: Option<Error>,
    /// The CPU time of the runs that ended, none once a run was lost.
    cpu_ns: Option<u64>,
}

/// What a tick knows as it reads the reports.
#[derive(Clone, Copy)]
pub struct ReadAt {
    /// The time the tick fell due on the wall's clock.
    pub wall_ns: u64,
    /// How long after that it drained the exits it noticed.
    pub drained_ns: u64,
    /// How long after that it reads the reports.
    pub read_ns: u64,
    /// What the program used since it started, none where the tick's sweep did not read it.
    pub used: Option<Used>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Ended,
    /// By its pid.
    Reporting(i32),
    /// Told to stop, which macOS has yet to finish.
    Stopping,
}

/// Every failure keeps its native status, so reporting one allocates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Program(child_program::Error),
    /// The status the program ended with.
    Ended(i32),
    TimedOut,
    TooLong,
    /// A report is not laid out as this code reads it.
    Layout,
    /// The reports never come within reach of the ticks.
    Misplaced,
    /// The program takes more of the CPU than it may.
    Busy,
}

impl From<child_program::Error> for Error {
    fn from(error: child_program::Error) -> Self {
        Self::Program(error)
    }
}

impl ExternalTraffic {
    /// Opens the program's pipes and takes room for reports of `rows_max` processes once, here.
    pub fn open(rows_max: usize) -> Result<Self, Error> {
        Ok(Self::from_program(Box::new(native::open()?), rows_max))
    }

    #[must_use]
    pub fn from_program(program: Box<dyn PrintingProgram>, rows_max: usize) -> Self {
        Self {
            program,
            run: Run::Ended,
            reports: Reports::new(rows_max),
            taken: false,
            exits_known: false,
            reads: 0,
            restart_reads: RESTART_READS_MIN,
            run_taken: false,
            work_reads: 0,
            work_cycles: 0,
            after_ns: None,
            silent_reads: 0,
            rest_reads: 0,
            failed: None,
            cpu_ns: Some(0),
        }
    }

    /// Whether the program is to be started, which no failure rests from.
    #[must_use]
    pub fn start_due(&self) -> bool {
        self.run == Run::Ended && self.rest_reads == 0
    }

    /// Starts the program where `start_due` says so, `START_DELAY` after the tick's coalitions.
    pub fn start(&mut self) -> Result<(), Error> {
        assert!(self.start_due());

        let pid = self.start_program().map_err(|error| self.fail(error))?;
        self.run = Run::Reporting(pid);
        self.reads = 0;
        self.run_taken = false;
        self.work_reads = 0;
        self.work_cycles = 0;
        self.after_ns = None;
        // Its first report says what each process did since it started, so the second counts.
        self.silent_reads = 1;
        Ok(())
    }

    fn start_program(&mut self) -> Result<i32, Error> {
        self.reports.discard(&mut *self.program)?;
        Ok(self.program.start()?)
    }

    /// The pid of the program while it reports.
    #[must_use]
    pub fn pid(&self) -> Option<i32> {
        match self.run {
            Run::Reporting(pid) => Some(pid),
            Run::Ended | Run::Stopping => None,
        }
    }

    /// Takes in what the program printed for a tick, waiting a little for a report that is late.
    /// What it says of the tick's second stays until `record`.
    pub fn read(&mut self, at: &ReadAt) -> Result<(), Error> {
        let read = match self.run {
            Run::Ended => {
                self.rest_reads = self.rest_reads.saturating_sub(1);
                Ok(false)
            }
            Run::Reporting(_) => self.read_reports(at),
            Run::Stopping => self.read_stopping(),
        };
        match read {
            Ok(taken) => {
                self.taken = taken;
                self.run_taken |= taken;
                if taken {
                    self.failed = None;
                }
                Ok(())
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Takes the one report that came since the tick before, and gives whether there was one.
    fn read_reports(&mut self, at: &ReadAt) -> Result<bool, Error> {
        let drained = self.drain(at)?;
        if let Some(status) = self.ended()? {
            return Err(Error::Ended(status));
        }

        self.reads = self.reads.saturating_add(1);
        let heavy = self.limit_work(at.used.as_ref())?;
        if drained.begun == 0 {
            self.silent_reads = self.silent_reads.saturating_add(1);
            if self.silent_reads >= SILENT_READS_MAX {
                return Err(Error::TimedOut);
            }
            return Ok(false);
        }

        // A report counts since the one before, which is a second only where that came by the
        // tick before this one.
        let follows = std::mem::take(&mut self.silent_reads) == 0;
        let one = follows && drained.begun == 1;
        let (taken, elsewhere) = if let Some(into_quarter_ns) = drained.into_quarter_ns {
            let after_ns = after_tick_ns(at.wall_ns, into_quarter_ns);
            let (whole, elsewhere) = self.place(after_ns, at.drained_ns);
            (one && whole, elsewhere)
        } else {
            // No process has a connection, so none moved anything whenever that was.
            self.exits_known = true;
            (one, false)
        };
        if elsewhere {
            if self.restart_reads == RESTART_READS_MAX && !self.run_taken {
                return Err(Error::Misplaced);
            }
            self.restart_reads = (self.restart_reads * 2).min(RESTART_READS_MAX);
        }
        if elsewhere || heavy {
            self.stop()?;
        }
        Ok(taken)
    }

    /// Takes in what came since the tick before, with the end of a report that began. Waits for
    /// one while none came and it may still be within reach.
    fn drain(&mut self, at: &ReadAt) -> Result<Drained, Error> {
        let reach = Duration::from_nanos(at.drained_ns.saturating_add_signed(*REACH_NS.end()));
        let reached_in = reach.saturating_sub(Duration::from_nanos(at.read_ns));
        let began = Instant::now();
        let mut drained = Drained::default();
        for _ in 0..WAITS_MAX {
            let printed = self
                .reports
                .drain(&mut *self.program, self.taken, &mut drained)?;
            let wait = if printed {
                QUIET_WAIT
            } else if drained.begun == 0 && began.elapsed() < reached_in {
                LATE_WAIT
            } else {
                return Ok(drained);
            };
            std::thread::sleep(wait);
        }
        Err(Error::TooLong)
    }

    /// Holds the program to its share of the CPU by what it `used`, and gives whether it is to be
    /// started anew for the memory it takes.
    fn limit_work(&mut self, used: Option<&Used>) -> Result<bool, Error> {
        let Some(used) = used else {
            return Ok(false);
        };
        if used.cycles.saturating_sub(self.work_cycles) > WORK_CYCLES_MAX {
            return Err(Error::Busy);
        }
        self.work_reads += 1;
        if self.work_reads == WORK_READS {
            self.work_reads = 0;
            self.work_cycles = used.cycles;
        }
        Ok(used.footprint_bytes > FOOTPRINT_BYTES_MAX)
    }

    /// Places a report that came `after_ns` after its tick, which drained its exits `drained_ns`
    /// after it was due. Gives whether it covers the tick's second, and whether the program is to
    /// be started anew for a place its reports keep to elsewhere.
    fn place(&mut self, after_ns: i64, drained_ns: u64) -> (bool, bool) {
        let late_ns = after_ns.saturating_sub_unsigned(drained_ns);
        self.exits_known = late_ns >= 0;
        let moved_ns =
            (self.after_ns.replace(after_ns)).map(|before_ns| before_ns.abs_diff(after_ns));
        let second = moved_ns.is_some_and(|moved_ns| moved_ns <= SPAN_ERROR_NS);
        let still = moved_ns.is_some_and(|moved_ns| moved_ns < STILL_NS);
        if PLACE_NS.contains(&late_ns) {
            self.restart_reads = RESTART_READS_MIN;
        }
        let elsewhere = still && !REACH_NS.contains(&late_ns) && self.reads > self.restart_reads;
        (second && after_ns.unsigned_abs() <= NEAR_NS, elsewhere)
    }

    /// Lets the next run start once the stopped program is gone, whatever it ended with.
    fn read_stopping(&mut self) -> Result<bool, Error> {
        self.ended()?;
        Ok(false)
    }

    fn stop(&mut self) -> Result<(), Error> {
        self.run = Run::Stopping;
        self.program.stop()?;
        Ok(())
    }

    /// The status the program ended with, none while it runs, counting what the run cost.
    fn ended(&mut self) -> Result<Option<i32>, Error> {
        let finished = self.program.ended().inspect_err(|_| {
            self.run = Run::Ended;
            self.cpu_ns = None;
        })?;
        let Some(finished) = finished else {
            return Ok(None);
        };
        self.run = Run::Ended;
        self.cpu_ns = self
            .cpu_ns
            .map(|cpu_ns| cpu_ns.saturating_add(finished.cpu_ns));
        Ok(Some(finished.status))
    }

    /// Stops a program that failed with `error` and has the next one wait, and gives the failure
    /// to tell, which is that of the stop where it fails too.
    fn fail(&mut self, error: Error) -> Error {
        self.taken = false;
        self.rest_reads = REST_READS;
        let stopped = if self.pid().is_some() {
            self.stop()
        } else {
            Ok(())
        };
        let failure = stopped.err().unwrap_or(error);
        self.failed = Some(failure);
        failure
    }

    /// Gives the processes of `second`, once its rows are filled, what they received and sent in
    /// it, and each coalition what those of its processes did that macOS refuses, whose pids
    /// `refused_of` gives. Without a report of the second they stay unknown.
    pub fn record<Pids: Iterator<Item = i32>>(
        &mut self,
        second: &mut Second,
        refused_of: impl Fn(u64) -> Pids,
    ) {
        self.taken &= second.tick.elapsed_ns.is_some();
        if self.taken && !self.exits_known {
            self.taken = self.doubt_exits(second);
        }
        if self.taken {
            self.reports.settle();
            self.record_coalitions(second, refused_of);
            self.record_processes(second);
            self.reports.keep_early();
        } else {
            self.reports.clear_rows();
        }
    }

    fn record_coalitions<Pids: Iterator<Item = i32>>(
        &mut self,
        second: &mut Second,
        refused_of: impl Fn(u64) -> Pids,
    ) {
        for coalition in &mut second.coalitions {
            let mut bytes = Some(Bytes::default());
            for pid in refused_of(coalition.coalition) {
                if let Some(row) = self.reports.row_of_pid(pid) {
                    row.refused = true;
                    bytes = bytes.zip(row.total()).map(|(sum, row)| sum.plus(row));
                }
            }
            match bytes {
                Some(bytes) => measure(&mut coalition.usage, COALITION_BYTES, bytes),
                None => withhold(&mut coalition.usage, COALITION_BYTES, Absence::ExitUnknown),
            }
        }
    }

    /// Leaves what the exited processes of `second` moved unknown, since they may have moved more
    /// after the report, and gives whether there was room to.
    fn doubt_exits(&mut self, second: &Second) -> bool {
        let mut exits = second
            .events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Exit(_)));
        exits.all(|exit| self.reports.doubt(exit.identity.pid))
    }

    fn record_processes(&mut self, second: &mut Second) {
        for index in 0..second.processes.len() {
            let process = &mut second.processes[index];
            let Some(row) = self.reports.row_of_pid(process.identity.pid) else {
                measure(&mut process.usage, PROCESS_BYTES, Bytes::default());
                continue;
            };
            if row.refused {
                // Its coalition has them, and a byte counts once.
                withhold(&mut process.usage, PROCESS_BYTES, Absence::Refused);
                continue;
            }
            let Some(other) = row.taken_by.replace(index) else {
                match row.total() {
                    Some(bytes) => measure(&mut process.usage, PROCESS_BYTES, bytes),
                    None => withhold(&mut process.usage, PROCESS_BYTES, Absence::ExitUnknown),
                }
                continue;
            };
            // The program names a process by its pid alone. Two rows have it where a process ran
            // another program in the second, or where macOS gave the pid of one that exited to
            // another.
            for index in [other, index] {
                let usage = &mut second.processes[index].usage;
                withhold(usage, PROCESS_BYTES, Absence::OtherCreation);
            }
        }
    }

    /// Settles what the program cost before the run report measures every child the collector
    /// waited for.
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.pid().is_some() {
            self.stop()?;
        }
        for _ in 0..child_program::DROP_WAITS_MAX {
            if self.run == Run::Ended {
                return Ok(());
            }
            std::thread::sleep(child_program::DROP_WAIT);
            self.ended()?;
        }
        Err(Error::TimedOut)
    }

    /// The CPU time of the runs that ended, none where one was lost.
    #[must_use]
    pub fn cpu_ns(&self) -> Option<u64> {
        self.cpu_ns
    }

    /// The last failure, none once a tick took a report after it.
    #[must_use]
    pub fn failed(&self) -> Option<Error> {
        self.failed
    }
}

/// How long after a tick due at `wall_ns` a report was taken that came `into_quarter_ns` into a
/// quarter of an hour, less than none where it came before the tick.
fn after_tick_ns(wall_ns: u64, into_quarter_ns: u64) -> i64 {
    const { assert!(QUARTER_NS < i64::MAX.cast_unsigned()) };
    assert!(into_quarter_ns < QUARTER_NS);

    let tick_into_quarter_ns = wall_ns.strict_rem(QUARTER_NS);
    let after_ns = into_quarter_ns.cast_signed() - tick_into_quarter_ns.cast_signed();
    // The nearer way around where a quarter ends between the two.
    let half_ns = QUARTER_NS.cast_signed() / 2;
    (after_ns + half_ns).rem_euclid(QUARTER_NS.cast_signed()) - half_ns
}

fn withhold<const READINGS: usize>(
    usage: &mut Usage<READINGS>,
    readings: [usize; 2],
    absence: Absence,
) {
    for reading in readings {
        usage.withhold(reading, absence);
    }
}

/// The most bytes a process moves in a second, over four times what a Mac's fastest port carries.
/// A count past it is the program's error, and a minute's sum has no room for many of them.
const BYTES_MAX: i64 = 1 << 36;

/// Puts `bytes` in the readings of `usage` at `readings`, received and sent.
fn measure<const READINGS: usize>(usage: &mut Usage<READINGS>, readings: [usize; 2], bytes: Bytes) {
    for (reading, bytes) in readings.into_iter().zip([bytes.received, bytes.sent]) {
        match i64::try_from(bytes) {
            Ok(bytes) if bytes <= BYTES_MAX => usage.measure(reading, bytes),
            _ => usage.withhold(reading, Absence::Overflow),
        }
    }
}
