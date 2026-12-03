//! One paced owner of recording workers; its death leaves their independent locks intact.
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::Duration;

use collector::recording::{
    self,
    control::{self, Control, Failure, Health, Reporter, Role, State},
    private::{self, FileLock},
};
use collector::ring::{DEFAULT_RING, Identity, Place, RunIdentity};

#[path = "../owner.rs"]
mod owner;
#[path = "../recording/recorder_resources.rs"]
mod resources;
#[path = "../stop.rs"]
mod stop;

#[cfg(test)]
#[path = "recorder/tests.rs"]
mod tests;

fn main() {
    collector::diagnostics::install(collector::diagnostics::Role::Recorder);
    let status = match run() {
        Ok(()) => 0,
        Err(error) => {
            collector::diagnostics::error(format_args!("recorder: {error}"));
            exit_status(&error)
        }
    };
    collector::diagnostics::exit(status);
}

/// The status a recorder that failed with `error` exits with: the one that tells the app that
/// Flightdeck was replaced while it ran where a worker was of another build, and 1 otherwise.
fn exit_status(error: &io::Error) -> i32 {
    let other_build = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<Ended>())
        .is_some_and(|ended| ended.failure == Failure::OtherBuild);
    if other_build {
        i32::from(recording::child::OTHER_BUILD_EXIT_STATUS)
    } else {
        1
    }
}

/// A worker's exit that no start of it again can heal: an invariant or configuration failure,
/// or a worker of another build than this recorder. The recorder then stops the recording as a
/// quit does, so the other worker ends its part and none is left running, and ends failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ended {
    role: Role,
    failure: Failure,
    /// The worker's exit code, or -1 where a signal ended it.
    code: i32,
}

impl std::fmt::Display for Ended {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let worker = match self.role {
            Role::Collector => "collector",
            Role::Persister => "persister",
            Role::Controller => unreachable!("the recorder is no worker of its own"),
        };
        if self.failure == Failure::OtherBuild {
            return write!(
                formatter,
                "the {worker} beside this recorder is of another build, as when Flightdeck is \
                 replaced while it runs, so the recording stopped; quit Flightdeck and open it \
                 again to go on recording"
            );
        }
        write!(
            formatter,
            "the {worker} stopped on a {:?} failure (exit code {}), which no restart heals, so \
             the recording stopped",
            self.failure, self.code
        )
    }
}

impl std::error::Error for Ended {}

struct Options {
    root: PathBuf,
    ring: String,
    /// The directory of the ring's lock file, which a ring other than the user's own names.
    ring_directory: Option<PathBuf>,
    seconds: Option<u64>,
    look_ms: u64,
    memory: u64,
    stop: bool,
    parent: Option<i32>,
}

/// How long a worker must stay up for its next failure to begin a new backoff.
const FAILURE_EPISODE_NS: u64 = 60_000_000_000;
const _: () = assert!(FAILURE_EPISODE_NS > 5_000_000_000);

/// How long a recorder waits between steps.
const STEP_INTERVAL: Duration = Duration::from_secs(1);

/// How often, and how many times, a recorder that gives up a stop looks for the workers it
/// ended to have exited.
const GIVE_UP_POLL_INTERVAL: Duration = Duration::from_millis(10);
const GIVE_UP_POLL_COUNT: u32 = 200;
// Its first drain step and the step that gives up each come up to a step late, and reaping the
// ended workers fits in what is left of the margin.
const _: () = assert!(
    STEP_INTERVAL
        .saturating_mul(2)
        .saturating_add(GIVE_UP_POLL_INTERVAL.saturating_mul(GIVE_UP_POLL_COUNT))
        .as_millis()
        <= recording::RECORDER_DRAIN_EXIT_MARGIN.as_millis()
);

struct Worker {
    child: Option<Child>,
    attempts: u64,
    due: u64,
    started_ns: u64,
    cost: resources::WorkerCost,
    adopted: Option<recording::exit_watch::ExitWatch>,
    /// The exit that no start of the worker again can heal, after which it is never started.
    ended: Option<Ended>,
}

fn run() -> io::Result<()> {
    let options = options()?;
    let owner = owner::Owner::bind(options.parent)?;
    if options.stop {
        return Control::request_recording_stop(&options.root);
    }
    recording::check_writer(&options.root)?;
    private::create_private_dir(&options.root)?;
    let _owner = FileLock::try_lock(&options.root.join("recorder.lock"))?;
    let mapped = Control::create(&options.root)?;
    let reporter = Reporter::new(mapped, Role::Controller)?;
    let _signals = stop::Stop::install()?;
    let mut supervisor = Supervisor {
        options,
        reporter,
        acquisition: Worker::new(),
        persistence: Worker::new(),
        finished: false,
        removed: false,
        drain_started_awake_ns: None,
        costs: resources::Accounting::new()?,
    };
    for _step in 0..u64::MAX {
        let stop_asked = stop::Stop::requested() || owner.departed();
        if supervisor.step(stop_asked, Clocks::read())? {
            return supervisor.outcome();
        }
        std::thread::sleep(STEP_INTERVAL);
    }
    unreachable!("recorder exhausted its process-lifetime step bound");
}

struct Supervisor {
    options: Options,
    reporter: Reporter,
    acquisition: Worker,
    persistence: Worker,
    finished: bool,
    /// Whether the recording was deleted or moved away while this recorder ran, after which
    /// nothing can be saved there and no worker is started again.
    removed: bool,
    /// When the first drain step ran on awake time, from which the drain limit counts, since
    /// the app's deadlines for a recorder it stopped count only awake time too.
    drain_started_awake_ns: Option<u64>,
    costs: resources::Accounting,
}

/// What the clocks read before a step: continuous time, which counts the Mac's sleep, and
/// awake time, which does not.
#[derive(Clone, Copy)]
struct Clocks {
    now: u64,
    awake_ns: u64,
}

impl Clocks {
    fn read() -> io::Result<Self> {
        Ok(Self {
            now: control::now()?,
            awake_ns: control::awake_now()?,
        })
    }
}

struct Step {
    now: u64,
    awake_ns: u64,
    collector: Option<Health>,
    persister: Option<Health>,
    collecting: bool,
    persisting: bool,
    persister_exit: Option<ExitStatus>,
    locks: Locks,
    stopping: bool,
}

struct Locks {
    collector: bool,
    persister: bool,
}

impl Supervisor {
    /// Takes one step, with `stop_asked` saying whether a stop signal arrived or the owner left.
    /// A failed clock fails the step like any other error, so a recorder asked to stop by any
    /// route ends its workers whatever failed.
    fn step(&mut self, stop_asked: bool, clocks: io::Result<Clocks>) -> io::Result<bool> {
        match clocks.and_then(|clocks| self.step_supervise(stop_asked, clocks)) {
            Err(error) if stop_asked || self.stop_underway() => Err(self.step_give_up(&error)),
            result => result,
        }
    }

    fn step_supervise(&mut self, stop_asked: bool, clocks: Clocks) -> io::Result<bool> {
        let now = clocks.now;
        self.reporter.refresh()?;
        self.removed = self.removed || self.reporter.control().removed()?;
        if (stop_asked || self.removed) && !self.reporter.control().stopping() {
            self.reporter.control().request_stop()?;
        }
        let persister_exit = self.step_supervise_reap(now)?;
        if self.ended() && !self.reporter.control().stopping() {
            self.reporter.control().request_stop()?;
        }
        let collector_locked = FileLock::held(&self.options.root.join("collector.lock"))?;
        let persister_locked = FileLock::held(&self.options.root.join("persister.lock"))?;
        let collector = observed(self.reporter.control(), Role::Collector)?;
        let persister = observed(self.reporter.control(), Role::Persister)?;
        let collecting = collector_locked
            && collector
                .as_ref()
                .map(Health::alive)
                .transpose()?
                .unwrap_or(false);
        let persisting = persister_locked
            && persister
                .as_ref()
                .map(Health::alive)
                .transpose()?
                .unwrap_or(false);
        if let Some(collector) = &collector {
            self.acquisition.watch(collector, collecting)?;
        }
        if let Some(persister) = &persister {
            self.persistence.watch(persister, persisting)?;
        }
        if finished_every_run(persister_exit) && collecting {
            self.persistence.failed(now);
            self.reporter.retry(
                Failure::Operating,
                0,
                self.persistence.attempts,
                self.persistence.due,
            )?;
        }
        // A relaunch may find the last finite collector already exited without its
        // controller having seen the success status. Its terminal role record carries it. A
        // recorder with no end of its own, as the app starts, records again instead.
        self.finished |= self.options.seconds.is_some()
            && !collecting
            && collector
                .as_ref()
                .is_some_and(|health| health.state == State::Stopped);
        let stopping = self.stop_underway();
        self.step_supervise_costs(collector.as_ref(), persister.as_ref())?;
        self.advance(&Step {
            now,
            awake_ns: clocks.awake_ns,
            collector,
            persister,
            collecting,
            persisting,
            persister_exit,
            locks: Locks {
                collector: collector_locked,
                persister: persister_locked,
            },
            stopping,
        })
    }

    /// Ends the workers this recorder started, so a recorder that gives up a stop leaves none
    /// of them running, and adds to `error` what became of each.
    fn step_give_up(&mut self, error: &io::Error) -> io::Error {
        let ended = [self.acquisition.end(), self.persistence.end()];
        let endings = self.step_give_up_reap(ended);
        io::Error::new(
            error.kind(),
            format!(
                "{error}. On giving up it {} and {}",
                endings[0].describe("collector"),
                endings[1].describe("persister")
            ),
        )
    }

    /// Reaps each worker in `endings` that was sent SIGKILL, trying every one whatever another's
    /// reap returns, and gives what became of each.
    fn step_give_up_reap(&mut self, endings: [Ending; 2]) -> [Ending; 2] {
        let mut endings = endings;
        let timebase = self.costs.timebase();
        for _poll in 0..GIVE_UP_POLL_COUNT {
            let workers = [&mut self.acquisition, &mut self.persistence];
            for (worker, ending) in workers.into_iter().zip(endings.iter_mut()) {
                if let Ending::Killed(pid) = *ending {
                    *ending = match worker.reap(timebase) {
                        Ok(Some(_)) => Ending::Reaped(pid),
                        Ok(None) => Ending::Killed(pid),
                        Err(error) => Ending::Unreaped(pid, error),
                    };
                }
            }
            if !endings
                .iter()
                .any(|ending| matches!(ending, Ending::Killed(_)))
            {
                break;
            }
            std::thread::sleep(GIVE_UP_POLL_INTERVAL);
        }
        endings
    }

    fn step_supervise_reap(&mut self, now: u64) -> io::Result<Option<ExitStatus>> {
        let collector_exit = self.acquisition.reap(self.costs.timebase())?;
        let persister_exit = self.persistence.reap(self.costs.timebase())?;
        if let Some(status) = collector_exit {
            if status.success() {
                self.finished = true;
            } else if self.stop_underway() {
                // The persister saves what the collector left in its ring, so a collector that
                // fails as it stops ends no drain.
                collector::diagnostics::error(format_args!(
                    "collector exited with {status} while the recorder stopped"
                ));
            } else {
                self.acquisition
                    .exited(Role::Collector, status, now, &mut self.reporter)?;
            }
        }
        if let Some(status) = persister_exit {
            if !status.success() {
                self.persistence
                    .exited(Role::Persister, status, now, &mut self.reporter)?;
            }
        }
        Ok(persister_exit)
    }

    fn step_supervise_costs(
        &mut self,
        collector: Option<&Health>,
        persister: Option<&Health>,
    ) -> io::Result<()> {
        self.costs.observe(
            &mut self.acquisition.cost,
            self.acquisition.child.as_ref(),
            collector,
        )?;
        self.costs.observe(
            &mut self.persistence.cost,
            self.persistence.child.as_ref(),
            persister,
        )?;
        self.costs
            .report_if_due(&mut self.acquisition.cost, &mut self.persistence.cost)
    }

    fn advance(&mut self, step: &Step) -> io::Result<bool> {
        if step.stopping {
            return self.drain(step);
        }
        // A begun drain keeps the recorder stopping, so every drain step counts from its first.
        assert!(self.drain_started_awake_ns.is_none());
        if !step.collecting
            && self.acquisition.idle()
            && !step.locks.collector
            && !step.persisting
            && self.persistence.idle()
            && !step.locks.persister
        {
            if finished_every_run(step.persister_exit) || self.current_completed()? {
                self.acquisition.start(
                    &self.options,
                    Role::Collector,
                    self.reporter.control().authority(),
                    step.now,
                    &mut self.reporter,
                )?;
            } else {
                // A collector may die before any live observation launched its persister.
                // Recover its registered source before a replacement can evict retained data.
                self.persistence.start(
                    &self.options,
                    Role::Persister,
                    self.reporter.control().authority(),
                    step.now,
                    &mut self.reporter,
                )?;
            }
        }
        if step.collecting && !step.persisting && self.persistence.idle() && !step.locks.persister {
            self.persistence.start(
                &self.options,
                Role::Persister,
                self.reporter.control().authority(),
                step.now,
                &mut self.reporter,
            )?;
        }
        if step.collecting && step.persisting {
            if let (Some(collector), Some(persister)) = (&step.collector, &step.persister) {
                self.reporter
                    .update(State::Running, collector.run, persister.publication)?;
            }
        }
        Ok(false)
    }

    fn drain(&mut self, step: &Step) -> io::Result<bool> {
        if !self.reporter.control().stopping() {
            self.reporter.control().request_stop()?;
        }
        self.reporter.set_state(State::Stopping)?;
        let drain_started_awake_ns = *self.drain_started_awake_ns.get_or_insert(step.awake_ns);
        let persistence_idle = !step.persisting && self.persistence.idle() && !step.locks.persister;
        let workers_idle = persistence_idle
            && !step.collecting
            && self.acquisition.idle()
            && !step.locks.collector;
        // A previous persister's stopped record says nothing about its replacement's tail.
        // Read the latest receipt only after no worker can still register another source.
        // A persister that ended for good saves nothing more, so the drain ends once the
        // collector has, leaving what the ring holds to the next recorder.
        let completed = workers_idle
            && (self.removed
                || finished_every_run(step.persister_exit)
                || self.persistence.ended.is_some()
                || self.current_completed()?);
        if completed {
            self.costs.report(
                "tail",
                &mut self.acquisition.cost,
                &mut self.persistence.cost,
            )?;
            let state = if self.ended() || self.removed {
                State::Failed
            } else {
                State::Stopped
            };
            self.reporter.set_state(state)?;
            return Ok(true);
        }
        let drained_ns = step
            .awake_ns
            .checked_sub(drain_started_awake_ns)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the recorder's awake clock went back while it waited to stop",
                )
            })?;
        if Duration::from_nanos(drained_ns) >= recording::RECORDER_DRAIN_LIMIT {
            return Err(self.drain_limit_error()?);
        }
        if persistence_idle && self.persistence.ended.is_none() && !self.removed {
            self.persistence.start(
                &self.options,
                Role::Persister,
                self.reporter.control().authority(),
                step.now,
                &mut self.reporter,
            )?;
        }
        Ok(false)
    }

    /// How the recording this recorder stopped ended: failed where it was removed or a worker's
    /// exit could not be healed, which the error names.
    fn outcome(&self) -> io::Result<()> {
        if self.removed {
            return Err(io::Error::other(format!(
                "the recording at {} was removed or moved while it recorded, so its workers \
                 ended and nothing more is saved there",
                self.options.root.display()
            )));
        }
        match self.acquisition.ended.or(self.persistence.ended) {
            // The message is allocated as the recorder ends.
            Some(ended) => Err(io::Error::other(ended)),
            None => Ok(()),
        }
    }

    /// Whether a worker's exit that no restart heals asked the recording to stop.
    fn ended(&self) -> bool {
        self.acquisition.ended.is_some() || self.persistence.ended.is_some()
    }

    /// Whether this recorder is stopping. A drain once begun stays one, since the control
    /// file's stop word is shared with every writer that asks for a stop, and one naming another
    /// boot clears it for a moment before it sets it again.
    fn stop_underway(&self) -> bool {
        self.drain_started_awake_ns.is_some() || self.reporter.control().stopping() || self.finished
    }

    /// The error of a drain that reached its limit, naming the run it left unsaved.
    fn drain_limit_error(&self) -> io::Result<io::Error> {
        let unsaved = latest_run(&self.options.root, |run| {
            Ok(match run {
                Some((identity, ring_name)) => format!(
                    "run {} in ring {ring_name}",
                    recording::identity_text(identity.run)
                ),
                None => "a run not yet registered".to_owned(),
            })
        })?;
        Ok(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "stopped waiting for {} to save {unsaved} after {:?}, so its readings not yet \
                 saved wait in shared memory for the next recorder, or are lost at a reboot",
                self.options.root.display(),
                recording::RECORDER_DRAIN_LIMIT
            ),
        ))
    }

    fn current_completed(&self) -> io::Result<bool> {
        latest_run(&self.options.root, |run| match run {
            Some((identity, ring_name)) => {
                recording::Registry::completed(&self.options.root, identity, ring_name)
            }
            None => Ok(true),
        })
    }
}

/// Reads the latest run the recording at `root` registered, with its ring's name, and hands it
/// to `read`.
fn latest_run<T>(
    root: &Path,
    read: impl FnOnce(Option<(&RunIdentity, &str)>) -> io::Result<T>,
) -> io::Result<T> {
    let mut buffer: recording::RegistryBuffer = [0; 4097];
    let registry = recording::Registry::read_into(&root.join("runs"), &mut buffer)?;
    let latest = registry.runs().last().transpose()?;
    read(latest.as_ref().map(|run| (&run.identity, run.ring_name)))
}

/// Whether a persister's exit means it did all it can, which is so only for a success, since it
/// exits with one once every registered run is retired or has a source it cannot read. A reboot
/// takes a run's ring for good, and no persister can ever retire that run.
fn finished_every_run(persister_exit: Option<ExitStatus>) -> bool {
    persister_exit.is_some_and(|status| status.success())
}

fn observed(control: &Control, role: Role) -> io::Result<Option<Health>> {
    match control.read(role) {
        Ok(health) => Ok(Some(health)),
        // An interrupted publication is not proof of absence. The independent role
        // lock still prevents another launch until the writer exits or a successor owns it.
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

fn failure(status: ExitStatus) -> Failure {
    use std::os::unix::process::ExitStatusExt;
    if matches!(status.signal(), Some(6 | 4 | 11)) {
        return Failure::Invariant;
    }
    match status.code() {
        Some(2) => Failure::Configuration,
        Some(101) => Failure::Invariant,
        Some(74 | 75) => Failure::Resource,
        Some(code) if code == i32::from(recording::child::OWNERSHIP_EXIT_STATUS) => {
            Failure::Ownership
        }
        Some(code) if code == i32::from(recording::child::OTHER_BUILD_EXIT_STATUS) => {
            Failure::OtherBuild
        }
        _ => Failure::Operating,
    }
}

impl Worker {
    fn new() -> Self {
        Self {
            child: None,
            attempts: 0,
            due: 0,
            started_ns: 0,
            cost: resources::WorkerCost::default(),
            adopted: None,
            ended: None,
        }
    }

    fn reap(&mut self, timebase: collector::clock::Timebase) -> io::Result<Option<ExitStatus>> {
        let Some(child) = &mut self.child else {
            if let Some(watch) = &self.adopted {
                let status = watch.poll()?;
                if status.is_some() {
                    self.adopted = None;
                }
                return Ok(status);
            }
            return Ok(None);
        };
        let reaped = recording::child::reap_owned(child, timebase)?;
        if let Some(reaped) = reaped {
            // wait4 consumed the child, so its pid may already name another process.
            let pid = child.id();
            self.child = None;
            self.cost.finished(&reaped)?;
            let finished = reaped.finished?;
            collector::diagnostics::error(format_args!(
                "worker reaped pid={pid} status={} cpu_ns={} resident_bytes_max={}",
                finished.status, finished.cpu_ns, finished.resident_bytes_max
            ));
            return Ok(Some(ExitStatus::from_raw(finished.status)));
        }
        Ok(None)
    }

    /// Notes the exit of this worker in `role` with `status`: one that no start again can heal
    /// ends the worker for good and reports the recording failed, and any other is retried.
    fn exited(
        &mut self,
        role: Role,
        status: ExitStatus,
        now: u64,
        reporter: &mut Reporter,
    ) -> io::Result<()> {
        let class = failure(status);
        let code = status.code().unwrap_or(-1);
        self.failed(now);
        reporter.retry(class, code, self.attempts, self.due)?;
        if matches!(
            class,
            Failure::Configuration | Failure::Invariant | Failure::OtherBuild
        ) {
            self.ended = Some(Ended {
                role,
                failure: class,
                code,
            });
            reporter.update(State::Failed, Identity([0; 2]), 0)?;
        }
        Ok(())
    }

    fn idle(&self) -> bool {
        self.child.is_none() && self.adopted.is_none()
    }

    /// Sends SIGKILL to the child this recorder started, for a recorder that gives up a stop. A
    /// worker adopted from an earlier recorder is left running, since its watch carries no
    /// authority to signal a pid that macOS may have given another process.
    fn end(&mut self) -> Ending {
        if let Some(watch) = &self.adopted {
            return Ending::Adopted(watch.pid());
        }
        let Some(child) = &mut self.child else {
            return Ending::Absent;
        };
        match child.kill() {
            Ok(()) => Ending::Killed(child.id()),
            Err(error) => Ending::NotEnded(child.id(), error),
        }
    }

    fn watch(&mut self, health: &Health, alive: bool) -> io::Result<()> {
        if self.child.is_none() && self.adopted.is_none() && alive {
            self.watch_register(recording::exit_watch::ExitWatch::register(health))?;
        }
        Ok(())
    }

    fn watch_register(
        &mut self,
        result: io::Result<recording::exit_watch::ExitWatch>,
    ) -> io::Result<()> {
        const ESRCH: i32 = 3;
        assert!(self.idle());
        match result {
            Ok(watch) => self.adopted = Some(watch),
            // Native ESRCH and a changed creation both mean this watch has no authority.
            // The next paced step rechecks the role lock and process before any relaunch.
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(ESRCH) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn failed(&mut self, now: u64) {
        // A worker that stayed up was not failing, so its failure does not extend an old count.
        if now.saturating_sub(self.started_ns) >= FAILURE_EPISODE_NS {
            self.attempts = 0;
        }
        self.attempts = self.attempts.saturating_add(1);
        let delay = match self.attempts {
            0 | 1 => 1,
            2 => 2,
            3 => 4,
            _ => 5,
        };
        self.due = now.saturating_add(delay * 1_000_000_000);
    }

    fn start(
        &mut self,
        options: &Options,
        role: Role,
        authority: Identity,
        now: u64,
        reporter: &mut Reporter,
    ) -> io::Result<()> {
        if now < self.due {
            return Ok(());
        }
        self.started_ns = now;
        let name = match role {
            Role::Collector => "collector",
            Role::Persister => "persister",
            Role::Controller => unreachable!(),
        };
        let mut command = Command::new(collector::helpers::helper(name)?);
        command
            .arg("--recording")
            .arg(&options.root)
            .arg("--recorder-authority")
            .arg(recording::identity_text(authority).to_string())
            .process_group(0);
        if role == Role::Collector {
            command
                .arg("--ring")
                .arg(&options.ring)
                .arg("--rescan-ms")
                .arg(options.look_ms.to_string());
            if let Some(directory) = &options.ring_directory {
                command.arg("--ring-directory").arg(directory);
            }
            if let Some(seconds) = options.seconds {
                command.arg("--seconds").arg(seconds.to_string());
            }
        } else {
            command
                .arg("--memory-bytes")
                .arg(options.memory.to_string());
        }
        match command.spawn() {
            Ok(child) => {
                self.cost.started();
                self.child = Some(child);
            }
            Err(error) => {
                self.failed(now);
                reporter.retry(
                    Failure::Launch,
                    error.raw_os_error().unwrap_or(0),
                    self.attempts,
                    self.due,
                )?;
            }
        }
        Ok(())
    }
}

/// What a recorder that gives up a stop did with one worker.
enum Ending {
    Absent,
    Adopted(i32),
    NotEnded(u32, io::Error),
    /// Sent SIGKILL and not yet reaped.
    Killed(u32),
    Reaped(u32),
    Unreaped(u32, io::Error),
}

impl Ending {
    fn describe(&self, name: &str) -> String {
        match self {
            Self::Absent => format!("found no {name} running"),
            Self::Adopted(pid) => {
                format!("left {name} pid {pid} running, since an earlier recorder started it")
            }
            Self::NotEnded(pid, error) => format!("could not end {name} pid {pid}: {error}"),
            Self::Killed(pid) => format!(
                "sent SIGKILL to {name} pid {pid}, which had not exited {:?} later",
                GIVE_UP_POLL_INTERVAL.saturating_mul(GIVE_UP_POLL_COUNT)
            ),
            Self::Reaped(pid) => format!("ended {name} pid {pid}"),
            Self::Unreaped(pid, error) => {
                format!("ended {name} pid {pid} and could not reap it: {error}")
            }
        }
    }
}

fn options() -> io::Result<Options> {
    let arguments = collector::arguments("recorder").map_err(io::Error::other)?;
    let mut ring = DEFAULT_RING.to_owned();
    let mut ring_directory = None;
    let mut root = None;
    let mut seconds = None;
    let mut look_ms = 0;
    let mut memory = recording::child::PERSISTER_MEMORY_BYTES;
    let mut stop = false;
    let mut parent = None;
    for pair in arguments.chunks(2) {
        match pair {
            [flag, value] if flag == "--recording" => root = Some(PathBuf::from(value)),
            [flag, value] if flag == "--ring" => ring.clone_from(value),
            [flag, value] if flag == "--ring-directory" => {
                ring_directory = Some(PathBuf::from(value));
            }
            [flag, value] if flag == "--seconds" => {
                seconds = Some(
                    value
                        .parse::<std::num::NonZeroU64>()
                        .map_err(io::Error::other)?
                        .get(),
                );
            }
            [flag, value] if flag == "--rescan-ms" => {
                look_ms = value.parse().map_err(io::Error::other)?;
            }
            [flag, value] if flag == "--memory-bytes" => {
                memory = value.parse().map_err(io::Error::other)?;
            }
            [flag, value] if flag == "--stop" && value == "yes" => stop = true,
            [flag, value] if flag == "--parent-pid" => {
                parent = Some(
                    owner::parse_parent_pid(value)
                        .map_err(|()| io::Error::from(io::ErrorKind::InvalidInput))?,
                );
            }
            _ => {
                return Err(io::Error::other(
                    "usage: recorder --recording PATH [--ring NAME] [--ring-directory PATH] \
                     [--seconds N] [--rescan-ms N] [--memory-bytes N] [--stop yes]",
                ));
            }
        }
    }
    let root = match root {
        Some(root) => root,
        None => Place::named(&ring, ring_directory.as_deref())?
            .lock_path
            .with_extension("recording"),
    };
    Ok(Options {
        root,
        ring,
        ring_directory,
        seconds,
        look_ms,
        memory,
        stop,
        parent,
    })
}
