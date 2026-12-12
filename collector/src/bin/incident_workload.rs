//! The parent measures CPU independently of Flightdeck with wait4. One byte on stdin
//! marks the first sweep. Each child times its entry, work and last action before exit
//! on the wall clock for joining to recorded ticks. Scheduling uses the monotonic clock.
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[cfg(test)]
#[path = "incident_workload/tests.rs"]
mod tests;

fn main() -> io::Result<()> {
    let start = Instant::now();
    let birth_ns = now_ns()?;
    let arguments = collector::arguments("incident_workload").map_err(io::Error::other)?;
    match arguments.as_slice() {
        [flag, cohort] if flag == "--child" => {
            let executable = std::env::current_exe()?;
            if executable.parent() != Some(std::env::current_dir()?.as_path())
                || !matches!(
                    executable.file_name().and_then(|name| name.to_str()),
                    Some("fd_probe_a" | "fd_probe_b" | "fd_probe_pair")
                )
            {
                return Err(io::Error::other("expected a private workload copy"));
            }
            work(cohort, start, birth_ns)
        }
        [directory, path, scenario, name]
            if directory == "--directory" && scenario == "--scenario" =>
        {
            run(Path::new(path), &schedule(name)?)
        }
        _ => Err(io::Error::other(concat!(
            "usage: incident_workload --directory PATH --scenario ",
            "early|swapped|immediate|immediate-swapped|pair"
        ))),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Lane {
    name: &'static str,
    cohort: &'static str,
    start_ms: u64,
    count: u64,
    reap_after_ms: u64,
}

fn schedule(scenario: &str) -> io::Result<[Lane; 2]> {
    let reap_after_ms = match scenario {
        "early" | "swapped" => 740,
        "immediate" | "immediate-swapped" => 0,
        "pair" => {
            let heavy = Lane {
                name: "fd_probe_pair",
                cohort: "heavy",
                start_ms: 90,
                count: 1,
                reap_after_ms: 8_740,
            };
            return Ok([
                heavy,
                Lane {
                    cohort: "light",
                    ..heavy
                },
            ]);
        }
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let early = Lane {
        name: "fd_probe_a",
        cohort: "early",
        start_ms: 90,
        count: 8,
        reap_after_ms,
    };
    let late = Lane {
        name: "fd_probe_b",
        cohort: "late",
        start_ms: 810,
        ..early
    };
    if matches!(scenario, "swapped" | "immediate-swapped") {
        Ok([
            Lane {
                name: late.name,
                ..early
            },
            Lane {
                name: early.name,
                ..late
            },
        ])
    } else {
        Ok([early, late])
    }
}

fn run(directory: &Path, lanes: &[Lane; 2]) -> io::Result<()> {
    let root = directory.canonicalize()?;
    let metadata = root.metadata()?;
    // SAFETY: geteuid has no arguments and returns the effective user ID.
    if metadata.uid() != unsafe { geteuid() } || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::other("expected a private, user-owned directory"));
    }
    if root.read_dir()?.next().transpose()?.is_some() {
        return Err(io::Error::other("expected an empty scratch directory"));
    }

    let private = root.join(format!("incident-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&private)?;
    let result = run_lanes(&private, lanes);
    fs::remove_dir_all(&private)?;
    result
}

fn run_lanes(directory: &Path, [first, second]: &[Lane; 2]) -> io::Result<()> {
    let source = std::env::current_exe()?;
    fs::copy(&source, directory.join(first.name))?;
    if second.name != first.name {
        fs::copy(&source, directory.join(second.name))?;
    }

    writeln!(
        io::stdout(),
        concat!(
            "pid\tname\tcohort\tbirth_ns\twork_start_ns\twork_end_ns",
            "\texit_ns\treap_ns\tuser_us\tsystem_us\tunique_id\tpid_version"
        )
    )?;
    io::stdout().flush()?;
    let sweep = first_sweep()?;
    // The late child lives into the next second, past the next early child's launch.
    thread::scope(|scope| {
        let other =
            thread::Builder::new().spawn_scoped(scope, || run_lane(directory, second, sweep))?;
        let result = run_lane(directory, first, sweep);
        other
            .join()
            .map_err(|_| io::Error::other("lane failed"))??;
        result
    })
}

fn run_lane(directory: &Path, lane: &Lane, sweep: Instant) -> io::Result<()> {
    for index in 0..lane.count {
        sleep_until(sweep, lane.start_ms + index * 1_000);
        let launch = Instant::now();
        let mut child = Command::new(directory.join(lane.name))
            .current_dir(directory)
            .args(["--child", lane.cohort])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        if lane.reap_after_ms > 0 {
            sleep_until(launch, lane.reap_after_ms);
        }
        report(&mut child, lane)?;
    }
    Ok(())
}

fn report(child: &mut Child, lane: &Lane) -> io::Result<()> {
    let pid = child.id();
    let (status, usage) = match reap(child) {
        Ok(usage) => usage,
        Err(error) => {
            // A wait error can leave a running child. Every launch must still be reaped.
            child.wait()?;
            return Err(error);
        }
    };
    let reap_ns = now_ns()?;
    if status != 0 {
        return Err(io::Error::other(format!("child {pid} status {status}")));
    }
    let mut stamps = [[0; 8]; 6];
    let mut output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    output.read_exact(stamps.as_flattened_mut())?;
    let [birth, work_start, work_end, exit, unique, version] = stamps.map(u64::from_ne_bytes);
    writeln!(
        io::stdout(),
        "{pid}\t{}\t{}\t{birth}\t{work_start}\t{work_end}\t{exit}\
         \t{reap_ns}\t{}\t{}\t{unique}\t{version}",
        lane.name,
        lane.cohort,
        usage.utime.microseconds()?,
        usage.stime.microseconds()?
    )
}

fn sleep_until(start: Instant, milliseconds: u64) {
    thread::sleep(Duration::from_millis(milliseconds).saturating_sub(start.elapsed()));
}

fn now_ns() -> io::Result<u64> {
    let elapsed = SystemTime::UNIX_EPOCH.elapsed().map_err(io::Error::other)?;
    u64::try_from(elapsed.as_nanos()).map_err(io::Error::other)
}

fn work(cohort: &str, start: Instant, birth_ns: u64) -> io::Result<()> {
    // SAFETY: this dedicated child has no other alarms. Bound the parent's blocking wait4.
    unsafe { alarm(15) };
    let mut creation = Err(collector::programs::CreationError::NotRead);
    collector::programs::read_creation(collector::processes::own_pid()?, false, &mut creation);
    let id = creation.map_err(|error| io::Error::other(format!("child identity: {error:?}")))?;
    let (batches, passes, lifetime_ms) = match cohort {
        "early" | "late" => (1, 48, 470),
        "heavy" => (7, 36, 8_500),
        "light" => (7, 3, 8_500),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let mut buffer = vec![0x5a; 4 * 1024 * 1024];
    sleep_until(start, 310);
    let work_start_ns = now_ns()?;
    for batch in 0..batches {
        if batch > 0 {
            sleep_until(start, 310 + batch * 1_000);
        }
        for _pass in 0..passes {
            let mut hasher = DefaultHasher::new();
            hasher.write(&buffer);
            buffer[..8].copy_from_slice(&std::hint::black_box(hasher.finish()).to_ne_bytes());
        }
    }
    if batches == 1 {
        let path = format!("write-{}", std::process::id());
        // The parent removes this file with its scratch directory after both lanes exit.
        let mut file = File::create_new(path)?;
        file.write_all(&buffer[..64 * 1024])?;
    }
    let work_end_ns = now_ns()?;
    sleep_until(start, lifetime_ms);
    let times = [
        birth_ns,
        work_start_ns,
        work_end_ns,
        now_ns()?,
        id.unique_id,
        u64::try_from(id.pid_version).map_err(io::Error::other)?,
    ]
    .map(u64::to_ne_bytes);
    io::stdout().write_all(times.as_flattened())
}

fn first_sweep() -> io::Result<Instant> {
    const POLLIN: i16 = 1;
    let mut input = PollFd {
        fd: 0,
        events: POLLIN,
        revents: 0,
    };
    // SAFETY: poll writes only the ready events of the single descriptor supplied.
    match unsafe { poll(&raw mut input, 1, 60_000) } {
        -1 => return Err(io::Error::last_os_error()),
        0 => return Err(io::ErrorKind::TimedOut.into()),
        _ => io::stdin().read_exact(&mut [0])?,
    }
    Ok(Instant::now())
}

fn reap(child: &Child) -> io::Result<(i32, Rusage)> {
    let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
    let mut status = 0;
    let mut usage = Rusage::default();
    for _attempt in 0..8 {
        // SAFETY: wait4 has exclusive access to both initialized outputs for this call.
        let result = unsafe { wait4(pid, &raw mut status, 0, &raw mut usage) };
        if result == pid {
            return Ok((status, usage));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Err(io::ErrorKind::Interrupted.into())
}

#[derive(Default)]
#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i32,
}

impl Timeval {
    fn microseconds(&self) -> io::Result<u64> {
        let seconds = u64::try_from(self.tv_sec).map_err(io::Error::other)?;
        let fraction = u64::try_from(self.tv_usec).map_err(io::Error::other)?;
        if fraction >= 1_000_000 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        seconds
            .checked_mul(1_000_000)
            .and_then(|total| total.checked_add(fraction))
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }
}

#[derive(Default)]
#[repr(C)]
struct Rusage {
    utime: Timeval,
    stime: Timeval,
    other: [i64; 14],
}

const _: () = assert!(size_of::<Rusage>() == 144);

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
    fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut Rusage) -> i32;
    fn alarm(seconds: u32) -> u32;
    fn geteuid() -> u32;
}
