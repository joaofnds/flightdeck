//! The collector's files mode:
//! `collector --files PATH [--seconds N] [--until-input-ends]` records into the recording
//! at `PATH`. Either `--trial-exit-cpu` or `--trial-network` requires a fresh private
//! recording named `files`. Each adds only the evidence it names.
//! With incident-probe, `--trial-events` records exit evidence and moves the
//! event list into a separate private journal in a fresh recording.
//! The acquisition thread appends each tick's second to the open file, and a seal thread passes
//! once a minute. The app passes `--files` where its launch is given `--files`.
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use collector::clock::ObservationTimes;
use collector::clock::{self, Timebase};
use collector::collector::Collector;
use collector::cost::{Cost, Meter, Source};
use collector::diagnostics;
use collector::files::{SecondFill, facts_encode_of, told};
use collector::footprints::Footprints;
use collector::identity::ProgramReference;
use collector::network::Network;
use collector::processes;
use collector::recording::retention_reading as reading;
use collector::run_report::{self, Mark, MarkerChild, Markers, Span};
use collector::schedule::Schedule;
use collector::smc::RenewalWatch;
use collector::tracker::EVENTS_PER_TICK_MAX;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::build_process::Pace;
#[cfg(feature = "incident-probe")]
use recording_files::directory::Directory;
use recording_files::lifecycle::{
    Appender, AppenderStart, BUILD_DEADLINE, BuilderOfAnotherBuild, ChildBuild, Failure, Outcome,
    PASS_PERIOD_SECONDS, RECORDING_PATH_BYTES_MAX, Recording, Run, Sealer, Shared, StartRefusal,
    no_steps,
};
use recording_files::second::Second;

use crate::stop;
use alignment::Alignment;
use seal_clock::SealClock;

mod alignment;
#[cfg(feature = "incident-probe")]
mod benchmark;
mod checkpoint;
mod deadline;
#[cfg(feature = "process-history")]
mod descriptors;
mod progress;
mod seal_clock;

#[cfg(any(test, feature = "incident-probe"))]
mod incident;

#[cfg(test)]
mod tests;

const TICK_PERIOD_NS: u64 = 1_000_000_000;
/// How often the seal thread passes, from the start of one pass to the start of the next, and
/// how often it looks whether the run has stopped.
const PASS_PERIOD: Duration = Duration::from_secs(PASS_PERIOD_SECONDS);
const STOP_LOOK: Duration = Duration::from_millis(200);
/// The share of one core at full speed the builder may use, in millionths: about 120 ms in a
/// minute, beside a recorder that may use 3 s with it.
const BUILD_CPU_PPM: u32 = 2_000;
/// The share of one core the seals of a pass may use while they rest, in millionths. A minute's
/// seal takes 22 to 74 ms of CPU, more than a second with a burst of new processes has left.
const SEAL_CPU_PPM: u32 = 2_000;

/// Records into the recording `options` names for its ticks, or until a stop is requested or,
/// where it asks, the standard input ends.
pub fn run(options: &FilesOptions) -> io::Result<()> {
    let _stop = stop::Stop::install()?;
    if options.until_input_ends {
        #[cfg(feature = "incident-probe")]
        let watch = {
            let controlled = options.controlled_replay();
            move || input_watch(controlled)
        };
        #[cfg(not(feature = "incident-probe"))]
        let watch = input_watch;
        std::thread::Builder::new()
            .name("input".to_owned())
            .spawn(watch)?;
    }
    #[cfg(feature = "incident-probe")]
    if let Some(request) = options.descriptors.filter(|request| request.trial()) {
        return request.run(&options.path, |root, active| {
            record(options, Some((request, root, active)))
        });
    }
    record(
        options,
        #[cfg(feature = "incident-probe")]
        None,
    )
}

fn record(
    options: &FilesOptions,
    #[cfg(feature = "incident-probe")] trial: Option<(descriptors::Request, &Directory, &mut bool)>,
) -> io::Result<()> {
    let timebase = Timebase::read()?;
    let started = run_start(options, timebase, run_builder)?;
    #[cfg(feature = "process-history")]
    let mut started = started;
    #[cfg(feature = "incident-probe")]
    let active = if let Some((request, root, active)) = trial {
        let run = started.appender.position(0);
        started.acquisition.descriptors =
            Some(request.start(root, &options.path, run, timebase)?);
        Some(active)
    } else {
        None
    };
    #[cfg(feature = "process-history")]
    if let Some(request) = options.descriptors.filter(|request| !request.trial()) {
        let run = started.appender.position(0);
        let root = started.recording.event_directory();
        // Like the seal thread, the handoff thread must exist before we
        // report a successful start. The supervisor can retry a failed start.
        // The helper itself starts and recovers independently on that thread.
        let capture = request.start(
            root,
            &options.path,
            run,
            #[cfg(feature = "incident-probe")]
            timebase,
        )?;
        started.acquisition.descriptors = Some(capture);
    }
    #[cfg(feature = "incident-probe")]
    if let Some(workload) = options.benchmark {
        let worker = started
            .acquisition
            .descriptors
            .as_ref()
            .ok_or(io::ErrorKind::NotFound)?;
        started.acquisition.benchmark = Some(benchmark::Trial::start(
            &mut started.collector,
            started.recording.trial_directory(),
            workload,
            worker.worker_pid()?,
        )?);
    }
    record_started(
        started,
        timebase,
        #[cfg(feature = "incident-probe")]
        active,
    )
}

fn record_started(
    started: Started,
    timebase: Timebase,
    #[cfg(feature = "incident-probe")] active: Option<&mut bool>,
) -> io::Result<()> {
    let mut out = diagnostics::diagnostic_group();
    let Started {
        recording,
        first_marker,
        mut collector,
        live_at_first_scan,
        sealer,
        unsaved_told,
        mut appender,
        mut acquisition,
    } = started;
    let sealing = Arc::new(AtomicBool::new(true));
    let seals = Arc::clone(&acquisition.reporter.seals);
    let seal_thread = run_seal_thread(sealer, timebase, unsaved_told, &sealing, seals)?;
    let checkpoints = checkpoint::Checkpoints::start(&appender, timebase, recording.startup_sync());
    let recorded = checkpoints.and_then(|checkpoints| {
        #[cfg(feature = "incident-probe")]
        if let Some(active) = active {
            *active = true;
        }
        let run = acquisition.record(
            &mut collector,
            &mut appender,
            &recording,
            &checkpoints,
            &sealing,
            |_| stop::Stop::requested(),
        );
        // The tracker follows no process once the ticks end. Bound the processes the report
        // counts before waiting for a checkpoint or sealing the run's last file.
        let stopped = collector.stop_following();
        let last = run_report::marker_child();
        let meter = checkpoints
            .finish(&mut acquisition.reporter.checkpoint)
            .inspect_err(|_| acquisition.reporter.checkpoint_failed())?;
        run.and(stopped).map(|()| (meter, last))
    });
    let recorded = acquisition.finish_writers(&mut appender).and(recorded);
    acquisition.append_times.report(timebase);
    let (passes, sealing_meter) = seal_thread
        .join()
        .map_err(|_| io::Error::other("the seal thread panicked"))?;
    // A seal thread that ended ends the acquisition too, so its reason comes first.
    acquisition.reporter.publish();
    let (checkpoint_meter, last_marker) = passes.and(recorded)?;
    acquisition.meter.absorb(&checkpoint_meter)?;
    acquisition.meter.absorb(&sealing_meter)?;
    let marks = Marks {
        first: first_marker,
        last: last_marker,
        live_at_first_scan: &live_at_first_scan,
    };
    finish_programs(&mut collector);
    acquisition.report(&mut *out, &collector, timebase, marks)?;
    out.submit();
    #[cfg(any(test, feature = "incident-probe"))]
    if let Some(probe) = acquisition.probe {
        probe.report()?;
    }
    #[cfg(feature = "incident-probe")]
    if let Some(trial) = acquisition.benchmark {
        trial.finish(&collector)?;
    }
    Ok(())
}

/// Reap the listing and the program that reports external traffic before either report reads the
/// children's final CPU.
fn finish_programs(collector: &mut Collector) {
    if let Some(listing) = collector.footprints.as_mut() {
        if let Err(error) = listing.finish() {
            diagnostics::error(format_args!(
                "collector: ending footprint listing failed: {error:?}"
            ));
        }
    }
    if let Some(traffic) = collector.external_traffic.as_mut() {
        if let Err(error) = traffic.finish() {
            diagnostics::error(format_args!(
                "collector: ending external traffic reports failed: {error:?}"
            ));
        }
    }
}

/// What a run holds from its start to its end. Its buffers are all allocated as it starts, so
/// what they reserve bounds the process's memory (docs/coding-style.md, Memory).
struct Started {
    recording: Arc<Recording>,
    first_marker: io::Result<i32>,
    collector: Collector,
    live_at_first_scan: Vec<i32>,
    sealer: Sealer<ChildBuild>,
    unsaved_told: bool,
    appender: Appender,
    acquisition: Acquisition,
}

/// Starts the collector with what a run of `isolation` reads. An ordinary one keeps the journal
/// and what every process sent and received.
fn start_tracker(
    timebase: Timebase,
    isolation: Isolation,
    events: Events,
) -> io::Result<(
    Collector,
    Vec<i32>,
    Option<collector::tracker::stream::Blocks>,
)> {
    let ordinary = matches!(isolation, Isolation::Ordinary);
    if !ordinary && events != Events::Journal {
        let (collector, listing) = Collector::new_with_identity(timebase)?;
        return Ok((collector, listing, None));
    }
    let (capture, blocks) = collector::tracker::stream::journal();
    let (mut collector, listing) = Collector::new_with_event_stream(timebase, capture)?;
    if ordinary {
        collector.report_external_traffic();
    }
    Ok((collector, listing, Some(blocks)))
}

/// Opens the recording, a fresh private one where a trial flag asks or the incident
/// probe watches, and allocates what the run records with, its builder of hour and day files from
/// `builder`.
fn run_start(
    options: &FilesOptions,
    timebase: Timebase,
    builder: impl FnOnce(&Path) -> io::Result<ChildBuild>,
) -> io::Result<Started> {
    #[cfg(any(test, feature = "incident-probe"))]
    let probe = incident::Probe::configured();
    #[cfg(any(test, feature = "incident-probe"))]
    let probe_configured = probe.is_some();
    #[cfg(not(any(test, feature = "incident-probe")))]
    let probe_configured = false;
    let path = options.path.as_path();
    let isolation = options.isolation(probe_configured);
    let recording = options.open_recording(isolation).map_err(recording_error)?;
    let first_marker = run_report::marker_child().map(|marker| marker.pid);
    let mut meter = Meter::default();
    let recording = Arc::new(recording);
    let (mut collector, first_listing, blocks) =
        start_tracker(timebase, isolation, options.events)?;
    let live_at_first_scan = run_report::live_at_first_scan(first_listing);
    collector.read_system(&mut meter)?;
    let mut facts = vec![0; FACTS_BYTES_MAX];
    let facts_length = facts_encode_of(&collector, &mut facts);
    let now = reading(timebase)?;
    let run = Run {
        identity: run_identity()?,
        boot: now.boot,
        shared: Shared::new(),
    };
    let builder = builder(path)?;
    let mut sealer = Sealer::prepare(&recording, run.clone(), builder, &now, &mut no_steps)
        .map_err(start_error)?
        .paced(Pace::new(
            Box::new(SealClock::new(Arc::clone(&run.shared))),
            SEAL_CPU_PPM,
        ));
    let mut unsaved_told = false;
    sealer_reported(&mut sealer, &mut unsaved_told);
    let start = AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts: &facts[..facts_length],
    };
    let appender = Appender::new(&recording, run.clone(), &start)?;
    let pid = processes::own_pid()?;
    let acquisition = Acquisition::new(&collector, meter, pid, isolation, options.seconds);
    let ordinary = matches!(isolation, Isolation::Ordinary).then_some(run.shared);
    let acquisition = acquisition.with_events(blocks, &recording, &start, &collector, ordinary)?;
    acquisition
        .reporter
        .seals
        .lock()
        .map_err(|_| io::ErrorKind::Other)?
        .observe(&sealer, now.continuous_ns);
    #[cfg(any(test, feature = "incident-probe"))]
    let acquisition = acquisition.with_probe(probe);
    Ok(Started {
        recording,
        first_marker,
        collector,
        live_at_first_scan,
        sealer,
        unsaved_told,
        appender,
        acquisition,
    })
}

fn recording_error(refusal: StartRefusal) -> io::Error {
    match refusal {
        StartRefusal::Io(error) => error,
        other => io::Error::other(other.to_string()),
    }
}

/// Ordinary recordings include process network counters. Trials select their own sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Isolation {
    Ordinary,
    Trial { exit_cpu: bool, network: bool },
}

impl Isolation {
    fn of(trial_exit_cpu: bool, probe_configured: bool, network: bool) -> Self {
        let exit_cpu = trial_exit_cpu || probe_configured;
        if exit_cpu || network {
            Self::Trial { exit_cpu, network }
        } else {
            Self::Ordinary
        }
    }
}

/// Opens the recording at `path` as `isolation` asks: a trial makes a fresh private directory
/// named `files`, and refuses any other.
fn recording_open(path: &Path, isolation: Isolation) -> Result<Recording, StartRefusal> {
    match isolation {
        Isolation::Ordinary => Recording::open(path),
        Isolation::Trial { .. } => Recording::create_trial(path),
    }
}

/// The marker children the run started before its first scan and after its last tick, and the
/// pids that scan found live, which bound the processes the report counts as started over the
/// run.
struct Marks<'live> {
    first: io::Result<i32>,
    last: io::Result<MarkerChild>,
    live_at_first_scan: &'live [i32],
}

/// Starts the thread that passes `sealer` once a minute, carrying over any warning from startup.
/// It clears `sealing` when it ends and gives how its passes ended and the meter they used.
fn run_seal_thread(
    mut sealer: Sealer<ChildBuild>,
    timebase: Timebase,
    unsaved_told: bool,
    sealing: &Arc<AtomicBool>,
    seals: Arc<Mutex<progress::Seals>>,
) -> io::Result<std::thread::JoinHandle<(io::Result<()>, Meter)>> {
    let sealing = Arc::clone(sealing);
    std::thread::Builder::new()
        .name("seal".to_owned())
        .spawn(move || {
            let _sealing = Sealing(&sealing);
            let mut meter = Meter::default();
            let passes = seal_loop(&mut sealer, timebase, unsaved_told, &mut meter, &seals);
            (passes, meter)
        })
}

/// Clears the flag it holds when the seal thread ends, by a return or a panic, so the
/// acquisition stops rather than append with no seal, build or retention behind it.
struct Sealing<'flag>(&'flag AtomicBool);

impl Drop for Sealing<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The builder of hour and day files, the helper `recording_build`, for the recording at `path`,
/// or the reason it cannot build, which the start reports, so a run never records with every
/// build failing. The messages of its errors are allocated as the start fails, ending the run,
/// which the memory rule allows.
fn run_builder(path: &Path) -> io::Result<ChildBuild> {
    if path.as_os_str().len() > RECORDING_PATH_BYTES_MAX {
        return Err(io::Error::other(format!(
            "the recording's path passes {RECORDING_PATH_BYTES_MAX} bytes"
        )));
    }
    let program = collector::helpers::helper("recording_build")?;
    let executable = std::fs::metadata(&program)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0);
    if !executable {
        diagnostics::error(format_args!(
            "collector: the builder program {} is missing",
            program.display()
        ));
        return Err(io::Error::other("the builder program is missing"));
    }
    ChildBuild::new(
        &program,
        collector::recording::BUILD,
        BUILD_CPU_PPM,
        BUILD_DEADLINE,
    )
}

// Only the controlled child trial sends a byte, once both permissions are active.
#[cfg(feature = "incident-probe")]
static REPLAY: AtomicBool = AtomicBool::new(false);

/// Read the supervisor pipe until it ends, then stop as a quit does, with SIGTERM, so the process
/// ends with the app however the app ends: the kernel closes the app's end of the pipe whether
/// the app quits, crashes or is killed. The thread is the process's for its life.
fn input_watch(#[cfg(feature = "incident-probe")] mut controlled: bool) {
    // <signal.h> of the macOS 27.2 SDK.
    const SIGTERM: i32 = 15;
    unsafe extern "C" {
        fn getpid() -> i32;
        fn kill(pid: i32, signal: i32) -> i32;
    }
    let mut ignored = [0_u8; 64];
    // SAFETY: descriptor 0 stays open for the process's life, and the `ManuallyDrop` never
    // closes it.
    let mut input = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
    for _read in 0..u64::MAX {
        match io::Read::read(&mut *input, &mut ignored) {
            Ok(0) => break,
            #[cfg(feature = "incident-probe")]
            Ok(1) if controlled && ignored[0] == b'B' => {
                controlled = false;
                REPLAY.store(true, Ordering::Relaxed);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                diagnostics::error(format_args!("collector: reading the app's input: {error}"));
                break;
            }
        }
    }
    diagnostics::error(format_args!(
        "collector: the app's input ended, so the run stops"
    ));
    // SAFETY: the process signals itself, and its stop handler is installed before this thread
    // starts.
    if unsafe { kill(getpid(), SIGTERM) } != 0 {
        diagnostics::error(format_args!(
            "collector: stopping at the end of the app's input failed with {}",
            io::Error::last_os_error()
        ));
    }
}

/// What the acquisition thread keeps from tick to tick.
struct Acquisition {
    #[cfg(feature = "incident-probe")]
    benchmark: Option<benchmark::Trial>,
    #[cfg(any(test, feature = "incident-probe"))]
    probe: Option<incident::Probe>,
    events: Option<collector::files::events::Writer>,
    #[cfg(feature = "process-history")]
    descriptors: Option<Box<descriptors::Capture>>,
    reporter: progress::Reporter,
    append_times: progress::AppendTimes,
    fill: SecondFill,
    network: Option<Network>,
    second: Second,
    meter: Meter,
    /// The ticks the run's report covers, from the one after the first, or `None` before the
    /// first tick ends.
    whole: Option<Span>,
    /// The starts the first tick found, which no span counts.
    warm_up_starts: u64,
    /// The CPU time of the children the process had waited for as the report's span began,
    /// which only this mode reads, since only it starts builders.
    children_start_ns: u64,
    /// The part of it that listed footprints.
    listings_start_ns: u64,
    /// The part of it that reported external traffic, none where that is unknown.
    traffic_start_ns: Option<u64>,
    /// A fixed run stops following at this tick's drain, before its final append.
    seconds: Option<u64>,
    /// The last tick that ran.
    last_tick: u64,
    /// Only a new part can release the previous file's program slots.
    part_last: Option<u32>,
}

/// The tick read and the first deadline after it.
#[derive(Clone, Copy)]
struct TickDue {
    tick: u64,
    next_deadline: u64,
}

/// The tick recorded and the first tick still ahead after appending.
struct TickRecorded {
    tick: u64,
    following: u64,
}

impl Acquisition {
    /// The acquisition of `collector`, whose start charged `meter`, in the process
    /// `recording_pid`, into a recording opened as `isolation` asks.
    /// Only a fresh private trial records lifetime CPU counters at exit.
    fn new(
        collector: &Collector,
        meter: Meter,
        recording_pid: i32,
        isolation: Isolation,
        seconds: Option<u64>,
    ) -> Self {
        let mut fill = SecondFill::new(collector, recording_pid);
        if let Isolation::Trial { exit_cpu: true, .. } = isolation {
            fill.enable_exit_evidence();
        }
        Self {
            reporter: progress::Reporter::new(),
            append_times: progress::AppendTimes::default(),
            fill,
            network: matches!(
                isolation,
                Isolation::Ordinary | Isolation::Trial { network: true, .. }
            )
            .then(Network::new),
            #[cfg(any(test, feature = "incident-probe"))]
            probe: None,
            events: None,
            #[cfg(feature = "process-history")]
            descriptors: None,
            #[cfg(feature = "incident-probe")]
            benchmark: None,
            second: Second::new(),
            meter,
            whole: None,
            warm_up_starts: 0,
            children_start_ns: 0,
            listings_start_ns: 0,
            traffic_start_ns: Some(0),
            seconds,
            last_tick: 0,
            part_last: None,
        }
    }

    #[cfg(any(test, feature = "incident-probe"))]
    fn with_probe(mut self, probe: Option<incident::Probe>) -> Self {
        self.probe = probe;
        self
    }

    fn finish_writers(&mut self, appender: &mut Appender) -> io::Result<()> {
        let events = self
            .events
            .take()
            .map_or(Ok(()), collector::files::events::Writer::finish);
        // Let the sealer finish the ordinary files even if private storage stalls.
        appender.end();
        #[cfg(not(feature = "process-history"))]
        let descriptors = Ok(());
        #[cfg(feature = "process-history")]
        let descriptors = self
            .descriptors
            .take()
            .map_or(Ok(()), descriptors::Capture::finish);
        events.and(descriptors)
    }

    fn with_events(
        mut self,
        blocks: Option<collector::tracker::stream::Blocks>,
        recording: &Arc<Recording>,
        start: &AppenderStart<'_>,
        collector: &Collector,
        ordinary: Option<Arc<Shared>>,
    ) -> io::Result<Self> {
        if let Some(blocks) = blocks {
            self.events = Some(collector::files::events::Writer::start(
                recording, start, collector, blocks, ordinary,
            )?);
        }
        Ok(self)
    }

    /// Reads and appends a second each tick until `seconds` ticks, a stop, the end of the seal
    /// thread, which `sealing` says, or the removal of `recording`, which ends the run, since
    /// nothing it records would reach the app that reads the recording's path.
    fn record(
        &mut self,
        collector: &mut Collector,
        appender: &mut Appender,
        recording: &Recording,
        checkpoints: &checkpoint::Checkpoints,
        sealing: &AtomicBool,
        mut stop_after_append: impl FnMut(&mut Collector) -> bool,
    ) -> io::Result<()> {
        let timebase = checkpoints.timebase;
        let mut schedule = Schedule::starting_now(timebase.ticks(TICK_PERIOD_NS)?)?;
        let mut alignment = Alignment::new(timebase)?;
        let renewals = RenewalWatch::start(timebase)?;
        let mut tick = 1;
        for _step in 0..u64::MAX {
            let Some(recorded) = self.record_tick(
                collector,
                appender,
                &schedule,
                checkpoints,
                tick,
                clock::now,
            )?
            else {
                return Ok(());
            };
            if !sealing.load(Ordering::Acquire) {
                return Err(io::Error::other("the seal thread ended"));
            }
            if recording.removed()? {
                return Err(io::Error::other(
                    "the recording was removed or moved while it recorded",
                ));
            }
            if self.record_at_limit(recorded.tick) {
                let drained = collector.finish_when_drained()?;
                assert!(drained);
                return Ok(());
            }
            // A stop after the drain can find events for the next tick in hand. Join
            // first so no later write can extend shutdown by another tick.
            if stop_after_append(collector) && collector.finish_when_drained()? {
                return Ok(());
            }
            let times = collector::recording::observation_times(timebase)?;
            alignment.ease(&mut schedule, recorded.tick, renewals.take(), &times)?;
            if alignment.looks(&recorded, tick) {
                renewals.ask();
            }
            tick = recorded.following;
        }
        unreachable!("the collector ran past its tick bound");
    }

    fn record_at_limit(&self, tick: u64) -> bool {
        self.seconds.is_some_and(|seconds| tick >= seconds)
    }

    /// Waits for tick `requested` of `schedule` and records it, reading the clock through `now`,
    /// and gives what it recorded, or `None` where a stop ended the wait.
    fn record_tick(
        &mut self,
        collector: &mut Collector,
        appender: &mut Appender,
        schedule: &Schedule,
        checkpoints: &checkpoint::Checkpoints,
        requested: u64,
        now: impl FnMut() -> u64,
    ) -> io::Result<Option<TickRecorded>> {
        let timebase = checkpoints.timebase;
        let deadline = schedule.deadline(requested);
        if !self.record_wait(collector, deadline)? {
            return Ok(None);
        }
        let mut timing = deadline::Timing::start(now);
        let started_at = timing.start;
        let late = Duration::from_nanos(timebase.nanoseconds(started_at.saturating_sub(deadline))?);
        let tick = schedule.tick_read(requested, started_at);
        #[cfg(feature = "incident-probe")]
        if REPLAY.swap(false, Ordering::Relaxed) {
            collector.replay_history_burst()?;
        }
        #[cfg(feature = "incident-probe")]
        if let Some(target) = self
            .benchmark
            .as_ref()
            .and_then(|trial| trial.workload.target(tick))
        {
            collector.arm_history_burst(tick, target);
        }
        let due_ns = timebase.nanoseconds(schedule.deadline(tick))?;
        let times = self.record_read(collector, timebase, tick, due_ns)?;
        timing.read_end = (timing.now)();
        #[cfg(any(test, feature = "incident-probe"))]
        if let Some(probe) = &mut self.probe {
            probe.observe(tick, collector);
        }
        let due = TickDue {
            tick,
            next_deadline: schedule.deadline(tick.strict_add(1)),
        };
        self.record_append(collector, appender, checkpoints, due, &times, &mut timing)?;
        #[cfg(feature = "incident-probe")]
        if let Some(trial) = &mut self.benchmark {
            trial.submitted(collector, tick, times.wall_ns, self.network.as_ref())?;
        }
        #[cfg(any(test, feature = "incident-probe"))]
        if let Some(probe) = &mut self.probe {
            probe.converted(tick, self.fill.exit_cpu().iter().map(Into::into));
        }
        timing.end = (timing.now)();
        let following = schedule.first_ahead_of(timing.end).max(tick + 1);
        let recorded = TickRecorded { tick, following };
        if let Err(error) = timing.report(
            timebase,
            requested,
            &recorded,
            late,
            collector.read_times(),
            diagnostics::error,
        ) {
            diagnostics::error(format_args!(
                "collector: missed deadline requested={requested} tick={tick} \
                 following={following} timing failed: {error}"
            ));
        }
        self.record_count(collector, timebase, requested, late, following)?;
        self.last_tick = tick;
        Ok(Some(recorded))
    }

    /// Fills the tick due, read at `times`, into the second and appends it to the open file,
    /// charging the work to appending, and gives what appending did.
    fn record_append(
        &mut self,
        collector: &mut Collector,
        appender: &mut Appender,
        checkpoints: &checkpoint::Checkpoints,
        due: TickDue,
        times: &ObservationTimes,
        timing: &mut deadline::Timing<impl FnMut() -> u64>,
    ) -> io::Result<Outcome> {
        let checkpoint = checkpoints.sampled(times);
        timing.fill_start = (timing.now)();
        self.record_append_fill(collector, due.tick, times)?;
        timing.fill_end = (timing.now)();
        let tick = due.tick;
        let second = &mut self.second;
        let fill = &mut self.fill;
        let part_last = &mut self.part_last;

        self.meter.measure(Source::Appending, || {
            self.reporter.writing(
                tick,
                fill.lost_values(),
                collector.interfaces.failed(),
                checkpoint,
            )?;
            timing.append_start = (timing.now)();
            let (outcome, prepared) = match &mut self.events {
                Some(writer) => {
                    let (outcome, sweep) =
                        writer.append(collector, *part_last, second, appender)?;
                    (outcome, Some(sweep))
                }
                None => (appender.append_from(second, collector.programs()?), None),
            };
            timing.append_end = (timing.now)();
            self.append_times
                .observe(timing.append_start, timing.append_end, due.next_deadline);
            self.reporter.outcome(
                outcome,
                checkpoints.observe(appender, &second.tick, outcome),
            )?;
            if outcome == Outcome::Written {
                self.reporter.readings(second, collector.programs()?);
            }
            let position = appender.position(tick);
            assert_eq!(position.part.is_some(), outcome == Outcome::Written);
            fill.locate(position);
            #[cfg(feature = "process-history")]
            if let Some(scans) = &mut self.descriptors {
                let readings = &collector.processes.readings;
                scans.confirm(position, second, readings, &collector.identities);
            }
            let reclaim = position.part.is_some() && *part_last != position.part;
            if let (Some(writer), Some(prepared)) = (&mut self.events, prepared) {
                let start = (timing.now)();
                writer.submit(prepared, collector, position, second, fill, reclaim)?;
                timing.submit = Some((timing.now)() - start);
                *part_last = position.part;
                return Ok(outcome);
            }
            if reclaim {
                collector.reclaim_programs(second, fill)?;
                *part_last = position.part;
            }
            Ok(outcome)
        })
    }

    fn record_append_fill(
        &mut self,
        collector: &mut Collector,
        tick: u64,
        times: &ObservationTimes,
    ) -> io::Result<()> {
        let second = &mut self.second;
        self.meter.measure(Source::Appending, || {
            self.fill
                .fill(second, collector, tick, times, ProgramReference::number);
            Ok(())
        })?;
        if let Some(network) = &mut self.network {
            self.meter.measure(Source::Network, || {
                network.record(second);
                Ok(())
            })?;
        }
        self.meter.measure(Source::Network, || {
            collector.record_external_traffic(second);
            Ok(())
        })
    }

    /// Counts tick `tick`, which ran `late` and is followed by `following`, in the run's report,
    /// or, after the first tick, begins the report's span at `following`, since the first tick
    /// warms the collector up and no report counts it.
    fn record_count(
        &mut self,
        collector: &Collector,
        timebase: Timebase,
        tick: u64,
        late: Duration,
        following: u64,
    ) -> io::Result<()> {
        assert!(following > tick);

        if let Some(whole) = &mut self.whole {
            whole.add(late, following - tick - 1, collector);
            assert_eq!(following, whole.following());
        } else {
            self.warm_up_starts = run_report::warm_up_starts(collector.events());
            self.children_start_ns = processes::read_own_children_cpu_ns()?;
            self.listings_start_ns = collector.footprints_cpu_ns();
            self.traffic_start_ns = collector.external_traffic_cpu_ns();
            let start = Mark::take(&self.meter, timebase, collector)?;
            self.whole = Some(Span::begin(start, following));
        }
        Ok(())
    }

    /// Waits for the tick at `deadline`, and gives whether the wait ended at it rather than at a
    /// stop.
    fn record_wait(&mut self, collector: &mut Collector, deadline: u64) -> io::Result<bool> {
        let waited = collector.wait_until(deadline, EVENTS_PER_TICK_MAX, &mut self.meter);
        if record_stopped(&waited) {
            if collector.finish_when_drained()? {
                return Ok(false);
            }
            // The follower took a batch between the interrupted wait and the join.
            // With work in hand the tracker retries interrupts up to its usual bound.
            collector.wait_until(deadline, EVENTS_PER_TICK_MAX, &mut self.meter)?;
        } else {
            waited?;
        }
        Ok(true)
    }

    /// Reads the tick due at `due_ns` on the continuous clock, giving the clocks it was read at,
    /// with the wall time it was due at.
    fn record_read(
        &mut self,
        collector: &mut Collector,
        timebase: Timebase,
        tick: u64,
        due_ns: u64,
    ) -> io::Result<ObservationTimes> {
        let mut times = collector::recording::observation_times(timebase)?;
        times.wall_ns = wall_due(&times, due_ns);
        // A slow sweep can straddle a transfer. Sample the sockets at the tick's
        // clock, then match their numeric owners once the process rows exist.
        if let Some(network) = &mut self.network {
            self.meter.measure(Source::Network, || {
                network.read(tick);
                Ok(())
            })?;
        }
        collector.read_battery(times.continuous_ns, &mut self.meter)?;
        collector.read_disks(times.continuous_ns, &mut self.meter)?;
        collector.read_system(&mut self.meter)?;
        if self.record_at_limit(tick) || stop::Stop::requested() {
            collector.read_last(&mut self.meter)?;
        } else {
            collector.read(&mut self.meter)?;
            collector.read_footprints(timebase.nanoseconds(clock::now())?, &mut self.meter)?;
        }
        // As late as the tick allows, since a report that comes after this is of no use to it.
        collector.read_external_traffic(times.wall_ns, due_ns, &mut self.meter)?;
        collector.prepare_process_gpu();
        Ok(times)
    }

    /// Writes what the run cost and counted over the ticks after its first, and compares
    /// observed starts across all ticks with the estimate between markers.
    fn report(
        &self,
        out: &mut impl io::Write,
        collector: &Collector,
        timebase: Timebase,
        marks: Marks<'_>,
    ) -> io::Result<()> {
        let Some(whole) = &self.whole else {
            return writeln!(out, "whole run: no tick past the first to report");
        };

        let end = Mark::take(&self.meter, timebase, collector)?;
        let (last, last_cpu_ns) = match marks.last {
            Ok(marker) => (Ok(marker.pid), Some(marker.cpu_ns)),
            // A marker child that failed may have spent CPU the children's time holds.
            Err(error) => (Err(error), None),
        };
        let markers = Markers::of(marks.first, last);
        if whole.ticks() == 0 {
            writeln!(out, "whole run: no tick past the first to report")?;
            return run_report::report_starts(
                out,
                &markers,
                marks.live_at_first_scan,
                self.warm_up_starts,
                &end,
            );
        }
        let children_end_ns = processes::read_own_children_cpu_ns()?;
        whole.report(
            out,
            "whole run, ticks",
            self.last_tick,
            &end,
            if self.network.is_some() {
                &Source::ALL
            } else {
                &Source::OF_FILES
            },
        )?;
        run_report::report_starts(
            out,
            &markers,
            marks.live_at_first_scan,
            self.warm_up_starts + whole.starts(),
            &end,
        )?;
        let cost = whole.cost_until(&end)?;
        self.report_programs(out, &cost, collector, children_end_ns, last_cpu_ns)?;
        writeln!(
            out,
            "  disk written by this process {} bytes",
            cost.disk_written_bytes()
        )
    }

    /// Subtract the other programs and the last marker from all children to find the builders'
    /// share.
    fn report_programs(
        &self,
        out: &mut impl io::Write,
        cost: &Cost,
        collector: &Collector,
        children_end_ns: u64,
        last_cpu_ns: Option<u64>,
    ) -> io::Result<()> {
        let listings_settled = collector
            .footprints
            .as_ref()
            .is_none_or(Footprints::cpu_settled);
        let (true, Some(traffic_start_ns), Some(traffic_end_ns)) = (
            listings_settled,
            self.traffic_start_ns,
            collector.external_traffic_cpu_ns(),
        ) else {
            return writeln!(
                out,
                "  builder processes, footprint listings and external traffic reports not \
                 measured, the CPU of one is unknown"
            );
        };
        assert!(traffic_end_ns >= traffic_start_ns);
        let traffic_ns = traffic_end_ns - traffic_start_ns;
        let listings_end_ns = collector.footprints_cpu_ns();
        assert!(listings_end_ns >= self.listings_start_ns);
        let listings_ns = listings_end_ns - self.listings_start_ns;
        // Neither the last marker child nor the programs the collector reads are builders.
        let read_ns = listings_ns.saturating_add(traffic_ns);
        let others_ns = last_cpu_ns.map(|marker_ns| marker_ns.saturating_add(read_ns));
        match report_children_spent(self.children_start_ns, children_end_ns, others_ns)? {
            Some(children) => writeln!(
                out,
                "  builder processes {:.2} ms of CPU a second",
                cost.ms_per_second_of(children)
            )?,
            None => writeln!(
                out,
                "  builder processes not measured, a marker child failed"
            )?,
        }
        writeln!(
            out,
            "  footprint listings {:.2} ms of CPU a second",
            cost.ms_per_second_of(Duration::from_nanos(listings_ns))
        )?;
        writeln!(
            out,
            "  external traffic reports {:.2} ms of CPU a second",
            cost.ms_per_second_of(Duration::from_nanos(traffic_ns))
        )
    }
}

/// The wall time at which the tick read at `times` fell due, `due_ns` on the continuous clock. A
/// read begins some milliseconds late, and how many varies, so where ticks fall due just before a
/// wall second ends, the time it began would name some of them by the next second and leave theirs
/// with no reading.
fn wall_due(times: &ObservationTimes, due_ns: u64) -> u64 {
    let late = times.continuous_ns.saturating_sub(due_ns);
    // A user can set the wall clock back to the epoch.
    times.wall_ns.saturating_sub(late)
}

/// The CPU time the builders spent from `start_ns` to `end_ns` of the children's, less the
/// `others_ns` the other children spent, `None` where that is unknown, or an error where the
/// children's went back or grew by less than the others', which only a fault in macOS's
/// accounting gives.
fn report_children_spent(
    start_ns: u64,
    end_ns: u64,
    others_ns: Option<u64>,
) -> io::Result<Option<Duration>> {
    let Some(others_ns) = others_ns else {
        return Ok(None);
    };
    match end_ns
        .checked_sub(start_ns)
        .and_then(|spent_ns| spent_ns.checked_sub(others_ns))
    {
        Some(spent_ns) => Ok(Some(Duration::from_nanos(spent_ns))),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "the children's CPU time went from {start_ns} to {end_ns} ns, which leaves \
                 less than the {others_ns} ns of those that built nothing"
            ),
        )),
    }
}

/// The error that ends a run whose start failed with `failure`, keeping the kind of a failed
/// step, so a full disk at start reads as one.
pub fn start_error(failure: Failure) -> io::Error {
    match failure {
        Failure::Io(error) => error,
        Failure::Crash => unreachable!("only a test's steps crash a start"),
    }
}

/// The line, without its newline, that tells the app why the run ended with `error`, the last
/// the process writes. Its message is allocated as the run ends, which the memory rule allows.
pub fn stopped_line(error: &io::Error) -> String {
    if matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return stopped_text("the disk is full");
    }
    stopped_text(&error.to_string())
}

/// The line, without its newline, that tells the app the process stops for `reason`, cut so the
/// line with its newline fits one write to a pipe.
pub fn stopped_text(reason: &str) -> String {
    let line = format!("{}{}", told::STOPPED, reason.replace('\n', " "));
    collector::text_cut(&line, told::LINE_BYTES_MAX - 1).to_owned()
}

/// Makes writes to the standard output give up rather than wait where it is a pipe, which the
/// app that started the process reads, so an app that stops reading never stops a tick. A
/// terminal's descriptor is left as it is, since the shell shares it.
pub fn told_output_prepare() -> io::Result<()> {
    use std::os::unix::fs::FileTypeExt;
    // <sys/fcntl.h> of the macOS 27.2 SDK.
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0x0004;
    unsafe extern "C" {
        fn fcntl(descriptor: i32, command: i32, ...) -> i32;
    }
    // SAFETY: descriptor 1 stays open for the process's life, and the `ManuallyDrop` never
    // closes it.
    let output = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) });
    if !output.metadata()?.file_type().is_fifo() {
        return Ok(());
    }
    // SAFETY: `fcntl` reads and sets the status flags of descriptor 1, which is open.
    let flags = unsafe { fcntl(1, F_GETFL) };
    if flags < 0 || unsafe { fcntl(1, F_SETFL, flags | O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Writes the line made of `parts` and a newline to the standard output, where the app that
/// started the process reads what it is doing. The line is laid out on the stack and written
/// at once, so it arrives whole and writing it allocates nothing, unlike `std::io::stdout`, whose
/// buffer is made at its first use. A line the pipe has no room for, since the app is not
/// reading, is dropped. The next progress report repeats the current state.
pub fn tell(parts: &[&str]) {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    let mut line = [0_u8; told::LINE_BYTES_MAX];
    let mut length = 0;
    for part in parts {
        assert!(!part.contains('\n'));
        let end = length + part.len();
        assert!(end < told::LINE_BYTES_MAX);
        line[length..end].copy_from_slice(part.as_bytes());
        length = end;
    }
    line[length] = b'\n';
    // SAFETY: descriptor 1 stays open for the process's life, and the `ManuallyDrop` never
    // closes it.
    let mut output = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(1) });
    if let Err(error) = io::Write::write_all(&mut *output, &line[..=length])
        && !REPORTED.swap(true, Ordering::Relaxed)
    {
        diagnostics::error(format_args!(
            "collector: telling the app failed with {error}"
        ));
    }
}

/// Whether a wait ended for a stop rather than a failure.
fn record_stopped(waited: &io::Result<()>) -> bool {
    matches!(waited, Err(error) if error.kind() == io::ErrorKind::Interrupted)
        && stop::Stop::requested()
}

/// Builds the summaries found at startup, then passes once a minute until the run ends, then once
/// more, the stop's pass, which seals the run's last file, charging each pass to sealing in
/// `meter`.
/// A builder of another build than this process, which a bundle replaced while the process runs
/// holds, ends the loop, and with it the run, since none of its builds can succeed; the app
/// then starts the process again from the bundle as it is.
fn seal_loop(
    sealer: &mut Sealer<ChildBuild>,
    timebase: Timebase,
    mut unsaved_told: bool,
    meter: &mut Meter,
    seals: &Mutex<progress::Seals>,
) -> io::Result<()> {
    let looks = PASS_PERIOD.as_millis() / STOP_LOOK.as_millis();
    let mut began = std::time::Instant::now();
    meter.measure(Source::Sealing, || {
        let built = sealer.build_at_start(&reading(timebase)?, &mut no_steps);
        assert!(built.is_ok(), "only a test's steps crash a build");
        sealer_reported(sealer, &mut unsaved_told);
        Ok(())
    })?;
    for _pass in 0..u64::MAX {
        if sealer.builder_of_another_build() {
            // The error ends the run, so its message may allocate.
            return Err(io::Error::other(BuilderOfAnotherBuild));
        }
        for _look in 0..looks {
            if sealer.run_ended() || began.elapsed() >= PASS_PERIOD {
                break;
            }
            std::thread::sleep(STOP_LOOK);
        }
        began = std::time::Instant::now();
        let last = sealer.run_ended();
        meter.measure(Source::Sealing, || {
            let now = reading(timebase)?;
            let passed = if last {
                sealer.pass_last(&now, &mut no_steps)
            } else {
                sealer.pass(&now, &mut no_steps)
            };
            assert!(passed.is_ok(), "only a test's steps crash a pass");
            seals
                .lock()
                .map_err(|_| io::ErrorKind::Other)?
                .observe(sealer, now.continuous_ns);
            sealer_reported(sealer, &mut unsaved_told);
            Ok(())
        })?;
        if last {
            return Ok(());
        }
    }
    unreachable!("the seal thread ran past its pass bound");
}

/// The notice buffer can fill and the dropped count never decreases. Only the retry
/// list tells us whether a minute still awaits repair after this pass.
fn sealer_reported(sealer: &mut Sealer<ChildBuild>, unsaved_told: &mut bool) {
    // A build started in a pass is still under way as it ends.
    #[cfg(feature = "incident-probe")]
    if sealer.building() {
        benchmark::builder_started();
    }
    sealer.notices(|notice| {
        diagnostics::error(format_args!("collector: recording files: {notice:?}"));
    });
    if let Some(line) = seal_change(unsaved_told, sealer.has_deferred_seals()) {
        tell(&[line]);
    }
}

fn seal_change(unsaved_told: &mut bool, unsaved: bool) -> Option<&'static str> {
    if *unsaved_told == unsaved {
        return None;
    }

    *unsaved_told = unsaved;
    Some(if unsaved { told::UNSAVED } else { told::SAVED })
}

/// 128 random bits naming the run.
fn run_identity() -> io::Result<[u8; 16]> {
    unsafe extern "C" {
        fn getentropy(buffer: *mut u8, length: usize) -> i32;
    }
    let mut run = [0; 16];
    // SAFETY: the buffer is ours and its length is its own.
    if unsafe { getentropy(run.as_mut_ptr(), run.len()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(run)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Events {
    Inline,
    Journal,
}

/// What a run of the files mode is asked to do.
#[derive(Debug, PartialEq, Eq)]
pub struct FilesOptions {
    /// The recording the run records into.
    pub path: PathBuf,
    /// The ticks the run records, or `None` for no end of its own.
    pub seconds: Option<u64>,
    /// Whether the run stops when its standard input ends, which the app that starts it asks.
    pub until_input_ends: bool,
    /// Record exit CPU evidence in a fresh private recording.
    pub trial_exit_cpu: bool,
    /// Record per-process socket byte deltas in a fresh private recording.
    pub trial_network: bool,
    events: Events,
    #[cfg(feature = "process-history")]
    descriptors: Option<descriptors::Request>,
    #[cfg(feature = "incident-probe")]
    benchmark: Option<collector::benchmark::Workload>,
}

impl FilesOptions {
    fn open_recording(&self, isolation: Isolation) -> Result<Recording, StartRefusal> {
        #[cfg(feature = "incident-probe")]
        if self.benchmark.is_some() {
            return Recording::create_history_trial(&self.path);
        }
        recording_open(&self.path, isolation)
    }

    // Only an isolated child trial can request synthetic activity.
    #[cfg(feature = "incident-probe")]
    fn controlled_replay(&self) -> bool {
        self.descriptors
            .is_some_and(descriptors::Request::controlled_history)
            && recording_files::read::incident::history_trial(&self.path)
    }

    fn isolation(&self, probe: bool) -> Isolation {
        #[cfg(feature = "incident-probe")]
        if self.descriptors.is_some_and(descriptors::Request::trial) {
            return Isolation::Trial {
                exit_cpu: self.trial_exit_cpu || probe || self.events == Events::Journal,
                network: self.trial_network,
            };
        }
        Isolation::of(
            self.trial_exit_cpu || self.events == Events::Journal,
            probe,
            self.trial_network,
        )
    }

    #[cfg(feature = "incident-probe")]
    fn with_descriptors(mut self, flush: Option<u8>, cpu: Option<&str>) -> Result<Self, String> {
        if let Some(spec) = cpu {
            if !self.controlled_replay() || self.seconds.is_some() || flush.is_some() {
                return Err(files_usage());
            }
            let (mode, holder) = spec.split_once(':').ok_or_else(files_usage)?;
            self.benchmark = Some(match mode {
                "full" => collector::benchmark::Workload::Full,
                "smoke" => collector::benchmark::Workload::Smoke,
                _ => return Err(files_usage()),
            });
            self.descriptors
                .as_mut()
                .ok_or_else(files_usage)?
                .model_holder = Some(holder.parse().map_err(|_| files_usage())?);
        }
        if let Some(request) = &mut self.descriptors {
            if request.trial() && !matches!(self.seconds, Some(1..=599)) {
                return Err("descriptor trials require --seconds 1 through 599".into());
            }
            request.flush_ticks = flush.unwrap_or(60);
        } else if flush.is_some() {
            return Err(files_usage());
        }
        Ok(self)
    }

    #[cfg(feature = "process-history")]
    fn validate_history(&self) -> Result<(), String> {
        if self.descriptors.is_some_and(|request| !request.trial())
            && ((self.seconds.is_none() && !self.until_input_ends)
                || self.trial_exit_cpu
                || self.trial_network
                || self.events != Events::Inline
                || self.path.file_name() != Some(std::ffi::OsStr::new("recording")))
        {
            return Err(files_usage());
        }

        Ok(())
    }
}

/// The options in `arguments`: the recording `--files` names, the ticks `--seconds` asks for,
/// `--until-input-ends` and the trial flags. `--files` is required, each flag is given at most
/// once, and `--seconds` asks for at least one tick.
pub fn options(arguments: &[String]) -> Result<FilesOptions, String> {
    let usage = files_usage;
    let mut path = None;
    let mut seconds = None;
    let mut until_input_ends = false;
    let (mut trial_exit_cpu, mut trial_network) = (false, false);
    let mut events = Events::Inline;
    #[cfg(feature = "process-history")]
    let mut descriptors = None;
    #[cfg(feature = "incident-probe")]
    let (mut flush, mut cpu) = (None, None);
    let mut words = arguments.iter();
    for _word in 0..arguments.len() {
        let Some(flag) = words.next() else {
            break;
        };
        match flag.as_str() {
            "--files" if path.is_none() => path = words.next().map(PathBuf::from),
            "--seconds" if seconds.is_none() => {
                seconds = Some(options_seconds(words.next().ok_or_else(usage)?)?);
            }
            "--until-input-ends" if !until_input_ends => until_input_ends = true,
            "--trial-exit-cpu" if !trial_exit_cpu => trial_exit_cpu = true,
            "--trial-network" if !trial_network => trial_network = true,
            #[cfg(feature = "incident-probe")]
            "--trial-cpu" if cpu.is_none() => {
                cpu = Some(words.next().ok_or_else(usage)?.as_str());
            }
            #[cfg(feature = "incident-probe")]
            "--trial-flush-ticks" if flush.is_none() => {
                let Some(ticks @ 1..=60) = words.next().and_then(|n| n.parse::<u8>().ok()) else {
                    return Err(usage());
                };
                flush = Some(ticks);
            }
            #[cfg(feature = "incident-probe")]
            "--trial-descriptors" if descriptors.is_none() => {
                let sources = words.next().ok_or_else(usage)?;
                let scope = words.next().ok_or_else(usage)?;
                descriptors = Some(descriptors::Request::parse(sources, scope).ok_or_else(usage)?);
            }
            #[cfg(feature = "process-history")]
            "--process-history" if descriptors.is_none() => {
                let scope = words.next().ok_or_else(usage)?;
                descriptors = Some(descriptors::Request::history(scope).ok_or_else(usage)?);
            }
            "--trial-events" if cfg!(feature = "incident-probe") && events == Events::Inline => {
                events = Events::Journal;
            }
            _ => return Err(usage()),
        }
    }
    let options = FilesOptions {
        path: path.ok_or_else(usage)?,
        seconds,
        until_input_ends,
        trial_exit_cpu,
        trial_network,
        events,
        #[cfg(feature = "process-history")]
        descriptors,
        #[cfg(feature = "incident-probe")]
        benchmark: None,
    };
    #[cfg(feature = "incident-probe")]
    let options = options.with_descriptors(flush, cpu)?;
    #[cfg(feature = "process-history")]
    options.validate_history()?;
    Ok(options)
}

fn options_seconds(count: &str) -> Result<u64, String> {
    count
        .parse::<std::num::NonZeroU64>()
        .map(std::num::NonZeroU64::get)
        .map_err(|_| files_usage())
}

fn files_usage() -> String {
    let events = if cfg!(feature = "incident-probe") {
        " [--trial-events] [--trial-descriptors files|network|both \
            all|KERNEL_ID|children:KERNEL_ID \
            [--trial-flush-ticks 1..60]] [--process-history all|children:KERNEL_ID \
            [--trial-flush-ticks 1..60] [--trial-cpu smoke:KERNEL_ID|full:KERNEL_ID]]"
    } else if cfg!(feature = "process-history") {
        " [--process-history all]"
    } else {
        ""
    };
    format!(
        "usage: collector --files PATH [--seconds N] [--until-input-ends] \
            [--trial-exit-cpu] [--trial-network]{events}, N at least 1"
    )
}
