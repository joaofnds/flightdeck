use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

#[path = "collector_lifecycle_diagnostics.rs"]
mod diagnostics;
#[path = "collector_lifecycle_health.rs"]
mod health;
#[path = "collector_lifecycle_policy.rs"]
mod policy;
#[path = "collector_lifecycle_recorder.rs"]
mod recorder;

#[cfg(test)]
#[path = "collector_lifecycle_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "collector_lifecycle_test_child.rs"]
pub(super) mod test_child;

use collector::recording::Registry;
use collector::recording::control::Control;
use collector::ring::{Place, previous_generation, unlink_generation};
use diagnostics::Output;
pub(super) use policy::Mode;
use policy::{Action, Policy, RecordingStatus, Source, State};

use crate::self_reports::{OutputStream, SelfReports};

#[cfg(test)]
pub(super) const STARTUP_LIMIT: Duration = policy::STARTUP_LIMIT;

pub(super) struct Configuration {
    pub root: PathBuf,
    pub binary: PathBuf,
    /// Whether this session records on a recording of its own, into that recording's ring,
    /// whose lock file is beside it, or else into the user's own ring.
    pub ring_in_recording: bool,
    pub mode: Mode,
    /// Whether the window is the user's own on the default recording, whose launch replaces
    /// another build's helpers and whose quit stops the recording.
    pub own_default_recording: bool,
}

pub(super) struct CollectorSession(Box<SessionState>);

struct SessionState {
    configuration: Configuration,
    policy: Policy,
    child: Option<Child>,
    standard: Option<Output>,
    diagnostic: Option<Output>,
    health: health::Health,
    started: Instant,
    reports: SelfReports,
}

const OUTPUT_BYTES_MAX: usize = 16_384;
/// The store holds what the path named at launch, so only a launch can delete a recording and
/// follow the new one, which a recording its holder kept in place until now still needs.
const OLDER_RECORDING_FAILURE: &str = "This recording comes from an older Flightdeck. Quit \
     Flightdeck from its menu bar item and open it again to delete it and start a new one.";
/// The recorder stopped the recording because a worker beside it is of another build, which a
/// bundle replaced while the app ran holds, so only a new launch of the app records again.
const REPLACED_FAILURE: &str = "Flightdeck was replaced while it ran, so recording stopped. Quit \
     Flightdeck from its menu bar item and open it again to go on recording.";
const STOP_INTERVAL: Duration = Duration::from_millis(25);
const STOP_ATTEMPTS_MAX: u128 = 5082;
const _: () = {
    assert!(size_of::<CollectorSession>() <= 16);
    assert!(
        STOP_INTERVAL.as_millis() * STOP_ATTEMPTS_MAX
            > policy::SHUTDOWN_LIMIT.as_millis() + policy::KILL_LIMIT.as_millis()
    );
};

impl CollectorSession {
    pub fn new(configuration: Configuration) -> Self {
        let mode = configuration.mode;
        let policy = if configuration.own_default_recording {
            Policy::new_own_default_recording(mode)
        } else {
            Policy::new(mode)
        };
        Self(Box::new(SessionState {
            configuration,
            policy,
            child: None,
            standard: None,
            diagnostic: None,
            health: health::Health::new(),
            started: Instant::now(),
            reports: SelfReports::default(),
        }))
    }

    pub fn tick(&mut self) {
        if let Err(error) = self.poll_child() {
            self.failed(&format!("Collector observation failed: {error}"));
        }
        let now = self.0.started.elapsed();
        if !self.0.policy.health_due(now) {
            return;
        }

        let source = match self.source_if_needed() {
            Ok(source) => source,
            Err(error) => {
                self.failed(&format!("Collector discovery failed: {error}"));
                Source::default()
            }
        };
        let action = self.0.policy.step(now, &source);
        if let Err(error) = self.act(action) {
            self.failed(&format!("Collector operation failed: {error}"));
        }
        if !self.0.policy.needs_health() {
            self.0.health.clear();
        }
    }

    #[cfg(test)]
    pub fn begin_stop(&mut self) {
        self.0.health.clear();
        if let Err(error) = self.poll_child() {
            if self.0.policy.failure.is_none() {
                self.0.policy.failure =
                    Some(format!("Collector shutdown observation failed: {error}"));
            }
        }
        let action = self.0.policy.stop(self.0.started.elapsed());
        if let Err(error) = self.act(action) {
            self.0.policy.failure = Some(format!("Collector shutdown failed: {error}"));
        }
    }

    /// Lets go of the recording as the app quits. The user's own window on the default recording
    /// asks it to stop and does not wait, since its helpers finish on their own and a quit by an
    /// upgrade has ten seconds. Where no control file this build reads carries the stop, the
    /// recorder this app started is sent the signal instead, and helpers another build runs are
    /// left to the launch that replaces them, so neither is an error.
    pub fn quit(&mut self) -> io::Result<()> {
        let requested = if self.0.configuration.own_default_recording {
            match Control::request_recording_stop(&self.0.configuration.root) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                    ) =>
                {
                    self.signal_term()
                }
                result => result,
            }
        } else {
            Ok(())
        };
        self.detach();
        requested
    }

    pub fn detach(&mut self) {
        self.0.standard = None;
        self.0.diagnostic = None;
        self.0.health.clear();
    }

    #[cfg(test)]
    pub fn finished(&self) -> bool {
        if self.0.policy.state == State::Stopped {
            return true;
        }

        if self.0.policy.state == State::Failed {
            return self.0.child.is_none();
        }

        false
    }

    pub fn retry(&mut self) {
        self.0.policy.retry();
    }

    #[cfg(test)]
    pub fn failure(&self) -> Option<&str> {
        self.0.policy.failure.as_deref()
    }

    #[cfg(test)]
    pub fn ready(&self) -> bool {
        self.0.policy.state == State::Running
    }

    #[cfg(test)]
    pub fn owned_pid(&self) -> Option<u32> {
        self.0.policy.owned_pid
    }

    /// What the collector this app started reported of its own cost.
    pub fn reports(&self) -> &SelfReports {
        &self.0.reports
    }

    #[cfg(test)]
    pub fn observed_publication(&self) -> Option<u64> {
        self.0.policy.observed_publication()
    }

    pub fn status(&self) -> Option<(String, bool)> {
        if self.0.configuration.mode == Mode::Attach {
            return None;
        }
        if let Some(notice) = self.0.health.notice() {
            let failure = self.0.policy.failure.as_deref();
            return Some((
                failure.map_or_else(|| notice.clone(), |failure| format!("{notice} · {failure}")),
                self.0.policy.can_retry(),
            ));
        }

        let notice = if let Some(failure) = &self.0.policy.failure {
            failure.clone()
        } else {
            match self.0.policy.state {
                State::Discovering => "Looking for a running collector".into(),
                State::Starting => "Starting collector; waiting for advancing readings".into(),
                State::Attached | State::Running => return None,
                State::Stopping => "Stopping collector and saving its final readings".into(),
                State::Killing => "Collector exceeded its shutdown deadline".into(),
                State::Stopped => "Collector stopped".into(),
                State::Failed => "Collector failed".into(),
            }
        };
        Some((notice, self.0.policy.can_retry()))
    }

    #[cfg(test)]
    pub fn stop_and_wait(&mut self) -> Result<(), String> {
        self.begin_stop();
        for _attempt in 0..STOP_ATTEMPTS_MAX {
            self.tick();
            if self.finished() {
                return match &self.0.policy.failure {
                    Some(failure) => Err(failure.clone()),
                    None => Ok(()),
                };
            }

            std::thread::sleep(STOP_INTERVAL);
        }

        Err("Collector shutdown exceeded its 127-second bound".into())
    }

    fn source_if_needed(&mut self) -> Result<Source, String> {
        if !self.0.policy.needs_health() {
            self.0.health.clear();
            return Ok(Source::default());
        }

        match std::fs::metadata(&self.0.configuration.root) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Source {
                    recording: RecordingStatus::Missing,
                    ..Source::default()
                });
            }
            Err(error) => return Err(error.to_string()),
        }

        self.0
            .health
            .read(&self.0.configuration.root, self.0.policy.owned_pid)
            .map_err(|error| error.to_string())
    }

    fn act(&mut self, action: Action) -> io::Result<()> {
        match action {
            Action::None => Ok(()),
            Action::Spawn => self.spawn(),
            Action::Terminate => self.signal_term(),
            Action::Kill => match &mut self.0.child {
                Some(child) => child.kill(),
                None => Ok(()),
            },
            Action::StopOtherBuild(build) => {
                self.act_stop_other_build(build);
                Ok(())
            }
        }
    }

    /// Asks the recording another build runs to stop. A refusal, such as a recording that needs a
    /// newer writer, leaves its helpers to be stopped by hand, which the failure says how to do.
    fn act_stop_other_build(&mut self, build: u64) {
        let root = &self.0.configuration.root;
        match Control::request_recording_stop_across_builds(root) {
            Ok(()) => eprintln!("Asked the recording of build {build:016x} to stop"),
            Err(error) => {
                eprintln!("Could not ask the recording of build {build:016x} to stop: {error}");
                self.failed(&policy::other_build_failure(build));
            }
        }
    }

    fn spawn(&mut self) -> io::Result<()> {
        assert!(self.0.child.is_none());
        if self.0.policy.mode == Mode::Auto
            && collector::recording::is_older(&self.0.configuration.root)?
        {
            self.failed(OLDER_RECORDING_FAILURE);
            return Ok(());
        }
        let ring = if self.0.configuration.ring_in_recording {
            RECORDING_RING
        } else {
            collector::ring::DEFAULT_RING
        };
        let standard = Output::new()?;
        let diagnostic = Output::new()?;
        let child = spawn_command(&self.0.configuration, ring)
            .stdin(Stdio::null())
            .stdout(Stdio::from(standard.writer()?))
            .stderr(Stdio::from(diagnostic.writer()?))
            .spawn()
            .map_err(|error| {
                let binary = self.0.configuration.binary.display();
                io::Error::new(error.kind(), format!("cannot start {binary}: {error}"))
            })?;
        self.0.policy.launched(child.id(), self.0.started.elapsed());
        eprintln!(
            "Started recorder {} from viewer={}",
            child.id(),
            std::process::id()
        );
        self.0.reports.begin(wall_second()?);
        self.0.child = Some(child);
        self.0.standard = Some(standard);
        self.0.diagnostic = Some(diagnostic);
        Ok(())
    }

    fn poll_child(&mut self) -> io::Result<()> {
        let drained = self.drain_outputs();
        let status = match &mut self.0.child {
            Some(child) => child.try_wait()?.map(|status| (child.id(), status)),
            None => None,
        };
        if let Some((pid, status)) = status {
            self.0.child = None;
            let final_drained = self.drain_outputs();
            eprintln!(
                "Owned collector {pid} diagnostic batch peak bytes: stdout={} stderr={}",
                self.0.standard.as_ref().map_or(0, Output::peak_bytes),
                self.0.diagnostic.as_ref().map_or(0, Output::peak_bytes)
            );
            let diagnostic = self
                .0
                .diagnostic
                .take()
                .map_or_else(String::new, |output| output.text());
            let standard = self
                .0
                .standard
                .take()
                .map_or_else(String::new, |output| output.text());
            eprintln!("Owned collector {pid} exited: {status}");
            if !standard.is_empty() {
                eprintln!("Owned collector {pid} output:\n{standard}");
            }
            if !diagnostic.is_empty() {
                eprintln!("Owned collector {pid} diagnostics:\n{diagnostic}");
            }
            self.0
                .policy
                .exited(&exit_text(status, &diagnostic, &standard), status.success());
            if self.0.configuration.ring_in_recording {
                self.remove_recording_ring();
            }
            return drained.and(final_drained);
        }

        drained
    }

    /// Reports a failed removal and goes on, since the run it follows has ended either way.
    fn remove_recording_ring(&self) {
        let root = &self.0.configuration.root;
        let directory = recording_ring_directory(root);
        let removed = Place::in_directory(&directory, RECORDING_RING).and_then(|place| {
            remove_finished_ring(root, &place)?;
            match std::fs::symlink_metadata(&place.lock_path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    std::fs::remove_dir(&directory)
                }
                Err(error) => Err(error),
                // A ring the recording may still need keeps its lock file, and so the directory.
                Ok(_) => Ok(()),
            }
        });
        if let Err(error) = removed {
            eprintln!("Flightdeck recording ring cleanup: {error}");
        }
    }

    fn drain_outputs(&mut self) -> io::Result<()> {
        let second = wall_second()?;
        if let Some(standard) = &mut self.0.standard {
            standard.drain()?;
            self.0
                .reports
                .output(standard.take_lines(), OutputStream::Stdout, second);
        }
        if let Some(diagnostic) = &mut self.0.diagnostic {
            diagnostic.drain()?;
            self.0
                .reports
                .output(diagnostic.take_lines(), OutputStream::Stderr, second);
        }
        Ok(())
    }

    fn signal_term(&self) -> io::Result<()> {
        let Some(child) = &self.0.child else {
            return Ok(());
        };

        let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
        eprintln!("Stopping owned collector {pid} with SIGTERM");
        // This owner alone reaps the child, so its PID cannot be reused before this signal.
        if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }

        Ok(())
    }

    fn failed(&mut self, message: &str) {
        self.0
            .policy
            .fail(&message.chars().take(OUTPUT_BYTES_MAX).collect::<String>());
    }
}

/// What the app says of its recorder's exit with `status`, which wrote `diagnostic` and
/// `standard`.
fn exit_text(status: std::process::ExitStatus, diagnostic: &str, standard: &str) -> String {
    let other_build = i32::from(collector::recording::child::OTHER_BUILD_EXIT_STATUS);
    if status.code() == Some(other_build) {
        return REPLACED_FAILURE.to_owned();
    }
    format!("Collector exited ({status}). {diagnostic} {standard}")
}

/// The command that starts the collector on `ring`. It sets the library's thread defaults
/// whatever settings the app runs with, explicit ones included, since the app sizes its own for
/// its chart reads, so that the persister the collector starts keeps one Polars thread and
/// leaves the Mac's cores to the programs it records.
fn spawn_command(configuration: &Configuration, ring: &str) -> Command {
    let mut command = Command::new(&configuration.binary);
    command.arg("--ring").arg(ring);
    if configuration.ring_in_recording {
        command
            .arg("--ring-directory")
            .arg(recording_ring_directory(&configuration.root));
    }
    command
        .arg("--recording")
        .arg(&configuration.root)
        .envs(persistence::engine::THREAD_DEFAULTS.environment());
    command
}

/// The ring of a collector this app starts on a recording of its own. Its lock file is in a
/// directory of the recording's own beside it, which the app removes once the collector exits
/// with every ring saved, and which every later session on the recording takes up where the app
/// ended first, so a recording leaves at most one such file, never one a session. One collector
/// at a time holds a recording, so no two sessions contend for it.
pub(super) const RECORDING_RING: &str = "ring";

/// The directory of the lock file of the ring of the recording at `root`, beside it, since the
/// recording itself holds only the files its format names.
pub(super) fn recording_ring_directory(root: &Path) -> PathBuf {
    let mut directory = root.as_os_str().to_owned();
    directory.push(".ring");
    PathBuf::from(directory)
}

/// Removes each ring of `place` whose readings the recording at `root` has saved, and the lock
/// file once its newest ring is gone, since a ring outlives its collector with about 800 MB of
/// address space. A ring the recording may still need stays, with its lock file, where the user
/// can find it.
fn remove_finished_ring(root: &Path, place: &Place) -> io::Result<()> {
    let Some(newest) = previous_generation(place)? else {
        return Ok(());
    };
    let newest = newest.as_str();
    // Every ring of one lock file shares the lock's token and ends in a generation number.
    let Some(dot) = newest.rfind('.') else {
        unreachable!("ring {newest} holds a generation, as previous_generation parsed it");
    };
    let stem = &newest[..=dot];

    let registry = Registry::read(root)?;
    let mut newest_kept = true;
    for run in &registry.runs {
        if run.ring_name.starts_with(stem) {
            if Registry::completed(root, &run.identity, &run.ring_name)? {
                match unlink_generation(&run.ring_name) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                if run.ring_name == newest {
                    newest_kept = false;
                }
            } else {
                eprintln!(
                    "Kept ring {}, whose readings are not saved yet",
                    run.ring_name
                );
            }
        }
    }

    if newest_kept {
        return Ok(());
    }

    std::fs::remove_file(&place.lock_path)
}

fn wall_second() -> io::Result<u64> {
    let since_epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    Ok(since_epoch.as_secs())
}
