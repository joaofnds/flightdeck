//! The full CPU trial as a job of launchd, which starts the app too. macOS runs a shell's children
//! on other cores and at a higher clock than the app, so a trial run from a shell would measure
//! cores the app does not run on.
use super::{benchmark, current_time, failure};
use crate::app_bundle::Bundle;
use crate::launchd::job::{self, Job};
use crate::launchd::launchctl::Launchctl;
use crate::launchd::{Label, Launchd};
use bundle_environment::BUNDLE_ENVIRONMENT;
use collector::benchmark::Workload;
use collector::system::{FactText, System};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::mem::ManuallyDrop;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

#[path = "bundle_environment.rs"]
mod bundle_environment;

const LABEL: &str = "dev.flightdeck.trial";
/// The chip whose clocks the judge counts by.
const CHIP: &str = "Apple M5 Pro";
/// How long launchd may take to start the job, which connects before it does anything else.
const START_LIMIT: Duration = Duration::from_secs(30);
const START_POLL: Duration = Duration::from_millis(50);
/// How long to wait for the reply, which the job writes whole at its end. A run that passes
/// takes about six minutes.
const REPLY_LIMIT: Duration = Duration::from_secs(600);
/// The longest reply read. A run's report is under 100 KiB.
const REPLY_BYTES_MAX: u64 = 4 << 20;
/// The most of the job's log shown.
const LOG_BYTES_MAX: u64 = 64 << 10;
const HOUR_SECONDS: u64 = 3_600;
/// How long after its start a trial can still record: launchd's time to start the job, 15 s of
/// setup and its 330 ticks.
const RECORDING_SECONDS_MAX: u64 = START_LIMIT.as_secs() + 15 + 330;

/// Runs the trial as launchd runs the app and gives the job's reply.
pub(super) fn run() -> Result<String, String> {
    let chip = System::open().machine.chip;
    let chip = chip.as_ref().map(FactText::as_str);
    if chip != Some(CHIP) {
        return Err(format!(
            "the limits are shares of the clock of an {CHIP}, and this Mac has {chip:?}"
        ));
    }
    let now = current_time().map_err(|error| error.to_string())?.wall_ns / 1_000_000_000;
    if !ends_within_its_hour(now) {
        return Err(
            "the trial would still record as the hour ends, and the CPU time of the hour's \
             builder cannot be placed: start again after the hour"
                .into(),
        );
    }

    run_through(&mut Launchctl::new(), scratch::directory())
}

/// Whether a trial started at `wall_second` stops recording before the hour it began in ends.
fn ends_within_its_hour(wall_second: u64) -> bool {
    wall_second % HOUR_SECONDS + RECORDING_SECONDS_MAX < HOUR_SECONDS
}

/// Has `launchd` run the job, whose plist, log and socket are in `root`, and removes it again.
fn run_through(launchd: &mut impl Launchd, root: &Path) -> Result<String, String> {
    let bundle = Bundle {
        label: Label::parse(LABEL)?,
        executable: std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|error| error.to_string())?,
    };
    // Registering would end a job launchd holds, which may be a trial still measuring.
    if launchd
        .holds(&bundle.label)
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "launchd holds the job of another trial: wait for it, or, where its command was \
             stopped, remove it with `launchctl bootout gui/$(id -u)/{LABEL}`"
        ));
    }

    let socket = root.join("reply.sock");
    let listener = UnixListener::bind(&socket).map_err(|error| error.to_string())?;
    let socket = socket.to_str().ok_or("the socket's path is not text")?;
    let arguments = vec!["--descriptor-trial-job".to_owned(), socket.to_owned()];
    let environment = vec![(BUNDLE_ENVIRONMENT.0.into(), BUNDLE_ENVIRONMENT.1.into())];
    let job = Job::running(&bundle, arguments, environment, root)?;

    let answered = job::register(&job, root, launchd)
        .map_err(|error| error.to_string())
        .and_then(|()| run_accept(&listener, START_LIMIT))
        .and_then(run_reply);
    eprint!("{}", run_log(root));
    crate::launchd::unregister(&bundle.label, root, launchd)
        .map_err(|error| format!("launchd kept {LABEL}: {error}, after {answered:?}"))?;

    answered
}

fn run_accept(listener: &UnixListener, limit: Duration) -> Result<UnixStream, String> {
    let text = |error: std::io::Error| error.to_string();
    listener.set_nonblocking(true).map_err(text)?;
    let started = Instant::now();
    while started.elapsed() < limit {
        match listener.accept() {
            Ok((job, _)) => {
                job.set_nonblocking(false).map_err(text)?;
                return Ok(job);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => std::thread::sleep(START_POLL),
            Err(error) => return Err(text(error)),
        }
    }
    Err(format!("the job did not start within {limit:?}"))
}

/// The line the job wrote, once the job has ended.
fn run_reply(job: UnixStream) -> Result<String, String> {
    match job.set_read_timeout(Some(REPLY_LIMIT)) {
        Ok(()) => {}
        // macOS takes no timeout once the job has closed its end, and reading then never waits.
        Err(error) if error.kind() == ErrorKind::InvalidInput => {}
        Err(error) => return Err(error.to_string()),
    }
    let mut reply = String::new();
    job.take(REPLY_BYTES_MAX)
        .read_to_string(&mut reply)
        .map_err(|error| match error.kind() {
            ErrorKind::WouldBlock => format!("the job did not reply within {REPLY_LIMIT:?}"),
            _ => error.to_string(),
        })?;
    reply
        .strip_suffix('\n')
        .map(str::to_owned)
        .ok_or_else(|| "the job ended before it had replied".into())
}

/// What the job wrote to its log, which goes with `root`.
fn run_log(root: &Path) -> String {
    let mut log = Vec::new();
    let read = File::open(root.join(format!("{LABEL}.log")))
        .and_then(|file| file.take(LOG_BYTES_MAX).read_to_end(&mut log));
    match read {
        Ok(_) => String::from_utf8_lossy(&log).into_owned(),
        Err(error) => format!("the log of the trial's job cannot be read: {error}\n"),
    }
}

/// Runs the trial inside the job and writes its reply, a failure too, to the socket at `path`.
pub(super) fn answer(path: &Path) -> std::io::Result<()> {
    // The kernel closes the socket once this process has removed its scratch folder and ended, so
    // the job is not stopped while it cleans up.
    let mut caller = ManuallyDrop::new(UnixStream::connect(path)?);
    let reply = benchmark::run(Workload::Full).unwrap_or_else(|error| failure(&error));
    writeln!(caller, "{reply}")
}

#[cfg(test)]
#[path = "control_history_job_tests.rs"]
mod tests;
