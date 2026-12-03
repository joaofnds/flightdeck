use super::*;
use std::io::BufRead;

#[path = "../../../tests/support/process.rs"]
mod process;

#[test]
fn replacement_waits_for_the_previous_owned_persister_to_exit() {
    // Goal: a completed receipt cannot assign an old worker's exit to new acquisition.
    // Method: keep a native child alive after role release and observe normal paced steps.
    let root = DrainRoot::new("owned-release");
    let current = root.register_empty();
    recording::Registry::retire(&root.0, &current).unwrap();
    let mut fixture = OwnedSupervisor::new(&root);

    let waiting = fixture.inner.step(false, Clocks::read());
    let before_exit = fixture.inner.reporter.control().read(Role::Controller);
    drop(
        fixture
            .inner
            .persistence
            .child
            .as_mut()
            .unwrap()
            .stdin
            .take(),
    );
    let resumed = fixture.wait_for_replacement(Duration::from_secs(2));

    assert!(!waiting.unwrap());
    assert_eq!(before_exit.unwrap().failure, Failure::None);
    assert_eq!(resumed.unwrap().failure, Failure::Launch);
}

#[test]
fn a_stalled_owned_worker_has_bounded_wait_and_cleanup() {
    // Goal: failed transition probes cannot hang or leak their native worker.
    // Method: leave the input open, reach the bounded refusal, then inspect native liveness.
    let root = DrainRoot::new("owned-stalled");
    let current = root.register_empty();
    recording::Registry::retire(&root.0, &current).unwrap();
    let mut fixture = OwnedSupervisor::new(&root);
    let health = fixture.child_health();

    let result = fixture.wait_for_replacement(Duration::from_millis(20));
    drop(fixture);

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(!health.alive().unwrap());
}

#[test]
fn giving_up_a_drain_ends_and_reaps_the_workers_it_started() {
    // Goal: a recorder that gives up its drain leaves no worker it started running, one that
    // ignores SIGTERM included, which only SIGKILL ends.
    // Method: stand a sleeping child in for the collector and one that says when it ignores
    // SIGTERM for the persister, take a stopping step once it has said so and one a drain limit
    // later, and ask the kernel whether either child is still this process's to reap.
    let root = DrainRoot::new("give-up");
    let mut fixture = OwnedSupervisor::stopping(
        &root,
        Command::new("/bin/sleep").arg("60"),
        Command::new("/bin/sh")
            .args(["-c", "trap '' TERM; echo ignoring; exec /bin/sleep 60"])
            .stdout(std::process::Stdio::piped()),
    );
    let collector = fixture.inner.acquisition.child.as_ref().unwrap().id();
    let persister_child = fixture.inner.persistence.child.as_mut().unwrap();
    let persister = persister_child.id();
    let mut said = String::new();
    io::BufReader::new(persister_child.stdout.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    let first = fixture.inner.step(false, Ok(at(DRAIN_START_NS)));

    let last = fixture
        .inner
        .step(false, Ok(at(DRAIN_START_NS + drain_limit_ns())));

    assert!(!first.unwrap());
    assert_eq!(last.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(reaped(collector));
    assert!(reaped(persister));
}

#[test]
fn a_worker_failure_while_stopping_lets_the_other_worker_stop_and_ends_failed() {
    // Goal: a stopping recorder whose persister fails on its configuration lets the collector
    // end its run as asked, leaves no worker it started running, and ends failed rather than
    // stopped.
    // Method: stand a child that exits as a collector asked to stop does in for the collector
    // and a child that exits with the configuration status for the persister, step until the
    // recorder ends, and ask the kernel whether the collector's child is still this process's.
    let root = DrainRoot::new("failed-worker");
    let mut fixture = OwnedSupervisor::stopping(
        &root,
        Command::new("/bin/sh").args(["-c", "sleep 0.2"]),
        Command::new("/bin/sh").args(["-c", "exit 2"]),
    );
    let collector = fixture.inner.acquisition.child.as_ref().unwrap().id();

    let ended = fixture.step_until(Duration::from_secs(2), |_, stepped| {
        (!matches!(stepped, Ok(false))).then_some(stepped)
    });

    assert!(ended.unwrap().unwrap());
    let outcome = fixture.inner.outcome().unwrap_err();
    assert_eq!(exit_status(&outcome), 1);
    assert_eq!(controller(&fixture.inner).failure, Failure::Configuration);
    assert_eq!(controller(&fixture.inner).state, State::Failed);
    assert!(reaped(collector));
}

#[test]
fn a_worker_of_another_build_stops_the_recording_and_is_not_started_again() {
    // Goal: a persister of another build, which a restart from a replaced bundle starts, asks
    // the recording to stop rather than be retried, and leaves the collector running to end
    // its run as asked.
    // Method: stand a sleeping child in for the collector and a child that exits with the
    // other-build status for the persister, with a persister launch due, step until the
    // persister's child is reaped, take more steps, and read the stop word, the controller's
    // record and the persister's place.
    let root = DrainRoot::new("other-build");
    let mut fixture = OwnedSupervisor::with_workers(
        &root,
        Command::new("/bin/sleep").arg("60"),
        Command::new("/bin/sh").args(["-c", "exit 78"]),
    );
    fixture.inner.persistence.due = 0;
    let collector = fixture.inner.acquisition.child.as_ref().unwrap().id();
    fixture.step_until(Duration::from_secs(2), |supervisor, stepped| {
        (stepped.is_err() || supervisor.persistence.idle()).then_some(())
    });

    let later = fixture.inner.step(false, Clocks::read());

    assert!(!later.unwrap());
    assert!(fixture.inner.reporter.control().stopping());
    assert!(fixture.inner.persistence.idle());
    assert_eq!(controller(&fixture.inner).failure, Failure::OtherBuild);
    assert!(running(collector));
}

#[test]
fn a_recording_stopped_on_another_build_ends_with_the_other_build_status() {
    // Goal: once its collector has ended the run as asked, a recorder that met a persister of
    // another build exits with the status that tells the app Flightdeck was replaced.
    // Method: stand a child that exits as a collector asked to stop does in for the collector
    // and a child that exits with the other-build status for the persister, step until the
    // recorder ends, and map its outcome to its exit status.
    let root = DrainRoot::new("other-build-ended");
    let mut fixture = OwnedSupervisor::with_workers(
        &root,
        Command::new("/bin/sh").args(["-c", "sleep 0.2"]),
        Command::new("/bin/sh").args(["-c", "exit 78"]),
    );
    let collector = fixture.inner.acquisition.child.as_ref().unwrap().id();

    let ended = fixture.step_until(Duration::from_secs(2), |_, stepped| {
        (!matches!(stepped, Ok(false))).then_some(stepped)
    });

    assert!(ended.unwrap().unwrap());
    let outcome = fixture.inner.outcome().unwrap_err();
    assert_eq!(
        exit_status(&outcome),
        i32::from(recording::child::OTHER_BUILD_EXIT_STATUS)
    );
    assert_eq!(controller(&fixture.inner).state, State::Failed);
    assert!(reaped(collector));
}

#[test]
fn a_collector_of_another_build_lets_the_persister_save_what_it_left() {
    // Goal: a collector of another build stops the recording and leaves the persister running
    // to save what the ring holds, starting no other collector.
    // Method: stand a child that exits with the other-build status in for the collector and a
    // sleeping child for the persister, step until the collector's child is reaped, take more
    // steps, and read the stop word and each worker's place.
    let root = DrainRoot::new("other-build-collector");
    let mut fixture = OwnedSupervisor::with_workers(
        &root,
        Command::new("/bin/sh").args(["-c", "exit 78"]),
        Command::new("/bin/sleep").arg("60"),
    );
    let persister = fixture.inner.persistence.child.as_ref().unwrap().id();
    fixture.step_until(Duration::from_secs(2), |supervisor, stepped| {
        (stepped.is_err() || supervisor.acquisition.idle()).then_some(())
    });

    let later = fixture.inner.step(false, Clocks::read());

    assert!(!later.unwrap());
    assert!(fixture.inner.reporter.control().stopping());
    assert!(fixture.inner.acquisition.idle());
    assert!(running(persister));
}

#[test]
fn a_clock_failure_on_a_step_asked_to_stop_ends_and_reaps_the_workers() {
    // Goal: a recorder that a stop signal or its owner's departure asked to stop leaves no
    // worker it started running when its step fails before the stop word is written.
    // Method: give a supervisor sleeping children and no stop word, take a step asked to stop
    // whose clocks failed, and ask the kernel whether either child is still this process's.
    let root = DrainRoot::new("clock-failure");
    let mut fixture = OwnedSupervisor::with_workers(
        &root,
        Command::new("/bin/sleep").arg("60"),
        Command::new("/bin/sleep").arg("60"),
    );
    let collector = fixture.inner.acquisition.child.as_ref().unwrap().id();
    let persister = fixture.inner.persistence.child.as_ref().unwrap().id();

    let stepped = fixture
        .inner
        .step(true, Err(io::Error::from(io::ErrorKind::Interrupted)));

    assert_eq!(stepped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(reaped(collector));
    assert!(reaped(persister));
}

#[test]
fn a_collector_failure_while_stopping_leaves_the_persister_saving() {
    // Goal: a collector that fails as it stops does not take down the persister that saves what
    // the collector left in its ring.
    // Method: stand a child that exits with the configuration status in for the collector and a
    // sleeping child for the persister, step until the collector's child is reaped, and ask the
    // kernel whether the persister's child still runs.
    let root = DrainRoot::new("failed-collector");
    let mut fixture = OwnedSupervisor::stopping(
        &root,
        Command::new("/bin/sh").args(["-c", "exit 2"]),
        Command::new("/bin/sleep").arg("60"),
    );
    let persister = fixture.inner.persistence.child.as_ref().unwrap().id();

    let last = fixture.step_until(Duration::from_secs(2), |supervisor, stepped| {
        (stepped.is_err() || supervisor.acquisition.idle()).then_some(stepped)
    });

    assert!(!last.unwrap().unwrap());
    assert!(running(persister));
}

#[test]
fn giving_up_leaves_an_adopted_worker_running_and_names_it() {
    // Goal: a recorder that gives up signals no worker an earlier recorder started, since a pid
    // it only watches may name another process by then, and it says which worker it left.
    // Method: adopt a sleeping child of the test as the persister, give up the drain at its
    // limit, and ask the kernel whether the child still runs.
    let root = DrainRoot::new("adopted-left");
    let mut supervisor = root.supervisor();
    let child = process::OwnedChild::spawn(Command::new("/bin/sleep").arg("60"));
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut creation = Err(collector::programs::CreationError::NotRead);
    collector::programs::read_creation(pid, false, &mut creation);
    let health = Health {
        pid,
        creation: creation.unwrap(),
        ..Health::default()
    };
    supervisor.persistence.watch(&health, true).unwrap();
    supervisor.reporter.control().request_stop().unwrap();
    let first = supervisor.step(false, Ok(at(DRAIN_START_NS)));

    let last = supervisor.step(false, Ok(at(DRAIN_START_NS + drain_limit_ns())));

    assert!(!first.unwrap());
    assert!(
        last.unwrap_err()
            .to_string()
            .contains(&format!("left persister pid {pid} running"))
    );
    assert!(running(child.child.id()));
}

#[test]
fn a_finished_run_left_unsaved_gives_up_and_ends_its_persister() {
    // Goal: a --seconds run whose time is up drains on the path a quit takes, so its recorder
    // gives up at the limit and leaves no worker it started running.
    // Method: give a --seconds supervisor a collector child that exits at once with success and
    // a sleeping persister child, step until the collector is reaped, take a step a drain limit
    // later, and ask the kernel whether the persister's child is still this process's.
    let root = DrainRoot::new("finished");
    let mut fixture = OwnedSupervisor::with_workers(
        &root,
        &mut Command::new("/usr/bin/true"),
        Command::new("/bin/sleep").arg("60"),
    );
    fixture.inner.options.seconds = Some(1);
    let persister = fixture.inner.persistence.child.as_ref().unwrap().id();
    let collected = fixture.step_until(Duration::from_secs(2), |supervisor, stepped| {
        (stepped.is_err() || supervisor.acquisition.idle()).then_some(stepped)
    });
    let clocks = Clocks::read().unwrap();

    let last = fixture.inner.step(
        false,
        Ok(Clocks {
            now: clocks.now + drain_limit_ns(),
            awake_ns: clocks.awake_ns + drain_limit_ns(),
        }),
    );

    assert!(!collected.unwrap().unwrap());
    assert_eq!(last.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(reaped(persister));
}

/// Whether `pid` is a child of this process that has not exited.
fn running(pid: u32) -> bool {
    const WNOHANG: i32 = 1;
    let mut status = 0;

    unsafe { waitpid(i32::try_from(pid).unwrap(), &raw mut status, WNOHANG) == 0 }
}

/// Whether `pid` is no longer a child of this process to wait for, as a child the supervisor
/// reaped is and a child still running, or exited and not reaped, is not.
fn reaped(pid: u32) -> bool {
    const WNOHANG: i32 = 1;
    const ECHILD: i32 = 10;
    let mut status = 0;

    let result = unsafe { waitpid(i32::try_from(pid).unwrap(), &raw mut status, WNOHANG) };

    result == -1 && io::Error::last_os_error().raw_os_error() == Some(ECHILD)
}

unsafe extern "C" {
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
}

struct OwnedSupervisor {
    inner: Supervisor,
}

impl OwnedSupervisor {
    /// A supervisor whose collector and persister are the children `collector` and
    /// `persister` start, each owned by the fixture from its start.
    fn with_workers(root: &DrainRoot, collector: &mut Command, persister: &mut Command) -> Self {
        let mut fixture = Self {
            inner: root.supervisor(),
        };
        fixture.inner.acquisition.child = Some(collector.spawn().unwrap());
        fixture.inner.persistence.child = Some(persister.spawn().unwrap());
        fixture
    }

    /// As `with_workers`, with the supervisor's stop word written.
    fn stopping(root: &DrainRoot, collector: &mut Command, persister: &mut Command) -> Self {
        let fixture = Self::with_workers(root, collector, persister);
        fixture.inner.reporter.control().request_stop().unwrap();
        fixture
    }

    /// Steps the supervisor about once a millisecond, for at most `limit`, until `outcome`
    /// gives a result for a step, and returns that result, or None where none came.
    fn step_until<T>(
        &mut self,
        limit: Duration,
        mut outcome: impl FnMut(&Supervisor, io::Result<bool>) -> Option<T>,
    ) -> Option<T> {
        assert!(limit <= Duration::from_secs(2));
        let started = std::time::Instant::now();
        for _attempt in 0..2000 {
            let stepped = self.inner.step(false, Clocks::read());
            if let Some(result) = outcome(&self.inner, stepped) {
                return Some(result);
            }
            if started.elapsed() >= limit {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }

    fn new(root: &DrainRoot) -> Self {
        let mut inner = root.supervisor();
        inner.persistence.child = Some(
            Command::new("/bin/cat")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        Self { inner }
    }

    fn child_health(&self) -> Health {
        let pid = i32::try_from(self.inner.persistence.child.as_ref().unwrap().id()).unwrap();
        let mut creation = Err(collector::programs::CreationError::NotRead);
        collector::programs::read_creation(pid, false, &mut creation);
        Health {
            pid,
            creation: creation.unwrap(),
            ..Health::default()
        }
    }

    fn wait_for_replacement(&mut self, limit: Duration) -> io::Result<Health> {
        self.step_until(limit, |supervisor, stepped| match stepped {
            Ok(false) => match supervisor.reporter.control().read(Role::Controller) {
                Ok(health) if health.failure == Failure::Launch => Some(Ok(health)),
                Ok(_) => None,
                Err(error) => Some(Err(error)),
            },
            Ok(true) => Some(Err(io::Error::other("controller ended before replacement"))),
            Err(error) => Some(Err(error)),
        })
        .unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::TimedOut)))
    }
}

impl Drop for OwnedSupervisor {
    fn drop(&mut self) {
        for worker in [&mut self.inner.acquisition, &mut self.inner.persistence] {
            if let Some(child) = worker.child.take() {
                drop(process::OwnedChild { child });
            }
        }
    }
}

#[test]
fn replacement_waits_for_the_previous_adopted_persister_to_exit() {
    // Goal: a relaunched controller retains the same release-to-exit barrier for adoptees.
    // Method: watch a native child through its actual exit before the next paced step.
    let root = DrainRoot::new("adopted-release");
    let current = root.register_empty();
    recording::Registry::retire(&root.0, &current).unwrap();
    let mut supervisor = root.supervisor();
    let mut child = process::OwnedChild::spawn(
        Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    );
    let pid = i32::try_from(child.child.id()).unwrap();
    let mut creation = Err(collector::programs::CreationError::NotRead);
    collector::programs::read_creation(pid, false, &mut creation);
    let health = Health {
        pid,
        creation: creation.unwrap(),
        ..Health::default()
    };
    supervisor.persistence.watch(&health, true).unwrap();

    let waiting = supervisor.step(false, Clocks::read());
    let before_exit = supervisor.reporter.control().read(Role::Controller);
    drop(child.child.stdin.take());
    let exited = child.wait(Duration::from_secs(2));
    let after_exit = supervisor.step(false, Clocks::read());

    assert!(!waiting.unwrap());
    assert_eq!(before_exit.unwrap().failure, Failure::None);
    assert!(exited.success());
    assert!(!after_exit.unwrap());
    assert_eq!(
        supervisor
            .reporter
            .control()
            .read(Role::Controller)
            .unwrap()
            .failure,
        Failure::Launch
    );
}

#[test]
fn replacement_waits_for_persister_ownership_without_readable_health() {
    // Goal: missing health cannot bypass independent persister ownership on controller relaunch.
    // Method: hold the real role lock beside a completed receipt and absent role health.
    let root = DrainRoot::new("unreported-release");
    let current = root.register_empty();
    recording::Registry::retire(&root.0, &current).unwrap();
    let mut supervisor = root.supervisor();
    let ownership = FileLock::try_lock(&root.0.join("persister.lock")).unwrap();

    let waiting = supervisor.step(false, Clocks::read());
    let before_release = supervisor.reporter.control().read(Role::Controller);
    drop(ownership);
    let after_release = supervisor.step(false, Clocks::read());

    assert!(!waiting.unwrap());
    assert_eq!(before_release.unwrap().failure, Failure::None);
    assert!(!after_release.unwrap());
    assert_eq!(
        supervisor
            .reporter
            .control()
            .read(Role::Controller)
            .unwrap()
            .failure,
        Failure::Launch
    );
}

#[test]
fn an_unretired_closed_generation_prevents_replacement_acquisition() {
    // Goal: a collector death before live observation cannot replace its recoverable source.
    // Method: offer a real closed generation through normal advance before and after retirement.
    let root = DrainRoot::new("closed-generation");
    let identity = root.register_empty();
    let mut supervisor = root.supervisor();
    let mut step = DrainRoot::step(identity.run);
    step.stopping = false;
    step.collector = None;
    step.persister = None;
    assert!(
        !std::env::current_exe()
            .unwrap()
            .with_file_name("collector")
            .exists()
    );

    assert!(!supervisor.advance(&step).unwrap());

    assert_eq!(supervisor.acquisition.attempts, 0);
    recording::Registry::retire(&root.0, &identity).unwrap();
    assert!(!supervisor.advance(&step).unwrap());
    assert_eq!(supervisor.acquisition.attempts, 1);
}

#[test]
fn a_completed_current_generation_does_not_wait_for_an_unrelated_older_receipt() {
    // Goal: unrelated old unavailable history cannot block a retired current generation.
    // Method: leave the older source unretired and advance after the current source completes.
    let root = DrainRoot::new("completed-current");
    root.register_empty();
    let current = root.register_empty();
    recording::Registry::retire(&root.0, &current).unwrap();
    let mut supervisor = root.supervisor();
    let mut step = DrainRoot::step(current.run);
    step.stopping = false;
    step.collector = None;
    step.persister = None;
    assert!(
        !std::env::current_exe()
            .unwrap()
            .with_file_name("collector")
            .exists()
    );

    assert!(!supervisor.advance(&step).unwrap());

    assert_eq!(supervisor.acquisition.attempts, 1);
}

#[test]
fn a_previous_stopped_persister_cannot_complete_a_new_registered_run() {
    // Goal: stopping between replacement registration and persister launch drains the new run.
    // Method: retain the old stopped health while an actual zero-publication run lacks its receipt.
    let root = DrainRoot::new("replacement");
    let first = root.register_empty();
    recording::Registry::retire(&root.0, &first).unwrap();
    let second = root.register_empty();
    let mut supervisor = root.supervisor();
    let step = DrainRoot::step(first.run);

    assert!(!supervisor.drain(&step).unwrap());
    assert_eq!(
        supervisor
            .reporter
            .control()
            .read(Role::Controller)
            .unwrap()
            .state,
        State::Stopping
    );
    recording::Registry::retire(&root.0, &second).unwrap();
    assert!(supervisor.drain(&step).unwrap());
}

#[test]
fn latest_completed_run_does_not_require_an_unavailable_older_run() {
    // Goal: an unrelated unavailable old source cannot invalidate the current drain receipt.
    // Method: leave the first empty source unretired and retire only its registered replacement.
    let root = DrainRoot::new("unavailable");
    let first = root.register_empty();
    let second = root.register_empty();
    recording::Registry::retire(&root.0, &second).unwrap();
    let registry = recording::Registry::read(&root.0).unwrap();
    assert!(!recording::Registry::completed(&root.0, &first, &registry.runs[0].ring_name).unwrap());
    let mut supervisor = root.supervisor();
    let mut step = DrainRoot::step(first.run);
    step.persister = None;

    assert!(supervisor.drain(&step).unwrap());
}

#[test]
fn a_collector_registering_its_replacement_prevents_final_receipt_read() {
    // Goal: a completed old run cannot end a controller while another registration is in flight.
    // Method: retain collector ownership and remove the registry while the old receipt exists.
    let root = DrainRoot::new("registering");
    let first = root.register_empty();
    recording::Registry::retire(&root.0, &first).unwrap();
    let mut supervisor = root.supervisor();
    let mut step = DrainRoot::step(first.run);
    step.locks.collector = true;
    std::fs::rename(root.0.join("runs"), root.0.join("runs.saved")).unwrap();
    std::fs::create_dir(root.0.join("runs")).unwrap();

    assert!(!supervisor.drain(&step).unwrap());
}

#[test]
fn a_drain_at_its_limit_starts_no_persister_and_gives_up() {
    // Goal: a recorder whose run is never saved stops starting persisters at the drain limit.
    // Method: drain a run nothing retires, from a test binary with no persister beside it, at
    // the first drain step and a drain limit later, and count the launches attempted.
    let root = DrainRoot::new("limit");
    let (_, mut supervisor, mut step) = root.unsaved();
    let first = supervisor.drain(&step);
    step.now += drain_limit_ns();
    step.awake_ns += drain_limit_ns();

    let last = supervisor.drain(&step);

    assert!(!first.unwrap());
    assert_eq!(last.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(published_retries(&supervisor), 1);
}

#[test]
fn a_drain_just_before_its_limit_still_starts_a_persister() {
    // Goal: the limit ends no drain early, so the step just before it may still save the run.
    // Method: as at the limit, but take the second drain step a nanosecond before the limit.
    let root = DrainRoot::new("before-limit");
    let (_, mut supervisor, mut step) = root.unsaved();
    let first = supervisor.drain(&step);
    step.now += drain_limit_ns() - 1;
    step.awake_ns += drain_limit_ns() - 1;

    let last = supervisor.drain(&step);

    assert!(!first.unwrap());
    assert!(!last.unwrap());
    assert_eq!(published_retries(&supervisor), 2);
}

#[test]
fn a_run_saved_by_the_drain_limit_ends_stopped() {
    // Goal: a run saved by the step at the limit ends the recorder as stopped, not given up.
    // Method: retire the drained run before the drain step a drain limit after the first.
    let root = DrainRoot::new("saved-at-limit");
    let (identity, mut supervisor, mut step) = root.unsaved();
    let first = supervisor.drain(&step);
    recording::Registry::retire(&root.0, &identity).unwrap();
    step.now += drain_limit_ns();
    step.awake_ns += drain_limit_ns();

    let last = supervisor.drain(&step);

    assert!(!first.unwrap());
    assert!(last.unwrap());
    assert_eq!(
        supervisor
            .reporter
            .control()
            .read(Role::Controller)
            .unwrap()
            .state,
        State::Stopped
    );
}

#[test]
fn a_drain_given_up_names_the_run_it_left_unsaved() {
    // Goal: the error a recorder that gives up exits with names the run whose readings it
    // left unsaved, so a reader can find that run in the recording.
    // Method: give up the drain of a run nothing retires, and read the error.
    let root = DrainRoot::new("named-run");
    let (identity, mut supervisor, mut step) = root.unsaved();
    let first = supervisor.drain(&step);
    step.now += drain_limit_ns();
    step.awake_ns += drain_limit_ns();

    let message = supervisor.drain(&step).unwrap_err().to_string();

    assert!(!first.unwrap());
    assert!(message.contains(&recording::identity_text(identity.run).to_string()));
}

#[test]
fn a_drain_whose_awake_clock_goes_back_fails() {
    // Goal: a clock that runs backwards fails the drain rather than restarting its limit.
    // Method: take the second drain step a nanosecond before the first on awake time.
    let root = DrainRoot::new("clock-back");
    let (_, mut supervisor, mut step) = root.unsaved();
    let first = supervisor.drain(&step);
    step.awake_ns -= 1;

    let last = supervisor.drain(&step);

    assert!(!first.unwrap());
    assert_eq!(last.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn the_drain_limit_counts_only_the_time_the_mac_is_awake() {
    // Goal: a Mac that sleeps through a quit does not end its persister on waking, since the
    // app's own deadlines count only the time the Mac is awake.
    // Method: drain a run nothing retires, take the next drain step a drain limit later on
    // continuous time but a second later on awake time, and count the launches attempted.
    let root = DrainRoot::new("asleep");
    let (_, mut supervisor, mut step) = root.unsaved();
    let first = supervisor.drain(&step);
    step.now += drain_limit_ns();
    step.awake_ns += 1_000_000_000;

    let last = supervisor.drain(&step);

    assert!(!first.unwrap());
    assert!(!last.unwrap());
    assert_eq!(published_retries(&supervisor), 2);
}

#[test]
fn a_drain_once_begun_goes_on_while_the_stop_word_reads_clear() {
    // Goal: another writer clearing the control file's stop word for a moment, as a stop request
    // naming another boot does, cannot turn a draining recorder back nor abort it.
    // Method: begin a drain of a run nothing retires on a supervisor whose stop word was never
    // written, which reads as a cleared word does, and take a step.
    let root = DrainRoot::new("word-cleared");
    root.register_empty();
    let mut supervisor = root.supervisor();
    supervisor.drain_started_awake_ns = Some(DRAIN_START_NS);

    let stepped = supervisor.step(false, Ok(at(DRAIN_START_NS + 1_000_000_000)));

    assert!(!stepped.unwrap());
    assert_eq!(
        supervisor
            .reporter
            .control()
            .read(Role::Controller)
            .unwrap()
            .state,
        State::Stopping
    );
}

/// The supervisor's own record, as it publishes it.
fn controller(supervisor: &Supervisor) -> Health {
    supervisor
        .reporter
        .control()
        .read(Role::Controller)
        .unwrap()
}

/// The launch retries the supervisor's own record publishes.
fn published_retries(supervisor: &Supervisor) -> u64 {
    supervisor
        .reporter
        .control()
        .read(Role::Controller)
        .unwrap()
        .retries
}

/// When the drain tests' first drain step runs, far from zero so no subtraction can wrap.
const DRAIN_START_NS: u64 = 1_000_000_000_000;

/// Clocks that both read `ns`.
fn at(ns: u64) -> Clocks {
    Clocks {
        now: ns,
        awake_ns: ns,
    }
}

fn drain_limit_ns() -> u64 {
    u64::try_from(recording::RECORDER_DRAIN_LIMIT.as_nanos()).unwrap()
}

struct DrainRoot(PathBuf);

impl DrainRoot {
    fn new(name: &str) -> Self {
        let root = scratch::directory().join(format!("fd-drain-{}-{name}", std::process::id()));
        private::create_private_dir(&root).unwrap();
        let registration = FileLock::wait_short(&root.join("registration.lock")).unwrap();
        recording::recording_identity(&root, &registration).unwrap();
        drop(registration);
        Self(root)
    }

    fn register_empty(&self) -> RunIdentity {
        let place = Place {
            lock_path: self.0.join("ring.lock"),
            name_prefix: "/fd.".to_owned(),
        };
        let shape = collector::ring::Shape {
            slot_count: 2,
            cpu_capacity: 1,
            interface_capacity: 1,
            core_capacity: 1,
            state_capacity: 1,
            fan_capacity: 1,
            process_capacity: 1,
            coalition_capacity: 1,
            event_capacity: 2,
        };
        let (mut writer, registered) = recording::Registration::start(&self.0, &place, shape, 0)
            .unwrap()
            .into_parts();
        registered.unwrap();
        let identity = writer.identity().unwrap();
        assert_eq!(writer.publication_newest(), 0);
        writer.finish();
        identity
    }

    fn supervisor(&self) -> Supervisor {
        let reporter = Reporter::new(Control::create(&self.0).unwrap(), Role::Controller).unwrap();
        let mut persistence = Worker::new();
        persistence.due = u64::MAX;
        Supervisor {
            options: Options {
                root: self.0.clone(),
                ring: "unused".to_owned(),
                ring_directory: None,
                seconds: None,
                look_ms: 0,
                memory: 256 * 1024 * 1024,
                stop: false,
                parent: None,
            },
            reporter,
            acquisition: Worker::new(),
            persistence,
            finished: false,
            removed: false,
            drain_started_awake_ns: None,
            costs: resources::Accounting::new().unwrap(),
        }
    }

    /// A supervisor at its first drain step over a registered run no persister has saved, with
    /// a persister launch due and no persister beside the test binary to launch.
    fn unsaved(&self) -> (RunIdentity, Supervisor, Step) {
        assert!(
            !std::env::current_exe()
                .unwrap()
                .canonicalize()
                .unwrap()
                .with_file_name("persister")
                .exists()
        );
        let identity = self.register_empty();
        let mut supervisor = self.supervisor();
        supervisor.persistence.due = 0;
        let mut step = Self::step(identity.run);
        step.now = DRAIN_START_NS;
        step.awake_ns = DRAIN_START_NS;
        (identity, supervisor, step)
    }

    fn step(previous: Identity) -> Step {
        let health = Health {
            run: previous,
            state: State::Stopped,
            ..Health::default()
        };
        Step {
            now: 0,
            awake_ns: 0,
            collector: None,
            persister: Some(health),
            collecting: false,
            persisting: false,
            persister_exit: None,
            locks: Locks {
                collector: false,
                persister: false,
            },
            stopping: true,
        }
    }
}

impl Drop for DrainRoot {
    fn drop(&mut self) {
        if self.0.join("runs").is_dir() {
            std::fs::remove_dir(self.0.join("runs")).unwrap();
            std::fs::rename(self.0.join("runs.saved"), self.0.join("runs")).unwrap();
        }
        for run in recording::Registry::read(&self.0).unwrap().runs {
            collector::ring::unlink_generation(&run.ring_name).unwrap();
        }
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn a_worker_disappearing_before_adoption_keeps_the_next_step_available() {
    // Goal: an exit between the caller's alive sample and registration cannot kill the controller.
    // Method: pass a formerly live observation whose native identity no longer matches.
    let mut health = Health::own().unwrap();
    health.creation.unique_id ^= 1;
    let mut worker = Worker::new();
    worker.watch(&health, true).unwrap();
    assert!(worker.idle());
    assert!(
        worker
            .reap(collector::clock::Timebase::read().unwrap())
            .unwrap()
            .is_none()
    );
    assert_eq!(worker.attempts, 0);
    assert_eq!(worker.due, 0);
}

#[test]
fn adoption_disappearance_does_not_hide_unrelated_kernel_failures() {
    // Goal: only a missing native process is recoverable through the next normal step.
    // Method: pass Darwin ESRCH and unrelated failures through the registration result owner.
    let mut worker = Worker::new();
    worker
        .watch_register(Err(io::Error::from_raw_os_error(3)))
        .unwrap();
    assert!(worker.idle());
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::Interrupted,
        io::ErrorKind::InvalidData,
        io::ErrorKind::Other,
    ] {
        assert_eq!(
            worker
                .watch_register(Err(io::Error::from(kind)))
                .unwrap_err()
                .kind(),
            kind
        );
        assert!(worker.idle());
    }
}

#[test]
fn failures_soon_after_each_start_keep_backing_off() {
    // Goal: a worker that keeps failing waits longer each time, up to the longest delay.
    // Method: fail a worker a second after each start and read the delay each failure leaves.
    let mut worker = Worker::new();
    let mut delays = Vec::new();
    let mut now = 1_000_000_000_000;

    for _failure in 0..5 {
        worker.started_ns = now;
        now += 1_000_000_000;
        worker.failed(now);
        delays.push((worker.due - now) / 1_000_000_000);
    }

    assert_eq!(delays, [1, 2, 4, 5, 5]);
    assert_eq!(worker.attempts, 5);
}

#[test]
fn a_failure_after_a_long_run_begins_a_new_backoff() {
    // Goal: failures long past do not lengthen the wait or the count of a new failure.
    // Method: leave a worker at the longest delay, let it run past an episode, and fail it.
    let mut worker = Worker::new();
    worker.attempts = 4;
    let started = 1_000_000_000_000;
    worker.started_ns = started;
    let now = started + FAILURE_EPISODE_NS;

    worker.failed(now);

    assert_eq!(worker.attempts, 1);
    assert_eq!(worker.due, now + 1_000_000_000);
}

#[test]
fn a_refused_launch_keeps_backing_off_long_after_the_last_run() {
    // Goal: a launch the system keeps refusing backs off, since no worker came up to end it.
    // Method: start a worker with two failures behind it, an episode after its last start, from
    // a test binary with no worker executable beside it, so the launch itself is refused.
    let root = DrainRoot::new("refused-launch");
    let mut supervisor = root.supervisor();
    supervisor.persistence.attempts = 2;
    supervisor.persistence.due = 0;
    let authority = supervisor.reporter.control().authority();

    supervisor
        .persistence
        .start(
            &supervisor.options,
            Role::Persister,
            authority,
            FAILURE_EPISODE_NS,
            &mut supervisor.reporter,
        )
        .unwrap();

    assert_eq!(supervisor.persistence.attempts, 3);
}
