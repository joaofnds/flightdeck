//! One private recording for headless inspection. The child is gone before the first query.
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
    Absence, Attribution, FOOTPRINT_BYTES, MachineValue, PROCESS_GAUGE_FIRST, PROCESS_READINGS,
    ProcessIdentity, RESIDENT_BYTES, Second, SecondProcess, Series, THREADS, Usage,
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
    pub second: u64,
    pub process: String,
    pub clock: fn() -> io::Result<ClockReading>,
    pub files: Result<u128, &'static str>,
    pub network: Result<u128, &'static str>,
}

fn current_time() -> io::Result<ClockReading> {
    retention_reading(Timebase::read()?)
}

const WITHIN: Duration = Duration::from_secs(10);

pub fn create(mode: &str) -> Result<Trial, String> {
    if std::env::var_os(scratch::RETAIN).is_some() {
        return Err("a descriptor trial cannot retain its scratch directory".into());
    }
    match mode {
        "files" => create_recording([Source::Files]),
        "network" => create_recording([Source::Network]),
        "both" => create_recording([Source::Files, Source::Network]),
        _ => return Err("choose files, network or both".into()),
    }
    .map_err(|error| format!("descriptor trial failed: {error}"))
}

fn create_recording<const N: usize>(sources: [Source; N]) -> io::Result<Trial> {
    create_recording_exclude_inherited()?;
    let (mut control, worker) = UnixStream::pair()?;
    control.set_read_timeout(Some(WITHIN))?;
    let mut process = Command::new(std::env::current_exe()?)
        .arg("--descriptor-child")
        .env_clear()
        .env("TMPDIR", "/private/tmp")
        .stdin(Stdio::from(OwnedFd::from(worker)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    // Close the socket and reap even when the ordinary append or either save fails.
    let result = control
        .read_exact(&mut [0])
        .and_then(|()| capture(&mut process, sources));
    drop(control);
    let status = create_recording_reap(&mut process)?;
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

fn capture<const N: usize>(child: &mut Child, sources: [Source; N]) -> io::Result<Trial> {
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
    let mut trial = descriptors::Trial::new(stores, &mut [child])?;
    let identity = trial.enrollment()[0]
        .map_err(|error| io::Error::other(format!("enrollment failed: {error:?}")))?;
    let ordinary =
        Recording::create_trial(&recording).map_err(|error| io::Error::other(error.to_string()))?;
    let mut appender = capture_appender(&ordinary, &start)?;
    let second = capture_second(timebase, identity)?;
    let outcome = appender.append(&second, |_| Program {
        executable_name: b"controlled",
        app_path: None,
    });
    if outcome != Outcome::Written {
        return Err(io::Error::other(format!(
            "ordinary append failed: {outcome:?}"
        )));
    }
    let position = appender.position(second.tick.tick);
    trial.record(position, &second);
    appender.end();
    let place = descriptors::place_of(position, &second)
        .ok_or_else(|| io::Error::other("ordinary append lost its place"))?;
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
        second: place.name().wall_second,
        process: format!("{:032x}:{}", now.boot, identity.unique_id),
        clock: current_time,
        files,
        network,
    })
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

fn capture_second(timebase: Timebase, identity: ProcessIdentity) -> io::Result<Second> {
    let mut second = Second::new();
    let mut machine = Machine::new(cpu_limit()?)?;
    machine.read()?;
    let baseline = machine.cpus().to_vec();
    std::thread::sleep(Duration::from_millis(100));
    machine.read()?;
    let times = observation_times(timebase)?;
    second.tick.tick = 1;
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

    // Only gauges are known on this child's first observation.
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
    Ok(second)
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
    control.set_read_timeout(Some(WITHIN))?;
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
    control.write_all(b"r")?;
    if control.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    drop((file, local, listener, client, server));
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
