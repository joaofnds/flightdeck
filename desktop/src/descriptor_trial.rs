//! One private recording for headless inspection. All children exit before the first query.
use collector::clock::Timebase;
use collector::descriptors::{self, Failure, Gap, SaveError};
use collector::machine::{Machine, cpu_limit};
use collector::recording::{observation_times, retention_reading};
use model::programs::Program;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::sensitive::descriptors::{Source, Store};
use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use recording_files::machine::code;
use recording_files::retention::{Clock, ClockReading};
use recording_files::second::{
    Absence, Attribution, EventKind, ExitNoticed, FOOTPRINT_BYTES, MachineValue,
    PROCESS_GAUGE_FIRST, PROCESS_READINGS, ProcessIdentity, RESIDENT_BYTES, Second, SecondEvent,
    SecondProcess, Series, THREADS, Usage,
};
use std::fs::{DirBuilder, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub struct Trial {
    pub recording: PathBuf,
    pub root: PathBuf,
    pub seconds: Vec<u64>,
    pub processes: Vec<String>,
    pub clock: fn() -> io::Result<ClockReading>,
    pub files: Result<u128, &'static str>,
    pub network: Result<u128, &'static str>,
}

fn current_time() -> io::Result<ClockReading> {
    retention_reading(Timebase::read()?)
}

const WITHIN: Duration = Duration::from_secs(10);
const PAIRS_MAX: usize = 7;

#[derive(Clone, Copy)]
enum Replay {
    Single,
    History,
}

pub fn create(mode: &str) -> Result<Trial, String> {
    if std::env::var_os(scratch::RETAIN).is_some() {
        return Err("a descriptor trial cannot retain its scratch directory".into());
    }
    if !matches!(mode, "files" | "network" | "both" | "history") {
        return Err("choose files, network, both or history".into());
    }
    create_recording_exclude_inherited().map_err(|error| error.to_string())?;
    create_recording_child(|first| match mode {
        "files" => capture(first, [Source::Files], Replay::Single),
        "network" => capture(first, [Source::Network], Replay::Single),
        "both" => capture(first, [Source::Files, Source::Network], Replay::Single),
        "history" => capture(first, [Source::Files, Source::Network], Replay::History),
        _ => unreachable!(),
    })
    .map_err(|error| format!("descriptor trial failed: {error}"))
}

struct Worker {
    process: Child,
    control: UnixStream,
}

impl Worker {
    fn ready(&mut self) -> io::Result<()> {
        let mut reply = [0];
        self.control.read_exact(&mut reply)?;
        if reply != *b"r" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn add_pair(&mut self) -> io::Result<()> {
        self.control.write_all(b"+")?;
        self.ready()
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

    // Close the socket and reap even when the ordinary append or either save fails.
    let mut child = Worker { process, control };
    let result = child.ready().and_then(|()| run(&mut child));
    drop(child.control);
    let status = create_recording_reap(&mut child.process)?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "the controlled child failed with {status}"
        )));
    }
    result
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

fn create_recording_reap(process: &mut Child) -> io::Result<std::process::ExitStatus> {
    for _ in 0..100 {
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
    let root = scratch::directory().join("descriptors");
    DirBuilder::new().mode(0o700).create(&root)?;
    let recording = root.join("files");
    let timebase = Timebase::read()?;
    let start = retention_reading(timebase)?;
    let mut files = Err("Off");
    let mut network = Err("Off");
    let mut stores = Vec::with_capacity(N);
    for source in sources {
        let permission = grant()?;
        let store = Store::start_minutes(&root, source, permission, &start)
            .map_err(|error| io::Error::other(format!("starting storage failed: {error:?}")))?;
        match source {
            Source::Files => files = Ok(permission),
            Source::Network => network = Ok(permission),
        }
        stores.push(store);
    }
    let stores: [Store; N] = stores.try_into().unwrap_or_else(|_| unreachable!());
    let mut trial = descriptors::Trial::new(stores, &mut [&mut first.process])?;
    let ordinary =
        Recording::create_trial(&recording).map_err(|error| io::Error::other(error.to_string()))?;
    let mut appender = capture_appender(&ordinary, &start)?;
    let seconds = capture_ticks(timebase, first, replay, &mut appender, &mut trial)?;
    // Both saves can outlast a child's control timeout. Only the scans need live children.
    first.control.shutdown(std::net::Shutdown::Write)?;
    appender.end();
    let now = retention_reading(timebase)?;
    for source in sources {
        if let Err(error) = trial.save(&now, source) {
            let status = match source {
                Source::Files => &mut files,
                Source::Network => &mut network,
            };
            *status = Err(capture_failure(&error));
        }
    }
    trial
        .stop(&now)
        .map_err(|error| io::Error::other(format!("stopping failed: {error:?}")))?;
    Ok(Trial {
        recording,
        root,
        seconds,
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

fn capture_ticks<const N: usize>(
    timebase: Timebase,
    first: &mut Worker,
    replay: Replay,
    appender: &mut Appender,
    trial: &mut descriptors::Trial<N>,
) -> io::Result<Vec<u64>> {
    let mut machine = Machine::new(cpu_limit()?)?;
    machine.read()?;
    let mut seconds = Vec::with_capacity(7);
    let mut previous = None;
    let mut take = |tick,
                    trial: &mut descriptors::Trial<N>,
                    reaped: Option<&ProcessIdentity>|
     -> io::Result<u64> {
        let mut second = capture_second(timebase, &mut machine, tick, trial.enrollment(), reaped)?;
        second.tick.elapsed_ns =
            previous.and_then(|before| second.tick.continuous_ns.checked_sub(before));
        previous = Some(second.tick.continuous_ns);
        seconds.push(capture_ticks_record(appender, trial, &second)?);
        Ok(second.tick.awake_ns)
    };

    let before = take(1, trial, None)?;
    if matches!(replay, Replay::History) {
        // Start the second child only after the first ordinary and private
        // samples. Keep both writers and the recording open across its arrival.
        let departed = create_recording_child(|second| {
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
            let arrival = *arrival;
            if !(before < arrival.start_awake_ns && arrival.start_awake_ns <= after) {
                return Err(io::Error::other("child did not start between samples"));
            }
            take(3, trial, None)?;
            first.add_pair()?;
            second.add_pair()?;
            take(4, trial, None)?;
            Ok(arrival)
        })?;

        // The helper has reaped the child. Keep its enrollment for history,
        // but never read its potentially reused PID in another ordinary tick.
        for tick in 5..=7 {
            first.add_pair()?;
            take(tick, trial, Some(&departed))?;
        }
    }
    Ok(seconds)
}

fn capture_ticks_record<const N: usize>(
    appender: &mut Appender,
    trial: &mut descriptors::Trial<N>,
    second: &Second,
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
    // Keep the third ordinary sample without a private observation.
    if second.tick.tick != 3 {
        trial.record(position, second);
    }

    let place = descriptors::place_of(position, second)
        .ok_or_else(|| io::Error::other("ordinary append lost its place"))?;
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

fn grant() -> io::Result<u128> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u128::from_ne_bytes(bytes))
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
        identity: grant()?.to_ne_bytes(),
        shared: Shared::new(),
    };
    let start = AppenderStart {
        retention_offset_ns: Clock::started_at(start).offset_ns(),
        facts: &bytes[..length],
    };
    Appender::new(recording, run, &start)
}

fn capture_second(
    timebase: Timebase,
    machine: &mut Machine,
    tick: u64,
    identities: &[Result<ProcessIdentity, Failure>],
    reaped: Option<&ProcessIdentity>,
) -> io::Result<Second> {
    let mut second = Second::new();
    let baseline = machine.cpus().to_vec();
    std::thread::sleep(Duration::from_millis(if tick == 1 { 100 } else { 1000 }));
    machine.read()?;
    let times = observation_times(timebase)?;
    second.tick.tick = tick;
    second.tick.wall_ns = times.wall_ns;
    second.tick.continuous_ns = times.continuous_ns;
    second.tick.awake_ns = times.awake_ns;
    for (index, (before, after)) in baseline.iter().zip(machine.cpus()).enumerate() {
        let instance = u32::try_from(index).map_err(io::Error::other)?;
        for (name, first, last) in [
            ("cpu_user_ticks", before.user, after.user),
            ("cpu_system_ticks", before.system, after.system),
            ("cpu_nice_ticks", before.nice, after.nice),
            ("cpu_idle_ticks", before.idle, after.idle),
        ] {
            let series = Series {
                reading: code(name),
                instance,
            };
            let change = last.checked_sub(first).ok_or(io::ErrorKind::InvalidData)?;
            second.machine.push(MachineValue {
                series,
                value: i64::from(change),
            });
        }
    }

    for &identity in identities {
        let identity =
            identity.map_err(|error| io::Error::other(format!("enrollment failed: {error:?}")))?;
        if Some(&identity) != reaped {
            capture_process(timebase, identity, &mut second)?;
        } else if tick == 5 {
            // The first tick after wait observes an exit without a live sample.
            second.events.push(SecondEvent {
                number: 1,
                identity,
                program: 0,
                kind: EventKind::Exit(ExitNoticed::AlreadyExited),
                exit: None,
            });
        }
    }
    Ok(second)
}

fn capture_process(
    timebase: Timebase,
    identity: ProcessIdentity,
    second: &mut Second,
) -> io::Result<()> {
    // The trial reads only gauges and keeps no counter baseline.
    let process = collector::processes::read(timebase, identity.pid)?
        .map_err(|error| io::Error::other(format!("child reading failed: {error:?}")))?;
    let mut usage = Usage::read([0; PROCESS_READINGS]);
    for index in 0..PROCESS_GAUGE_FIRST {
        usage.withhold(index, Absence::NoBaseline);
    }
    usage.values[RESIDENT_BYTES] =
        i64::try_from(process.usage.resident_bytes).map_err(io::Error::other)?;
    usage.values[FOOTPRINT_BYTES] =
        i64::try_from(process.usage.footprint_bytes).map_err(io::Error::other)?;
    usage.values[THREADS] = i64::from(process.task.threads);
    second.processes.push(SecondProcess {
        identity,
        program: 0,
        attribution: Attribution::App,
        usage,
    });
    Ok(())
}

pub fn child() -> Result<(), String> {
    child_hold().map_err(|error| format!("controlled child failed: {}", error.kind()))
}

fn child_hold() -> io::Result<()> {
    child_hold_check()?;
    let mut control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    if std::env::var_os(scratch::RETAIN).is_some() || !control.peer_addr()?.is_unnamed() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // The first child can also wait through the second child's startup.
    control.set_read_timeout(Some(WITHIN * 2))?;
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
        control.write_all(b"r")?;
        let mut command = [0];
        if control.read(&mut command)? == 0 {
            break;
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
        return Err(io::ErrorKind::PermissionDenied.into());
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
