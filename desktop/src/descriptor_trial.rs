//! One private recording for headless inspection of controlled children.
use collector::clock::{self, Timebase};
use collector::collector::Collector;
use collector::cost::Meter;
use collector::descriptors::{self, Failure, Gap, SaveError};
use collector::files::SecondFill;
use collector::identity::ProgramReference;
use collector::machine::cpu_limit;
use collector::recording::{observation_times, retention_reading};
use collector::tracker::EVENTS_PER_TICK_MAX;
use model::programs::Program;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::sensitive::descriptors::{Source, Store};
use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use recording_files::machine::code;
use recording_files::retention::{Clock, ClockReading};
use recording_files::second::{EventKind, ProcessIdentity, Second};
use std::fs::{DirBuilder, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub(crate) use crate::live_launch::history_clock as current_time;

mod answer;
mod children;
pub(crate) use children::{Children, recorded_children};
mod settings;
pub(crate) use settings::{Session, journal_settings, settings};
mod coverage;
mod ongoing;
pub(crate) use ongoing::during;
mod opened;
pub(crate) use opened::Opened;

pub struct Trial {
    pub recording: PathBuf,
    pub root: PathBuf,
    pub history: History,
    pub processes: Vec<String>,
    pub clock: fn() -> io::Result<ClockReading>,
    pub files: Result<(), &'static str>,
    pub network: Result<(), &'static str>,
}

#[derive(Default)]
pub struct History {
    pub seconds: Vec<u64>,
    pub second_start_ticks: Vec<u64>,
    pub second_exit_ticks: Vec<u64>,
    pub(crate) opened: Option<Box<[Opened; 2]>>,
}

const WITHIN: Duration = Duration::from_secs(10);
const PAIRS_MAX: usize = 8;

#[derive(Clone, Copy)]
pub(crate) enum Replay {
    Only(Source),
    Both,
    History { withdraw: Source },
    Details,
    Coverage,
}

pub(crate) fn create(mode: &str) -> Result<(Trial, Replay), String> {
    let replay = match mode {
        "files" => Replay::Only(Source::Files),
        "network" => Replay::Only(Source::Network),
        "both" => Replay::Both,
        "details" if cfg!(debug_assertions) => Replay::Details,
        "details" => return Err("details needs a debug build for the reveal controls".into()),
        "coverage" if cfg!(debug_assertions) => Replay::Coverage,
        "coverage" => return Err("coverage needs a debug build for the reveal controls".into()),
        "history" => Replay::History {
            withdraw: Source::Files,
        },
        "history-revoke-network" => Replay::History {
            withdraw: Source::Network,
        },
        _ => return Err("unknown descriptor trial, see desktop/README.md for the modes".into()),
    };
    let trial = controlled(|first| match replay {
        Replay::Only(source) => capture(first, [source], replay),
        Replay::Coverage => capture(first, [Source::Files], replay),
        Replay::Both | Replay::History { .. } | Replay::Details => {
            capture(first, [Source::Files, Source::Network], replay)
        }
    })?;

    Ok((trial, replay))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recorder {
    Only(Source),
    Both,
    Live { flush_ticks: u8 },
}

pub(crate) struct Recorded {
    pub path: PathBuf,
    pub pid: i32,
    pub id: u64,
    pub key: String,
    pub opened: Option<Opened>,
}

/// Run the actual recorder. Only the controlled child can contribute private
/// observations. Reap both processes before the final read on a new card.
pub(crate) fn recorded<T>(
    mode: Recorder,
    inspect: impl Fn(&Recorded, u64, usize) -> Result<T, String>,
) -> Result<(Option<T>, T), String> {
    let ticks = if matches!(mode, Recorder::Live { .. }) {
        7
    } else {
        3
    };
    let (trial, live) = controlled(|child| {
        let mut trial = recorded_identity(child.process.id())?;
        let mut process = recorded_start(&trial.id.to_string(), mode, ticks)?;
        // Keep the result until after the recorder is reaped, even on a failed hold.
        let live = if matches!(mode, Recorder::Live { .. }) {
            recorded_live(child, &mut process, &mut trial, &inspect).map(Some)
        } else {
            Ok(None)
        };
        recorded_finish(&mut process)?;
        if cfg!(debug_assertions) && mode == Recorder::Both {
            trial.opened = Some(Opened::request(&mut child.control)?);
        }
        Ok((trial, live))
    })?;

    let answer = live.map_err(|error| error.to_string()).and_then(|live| {
        let second = recorded_second(&trial, ticks).map_err(|error| error.to_string())?;
        let stopped = inspect(&trial, second, usize::from(live.is_some()))?;
        Ok((live, stopped))
    });
    std::fs::remove_dir_all(scratch::directory().join("descriptors"))
        .map_err(|error| format!("trial cleanup failed: {}", error.kind()))?;
    answer
}

pub(crate) fn recorded_identity(process: u32) -> io::Result<Recorded> {
    let pid = i32::try_from(process).map_err(io::Error::other)?;
    let mut creation = Err(collector::programs::CreationError::NotRead);
    collector::programs::read_creation(pid, false, &mut creation);
    let id = creation
        .map_err(|_| io::Error::other("missing trial identity"))?
        .unique_id;

    Ok(Recorded {
        path: scratch::directory().join("descriptors/files"),
        pid,
        id,
        key: format!("{:032x}:{id}", current_time()?.boot),
        opened: None,
    })
}

fn recorded_start(scope: &str, mode: Recorder, ticks: u64) -> io::Result<Child> {
    let mut recorder = Command::new(collector::helpers::helper("collector")?);
    let sources = match mode {
        Recorder::Only(Source::Files) => "files",
        Recorder::Only(Source::Network) => "network",
        Recorder::Both | Recorder::Live { .. } => {
            recorder.arg("--trial-events");
            "both"
        }
    };
    if let Recorder::Live { flush_ticks } = mode {
        recorder.args(["--trial-flush-ticks", &flush_ticks.to_string()]);
    }

    recorder
        .env_clear()
        .arg("--files")
        .arg(scratch::directory().join("descriptors/files"))
        .args([
            "--seconds",
            &ticks.to_string(),
            "--trial-descriptors",
            sources,
            scope,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

fn recorded_finish(process: &mut Child) -> io::Result<()> {
    let status = create_recording_reap(process, 1500)?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "collector failed ({status}), build with incident-probe"
        )));
    }

    Ok(())
}

fn recorded_live<T>(
    child: &mut Worker,
    process: &mut Child,
    trial: &mut Recorded,
    inspect: impl FnOnce(&Recorded, u64, usize) -> Result<T, String>,
) -> io::Result<T> {
    recorded_wait(process, 1)?;
    // The child's current handles must differ from the first recorded lists.
    child.add_pair()?;
    if cfg!(debug_assertions) {
        trial.opened = Some(Opened::request(&mut child.control)?);
    }

    let second = recorded_second(trial, 1)?;
    let result = inspect(trial, second, 0).map_err(io::Error::other)?;
    if process.try_wait()?.is_some() {
        return Err(io::Error::other("collector exited during the first hold"));
    }

    Ok(result)
}

fn recorded_wait(process: &mut Child, batches: usize) -> io::Result<()> {
    let root = scratch::directory().join("descriptors");
    let start = std::time::Instant::now();
    for _ in 0..200 {
        if start.elapsed() >= WITHIN || process.try_wait()?.is_some() {
            break;
        }
        if recorded_live_published(&root.join("trial-paths"))?.len() >= batches
            && recorded_live_published(&root.join("trial-peers"))?.len() >= batches
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(io::Error::other("no live publication of both sources"))
}

// A completed batch has a decimal name. The grant and staging file do not.
// The short trials save up to ten batches. Settings saves by the minute.
fn recorded_live_published(path: &std::path::Path) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut batches = Vec::new();
    for (index, entry) in entries.take(17).enumerate() {
        if index == 16 {
            return Err(io::Error::other("too many entries in the trial archive"));
        }
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            batches.push(entry.path());
        }
    }
    Ok(batches)
}

// A fresh trial has just one run. Resolve its ticks on disk even when a
// minute boundary splits the recording while the card is open.
fn recorded_points(trial: &Recorded) -> io::Result<recording_files::read::Points> {
    let now = current_time()?.wall_ns / 1_000_000_000;
    let mut points = recording_files::read::Points::new(&[]);
    recording_files::read::Reader::new()
        .read_seconds(&trial.path, now.saturating_sub(60)..now + 1, &mut points)
        .map_err(|_| io::Error::other("unreadable trial recording"))?;
    Ok(points)
}

fn recorded_second(trial: &Recorded, tick: u64) -> io::Result<u64> {
    let points = recorded_points(trial)?;
    (0..points.count())
        .find(|&index| points.place(index).tick == tick)
        .map(|index| points.wall_second(index))
        .ok_or_else(|| io::Error::other(format!("missing recorded tick {tick}")))
}

fn controlled<T>(run: impl FnOnce(&mut Worker) -> io::Result<T>) -> Result<T, String> {
    if std::env::var_os(scratch::RETAIN).is_some() {
        return Err("a descriptor trial cannot retain its scratch directory".into());
    }

    create_recording_exclude_inherited().map_err(|error| error.to_string())?;
    create_recording_child(run).map_err(|error| format!("descriptor trial failed: {error}"))
}

struct Worker {
    process: Child,
    control: UnixStream,
}

impl Worker {
    fn ready(&mut self) -> io::Result<()> {
        answer::await_answer(&mut self.control, answer::READY)
    }

    fn add_pair(&mut self) -> io::Result<()> {
        self.control.write_all(b"+")?;
        self.ready()
    }

    fn exit_unreaped(&self) -> io::Result<()> {
        self.control.shutdown(std::net::Shutdown::Write)?;
        let start = std::time::Instant::now();
        while !crate::live_launch::exited_unreaped(self.process.id())? {
            if start.elapsed() >= WITHIN {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

fn create_recording_child<T>(run: impl FnOnce(&mut Worker) -> io::Result<T>) -> io::Result<T> {
    let (control, worker) = UnixStream::pair()?;
    control.set_read_timeout(Some(WITHIN))?;
    control.set_write_timeout(Some(WITHIN))?;
    let process = Command::new(std::env::current_exe()?)
        .arg("--descriptor-child")
        .env_clear()
        .env("TMPDIR", "/private/tmp")
        .stdin(Stdio::from(OwnedFd::from(worker)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    // Reap even when the ordinary append or either save fails. End the child's input alone, so an
    // answer it still writes cannot fail it and hide why this side gave up.
    let mut child = Worker { process, control };
    let result = child.ready().and_then(|()| run(&mut child));
    match child.control.shutdown(std::net::Shutdown::Write) {
        Err(error) if error.kind() != io::ErrorKind::NotConnected => return Err(error),
        Err(_) | Ok(()) => {}
    }
    let status = create_recording_reap(&mut child.process, 100)?;
    if status.success() {
        return result;
    }

    let gave_up = result.err().map(|error| error.to_string());
    let unread = answer::unread(&mut child.control)?;
    let reasons: Vec<_> = gave_up.into_iter().chain([unread]).collect();
    Err(io::Error::other(format!(
        "the controlled child failed with {status}: {}",
        reasons.join("\n")
    )))
}

// This one-shot headless process can inherit files or pipes from the launcher.
// Leave them open here, but keep them out of the child we are about to inspect.
fn create_recording_exclude_inherited() -> io::Result<()> {
    // Allow the scanner's 8,192 descriptors plus one slot to detect truncation.
    let mut entries = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        };
        8193
    ];
    let size = i32::try_from(size_of_val(entries.as_slice())).map_err(io::Error::other)?;
    // SAFETY: proc_pidinfo writes at most size bytes of descriptor numbers and types.
    let bytes = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            entries.as_mut_ptr().cast(),
            size,
        )
    };
    if bytes <= 0 || bytes >= size || bytes % libc::PROC_PIDLISTFD_SIZE != 0 {
        return Err(io::Error::other("cannot list all inherited descriptors"));
    }
    let count = usize::try_from(bytes / libc::PROC_PIDLISTFD_SIZE).map_err(io::Error::other)?;
    for entry in &entries[..count] {
        if entry.proc_fd > libc::STDERR_FILENO {
            // SAFETY: F_SETFD takes a flag, and affects only this process's descriptor.
            if unsafe { libc::fcntl(entry.proc_fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

fn create_recording_reap(
    process: &mut Child,
    attempts: usize,
) -> io::Result<std::process::ExitStatus> {
    for _ in 0..attempts {
        if let Some(status) = process.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let killed = process.kill();
    let status = process.wait()?;
    killed?;
    Ok(status)
}

fn capture<const N: usize>(
    first: &mut Worker,
    sources: [Source; N],
    replay: Replay,
) -> io::Result<Trial> {
    let (root, ordinary) = capture_start()?;
    let recording = root.join("files");
    let timebase = Timebase::read()?;
    let start = retention_reading(timebase)?;
    let mut trial = capture_writers(first, sources, &root, &start)?;
    let mut appender = capture_appender(&ordinary, &start)?;
    let history = if matches!(replay, Replay::Coverage) {
        coverage::capture(&root, &mut appender, &mut trial)?
    } else {
        capture_ticks(timebase, first, replay, &mut appender, &mut trial)?
    };
    first.control.shutdown(std::net::Shutdown::Write)?;
    appender.end();

    let mut files = Err("Off");
    let mut network = if matches!(replay, Replay::Coverage) {
        Ok(())
    } else {
        Err("Off")
    };
    let now = retention_reading(timebase)?;
    for source in sources {
        let status = match source {
            Source::Files => &mut files,
            Source::Network => &mut network,
        };
        *status = match trial.save(&now, source) {
            Ok(()) | Err(SaveError::Gap(Gap::Failed(Failure::Gone))) => Ok(()),
            Err(error) => Err(capture_failure(&error)),
        };
    }
    trial
        .stop(&now)
        .map_err(|error| io::Error::other(format!("stopping failed: {error:?}")))?;

    Ok(Trial {
        recording,
        root,
        history,
        processes: trial
            .enrollment()
            .iter()
            .flatten()
            .map(|identity| format!("{:032x}:{}", now.boot, identity.unique_id))
            .collect(),
        clock: current_time,
        files,
        network,
    })
}

fn capture_start() -> io::Result<(PathBuf, Recording)> {
    let root = scratch::directory().join("descriptors");
    DirBuilder::new().mode(0o700).create(&root)?;
    let recording = root.join("files");
    let ordinary =
        Recording::create_trial(&recording).map_err(|error| io::Error::other(error.to_string()))?;
    Ok((root, ordinary))
}

fn capture_writers<const N: usize>(
    first: &mut Worker,
    sources: [Source; N],
    root: &std::path::Path,
    start: &ClockReading,
) -> io::Result<descriptors::Trial<N>> {
    let mut stores = Vec::with_capacity(N);
    for source in sources {
        let store = Store::allow_minutes(root, source, start)
            .map_err(|error| io::Error::other(format!("starting storage failed: {error:?}")))?;
        stores.push(store);
    }
    let stores: [Store; N] = stores.try_into().unwrap_or_else(|_| unreachable!());
    let trial = descriptors::Trial::new(stores, &mut [&mut first.process])?;
    if !matches!(trial.enrollment(), [Ok(_)]) {
        return Err(io::Error::other("could not enroll the first child"));
    }
    Ok(trial)
}

fn capture_ticks<const N: usize>(
    timebase: Timebase,
    first: &mut Worker,
    replay: Replay,
    appender: &mut Appender,
    trial: &mut descriptors::Trial<N>,
) -> io::Result<History> {
    let mut samples = Samples::new(timebase)?;
    let mut history = History::default();
    let mut take = |tick, trial: &mut descriptors::Trial<N>, departing: Option<&Worker>| {
        samples.take(appender, trial, &mut history, tick, departing)
    };

    let before = take(1, trial, None)?;
    if matches!(replay, Replay::History { .. } | Replay::Details) {
        history.opened = capture_ticks_history(first, trial, before, replay, take)?;
    }
    samples.collector.stop_following()?;

    Ok(history)
}

struct Samples {
    timebase: Timebase,
    collector: Collector,
    meter: Meter,
    fill: SecondFill,
    second: Second,
}

impl Samples {
    fn new(timebase: Timebase) -> io::Result<Self> {
        let (mut collector, _) = Collector::new_with_identity(timebase)?;
        let mut meter = Meter::default();
        collector.read_system(&mut meter)?;
        let fill = SecondFill::new(&collector, collector::processes::own_pid()?);

        Ok(Self {
            timebase,
            collector,
            meter,
            fill,
            second: Second::new(),
        })
    }

    fn take<const N: usize>(
        &mut self,
        appender: &mut Appender,
        trial: &mut descriptors::Trial<N>,
        history: &mut History,
        tick: u64,
        departing: Option<&Worker>,
    ) -> io::Result<u64> {
        let times = capture_ticks_read(&mut self.collector, &mut self.meter, self.timebase, tick)?;
        self.fill.fill(
            &mut self.second,
            &self.collector,
            tick,
            &times,
            ProgramReference::number,
        );
        capture_ticks_select(&mut self.second, trial.enrollment(), history);
        history.seconds.push(capture_ticks_record(
            appender,
            trial,
            &self.second,
            departing,
        )?);

        Ok(times.awake_ns)
    }
}

fn capture_ticks_history<const N: usize>(
    first: &mut Worker,
    trial: &mut descriptors::Trial<N>,
    before: u64,
    replay: Replay,
    mut take: impl FnMut(u64, &mut descriptors::Trial<N>, Option<&Worker>) -> io::Result<u64>,
) -> io::Result<Option<Box<[Opened; 2]>>> {
    // Start the second child only after the first ordinary and private
    // samples. Keep both writers and the recording open across its arrival.
    let second_opened = create_recording_child(|second| {
        // Give every observed process and tick distinct counts. Leave
        // room for the second child's final change after the gap.
        first.add_pair()?;
        for _ in 1..PAIRS_MAX {
            second.add_pair()?;
        }
        trial
            .enroll_child(&mut second.process)
            .map_err(|error| io::Error::other(format!("late enrollment failed: {error:?}")))?;
        let after = take(2, trial, None)?;
        // Delaying enrollment alone must not pass for a late process start.
        let [_, Ok(arrival)] = trial.enrollment() else {
            return Err(io::Error::other("missing second child"));
        };
        if !(before < arrival.start_awake_ns && arrival.start_awake_ns <= after) {
            return Err(io::Error::other("child did not start between samples"));
        }
        take(3, trial, None)?;
        first.add_pair()?;
        second.add_pair()?;
        take(4, trial, None)?;
        let opened = matches!(replay, Replay::Details)
            .then(|| Opened::request(&mut second.control))
            .transpose()?;

        // Exit between the ordinary append and private scan. Keep the child
        // unreaped through the next sweep so the tracker can read its exit.
        first.add_pair()?;
        take(5, trial, Some(second))?;
        first.add_pair()?;
        take(6, trial, None)?;
        Ok(opened)
    })?;

    for tick in 7..=8 {
        first.add_pair()?;
        take(tick, trial, None)?;
    }
    match second_opened {
        Some(second) => Ok(Some(Box::new([
            Opened::request(&mut first.control)?,
            second,
        ]))),
        None => Ok(None),
    }
}

fn capture_ticks_read(
    collector: &mut Collector,
    meter: &mut Meter,
    timebase: Timebase,
    tick: u64,
) -> io::Result<clock::ObservationTimes> {
    let delay = if tick == 1 {
        100_000_000
    } else {
        1_000_000_000
    };
    let deadline = clock::now().strict_add(timebase.ticks(delay)?);
    collector.wait_until(deadline, EVENTS_PER_TICK_MAX, meter)?;
    let times = observation_times(timebase)?;
    collector.read_battery(times.continuous_ns, meter)?;
    collector.read_disks(times.continuous_ns, meter)?;
    collector.read_system(meter)?;
    collector.read(meter)?;
    collector.prepare_process_gpu();

    Ok(times)
}

// The ordinary sweep sees the whole machine. Only the controlled lifetimes
// and per-core CPU ticks may reach the scratch recording or private scan.
fn capture_ticks_select(
    second: &mut Second,
    enrolled: &[Result<ProcessIdentity, Failure>],
    history: &mut History,
) {
    let matches = |identity: &ProcessIdentity, child: &ProcessIdentity| {
        identity.pid == child.pid
            && identity.unique_id != 0
            && identity.unique_id == child.unique_id
    };
    let selected = |identity: &ProcessIdentity| {
        enrolled
            .iter()
            .flatten()
            .any(|child| matches(identity, child))
    };
    second.processes.retain(|row| selected(&row.identity));
    // What started a child is a program of the whole machine.
    second.starters.clear();
    second.events.retain(|event| selected(&event.identity));
    second.network.clear();
    second.coalitions.clear();
    second.labels.clear();
    second.label_text.clear();
    second.tick.sources = 0;
    let readings = [
        "cpu_user_ticks",
        "cpu_system_ticks",
        "cpu_nice_ticks",
        "cpu_idle_ticks",
    ]
    .map(code);
    second
        .machine
        .retain(|value| readings.contains(&value.series.reading));

    if let [_, Ok(child)] = enrolled {
        for event in &second.events {
            if matches(&event.identity, child) {
                match event.kind {
                    EventKind::Start { .. } => history.second_start_ticks.push(second.tick.tick),
                    EventKind::Exit(_) => history.second_exit_ticks.push(second.tick.tick),
                    EventKind::Exec => (),
                }
            }
        }
    }
}

fn capture_ticks_record<const N: usize>(
    appender: &mut Appender,
    trial: &mut descriptors::Trial<N>,
    second: &Second,
    departing: Option<&Worker>,
) -> io::Result<u64> {
    let outcome = appender.append(second, |_| Program {
        executable_name: b"controlled",
        app_path: None,
    });
    if outcome != Outcome::Written {
        return Err(io::Error::other(format!(
            "ordinary append failed: {outcome:?}"
        )));
    }

    let position = appender.position(second.tick.tick);
    if let Some(child) = departing {
        child.exit_unreaped()?;
    }
    // Keep the third ordinary sample without a private observation.
    if second.tick.tick != 3 {
        trial.record(position, second);
        // The trial drops a scan that ends over a second after its reading. Say so, since the
        // card shows that second as it shows one whose save was lost.
        let limit_ns = second.tick.continuous_ns.strict_add(1_000_000_000);
        if current_time()?.continuous_ns >= limit_ns {
            return Err(io::Error::other(format!(
                "this Mac was too busy to scan tick {} within its second",
                second.tick.tick
            )));
        }
    }

    let place = descriptors::place_of(position, second)
        .ok_or_else(|| io::Error::other("ordinary append lost its place"))?;
    if departing.is_some() {
        // A missing process row or a skipped scan would give the same empty
        // card. Check that the scanner actually found the child gone.
        let [_, Ok(child)] = trial.enrollment() else {
            return Err(io::Error::other("missing second child"));
        };
        for source in [Source::Files, Source::Network] {
            if trial.report(place, *child, source) != Err(Gap::Failed(Failure::Gone)) {
                return Err(io::Error::other("scan did not observe the departure"));
            }
        }
    }

    Ok(place.name().wall_second)
}

fn capture_failure(error: &SaveError) -> &'static str {
    use recording_files::lifecycle::sensitive::Error;
    match error {
        SaveError::Gap(Gap::Full) | SaveError::Storage(Error::Full) => "Full",
        SaveError::Gap(Gap::Expired) | SaveError::Storage(Error::Expired) => "Expired",
        SaveError::Gap(Gap::Failed(Failure::Denied)) | SaveError::Storage(Error::Denied) => {
            "Denied"
        }
        SaveError::Gap(Gap::Off) => "Off",
        SaveError::Gap(Gap::Missed | Gap::Failed(_)) => "Missed",
        SaveError::Storage(_) => "Unavailable",
    }
}

fn run_identity() -> io::Result<[u8; 16]> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn capture_appender(recording: &Recording, start: &ClockReading) -> io::Result<Appender> {
    let mut bytes = [0; 64];
    let facts = Facts {
        cpu_cores: Some(u32::try_from(cpu_limit()?).map_err(io::Error::other)?),
        ..Facts::default()
    };
    let length = facts_encode(&facts, &mut bytes).map_err(|_| io::ErrorKind::InvalidData)?;
    let run = Run {
        boot: start.boot,
        identity: run_identity()?,
        shared: Shared::new(),
    };
    let start = AppenderStart {
        retention_offset_ns: Clock::started_at(start).offset_ns(),
        facts: &bytes[..length],
    };
    Appender::new(recording, run, &start)
}

pub fn child() -> Result<(), String> {
    child_hold().map_err(|error| {
        let failure = format!("controlled child failed: {error}");
        // The parent leaves this process no standard error, so its socket carries the reason.
        let told = io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .and_then(|control| answer::fail(&mut control.into(), &failure));
        match told {
            Ok(()) => failure,
            Err(untold) => format!("{failure}, which its parent never heard: {untold}"),
        }
    })
}

fn child_hold() -> io::Result<()> {
    child_hold_check()?;
    let mut control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    if std::env::var_os(scratch::RETAIN).is_some() || !control.peer_addr()?.is_unnamed() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // The CPU trial holds three children through 330 ticks and a restart.
    // Closing the parent socket still ends the wait immediately.
    control.set_read_timeout(Some(Duration::from_secs(420)))?;
    control.set_write_timeout(Some(WITHIN))?;
    let root = scratch::directory();
    let file = File::create_new(root.join("trial-file"))?;
    let local = UnixListener::bind(root.join("trial-socket"))?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let client = TcpStream::connect_timeout(&listener.local_addr()?, WITHIN)?;
    let (server, peer) = child_hold_accept(&listener)?;
    if peer != client.local_addr()? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Acknowledge a pair only once both descriptors are open. EOF releases all resources.
    let mut pairs = Vec::with_capacity(PAIRS_MAX);
    for index in 0..=PAIRS_MAX {
        control.write_all(&[answer::READY])?;
        let mut command = [0];
        if control.read(&mut command)? == 0 {
            break;
        }
        if command == *b"M" && index == 0 {
            // Keep the connected pair but remove the listener. The eight
            // extra files bring the holder to thirteen file-side entries.
            drop(listener);
            let mut files = Vec::with_capacity(8);
            for slot in 0..8 {
                files.push(File::create_new(root.join(format!("held-{slot}")))?);
            }
            control.write_all(&[answer::READY])?;
            if control.read(&mut command)? != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(());
        }
        if command == *b"?" || command == *b"=" {
            let mut opened = Opened::held(&file, &local, &listener, &client, &server, &pairs)?;
            if command == *b"=" {
                opened.replace_pair(&mut control, &mut pairs)?;
            }
            return opened.send_and_wait(&mut control);
        }
        if command != *b"+" || index == PAIRS_MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        pairs.push((
            File::create_new(root.join(format!("trial-file-{index}")))?,
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?,
        ));
    }
    drop((file, local, listener, client, server, pairs));
    Ok(())
}

// Refuse any unexpected inherited descriptor before the parent can take a snapshot.
// The parent supplies all three standard streams. A fourth slot detects truncation.
fn child_hold_check() -> io::Result<()> {
    let mut entries = [0_u8; 4 * size_of::<libc::proc_fdinfo>()];
    let size = i32::try_from(entries.len()).map_err(io::Error::other)?;
    // SAFETY: The buffer is writable for exactly size bytes. No entry is interpreted.
    let bytes = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            entries.as_mut_ptr().cast(),
            size,
        )
    };
    if bytes != 3 * libc::PROC_PIDLISTFD_SIZE {
        let count = bytes / libc::PROC_PIDLISTFD_SIZE;
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("it holds {count} of at most 4 descriptors read, where 3 were given"),
        ));
    }
    Ok(())
}

// The local connection may finish just before the listener sees the handshake.
fn child_hold_accept(listener: &TcpListener) -> io::Result<(TcpStream, std::net::SocketAddr)> {
    listener.set_nonblocking(true)?;
    for _ in 0..100 {
        match listener.accept() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[test]
fn only_the_controlled_lifetimes_reach_the_recording_even_at_the_scan_gap() {
    // Mix in a reused PID, an unrelated PID and an unknown identity at
    // the tick that has no private scan. Check both ordinary lists.
    use recording_files::second::{
        Attribution, PROCESS_READINGS, SecondEvent, SecondProcess, Usage,
    };

    let child = ProcessIdentity {
        pid: 40,
        unique_id: 100,
        pid_version: 1,
        start_awake_ns: 1,
    };
    let mut second = Second::new();
    second.tick.tick = 3;
    for (number, identity) in [
        (
            1,
            ProcessIdentity {
                unique_id: 99,
                ..child
            },
        ),
        (2, child),
        (3, ProcessIdentity { pid: 41, ..child }),
        (
            4,
            ProcessIdentity {
                unique_id: 0,
                ..child
            },
        ),
    ] {
        second.processes.push(SecondProcess {
            identity,
            program: 0,
            usage: Usage::read([0; PROCESS_READINGS]),
            attribution: Attribution::App,
        });
        second.events.push(SecondEvent {
            number,
            identity,
            program: 0,
            kind: EventKind::Exec,
            exit: None,
        });
    }
    let row = second.processes[1];
    let event = second.events[1];

    capture_ticks_select(&mut second, &[Ok(child)], &mut History::default());

    assert_eq!(second.processes, [row]);
    assert_eq!(second.events, [event]);
}
