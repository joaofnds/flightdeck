//! The collector's files mode, in test builds only:
//! `collector --files PATH [--seconds N] [--until-input-ends]` records into the recording at
//! `PATH` as docs/recording-format.md lays it out, with no ring, no recorder and no persister,
//! and serves its state on the recording's channel (`collector::files::channel`) for its whole
//! life. The acquisition thread appends each tick's second to the open file, a seal thread
//! passes once a minute, and a channel thread serves the state. Only a test build's app passes
//! `--files`, and a release build has no such flag, until the switch.
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use collector::clock::{self, Timebase};
use collector::collector::Collector;
use collector::cost::Meter;
use collector::diagnostics;
use collector::files::channel::{
    EXIT_SERVED_ELSEWHERE, EXIT_UNSERVED, PAUSED, RECORDING, REFUSED, STARTING, STOPPED,
    channel_paths,
};
use collector::files::{FilesDictionary, SecondFill, facts_encode_of};
use collector::publication::Publication;
use collector::ring::{ObservationTimes, ProgramReference};
use collector::schedule::Schedule;
use collector::tracker::EVENTS_PER_TICK_MAX;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::lifecycle::{
    Appender, AppenderStart, BUILD_DEADLINE, ChildBuild, Failure, Notice, Outcome,
    RECORDING_PATH_BYTES_MAX, Recording, Run, Sealer, Shared, StartRefusal, no_steps,
};
use recording_files::retention::ClockReading;
use recording_files::second::Second;
use serve::{Bind, Served, Server};

use crate::stop;

mod serve;
#[cfg(test)]
mod tests;

const TICK_PERIOD_NS: u64 = 1_000_000_000;
/// How often the seal thread passes, and how often it looks whether the run has stopped.
const PASS_PERIOD: Duration = Duration::from_secs(60);
const STOP_LOOK: Duration = Duration::from_millis(200);
/// How often the channel thread serves the state, and how often a refused start looks for a
/// retry or a stop.
const CHANNEL_STEP: Duration = Duration::from_millis(100);

/// Serves the state of the recording `options` names on its channel for the process's life, and
/// records into it, giving the process's exit status: 0 for a run that ended as it was asked, 1
/// for one that failed, and the channel's own where another process serves the recording or no
/// process can. The channel is bound before the recording is touched, so whatever happens to the
/// recording is served.
pub fn serve(options: &FilesOptions) -> i32 {
    let path = match std::path::absolute(&options.path) {
        Ok(path) => path,
        Err(error) => {
            diagnostics::error(format_args!("collector: the recording's path: {error}"));
            return EXIT_UNSERVED;
        }
    };
    let state = Arc::new(Served::new());
    let bound = channel_paths(&path).and_then(|paths| Server::bind(&paths, Arc::clone(&state)));
    let server = match bound {
        Ok(Bind::Bound(server)) => server,
        Ok(Bind::Held) => {
            diagnostics::error(format_args!(
                "collector: another recording process serves the recording at {}",
                path.display()
            ));
            return EXIT_SERVED_ELSEWHERE;
        }
        Err(error) => {
            diagnostics::error(format_args!(
                "collector: the recording's state cannot be served: {error}"
            ));
            return EXIT_UNSERVED;
        }
    };
    let ending = Arc::new(AtomicBool::new(false));
    let channel_thread = {
        let ending = Arc::clone(&ending);
        let state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("channel".to_owned())
            .spawn(move || channel_loop(server, &state, &ending))
    };
    let channel_thread = match channel_thread {
        Ok(thread) => thread,
        Err(error) => {
            diagnostics::error(format_args!(
                "collector: the recording's state channel did not start: {error}"
            ));
            return EXIT_UNSERVED;
        }
    };
    let options = FilesOptions {
        path,
        seconds: options.seconds,
        until_input_ends: options.until_input_ends,
    };
    let status = match run(&options, &state) {
        Ok(()) => {
            state.publish(&[STOPPED, "the recording process ended as it was asked"]);
            0
        }
        Err(error) => {
            diagnostics::error(format_args!("collector: {error}"));
            state.publish(&[STOPPED, &reason_of(&error)]);
            1
        }
    };
    ending.store(true, Ordering::Release);
    if channel_thread.join().is_err() {
        diagnostics::error(format_args!("collector: the channel thread panicked"));
    }
    status
}

/// Serves the state at the channel's pace until `ending`, then once more, so a client reads the
/// last state before the server removes its socket and lets every client go. The thread is
/// the channel's for the process's life, and `state` says when it ends, by a return or a panic.
fn channel_loop(mut server: Box<Server>, state: &Served, ending: &AtomicBool) {
    let _serving = state.serving();
    for _step in 0..u64::MAX {
        let last = ending.load(Ordering::Acquire);
        server.step();
        if last {
            return;
        }
        std::thread::sleep(CHANNEL_STEP);
    }
    unreachable!("the channel thread ran past its step bound");
}

/// Records into the recording `options` names for its ticks, or until a stop is requested or,
/// where it asks, the standard input ends. A start the recording refuses is served with its
/// reason until a client asks for a retry, since a process started again would meet the same
/// refusal, and then the run starts again, as a new process would.
fn run(options: &FilesOptions, state: &Served) -> io::Result<()> {
    let _stop = stop::Stop::install()?;
    if options.until_input_ends {
        std::thread::Builder::new()
            .name("input".to_owned())
            .spawn(input_watch)?;
    }
    let timebase = Timebase::read()?;
    let mut collector = Collector::new(timebase, Duration::ZERO)?;
    let mut meter = Meter::default();
    collector.read_system(&mut meter)?;
    let mut facts = vec![0; FACTS_BYTES_MAX];
    let facts_length = facts_encode_of(&collector, &mut facts);
    for _start in 0..u64::MAX {
        state.publish(&[STARTING]);
        match run_start(&options.path, timebase, &facts[..facts_length]) {
            Ok(started) => {
                return record(
                    started,
                    &mut collector,
                    meter,
                    timebase,
                    options.seconds,
                    state,
                );
            }
            Err(refusal) => {
                let reason = refusal_reason(&refusal);
                diagnostics::error(format_args!(
                    "collector: the recording refused its start: {reason}"
                ));
                // A retry asked for before this refusal was served answers another.
                state.retry_take();
                state.publish(&[REFUSED, &reason]);
                if !run_retry_wait(state)? {
                    return Ok(());
                }
            }
        }
    }
    unreachable!("the files mode started past its start bound");
}

/// What a start opens and keeps for the run: the recording, whose lock it holds, its sealer and
/// its appender.
struct Started {
    recording: Recording,
    sealer: Sealer<ChildBuild>,
    appender: Appender,
}

/// Opens the recording at `path`, recovers it, and opens the run's first file, or gives the
/// reason the recording refused, which the process serves.
fn run_start(path: &Path, timebase: Timebase, facts: &[u8]) -> Result<Started, StartRefusal> {
    let recording = Recording::open(path)?;
    let now = reading(timebase)?;
    let run = Run {
        identity: run_identity()?,
        boot: now.boot,
        shared: Shared::new(),
    };
    let builder = run_builder(path)?;
    let mut sealer = Sealer::start(&recording, run.clone(), builder, &now, &mut no_steps)
        .map_err(start_error)?;
    sealer.notices(run_notice);
    let start = AppenderStart {
        retention_offset_ns: sealer.clock().offset_ns(),
        facts,
    };
    let appender = Appender::new(&recording, run, &start)?;
    Ok(Started {
        recording,
        sealer,
        appender,
    })
}

/// Waits for a client's retry, giving `true`, or for a stop, giving `false`, at the channel's
/// pace. A channel that ended can bring no retry, so the run fails.
fn run_retry_wait(state: &Served) -> io::Result<bool> {
    for _look in 0..u64::MAX {
        if stop::Stop::requested() {
            return Ok(false);
        }
        if state.retry_take() {
            return Ok(true);
        }
        if !state.is_served() {
            return Err(io::Error::other("the state channel ended"));
        }
        std::thread::sleep(CHANNEL_STEP);
    }
    unreachable!("a refused start waited past its look bound");
}

/// Appends a second each tick of the run `started` opened until `seconds` ticks or a stop, while
/// the seal thread passes once a minute, and then seals the run's last file.
fn record(
    started: Started,
    collector: &mut Collector,
    meter: Meter,
    timebase: Timebase,
    seconds: Option<u64>,
    state: &Served,
) -> io::Result<()> {
    let Started {
        recording,
        mut sealer,
        mut appender,
    } = started;
    let mut acquisition = Acquisition {
        fill: SecondFill::new(collector),
        dictionary: FilesDictionary::new(),
        publication: Publication::whole(),
        second: Second::new(),
        meter,
    };
    let stopping = Arc::new(AtomicBool::new(false));
    let sealing = Arc::new(AtomicBool::new(true));
    let seal_thread = {
        let stopping = Arc::clone(&stopping);
        let sealing = Arc::clone(&sealing);
        std::thread::Builder::new()
            .name("seal".to_owned())
            .spawn(move || {
                let _sealing = Sealing(&sealing);
                seal_loop(&mut sealer, timebase, &stopping)
            })?
    };
    let threads = Threads {
        sealing: &sealing,
        state,
    };
    let recorded = acquisition.record(collector, &mut appender, timebase, seconds, &threads);
    appender.close();
    stopping.store(true, Ordering::Release);
    let passes = seal_thread
        .join()
        .map_err(|_| io::Error::other("the seal thread panicked"))?;
    // The recording's lock is held until its last file is sealed.
    drop(recording);
    // A seal thread that ended ends the acquisition too, so its reason comes first.
    passes.and(recorded)
}

/// The threads the acquisition records beside, which it stops without, since the recording
/// would go on with no seal behind it or with nothing to tell of it.
struct Threads<'run> {
    sealing: &'run AtomicBool,
    state: &'run Served,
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
/// build failing.
fn run_builder(path: &Path) -> io::Result<ChildBuild> {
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
    if path.as_os_str().len() > RECORDING_PATH_BYTES_MAX {
        diagnostics::error(format_args!(
            "collector: the recording's path passes {RECORDING_PATH_BYTES_MAX} bytes"
        ));
        return Err(io::ErrorKind::InvalidInput.into());
    }
    ChildBuild::new(&program, BUILD_DEADLINE, stop::Stop::requested)
}

/// Reads the standard input, which the app that started the process holds open and never
/// writes, until it ends, and then stops the process as a quit does, with SIGTERM, so the process
/// ends with the app however the app ends: the kernel closes the app's end of the pipe whether
/// the app quits, crashes or is killed. The thread is the process's for its life.
fn input_watch() {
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
    fill: SecondFill,
    dictionary: FilesDictionary,
    /// Reads each tick in the sequence the ring's acquisition reads it in.
    publication: Publication,
    second: Second,
    meter: Meter,
}

impl Acquisition {
    /// Reads and appends a second each tick until `seconds` ticks, a stop, or the end of the
    /// seal thread or of the channel, which `threads` says, publishing each change of the
    /// recording's state.
    fn record(
        &mut self,
        collector: &mut Collector,
        appender: &mut Appender,
        timebase: Timebase,
        seconds: Option<u64>,
        threads: &Threads,
    ) -> io::Result<()> {
        let schedule = Schedule::starting_now(timebase.ticks(TICK_PERIOD_NS)?)?;
        let mut tick = 1;
        let mut appending_last = None;
        let mut wall_minute_last = None;
        for _step in 0..u64::MAX {
            let Some(times) = self.record_read(collector, timebase, schedule.deadline(tick))?
            else {
                return Ok(());
            };
            self.fill
                .fill(&mut self.second, collector, tick, &times, record_entry);
            let dictionary = &self.dictionary;
            let outcome = appender.append(&self.second, |entry| dictionary.program(entry));
            // A new wall minute begins a new open file, whose program table names only this
            // second's programs, so the dictionary may give back what the run no longer names.
            let wall_minute = self.second.tick.wall_ns / 1_000_000_000 / 60;
            if wall_minute_last != Some(wall_minute) {
                self.dictionary.reclaim(&self.second);
                wall_minute_last = Some(wall_minute);
            }
            appending_last = record_outcome_report(tick, outcome, appending_last, threads.state);
            if !threads.sealing.load(Ordering::Acquire) {
                return Err(io::Error::other("the seal thread ended"));
            }
            if !threads.state.is_served() {
                return Err(io::Error::other("the state channel ended"));
            }
            if seconds.is_some_and(|seconds| tick >= seconds) || stop::Stop::requested() {
                return Ok(());
            }
            tick = schedule.first_ahead_of(clock::now()).max(tick + 1);
        }
        unreachable!("the collector ran past its tick bound");
    }

    /// Waits for the tick at `deadline` and reads it, giving the clocks it was read at, or
    /// `None` where a stop ended the wait.
    fn record_read(
        &mut self,
        collector: &mut Collector,
        timebase: Timebase,
        deadline: u64,
    ) -> io::Result<Option<ObservationTimes>> {
        let waited = self.publication.wait_until_into(
            collector,
            deadline,
            &mut self.meter,
            EVENTS_PER_TICK_MAX,
            &mut self.dictionary,
        );
        if record_stopped(&waited) {
            return Ok(None);
        }
        waited?;
        let times = collector::recording::observation_times(timebase)?;
        self.publication.read(
            collector,
            &mut self.meter,
            &mut self.dictionary,
            Some(&times),
        )?;
        Ok(Some(times))
    }
}

/// Reports a gap, and publishes the recording's state where `outcome` changes it from
/// `appending_last`, giving the state now. The change goes to the diagnostics too, so the log
/// keeps it whoever follows the channel.
fn record_outcome_report(
    tick: u64,
    outcome: Outcome,
    appending_last: Option<Appending>,
    state: &Served,
) -> Option<Appending> {
    let appending = match outcome {
        Outcome::Written => Appending::Recording,
        Outcome::Paused => Appending::Paused,
        Outcome::Gap { error, cleanup } => {
            diagnostics::error(format_args!(
                "collector: tick {tick} is a gap, its write failed with {error:?}, and taking \
                 its file back to its last whole second failed with {cleanup:?}"
            ));
            return appending_last;
        }
    };
    if appending_last == Some(appending) {
        return appending_last;
    }
    match appending {
        Appending::Recording => {
            diagnostics::error(format_args!("collector: tick {tick} records"));
            state.publish(&[RECORDING]);
        }
        Appending::Paused => {
            diagnostics::error(format_args!(
                "collector: tick {tick} paused the recording, the disk is full"
            ));
            state.publish(&[PAUSED, "the disk is full"]);
        }
    }
    Some(appending)
}

/// Whether the acquisition's last append was written or paused.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Appending {
    Recording,
    Paused,
}

/// The error of a start whose recovery failed with `failure`, keeping the kind of a failed
/// step, so a full disk at start reads as one.
pub fn start_error(failure: Failure) -> io::Error {
    match failure {
        Failure::Io(error) => error,
        Failure::Crash => unreachable!("only a test's steps crash a start"),
    }
}

/// Why the recording refused a start, as the process serves it.
fn refusal_reason(refusal: &StartRefusal) -> String {
    match refusal {
        StartRefusal::Io(error) => reason_of(error),
        StartRefusal::DirectoryRefused | StartRefusal::LockHeld => refusal.to_string(),
    }
}

/// The reason `error` gives as the process serves it, a full disk in those words. Its message is
/// allocated as a start is refused or the run ends, which the memory rule allows.
fn reason_of(error: &io::Error) -> String {
    if matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return "the disk is full".to_owned();
    }
    error.to_string()
}

/// The entry a program reference names in the run's own dictionary, the only dictionary the
/// files mode interns into.
fn record_entry(reference: ProgramReference) -> u32 {
    match reference.files_number() {
        Some(entry) => entry,
        None => unreachable!("the files mode interns only into its own dictionary"),
    }
}

/// Whether a wait ended for a stop rather than a failure.
fn record_stopped(waited: &io::Result<()>) -> bool {
    matches!(waited, Err(error) if error.kind() == io::ErrorKind::Interrupted)
        && stop::Stop::requested()
}

/// Passes once a minute until `stopping`, then once more, so a stop seals the run's last file.
fn seal_loop(
    sealer: &mut Sealer<ChildBuild>,
    timebase: Timebase,
    stopping: &AtomicBool,
) -> io::Result<()> {
    let looks = PASS_PERIOD.as_millis() / STOP_LOOK.as_millis();
    for _pass in 0..u64::MAX {
        for _look in 0..looks {
            if stopping.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(STOP_LOOK);
        }
        let last = stopping.load(Ordering::Acquire);
        let passed = sealer.pass(&reading(timebase)?, &mut no_steps);
        assert!(passed.is_ok(), "only a test's steps crash a pass");
        sealer.notices(run_notice);
        if last {
            return Ok(());
        }
    }
    unreachable!("the seal thread ran past its pass bound");
}

fn run_notice(notice: Notice) {
    diagnostics::error(format_args!("collector: recording files: {notice:?}"));
}

/// The clocks now, and the boot as the 128 bits of its session UUID, which today's retention
/// keys a boot by and a step of the wall clock leaves as it is.
fn reading(timebase: Timebase) -> io::Result<ClockReading> {
    let times = collector::recording::observation_times(timebase)?;
    let session = collector::recording::boot_identity()?;
    Ok(ClockReading {
        boot: (u128::from(session.0[0]) << 64) | u128::from(session.0[1]),
        continuous_ns: times.continuous_ns,
        wall_ns: times.wall_ns,
    })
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

/// What a run of the files mode is asked to do.
#[derive(Debug, PartialEq, Eq)]
pub struct FilesOptions {
    /// The recording the run records into.
    pub path: PathBuf,
    /// The ticks the run records, or `None` for no end of its own.
    pub seconds: Option<u64>,
    /// Whether the run stops when its standard input ends, which the app that starts it asks.
    pub until_input_ends: bool,
}

/// The options of the files mode in `arguments`, where they ask for it: the recording `--files`
/// names, the ticks `--seconds` asks for, and `--until-input-ends`. Each flag is given at most
/// once, and `--seconds` asks for at least one tick.
pub fn options(arguments: &[String]) -> Option<Result<FilesOptions, String>> {
    if !arguments.iter().any(|argument| argument == "--files") {
        return None;
    }
    let usage = || {
        "usage: collector --files PATH [--seconds N] [--until-input-ends], N at least 1".to_owned()
    };
    let mut path = None;
    let mut seconds = None;
    let mut until_input_ends = false;
    let mut words = arguments.iter();
    for _word in 0..arguments.len() {
        let Some(flag) = words.next() else {
            break;
        };
        match flag.as_str() {
            "--files" if path.is_none() => path = words.next().map(PathBuf::from),
            "--seconds" if seconds.is_none() => {
                match words.next().map(|value| value.parse::<u64>()) {
                    Some(Ok(count)) if count > 0 => seconds = Some(count),
                    _ => return Some(Err(usage())),
                }
            }
            "--until-input-ends" if !until_input_ends => until_input_ends = true,
            _ => return Some(Err(usage())),
        }
    }
    Some(path.ok_or_else(usage).map(|path| FilesOptions {
        path,
        seconds,
        until_input_ends,
    }))
}
