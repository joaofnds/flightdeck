//! What a run of the collector cost and counted, as it reports it over a span of its ticks, and
//! the processes it missed over the whole run.
use std::ffi::{c_char, c_int, c_void};
use std::io::{self, Write};
use std::time::Duration;

use crate::clock::Timebase;
use crate::collector::Collector;
use crate::cost::{Cost, Meter, Snapshot, Source};
use crate::kernel::EINTR;
use crate::processes::{self, Unreadable, Usage};
use crate::tracker::{Counts, Event, Noticed};
use crate::u64_from_usize;

#[cfg(test)]
mod tests;

/// The share of a core the recording may take, which a report weighs its cost against.
const BUDGET_SHARE_OF_A_CORE: f64 = 0.05;
/// The signals a marker child's wait outlasts before the wait gives up.
const MARKER_WAIT_INTERRUPTS_MAX: usize = 8;

// <spawn.h> and <sys/wait.h> of the macOS 27.2 SDK.
unsafe extern "C" {
    fn posix_spawn(
        pid: *mut i32,
        path: *const c_char,
        file_actions: *const *mut c_void,
        attributes: *const *mut c_void,
        arguments: *const *const c_char,
        environment: *const *const c_char,
    ) -> c_int;
    fn waitpid(pid: i32, status: *mut c_int, options: c_int) -> i32;
}

/// Writes what starting the run cost.
pub fn report_start(out: &mut impl Write, meter: &Meter, timebase: Timebase) -> io::Result<()> {
    let snapshot = Snapshot::take(meter, timebase)?;
    writeln!(
        out,
        "started in {:.1} ms of CPU",
        milliseconds(Duration::from_nanos(snapshot.cpu_ns()))
    )
}

/// The ticks from `first_tick` on that a report covers, and what they counted.
pub struct Span {
    start: Mark,
    first_tick: u64,
    tally: Tally,
}

impl Span {
    #[must_use]
    pub fn begin(start: Mark, first_tick: u64) -> Self {
        assert!(first_tick > 0);

        Self {
            start,
            first_tick,
            tally: Tally::default(),
        }
    }

    /// The tick after the span's last, since a span runs or slips each of its ticks.
    #[must_use]
    pub fn following(&self) -> u64 {
        self.first_tick + self.tally.ticks + self.tally.slips
    }

    /// Counts a tick that ran `late` and was followed by `slips` ticks that never ran, with what
    /// `collector` read in it.
    pub fn add(&mut self, late: Duration, slips: u64, collector: &Collector) {
        self.tally.add(late, slips, collector);
    }

    /// The ticks the span ran.
    #[must_use]
    pub fn ticks(&self) -> u64 {
        self.tally.ticks
    }

    /// The span's first tick.
    #[must_use]
    pub fn first_tick(&self) -> u64 {
        self.first_tick
    }

    /// The ticks of the span that slipped and never ran.
    #[must_use]
    pub fn slips(&self) -> u64 {
        self.tally.slips
    }

    /// How late past their deadlines the span's ticks began, in all.
    #[must_use]
    pub fn late_total(&self) -> Duration {
        self.tally.late_total
    }

    /// The processes the span's ticks saw start.
    #[must_use]
    pub fn starts(&self) -> u64 {
        self.tally.starts
    }

    /// What the run spent from the span's start to `end`.
    pub fn cost_until(&self, end: &Mark) -> io::Result<Cost> {
        end.snapshot.cost_since(&self.start.snapshot)
    }

    /// Writes what the span's ticks, `first_tick` to `last_tick`, cost and counted, with
    /// `end` taken after its last tick, giving the cost of each of the run's `sources`.
    pub fn report(
        &self,
        out: &mut impl Write,
        label: &str,
        last_tick: u64,
        end: &Mark,
        sources: &[Source],
    ) -> io::Result<()> {
        assert!(!label.is_empty());
        assert!(last_tick >= self.first_tick);
        // A slipped tick is in the span but never ran.
        assert!(self.tally.ticks <= last_tick - self.first_tick + 1);

        let cost = end.snapshot.cost_since(&self.start.snapshot)?;
        let counts = end.counts.since(&self.start.counts);
        let late_average = self.tally.late_average()?;

        write!(out, "{label} {}-{last_tick}: ", self.first_tick)?;
        report_cost(out, &cost, &self.tally, late_average)?;
        report_sources(out, &cost, sources)?;
        report_counts(out, &self.tally, &counts)
    }
}

/// What the run had spent and counted at one moment.
#[derive(Clone, Copy)]
pub struct Mark {
    snapshot: Snapshot,
    counts: Counts,
}

impl Mark {
    pub fn take(meter: &Meter, timebase: Timebase, collector: &Collector) -> io::Result<Self> {
        Ok(Self {
            snapshot: Snapshot::take(meter, timebase)?,
            counts: collector.tracker.counts(),
        })
    }
}

/// What a span's ticks counted.
#[derive(Default)]
struct Tally {
    ticks: u64,
    slips: u64,
    late_total: Duration,
    late_max: Duration,
    starts: u64,
    execs: u64,
    seen_exiting: Exits,
    found_exited: Exits,
    processes_read: u64,
    processes_refused: u32,
    processes_gone: u32,
    coalitions: u64,
    interfaces: u64,
    cpus: u64,
}

impl Tally {
    /// Counts a tick that ran `late` and was followed by `slips` ticks that never ran, with what
    /// `collector` read in it.
    fn add(&mut self, late: Duration, slips: u64, collector: &Collector) {
        self.ticks += 1;
        self.slips += slips;
        self.late_total += late;
        self.late_max = self.late_max.max(late);
        assert!(self.late_max <= self.late_total);

        let events_counted = self.events_counted();
        for event in collector.events() {
            match event {
                Event::Start { .. } => self.starts += 1,
                Event::Exec { .. } => self.execs += 1,
                Event::Exit {
                    last,
                    noticed: Noticed::OnExit,
                    ..
                } => self.seen_exiting.add(last),
                Event::Exit {
                    last,
                    noticed: Noticed::AlreadyExited,
                    ..
                } => self.found_exited.add(last),
            }
        }
        // Each event counts in exactly one of the counts.
        assert_eq!(
            events_counted + u64_from_usize(collector.events().len()),
            self.events_counted()
        );

        self.processes_read = u64_from_usize(collector.processes.readings.len());
        self.processes_refused = collector.processes.refused;
        self.processes_gone = collector.processes.gone;
        self.coalitions = u64_from_usize(collector.coalitions.readings.len());
        self.interfaces = u64_from_usize(collector.interfaces.readings().len());
        self.cpus = u64_from_usize(collector.machine.cpus().len());
    }

    /// The events the tally has counted, in all of its counts of them.
    fn events_counted(&self) -> u64 {
        let exits = self.seen_exiting.count() + self.found_exited.count();
        self.starts + self.execs + exits
    }

    /// The lateness of the average tick the tally counts, floored to the nanosecond, or an
    /// error where the ticks are more than a u32 holds, which `Duration` divides by.
    fn late_average(&self) -> io::Result<Duration> {
        // A span reports only after a tick has added to its tally.
        assert!(self.ticks > 0);

        let Ok(divisor) = u32::try_from(self.ticks) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "a span of {} ticks, past the {} a lateness averages over",
                    self.ticks,
                    u32::MAX
                ),
            ));
        };

        let late_average = self.late_total / divisor;
        assert!(late_average <= self.late_total);
        // The average tick is no later than the latest.
        assert!(late_average <= self.late_max);
        Ok(late_average)
    }
}

/// The exits a span counted, by whether their last usage was read.
#[derive(Default)]
struct Exits {
    read: u64,
    refused: u64,
    gone: u64,
}

impl Exits {
    /// The exits counted, each in exactly one of the three.
    fn count(&self) -> u64 {
        self.read + self.refused + self.gone
    }

    fn add(&mut self, last: &Result<Usage, Unreadable>) {
        let total = self.count();

        match last {
            Ok(_) => self.read += 1,
            Err(Unreadable::Refused) => self.refused += 1,
            Err(Unreadable::Gone) => self.gone += 1,
        }

        // Each exit counts in exactly one of the three.
        assert_eq!(total + 1, self.count());
    }
}

impl std::fmt::Display for Exits {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} ({} read, {} refused, {} gone)",
            self.count(),
            self.read,
            self.refused,
            self.gone
        )
    }
}

fn report_cost(
    out: &mut impl Write,
    cost: &Cost,
    tally: &Tally,
    late_average: Duration,
) -> io::Result<()> {
    // A span reports after its first tick. The average tick is no later than the latest, and
    // the latest no later than all of the span's ticks together.
    assert!(tally.ticks > 0);
    assert!(late_average <= tally.late_max);
    assert!(tally.late_max <= tally.late_total);

    let share = cost.share_of_a_core();
    write!(
        out,
        "collector CPU {:.2}% of a core, {:.0}% of the combined budget, {:.2} mW, ",
        share * 100.0,
        share / BUDGET_SHARE_OF_A_CORE * 100.0,
        cost.milliwatts(),
    )?;
    match cost.share_on_super_cores() {
        Some(super_share) => write!(
            out,
            "{:.0}% of instructions on Super cores",
            super_share * 100.0
        )?,
        None => write!(out, "no instructions run")?,
    }
    writeln!(
        out,
        "; ticks late {:.1} ms on average, {:.1} ms at most, {} slips",
        milliseconds(late_average),
        milliseconds(tally.late_max),
        tally.slips,
    )
}

fn report_sources(out: &mut impl Write, cost: &Cost, sources: &[Source]) -> io::Result<()> {
    write!(out, "  ms of CPU a second: ")?;
    for &source in sources {
        write!(out, "{} {:.2}, ", source.name(), cost.ms_per_second(source))?;
    }
    writeln!(out, "unattributed {:.2}", cost.unattributed_ms_per_second())
}

fn report_counts(out: &mut impl Write, tally: &Tally, counts: &Counts) -> io::Result<()> {
    // A span reports after its first tick, whose read these counts hold.
    assert!(tally.ticks > 0);

    writeln!(
        out,
        "  last tick read {} processes ({} refused, {} gone), {} coalitions, {} CPUs, \
         {} interfaces; over these ticks {} forks, \
         {} rescans ({} leading, {} trailing, {} listing), \
         {} starts ({} watches refused), {} execs, exits seen {}, found already exited {}; \
         {} starts, {} execs and {} exits dropped from a full event list",
        tally.processes_read,
        tally.processes_refused,
        tally.processes_gone,
        tally.coalitions,
        tally.cpus,
        tally.interfaces,
        counts.forks,
        counts.rescans(),
        counts.leading_rescans,
        counts.trailing_rescans,
        counts.listing_rescans,
        tally.starts,
        counts.refused_watches,
        tally.execs,
        tally.seen_exiting,
        tally.found_exited,
        counts.dropped_starts,
        counts.dropped_execs,
        counts.dropped_exits,
    )
}

/// Starts a child that exits at once and reaps it, giving its pid, which marks where the pids
/// stood, so the pids between two marks count the processes started between them. It
/// allocates nothing, since a run starts its last marker after startup.
pub fn marker_child() -> io::Result<i32> {
    let program = c"/usr/bin/true";
    let arguments = [program.as_ptr(), std::ptr::null()];
    let environment = [std::ptr::null()];
    let mut pid = 0;
    // SAFETY: the path and both lists are NUL-terminated and outlive the call, and
    // `posix_spawn` writes only the pid it is given.
    let spawned = unsafe {
        posix_spawn(
            &raw mut pid,
            program.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            arguments.as_ptr(),
            environment.as_ptr(),
        )
    };
    let pid = marker_child_spawned(spawned, pid)?;

    marker_child_reap(pid)?;
    Ok(pid)
}

/// The pid of the marker child `posix_spawn` gave `spawned` and `pid` for, or its error, or an
/// error where it gave no pid.
fn marker_child_spawned(spawned: c_int, pid: i32) -> io::Result<i32> {
    if spawned != 0 {
        return Err(io::Error::from_raw_os_error(spawned));
    }
    if pid > 0 {
        Ok(pid)
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

/// Reaps the marker child `pid`, waiting for it again where a signal interrupts the wait.
fn marker_child_reap(pid: i32) -> io::Result<()> {
    for _interruption in 0..MARKER_WAIT_INTERRUPTS_MAX {
        let mut status = 0;
        // SAFETY: `waitpid` writes only the status it is given.
        let reaped = unsafe { waitpid(pid, &raw mut status, 0) };
        if reaped == pid {
            return Ok(());
        }
        if reaped != -1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(EINTR) {
            return Err(error);
        }
    }
    Err(io::ErrorKind::Interrupted.into())
}

/// The pids of `listing`, the first scan's, in increasing order, each once, where a listing
/// comes in no set order and may hold a pid twice.
#[must_use]
pub fn live_at_first_scan(listing: &[i32]) -> Vec<i32> {
    let mut live_at_first_scan = listing.to_vec();
    live_at_first_scan.sort_unstable();
    live_at_first_scan.dedup();
    live_at_first_scan
}

/// The starts among `events`, those of the warm-up tick, which no span counts.
#[must_use]
pub fn warm_up_starts(events: &[Event]) -> u64 {
    let mut starts = 0;
    for event in events {
        if matches!(event, Event::Start { .. }) {
            starts += 1;
        }
    }

    assert!(starts <= u64_from_usize(events.len()));
    starts
}

/// The pids of the children spawned before the first scan and after the last tick, which
/// bound the pids of the processes that started over the run.
pub struct Markers {
    pub first: i32,
    pub last: i32,
}

impl Markers {
    /// The processes that started between the marker children, less those live at the first
    /// scan, or `None` where the pids may have wrapped. `live_at_first_scan` holds each pid once,
    /// in increasing order.
    #[must_use]
    pub fn processes_started(&self, live_at_first_scan: &[i32], forks_counted: u64) -> Option<u64> {
        for listed in live_at_first_scan.windows(2) {
            assert!(
                listed[0] < listed[1],
                "the first scan's pids are listed in increasing order, each once"
            );
        }

        if self.last <= self.first {
            // The pids wrapped between the marks.
            return None;
        }
        if forks_counted >= processes_started_pid_lap() {
            // The pids may have wrapped past the first mark again.
            return None;
        }

        let between = u64::from((self.last - self.first - 1).cast_unsigned());
        let mut live_between = 0;
        for pid in live_at_first_scan {
            if (self.first + 1..self.last).contains(pid) {
                live_between += 1;
            }
        }
        // Each pid counted is a distinct one between the marks, and one of the listing's.
        assert!(live_between <= between);
        assert!(live_between <= u64_from_usize(live_at_first_scan.len()));
        Some(between - live_between)
    }
}

/// The pids macOS gives out before it wraps to low pids again.
fn processes_started_pid_lap() -> u64 {
    const { assert!(processes::PID_MAX > 0) };

    u64::from(processes::PID_MAX.cast_unsigned())
}

/// The processes that started over a run, as the run's report counts them.
struct Starts {
    /// The processes started over the run, or `None` where pids may have wrapped.
    started: Option<u64>,
    /// The starts an event reported.
    found: u64,
    /// The starts dropped from a full event list, which no event reported.
    dropped: u64,
}

impl Starts {
    /// The processes started that no event reported, or `None` where the run gives no count
    /// of the processes started or found more than it counted.
    fn missed(&self) -> Option<u64> {
        self.started
            .and_then(|started| started.checked_sub(self.found))
    }
}

/// Writes how many processes started between the `markers`, less those `live_at_first_scan`,
/// and how many of them the run did not find, where it `found` the starts of that many, with
/// `end` taken after its last tick.
pub fn report_missed(
    out: &mut impl Write,
    markers: &io::Result<Markers>,
    live_at_first_scan: &[i32],
    found: u64,
    end: &Mark,
) -> io::Result<()> {
    match markers {
        Ok(markers) => report_missed_starts(
            out,
            &Starts {
                started: markers.processes_started(live_at_first_scan, end.counts.forks),
                found,
                dropped: end.counts.dropped_starts,
            },
        ),
        Err(error) => writeln!(
            out,
            "  processes missed are not counted, a marker child failed: {error}"
        ),
    }
}

/// Writes how many processes started over the run and how many of them no event reported,
/// which holds the starts dropped from a full event list.
fn report_missed_starts(out: &mut impl Write, starts: &Starts) -> io::Result<()> {
    let &Starts {
        started,
        found,
        dropped,
    } = starts;

    match (started, starts.missed()) {
        (Some(started), Some(missed)) => {
            assert!(missed <= started);
            assert!(found <= started);
            writeln!(
                out,
                "  processes started over the run {started}, found {found}, missed {missed}, \
             {dropped} of them dropped from a full event list"
            )
        }
        _ => writeln!(
            out,
            "  pids may have wrapped over the run, so the processes missed are not counted"
        ),
    }
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}
