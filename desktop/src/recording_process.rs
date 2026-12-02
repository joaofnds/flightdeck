//! The recording process of a test build, `collector --files`, which the app starts on a
//! recording of its own, starts again after an exit, and ends at its quit or, through the input
//! it holds, at its own end however it comes (docs/recording-format.md, How the app runs the
//! recording process).
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use collector::files::told;
use policy::{Action, Policy};

use crate::self_reports::SelfReports;

#[path = "recording_process_policy.rs"]
mod policy;

#[cfg(test)]
#[path = "recording_process_tests.rs"]
mod tests;

/// The lines kept that the app has not taken yet. The process writes one at each change of its
/// state, so the app, which takes them every tick, never falls this far behind, and each line is
/// at most `told::LINE_BYTES_MAX`, so what they hold has a bound.
const LINES_MAX: usize = 64;
/// How long a quit lets the process seal its last file before its group is killed.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long the app waits, once the process has exited, for the last line it wrote.
const LAST_LINE_LIMIT: Duration = Duration::from_secs(1);
const WAIT_INTERVAL: Duration = Duration::from_millis(20);

const _: () = assert!(
    QUIT_LIMIT
        .as_millis()
        .is_multiple_of(WAIT_INTERVAL.as_millis())
);

/// The collector of this test build, which records into files with `--files`, with
/// `recording_build` beside it: the root workspace's, in the target directory both workspaces
/// share where `CARGO_TARGET_DIR` names one, and in its own otherwise.
pub(super) fn collector_of_this_build() -> PathBuf {
    let target = match option_env!("CARGO_TARGET_DIR") {
        Some(directory) => PathBuf::from(directory),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target"),
    };
    target.join("debug/collector")
}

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

/// A recording process, the input it stops at the end of, which only the app holds, and what it
/// writes on its standard output, which a thread of its own reads, so a tick never waits on the
/// pipe.
struct Running {
    child: Child,
    /// Never written. Its end, at the app's quit or at the app's death, which the kernel brings
    /// about, stops the process.
    _input: ChildStdin,
    heard: Receiver<Heard>,
}

/// What the reader of the process's output passes on.
enum Heard {
    Line(String),
    /// Output that is not a line of the protocol, after which the reader stops.
    Unreadable(String),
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

    /// Takes what the process wrote and whether it exited, ends one the app cannot follow, and
    /// starts one where the policy says.
    pub fn tick(&mut self) {
        let now = self.began.elapsed();
        if let Some(mut running) = self.running.take() {
            if self.tick_running(&mut running) {
                self.running = Some(running);
            } else {
                self.end(now, running);
            }
        }
        if self.policy.step(now) == Action::Start {
            self.start(now);
        }
    }

    pub fn status(&self) -> Option<(String, bool)> {
        self.policy.status(self.began.elapsed())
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

    /// Ends the running process as `running_end` does, so the quit leaves no process behind.
    pub fn quit(&mut self) -> io::Result<()> {
        match self.running.take() {
            Some(running) => running_end(running).map(|_how| ()),
            None => Ok(()),
        }
    }

    /// Gives the policy what `running` wrote, and whether it still runs and the app follows it.
    /// A process that exited or that the app stops following is left to `end`, which reaps it.
    fn tick_running(&mut self, running: &mut Running) -> bool {
        if tick_heard(running, &mut self.policy) == Action::End {
            return false;
        }
        match exited_unreaped(running.child.id()) {
            Ok(false) => true,
            Ok(true) => {
                tick_last_heard(running, &mut self.policy);
                false
            }
            Err(error) => {
                self.policy.refuse(&format!(
                    "Flightdeck cannot observe its recording process: {error}"
                ));
                false
            }
        }
    }

    /// Ends `running`, which the policy has stopped following or which exited, and tells the
    /// policy how it exited.
    fn end(&mut self, now: Duration, running: Running) {
        let how = match running_end(running) {
            Ok(how) => how,
            Err(error) => format!("could not be ended: {error}"),
        };
        self.policy.exited(now, &how);
    }

    /// Starts the process in a process group of its own, which the builders it starts join, so
    /// one signal reaches them all, with an input only the app holds. A start that fails counts
    /// as an exit at once, with its reason.
    fn start(&mut self, now: Duration) {
        assert!(self.running.is_none());
        self.policy.started(now);
        let binary = self.configuration.binary.display().to_string();
        let spawned = Command::new(&self.configuration.binary)
            .arg("--files")
            .arg(&self.configuration.recording)
            .arg("--until-input-ends")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                self.policy
                    .exited(now, &format!("could not start from {binary}: {error}"));
                return;
            }
        };
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            unreachable!("the standard input and output were piped");
        };
        let (sender, heard) = std::sync::mpsc::sync_channel(LINES_MAX);
        let reader = std::thread::Builder::new()
            .name("recording-lines".to_owned())
            .spawn(move || start_read(output, &sender));
        let running = Running {
            child,
            _input: input,
            heard,
        };
        if let Err(error) = reader {
            self.policy.refuse(&format!(
                "Flightdeck cannot read its recording process, since its reader did not start: \
                 {error}"
            ));
            self.end(now, running);
            return;
        }
        self.running = Some(running);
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

/// Reads the process's lines until it closes its standard output, passing each on, each read
/// bounded by the protocol's longest line. Output that is no line of the protocol, past the bound
/// or not text, or a failed read, is passed on as unreadable, and reading stops there.
fn start_read(output: ChildStdout, sender: &SyncSender<Heard>) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::with_capacity(told::LINE_BYTES_MAX);
    for _line in 0..u64::MAX {
        line.clear();
        let bound = collector::u64_from_usize(told::LINE_BYTES_MAX);
        let read = (&mut reader).take(bound).read_until(b'\n', &mut line);
        let heard = match read {
            Ok(0) => return,
            Ok(_) => start_read_heard(&mut line),
            Err(error) => Heard::Unreadable(format!("reading its output failed: {error}")),
        };
        let last = matches!(heard, Heard::Unreadable(_));
        if sender.send(heard).is_err() || last {
            return;
        }
    }
    unreachable!("the recording process wrote past its line bound");
}

/// What `line`, read up to a newline or the protocol's bound, says.
fn start_read_heard(line: &mut Vec<u8>) -> Heard {
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() == told::LINE_BYTES_MAX {
        return Heard::Unreadable(format!("a line passes {} bytes", told::LINE_BYTES_MAX));
    }
    match std::str::from_utf8(line) {
        Ok(text) => Heard::Line(text.to_owned()),
        Err(_) => Heard::Unreadable("a line is not text".to_owned()),
    }
}

/// Gives the policy everything the running process has written so far, stopping where the
/// policy stops following the process, which it says.
fn tick_heard(running: &Running, policy: &mut Policy) -> Action {
    for _heard in 0..LINES_MAX {
        let heard = match running.heard.try_recv() {
            Ok(heard) => heard,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => return Action::None,
        };
        if tick_heard_one(heard, policy) == Action::End {
            return Action::End;
        }
    }
    Action::None
}

/// Gives the policy the lines an exited process wrote last, its reason among them, waiting a
/// moment for the reader to reach the end of the pipe.
fn tick_last_heard(running: &Running, policy: &mut Policy) {
    let deadline = Instant::now() + LAST_LINE_LIMIT;
    for _heard in 0..LINES_MAX {
        let left = deadline.saturating_duration_since(Instant::now());
        match running.heard.recv_timeout(left) {
            Ok(heard) => {
                if tick_heard_one(heard, policy) == Action::End {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn tick_heard_one(heard: Heard, policy: &mut Policy) -> Action {
    match heard {
        Heard::Line(line) => policy.told(&line),
        Heard::Unreadable(reason) => {
            policy.refuse(&format!(
                "Flightdeck cannot read its recording process: {reason}"
            ));
            Action::End
        }
    }
}

/// Ends `running` as a quit does: asks the process alone to stop, with SIGTERM, so it seals its
/// last file and ends its builds, waits up to `QUIT_LIMIT` for it, then kills its whole group, a
/// builder it started included, while the process is not yet reaped, so the group's id names no
/// other process, and reaps it, giving how it exited. Every path kills and reaps, an error on
/// the way included, so no failure leaves the process running.
fn running_end(mut running: Running) -> io::Result<String> {
    let pid = running.child.id();
    let asked = running_end_ask(pid);
    let killed = group_signal(pid, libc::SIGKILL);
    if killed.is_err()
        && let Err(error) = running.child.kill()
    {
        eprintln!("Flightdeck could not kill its recording process: {error}");
    }
    let reaped = running.child.wait();
    asked?;
    killed?;
    Ok(exit_described(reaped?))
}

/// Asks the process `pid` alone to stop, and waits up to `QUIT_LIMIT` for it to exit.
fn running_end_ask(pid: u32) -> io::Result<()> {
    let process = i32::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: the process is this app's child, not yet reaped, so its pid names no other.
    if unsafe { libc::kill(process, libc::SIGTERM) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    let waits = QUIT_LIMIT.as_millis() / WAIT_INTERVAL.as_millis();
    for _wait in 0..waits {
        if exited_unreaped(pid)? {
            return Ok(());
        }
        std::thread::sleep(WAIT_INTERVAL);
    }
    Ok(())
}

/// How a process that exited with `status` ended, as the window says it.
fn exit_described(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exited with code {code}"),
        (None, Some(signal)) => format!("ended on signal {signal}"),
        (None, None) => format!("ended as {status}"),
    }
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
