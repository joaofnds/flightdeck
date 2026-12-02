//! The recording process of a test build, `collector --files`, which the app starts on a
//! recording of its own, starts again after an exit, and ends at its quit
//! (docs/recording-format.md, How the app runs the recording process).
use std::io::{self, BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use policy::{Action, Policy};

use crate::self_reports::SelfReports;

#[path = "recording_process_policy.rs"]
mod policy;

#[cfg(test)]
#[path = "recording_process_tests.rs"]
mod tests;

/// The lines kept that the app has not taken yet. The process writes one at each change of its
/// state, so the app, which takes them every tick, never falls this far behind.
const LINES_MAX: usize = 64;
/// How long a quit lets the process seal its last file before it is killed.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long the app waits, once the process has exited, for the last line it wrote.
const LAST_LINE_LIMIT: Duration = Duration::from_secs(1);
const WAIT_INTERVAL: Duration = Duration::from_millis(20);

const _: () = assert!(
    QUIT_LIMIT
        .as_millis()
        .is_multiple_of(WAIT_INTERVAL.as_millis())
);

pub(super) struct Configuration {
    /// The collector of this build, which records into files with `--files`.
    pub binary: PathBuf,
    pub recording: PathBuf,
}

pub(super) struct RecordingProcess {
    configuration: Configuration,
    policy: Policy,
    running: Option<Running>,
    /// The moment the app began supervising, which the policy's times count from.
    began: Instant,
    /// The files mode reports no cost of its own yet, so the window's own page shows none.
    reports: SelfReports,
}

/// A recording process and the lines it writes on its standard output, which a thread of its
/// own reads, so a tick never waits on the pipe.
struct Running {
    child: Child,
    lines: Receiver<String>,
}

impl RecordingProcess {
    pub fn new(configuration: Configuration) -> Self {
        Self {
            configuration,
            policy: Policy::new(),
            running: None,
            began: Instant::now(),
            reports: SelfReports::default(),
        }
    }

    /// Takes what the process wrote and whether it exited, and starts one where the policy says.
    pub fn tick(&mut self) {
        let now = self.began.elapsed();
        if let Some(running) = &mut self.running {
            tick_lines(running, &mut self.policy);
            match tick_exit(running) {
                Ok(Some(how)) => {
                    tick_last_lines(running, &mut self.policy);
                    self.policy.exited(now, &how);
                    self.running = None;
                }
                Ok(None) => {}
                Err(error) => eprintln!("Flightdeck could not observe its recording: {error}"),
            }
        }
        if self.policy.step(now) == Action::Start {
            self.start(now);
        }
    }

    pub fn status(&self) -> Option<(String, bool)> {
        self.policy.status()
    }

    pub fn retry(&mut self) {
        self.policy.retry(self.began.elapsed());
    }

    #[cfg(test)]
    pub fn process_id(&self) -> Option<u32> {
        self.running.as_ref().map(|running| running.child.id())
    }

    pub fn reports(&self) -> &SelfReports {
        &self.reports
    }

    /// Asks the process to stop and waits a moment for it to seal its last file, then kills
    /// whatever of its group is left, a builder it started included, so the quit leaves no
    /// process behind.
    pub fn quit(&mut self) -> io::Result<()> {
        let Some(mut running) = self.running.take() else {
            return Ok(());
        };
        let group = running.child.id();
        group_signal(group, libc::SIGTERM)?;
        let waits = QUIT_LIMIT.as_millis() / WAIT_INTERVAL.as_millis();
        for _wait in 0..waits {
            if exited_unreaped(group)? {
                break;
            }
            std::thread::sleep(WAIT_INTERVAL);
        }
        // The process is not reaped yet, so its group's id names no other process.
        group_signal(group, libc::SIGKILL)?;
        running.child.wait()?;
        Ok(())
    }

    /// Starts the process in a process group of its own, which the builders it starts join, so
    /// one signal reaches them all. A start that fails counts as an exit at once, with its
    /// reason.
    fn start(&mut self, now: Duration) {
        assert!(self.running.is_none());
        self.policy.started(now);
        let spawned = Command::new(&self.configuration.binary)
            .arg("--files")
            .arg(&self.configuration.recording)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                let binary = self.configuration.binary.display();
                self.policy
                    .told(&format!("stopped: {binary} could not start: {error}"));
                self.policy.exited(now, "no start");
                return;
            }
        };
        let Some(stdout) = child.stdout.take() else {
            unreachable!("the standard output was piped");
        };
        let (sender, lines) = std::sync::mpsc::sync_channel(LINES_MAX);
        let reader = std::thread::Builder::new()
            .name("recording-lines".to_owned())
            .spawn(move || start_read(stdout, &sender));
        if let Err(error) = reader {
            eprintln!("Flightdeck cannot read its recording's lines: {error}");
        }
        self.running = Some(Running { child, lines });
    }
}

/// A session that goes, by a quit or by a test that failed, ends its process and the group's, so
/// none outlives it.
impl Drop for RecordingProcess {
    fn drop(&mut self) {
        if let Err(error) = self.quit() {
            eprintln!("Flightdeck could not end its recording process: {error}");
        }
    }
}

/// Reads the process's lines until it closes its standard output, passing each on.
fn start_read(stdout: ChildStdout, sender: &SyncSender<String>) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else {
            return;
        };
        if sender.send(line).is_err() {
            return;
        }
    }
}

/// Gives the policy every line the running process has written so far.
fn tick_lines(running: &Running, policy: &mut Policy) {
    for _line in 0..LINES_MAX {
        match running.lines.try_recv() {
            Ok(line) => policy.told(&line),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
        }
    }
}

/// Gives the policy the lines an exited process wrote last, its reason among them, waiting a
/// moment for the reader to reach the end of the pipe.
fn tick_last_lines(running: &Running, policy: &mut Policy) {
    let deadline = Instant::now() + LAST_LINE_LIMIT;
    for _line in 0..LINES_MAX {
        let left = deadline.saturating_duration_since(Instant::now());
        match running.lines.recv_timeout(left) {
            Ok(line) => policy.told(&line),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// How the running process exited, or `None` while it runs. Before it reaps the process, it
/// kills what is left of its group, such as a builder it started, so none outlives it, and does
/// so while the group's id can name no other process.
fn tick_exit(running: &mut Running) -> io::Result<Option<String>> {
    if !exited_unreaped(running.child.id())? {
        return Ok(None);
    }
    group_signal(running.child.id(), libc::SIGKILL)?;
    let status = running.child.wait()?;
    Ok(Some(status.to_string()))
}

/// Whether the process `pid`, a child of this app, has exited, leaving it to be reaped.
fn exited_unreaped(pid: u32) -> io::Result<bool> {
    let id = libc::id_t::from(pid);
    // SAFETY: an all-zero `siginfo_t` is a valid value of the plain C struct `waitid` fills.
    let mut information: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: `waitid` writes only the `siginfo_t` it is given, which lives through the call.
    let waited = unsafe {
        libc::waitid(
            libc::P_PID,
            id,
            &raw mut information,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if waited != 0 {
        return Err(io::Error::last_os_error());
    }
    // With WNOHANG, a child that has not exited leaves the pid zero.
    Ok(information.si_pid != 0)
}

/// Sends `signal` to every process of `group`. A group with no process left to signal is no
/// error: macOS answers `ESRCH` for a group that is gone, and `EPERM` for one whose only member
/// has exited and waits to be reaped, as the quit test met. Every process of the group is this
/// app's own process or one it started, under the app's user, so no live member refuses it.
fn group_signal(group: u32, signal: libc::c_int) -> io::Result<()> {
    let group = i32::try_from(group).map_err(io::Error::other)?;
    // SAFETY: the group is the one this app started its process in, which `process_group(0)`
    // named for that process, and the app reaps that process only after this signal.
    if unsafe { libc::killpg(group, signal) } != 0 {
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) {
            return Err(error);
        }
    }
    Ok(())
}
