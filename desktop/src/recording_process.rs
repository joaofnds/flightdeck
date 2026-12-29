//! The recording process, `collector --files`, which the app starts on a
//! recording of its own, starts again after an exit, and ends at its quit or, through the input
//! it holds, at its own end however it comes (docs/recording-format.md, How the app runs the
//! recording process).
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use collector::files::told;
pub(super) use policy::STARTING;
use policy::{Action, Policy};

#[path = "recording_process_policy.rs"]
mod policy;

#[cfg(test)]
#[path = "recording_process_tests.rs"]
pub(super) mod tests;

/// The lines kept that the app has not taken yet. Each tick drains at most this many lines,
/// each of at most `told::LINE_BYTES_MAX`, including progress before and after each append.
const LINES_MAX: usize = 64;
/// How long the app lets a process it asked to stop seal its last file before its group is
/// killed.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long the app takes the lines of a process that has ended, waiting for the last it wrote.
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
    /// The text whose seconds stand in for the Mac's, which the binary plays in place of a
    /// collector.
    pub played: Option<Played>,
}

/// A text of stated readings, whose first second is the wall second `began`.
pub(super) struct Played {
    pub readings: PathBuf,
    pub began: u64,
}

impl Configuration {
    /// The command that starts the recording process on the recording, until its input ends.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .env(told::PROGRESS_ENV, "1")
            .arg("--files")
            .arg(&self.recording)
            .arg("--until-input-ends");
        if let Some(played) = &self.played {
            command
                .arg("--readings")
                .arg(&played.readings)
                .arg("--began")
                .arg(played.began.to_string());
        }
        command
    }
}

#[cfg(feature = "process-history")]
pub(super) enum HistoryScope {
    All,
    #[cfg(feature = "automation")]
    Children(u64, Option<(collector::benchmark::Workload, u64)>),
}

pub(super) struct RecordingProcess {
    #[cfg(feature = "process-history")]
    pub(super) history: Option<HistoryScope>,
    configuration: Configuration,
    policy: Policy,
    running: Option<Running>,
    /// The moment the app began supervising, which the policy's times count from.
    began: Instant,
    /// Time of the last tick, so a change due to elapsed time alone can wake the window.
    observed: Duration,
}

/// A recording process, the input it stops at the end of, which only the app holds, what it
/// writes on its standard output, which a thread of its own reads, so a tick never waits on the
/// pipe, and how far the app has come in ending it, which each tick takes a step further, so a
/// tick never waits on the process either.
struct Running {
    /// Keep stdin on the child until reaping it. Closing it signals shutdown.
    child: Child,
    heard: Receiver<Heard>,
    ending: Ending,
}

/// How far the app has come in ending a process, in the order it goes. The process's group is
/// killed while the process is not yet reaped, so the group's id names no other process.
enum Ending {
    /// The app follows the process.
    Following,
    /// The app asked the process alone to stop at `asked`, with SIGTERM, so it seals its last
    /// file and ends its builds, and kills its group once it has exited or `QUIT_LIMIT` passed.
    Asked { asked: Duration },
    /// The process exited, or its group was killed, at `since`, and the app takes the lines it
    /// wrote last until the reader reaches the end of the pipe or `LAST_LINE_LIMIT` passes, and
    /// then reaps it once it has exited.
    Draining { since: Duration },
}

/// What the reader of the process's output passes on.
enum Heard {
    Line(Duration, String),
    /// Output that is not a line of the protocol, after which the reader stops.
    Unreadable(String),
}

impl RecordingProcess {
    pub fn new(configuration: Configuration) -> Self {
        Self {
            configuration,
            #[cfg(feature = "process-history")]
            history: None,
            policy: Policy::new(),
            running: None,
            began: Instant::now(),
            observed: Duration::ZERO,
        }
    }

    /// Takes what the process wrote and whether it exited, takes the ending of one that exited
    /// or that the app cannot follow a step further, and starts one where the policy says.
    pub fn tick(&mut self) {
        let now = self.began.elapsed();
        self.observed = now;
        if let Some(mut running) = self.running.take() {
            let reapable = match running.ending {
                Ending::Following => {
                    self.tick_following(now, &mut running);
                    false
                }
                Ending::Asked { asked } => {
                    self.tick_asked(now, asked, &mut running);
                    false
                }
                Ending::Draining { since } => tick_drained(now, since, &running, &mut self.policy),
            };
            if reapable {
                self.reap(now, running);
            } else {
                self.running = Some(running);
            }
        }
        if self.policy.step(now) == Action::Start {
            self.start(now);
        }
    }

    /// Whether a process records and nothing waits on the next tick, as a start, a retry or the
    /// end of one does.
    pub fn follows(&self) -> bool {
        let running = self.running.as_ref();
        running.is_some_and(|running| matches!(running.ending, Ending::Following))
    }

    /// The process that records, where one runs.
    #[cfg(feature = "automation")]
    pub fn pid(&self) -> Option<u32> {
        self.running.as_ref().map(|running| running.child.id())
    }

    #[cfg(feature = "automation")]
    pub(super) fn replay_history_burst(&mut self) -> Result<(), String> {
        if !matches!(self.history, Some(HistoryScope::Children(..))) {
            return Err("a burst requires controlled children".into());
        }
        let running = self.running.as_mut().ok_or("missing history recorder")?;
        let input = running
            .child
            .stdin
            .as_mut()
            .ok_or("missing history input")?;
        std::io::Write::write_all(input, b"B").map_err(|error| error.to_string())
    }

    pub fn status(&self) -> Option<(String, bool)> {
        self.policy.status(self.observed)
    }

    pub fn failing(&self) -> bool {
        self.policy.failing(self.observed)
    }

    pub fn progress(&self) -> Option<&told::Progress> {
        self.policy.progress()
    }

    pub fn recent(&self) -> Option<&Rc<crate::menu_bar_recent::Recent>> {
        self.policy.recent(self.observed)
    }

    pub fn cleanup(&self) -> Option<&recording_files::lifecycle::Cleanup> {
        self.policy.cleanup()
    }

    pub fn retry(&mut self) {
        self.policy.retry(self.began.elapsed());
    }

    /// Ends the running process as `running_end` does, so the quit leaves no process behind. The
    /// app is ending, so the quit waits for the process, as no tick does. A process that did not
    /// exit with code 0 by itself, one that crashed or that the quit had to kill, fails the quit,
    /// so no caller takes such an end for a clean one.
    pub fn quit(&mut self) -> io::Result<()> {
        let Some(running) = self.running.take() else {
            return Ok(());
        };
        let status = running_end(running)?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "the recording process {}",
                exit_described(status)
            )))
        }
    }

    /// Gives the policy what the followed process wrote, and asks a process the policy stops
    /// following to stop, or kills the group of one that exited or that the app cannot observe.
    fn tick_following(&mut self, now: Duration, running: &mut Running) {
        if tick_heard(running, &mut self.policy) == Action::End {
            self.ending_ask(now, running);
            return;
        }
        match exited_unreaped(running.child.id()) {
            Ok(false) => {}
            Ok(true) => self.ending_kill(now, running),
            Err(error) => {
                self.policy.refuse(&format!(
                    "Flightdeck cannot observe its recording process: {error}"
                ));
                self.ending_kill(now, running);
            }
        }
    }

    /// Kills the group of a process asked at `asked` to stop, once it has exited or `QUIT_LIMIT`
    /// has passed.
    fn tick_asked(&mut self, now: Duration, asked: Duration, running: &mut Running) {
        match exited_unreaped(running.child.id()) {
            Ok(false) if now.saturating_sub(asked) < QUIT_LIMIT => {}
            Ok(_) => self.ending_kill(now, running),
            Err(error) => {
                self.policy.refuse(&format!(
                    "Flightdeck cannot observe its recording process: {error}"
                ));
                self.ending_kill(now, running);
            }
        }
    }

    /// Asks the process alone to stop, with SIGTERM, or kills its group where it cannot be asked.
    fn ending_ask(&mut self, now: Duration, running: &mut Running) {
        match running_ask(running.child.id()) {
            Ok(()) => running.ending = Ending::Asked { asked: now },
            Err(error) => {
                eprintln!("Flightdeck could not ask its recording process to stop: {error}");
                self.ending_kill(now, running);
            }
        }
    }

    /// Kills the process's group, a builder it started included, and goes on to take its last
    /// lines. A group that cannot be killed stops the recording with that reason once the
    /// process is reaped, since a builder may outlive it.
    fn ending_kill(&mut self, now: Duration, running: &mut Running) {
        if let Err(error) = running_kill(running) {
            self.policy.refuse(&format!(
                "Flightdeck could not end its recording process's group: {error}"
            ));
        }
        running.ending = Ending::Draining { since: now };
    }

    /// Reaps `running`, which has exited, and tells the policy how it exited.
    fn reap(&mut self, now: Duration, mut running: Running) {
        let how = match running.child.wait() {
            Ok(status) => exit_described(status),
            Err(error) => format!("could not be reaped: {error}"),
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
        let mut command = self.configuration.command();
        #[cfg(feature = "process-history")]
        match self.history {
            None => {}
            Some(HistoryScope::All) => {
                command.args(["--process-history", "all"]);
            }
            #[cfg(feature = "automation")]
            Some(HistoryScope::Children(parent, cpu)) => {
                command
                    .arg("--process-history")
                    .arg(format!("children:{parent}"));
                if let Some((workload, holder)) = cpu {
                    let mode = match workload {
                        collector::benchmark::Workload::Full => "full",
                        collector::benchmark::Workload::Smoke => "smoke",
                    };
                    command.arg("--trial-cpu").arg(format!("{mode}:{holder}"));
                }
                // Like the other headless trials, return only the controlled
                // observations. The supervisor still receives progress on stdout.
                command.stderr(Stdio::null());
            }
        }
        let spawned = command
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
        let (Some(_), Some(output)) = (child.stdin.as_ref(), child.stdout.take()) else {
            unreachable!("the standard input and output were piped");
        };
        let (sender, heard) = std::sync::mpsc::sync_channel(LINES_MAX);
        let began = self.began;
        let reader = std::thread::Builder::new()
            .name("recording-lines".to_owned())
            .spawn(move || start_read(output, began, &sender));
        let mut running = Running {
            child,
            heard,
            ending: Ending::Following,
        };
        if let Err(error) = reader {
            self.policy.refuse(&format!(
                "Flightdeck cannot read its recording process, since its reader did not start: \
                 {error}"
            ));
            self.ending_ask(now, &mut running);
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
fn start_read(output: ChildStdout, began: Instant, sender: &SyncSender<Heard>) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::with_capacity(told::LINE_BYTES_MAX);
    for _line in 0..u64::MAX {
        line.clear();
        let bound = collector::u64_from_usize(told::LINE_BYTES_MAX);
        let read = (&mut reader).take(bound).read_until(b'\n', &mut line);
        let heard = match read {
            Ok(0) => return,
            Ok(_) => start_read_heard(&mut line, began.elapsed()),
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
fn start_read_heard(line: &mut Vec<u8>, received: Duration) -> Heard {
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() == told::LINE_BYTES_MAX {
        return Heard::Unreadable(format!("a line passes {} bytes", told::LINE_BYTES_MAX));
    }
    match std::str::from_utf8(line) {
        Ok(text) => Heard::Line(received, text.to_owned()),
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

/// Gives the policy the lines a process that ended since `since` wrote last, its reason among
/// them, and gives whether it can be reaped: the reader has reached the end of the pipe or
/// `LAST_LINE_LIMIT` has passed, and the process has exited. A process the app cannot observe is
/// reaped as it stands, since nothing else would end the wait.
fn tick_drained(now: Duration, since: Duration, running: &Running, policy: &mut Policy) -> bool {
    let read = tick_drained_lines(running, policy);
    if !read && now.saturating_sub(since) < LAST_LINE_LIMIT {
        return false;
    }
    match exited_unreaped(running.child.id()) {
        Ok(exited) => exited,
        Err(error) => {
            policy.refuse(&format!(
                "Flightdeck cannot observe its recording process: {error}"
            ));
            true
        }
    }
}

/// Gives the policy the lines the reader has passed on so far, up to its bound, and gives
/// whether the reader has reached the end of the pipe. The policy has stopped following the
/// process, so what it asks of these lines is already under way.
fn tick_drained_lines(running: &Running, policy: &mut Policy) -> bool {
    for _heard in 0..LINES_MAX {
        match running.heard.try_recv() {
            Ok(heard) => {
                tick_heard_one(heard, policy);
            }
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => return true,
        }
    }
    false
}

fn tick_heard_one(heard: Heard, policy: &mut Policy) -> Action {
    match heard {
        Heard::Line(received, line) => policy.told(received, &line),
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
fn running_end(mut running: Running) -> io::Result<ExitStatus> {
    let pid = running.child.id();
    let asked = running_ask(pid).and_then(|()| running_end_wait(pid));
    let killed = running_kill(&mut running);
    let reaped = running.child.wait();
    asked?;
    killed?;
    reaped
}

/// Asks the process `pid` alone to stop, with SIGTERM. A process that has already exited, and
/// waits to be reaped, needs no asking.
fn running_ask(pid: u32) -> io::Result<()> {
    let process = i32::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: the process is this app's child, not yet reaped, so its pid names no other.
    if unsafe { libc::kill(process, libc::SIGTERM) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

/// Waits up to `QUIT_LIMIT` for the process `pid` to exit, which only a quit does.
fn running_end_wait(pid: u32) -> io::Result<()> {
    let waits = QUIT_LIMIT.as_millis() / WAIT_INTERVAL.as_millis();
    for _wait in 0..waits {
        if exited_unreaped(pid)? {
            return Ok(());
        }
        std::thread::sleep(WAIT_INTERVAL);
    }
    Ok(())
}

/// Kills the group of `running`, which is not yet reaped, or, where the group cannot be
/// signalled, the process alone, giving the group's error.
fn running_kill(running: &mut Running) -> io::Result<()> {
    let killed = group_signal(running.child.id(), libc::SIGKILL);
    if killed.is_err()
        && let Err(error) = running.child.kill()
    {
        eprintln!("Flightdeck could not kill its recording process: {error}");
    }
    killed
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
pub(crate) fn exited_unreaped(pid: u32) -> io::Result<bool> {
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
    // macOS may also report a stopped child. It still owns the recording and may resume.
    Ok(information.si_pid != 0
        && matches!(
            information.si_code,
            libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
        ))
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
