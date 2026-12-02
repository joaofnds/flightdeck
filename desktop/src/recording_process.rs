//! The recording process of a test build, `collector --files`, which the app follows on the
//! recording's state channel, starts where nothing serves the recording, starts again after an
//! exit, and ends at its quit or, through the input it holds, at its own end however it comes
//! (docs/recording-format.md, How the app follows the recording process).
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use collector::files::channel::{
    ChannelPaths, EXIT_SERVED_ELSEWHERE, EXIT_UNSERVED, LINE_BYTES_MAX, RETRY, channel_paths,
};
use policy::{Action, Policy};

use crate::self_reports::SelfReports;

#[path = "recording_process_policy.rs"]
mod policy;

#[cfg(test)]
#[path = "recording_process_tests.rs"]
mod tests;

/// The lines the app takes from the channel each tick. The process serves one at each change of
/// its state, so the app never falls this far behind, and the rest wait in the socket.
const LINES_PER_TICK: usize = 64;
/// How long a quit lets the process seal its last file before its group is killed.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
const WAIT_INTERVAL: Duration = Duration::from_millis(20);

const _: () = assert!(
    QUIT_LIMIT
        .as_millis()
        .is_multiple_of(WAIT_INTERVAL.as_millis())
);

pub(super) struct Configuration {
    /// The collector of this build, which records into files with `--files`.
    pub binary: PathBuf,
    /// The recording, an absolute path, so the process and the app name one channel.
    pub recording: PathBuf,
}

pub(super) struct RecordingProcess {
    configuration: Configuration,
    /// Where the recording's state is served, which none of the app's processes could serve
    /// where it cannot be named, so the recording is stopped from the start.
    channel: Option<ChannelPaths>,
    policy: Policy,
    /// The app's own process, where one runs.
    ours: Option<Ours>,
    /// The app's connection to the process that serves the recording, its own or another's.
    connection: Option<Connection>,
    /// The moment the app began supervising, which the policy's times count from.
    began: Instant,
    /// The files mode reports no cost of its own yet, so the window's own page shows none.
    reports: SelfReports,
}

/// The app's own process, and the input it stops at the end of, which only the app holds.
struct Ours {
    child: Child,
    /// Never written. Its end, at the app's quit or at the app's death, which the kernel brings
    /// about, stops the process.
    _input: ChildStdin,
}

impl RecordingProcess {
    pub fn new(configuration: Configuration) -> Self {
        let (channel, policy) = match channel_paths(&configuration.recording) {
            Ok(channel) => (Some(channel), Policy::new()),
            Err(error) => (
                None,
                Policy::stopped(&format!(
                    "the recording's state channel cannot be named: {error}"
                )),
            ),
        };
        Self {
            configuration,
            channel,
            policy,
            ours: None,
            connection: None,
            began: Instant::now(),
            reports: SelfReports::default(),
        }
    }

    /// Takes what the followed process served, connects where the app follows none, takes the
    /// exit of the app's own process, and starts one where the policy says. The channel is read
    /// before the exit is looked at, and drained once the exit is seen, so the reason a process
    /// served last is never missed.
    pub fn tick(&mut self) {
        let Some(channel) = &self.channel else {
            return;
        };
        let now = self.began.elapsed();
        match &mut self.connection {
            Some(connection) => {
                let heard = tick_heard(connection, &mut self.policy, LINES_PER_TICK);
                self.tick_after(now, heard);
            }
            None if self.policy.connects() => {
                // A socket nobody serves or none at all means nothing serves the recording yet.
                if let Ok(connection) = Connection::connect(&channel.socket) {
                    self.connection = Some(connection);
                    self.policy.connected(now);
                }
            }
            None => {}
        }
        self.tick_ours(now);
        if self.policy.step(now) == Action::Start {
            self.start(now);
        }
    }

    pub fn status(&self) -> Option<(String, bool)> {
        self.policy.status(self.began.elapsed())
    }

    /// Asks the process that serves a refused start to start again, or starts a stopped
    /// recording again, as the policy says.
    pub fn retry(&mut self) {
        let now = self.began.elapsed();
        if self.channel.is_none() || self.policy.retry(now) != Action::Retry {
            return;
        }
        if let Some(connection) = &mut self.connection
            && !connection.request(RETRY)
        {
            self.connection = None;
            self.policy.disconnected(now);
        }
    }

    #[cfg(test)]
    pub fn process_id(&self) -> Option<u32> {
        self.ours.as_ref().map(|ours| ours.child.id())
    }

    pub fn reports(&self) -> &SelfReports {
        &self.reports
    }

    /// Ends the app's own process as `ours_end` does, so the quit leaves no process behind. A
    /// process another app started is that app's to end.
    pub fn quit(&mut self) -> io::Result<()> {
        self.connection = None;
        match self.ours.take() {
            Some(ours) => ours_end(ours).map(|_status| ()),
            None => Ok(()),
        }
    }

    /// Acts on what reading the channel came to: an end lets the process go, and a process
    /// the app cannot follow is let go and, where it is the app's own, ended.
    fn tick_after(&mut self, now: Duration, heard: Heard) {
        match heard {
            Heard::Nothing => {}
            Heard::Ended => {
                self.connection = None;
                self.policy.disconnected(now);
            }
            Heard::Refused => self.let_go(now),
        }
    }

    /// Takes the exit of the app's own process, if it exited: one that found another process
    /// serving leaves the app to follow that one, and any other is reaped once the app has read
    /// all it served.
    fn tick_ours(&mut self, now: Duration) {
        let Some(ours) = &self.ours else {
            return;
        };
        match exited_unreaped(ours.child.id()) {
            Ok(false) => {}
            Ok(true) => {
                let Some(ours) = self.ours.take() else {
                    unreachable!("the app's own process was just looked at");
                };
                match ours_end(ours) {
                    Ok(status) if status.code() == Some(EXIT_SERVED_ELSEWHERE) => {
                        self.policy.served_elsewhere(now);
                    }
                    Ok(status) => self.ours_exited(now, &exit_described(status)),
                    Err(error) => self.ours_exited(now, &format!("could not be reaped: {error}")),
                }
            }
            Err(error) => {
                self.policy.refuse(&format!(
                    "Flightdeck cannot observe its recording process: {error}"
                ));
                self.let_go(now);
            }
        }
    }

    /// The app's own process exited as `how` says: the app reads what it served last, lets go
    /// of the channel, which ended with it, and tells the policy.
    fn ours_exited(&mut self, now: Duration, how: &str) {
        if let Some(mut connection) = self.connection.take() {
            // An exited process's socket holds its last lines and then its end, all at once. A
            // channel that did not end with the process was another's, which the app lets go
            // of all the same and follows again at the next tick.
            match tick_heard(&mut connection, &mut self.policy, LINES_PER_TICK) {
                Heard::Nothing | Heard::Ended | Heard::Refused => self.policy.disconnected(now),
            }
        }
        self.policy.exited(now, how);
    }

    /// Lets go of the process the app cannot follow, ending it where it is the app's own.
    fn let_go(&mut self, now: Duration) {
        if self.connection.take().is_some() {
            self.policy.disconnected(now);
        }
        if let Some(ours) = self.ours.take() {
            let how = match ours_end(ours) {
                Ok(status) => exit_described(status),
                Err(error) => format!("could not be ended: {error}"),
            };
            self.policy.exited(now, &how);
        }
    }

    /// Starts the app's own process in a process group of its own, which the builders it starts
    /// joins, so one signal reaches them all, with an input only the app holds. A start that
    /// fails counts as an exit at once, with its reason.
    fn start(&mut self, now: Duration) {
        assert!(self.ours.is_none());
        assert!(self.connection.is_none());
        self.policy.started(now);
        let spawned = Command::new(&self.configuration.binary)
            .arg("--files")
            .arg(&self.configuration.recording)
            .arg("--until-input-ends")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                let binary = self.configuration.binary.display();
                self.policy
                    .exited(now, &format!("could not start from {binary}: {error}"));
                return;
            }
        };
        let Some(input) = child.stdin.take() else {
            unreachable!("the standard input was piped");
        };
        self.ours = Some(Ours {
            child,
            _input: input,
        });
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

/// The app's end of a connection to the recording's channel, and the part of a line read so far,
/// within the protocol's bound.
struct Connection {
    stream: UnixStream,
    line: [u8; LINE_BYTES_MAX],
    length: usize,
}

/// What reading the channel came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    /// Every line ready was taken.
    Nothing,
    /// The process closed the channel, by its exit or by letting the app go.
    Ended,
    /// The app cannot follow the process, which the policy was told.
    Refused,
}

/// What one read of the channel gave.
enum Reading {
    Line(String),
    Nothing,
    Ended,
    Unreadable(String),
}

impl Connection {
    fn connect(socket: &std::path::Path) -> io::Result<Self> {
        let stream = UnixStream::connect(socket)?;
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            line: [0; LINE_BYTES_MAX],
            length: 0,
        })
    }

    /// The next whole line the process served, reading what the socket holds where none is
    /// buffered.
    fn read(&mut self) -> Reading {
        if let Some(line) = self.read_buffered() {
            return line;
        }
        if self.length == LINE_BYTES_MAX {
            return Reading::Unreadable(format!("a line passes {LINE_BYTES_MAX} bytes"));
        }
        match self.stream.read(&mut self.line[self.length..]) {
            Ok(0) => Reading::Ended,
            Ok(count) => {
                self.length += count;
                self.read_buffered().unwrap_or(Reading::Nothing)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Reading::Nothing
            }
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => Reading::Ended,
            Err(error) => Reading::Unreadable(format!("reading its channel failed: {error}")),
        }
    }

    /// The first whole line buffered, which it takes out of the buffer.
    fn read_buffered(&mut self) -> Option<Reading> {
        let end = self.line[..self.length]
            .iter()
            .position(|byte| *byte == b'\n')?;
        let read = match std::str::from_utf8(&self.line[..end]) {
            Ok(text) => Reading::Line(text.to_owned()),
            Err(_) => Reading::Unreadable("a line is not text".to_owned()),
        };
        self.line.copy_within(end + 1..self.length, 0);
        self.length -= end + 1;
        Some(read)
    }

    /// Sends `request` with its newline at once, giving whether it went.
    fn request(&mut self, request: &str) -> bool {
        let line = format!("{request}\n");
        matches!(self.stream.write(line.as_bytes()), Ok(count) if count == line.len())
    }
}

/// Gives the policy up to `count` lines the followed process served, stopping where it ends the
/// channel or the app cannot follow it, which the policy is told.
fn tick_heard(connection: &mut Connection, policy: &mut Policy, count: usize) -> Heard {
    for _line in 0..count {
        match connection.read() {
            Reading::Nothing => return Heard::Nothing,
            Reading::Ended => return Heard::Ended,
            Reading::Line(line) => {
                if policy.served(&line) == Action::End {
                    return Heard::Refused;
                }
            }
            Reading::Unreadable(reason) => {
                policy.refuse(&format!(
                    "Flightdeck cannot read its recording process: {reason}"
                ));
                return Heard::Refused;
            }
        }
    }
    Heard::Nothing
}

/// Ends the app's own process as a quit does: asks the process alone to stop, with SIGTERM, so it
/// seals its last file and ends its builds, waits up to `QUIT_LIMIT` for it, then kills its whole
/// group, a builder it started included, while the process is not yet reaped, so the group's id
/// names no other process, and reaps it, giving how it exited. Every path kills and reaps, an
/// error on the way included, so no failure leaves the process running. A process that exited
/// already is only reaped, its group killed.
fn ours_end(mut ours: Ours) -> io::Result<ExitStatus> {
    let pid = ours.child.id();
    let asked = ours_end_ask(pid);
    let killed = group_signal(pid, libc::SIGKILL);
    if killed.is_err()
        && let Err(error) = ours.child.kill()
    {
        eprintln!("Flightdeck could not kill its recording process: {error}");
    }
    let reaped = ours.child.wait();
    asked?;
    killed?;
    reaped
}

/// Asks the process `pid` alone to stop, and waits up to `QUIT_LIMIT` for it to exit.
fn ours_end_ask(pid: u32) -> io::Result<()> {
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
        (Some(EXIT_UNSERVED), _) => {
            format!("could not serve the recording's state, exiting with code {EXIT_UNSERVED}")
        }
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
