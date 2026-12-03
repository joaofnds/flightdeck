use std::collections::BTreeMap;
use std::path::PathBuf;

use collector::recording::{BUILD, Registration, Registry, identity_text, random_identity};
use collector::ring::{Identity, Place, Readings, RingReader, Shape, Writer};
use serde_json::json;

use super::test_child::Controlled;
use super::*;
use crate::live_source::Snapshot;
use collector::recording::control::{Control, Reporter, Role, State as WorkerState};

#[test]
fn a_recorder_that_met_a_worker_of_another_build_says_flightdeck_was_replaced() {
    // Goal: a recording that stopped because a worker beside the recorder is of another build,
    // as when Flightdeck is replaced while it runs, tells the user to reopen Flightdeck rather
    // than show the recorder's diagnostics.
    // Method: the production text for a recorder's exit with the other-build status.
    use std::os::unix::process::ExitStatusExt;
    let status = std::process::ExitStatus::from_raw(
        i32::from(collector::recording::child::OTHER_BUILD_EXIT_STATUS) << 8,
    );

    let text = exit_text(status, "recorder: the persister is of another build", "");

    assert_eq!(text, REPLACED_FAILURE);
}

#[test]
fn any_other_exit_of_the_recorder_names_its_status_and_its_output() {
    // Goal: every other exit keeps naming the status and what the recorder wrote.
    // Method: the production text for a recorder's exit with status 1.
    use std::os::unix::process::ExitStatusExt;
    let status = std::process::ExitStatus::from_raw(1 << 8);

    let text = exit_text(status, "recorder: failed", "out");

    assert_eq!(
        text,
        "Collector exited (exit status: 1). recorder: failed out"
    );
}

#[test]
fn attached_health_separates_acquisition_and_durable_failure_without_output() {
    // Goal: an attaching GUI observes durable failure without any stderr/stdout channel.
    // Method: publish real lifecycle records with advancing acquisition and a failed persister.
    let fixture = Recording::managed();
    let _controller_lock =
        collector::recording::private::FileLock::try_lock(&fixture.root.join("controller.lock"))
            .unwrap();
    let _persister_lock =
        collector::recording::private::FileLock::try_lock(&fixture.root.join("persister.lock"))
            .unwrap();
    let mut controller = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Controller,
    )
    .unwrap();
    let mut collector = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Collector,
    )
    .unwrap();
    let mut persister = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Persister,
    )
    .unwrap();
    controller
        .update(WorkerState::Running, Identity([0; 2]), 0)
        .unwrap();
    collector
        .update(WorkerState::Running, fixture.run(), 3)
        .unwrap();
    persister
        .update(WorkerState::Failed, fixture.run(), 1)
        .unwrap();
    let mut session = fixture.session(Mode::Auto);

    session.tick();

    let (notice, retry) = session.status().unwrap();
    assert!(notice.contains("Acquisition: running ·"), "{notice}");
    assert!(notice.contains("Durable recording: failed"), "{notice}");
    assert!(!retry);
    assert!(session.0.standard.is_none());
    assert!(session.0.diagnostic.is_none());
    assert_eq!(session.owned_pid(), None);
}

#[test]
fn surviving_acquisition_without_controller_starts_a_recorder() {
    // Goal: a launch restores automatic recovery for a worker that outlived its controller.
    // Method: publish only acquisition health, then take the session's first step.
    let fixture = Recording::managed();
    let mut collector = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Collector,
    )
    .unwrap();
    collector
        .update(WorkerState::Running, fixture.run(), 7)
        .unwrap();
    let mut session = fixture.session(Mode::Auto);

    session.tick();

    let mut child = session.0.child.take().unwrap();
    assert_eq!(session.owned_pid(), Some(child.id()));
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_launch_starts_a_recorder_that_stopped_under_another_build() {
    // Goal: a launch after an upgrade starts the recorder the older version left stopped.
    // Method: end the run, stamp the control file with another build, take the first step.
    let mut fixture = Recording::managed();
    fixture.finish();
    fixture.stamp_control(OTHER_BUILD);
    let mut session = fixture.session(Mode::Auto);

    session.tick();

    let mut child = session.0.child.take().unwrap();
    assert_eq!(session.owned_pid(), Some(child.id()));
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_recorder_running_under_another_build_is_reported_by_its_build() {
    // Goal: a launch after an upgrade names the older collector still running, and starts nothing.
    // Method: keep the run going, and stamp its control file and announcement with another build.
    let fixture = Recording::managed();
    fixture.stamp_control(OTHER_BUILD);
    fixture.announce(fixture.run(), OTHER_BUILD);

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert_eq!(policy::Build::Other(OTHER_BUILD), source.build);
    let action = policy::Policy::new(Mode::Auto).step(std::time::Duration::ZERO, &source);
    assert_eq!(action, policy::Action::None);
}

#[test]
fn a_recording_another_build_runs_reads_as_that_build() {
    // Goal: a launch after an upgrade learns that the older build's helpers still run, though
    // this build cannot open their control file.
    // Method: stamp a real control file with another build and hold the collector's lock.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let _collector = fixture.hold("collector.lock");

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert_eq!(policy::Build::Other(OTHER_BUILD), source.build);
}

#[test]
fn a_recording_another_build_was_asked_to_stop_reads_as_finishing() {
    // Goal: a launch waits for another build's helpers that were asked to stop, rather than
    // failing on their build, and knows their build for the failure if they never finish.
    // Method: ask a real control file to stop, stamp it with another build, and hold only the
    // persister's lock.
    let fixture = Controlled::new();
    Control::open_writable(&fixture.root)
        .unwrap()
        .request_stop()
        .unwrap();
    fixture.stamp_build(OTHER_BUILD);
    let _persister = fixture.hold("persister.lock");

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == RecordingStatus::Finishing);
    assert_eq!(policy::Build::Other(OTHER_BUILD), source.build);
}

#[test]
fn a_recording_another_build_left_with_no_lock_held_reads_as_ready() {
    // Goal: a control file another build left behind keeps no launch from recording.
    // Method: stamp a real control file with another build and hold none of its locks.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == RecordingStatus::Ready);
}

#[test]
fn a_recording_another_build_was_asked_to_stop_with_no_lock_held_reads_as_ready() {
    // Goal: another build's helpers that were asked to stop and have finished keep no launch
    // waiting for them.
    // Method: ask a real control file to stop, stamp it with another build, and hold none of its
    // locks.
    let fixture = Controlled::new();
    Control::open_writable(&fixture.root)
        .unwrap()
        .request_stop()
        .unwrap();
    fixture.stamp_build(OTHER_BUILD);

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == RecordingStatus::Ready);
}

#[test]
fn a_recording_without_a_control_file_with_a_held_lifetime_lock_reads_as_finishing() {
    // Goal: a launch waits for a recorder or persister that holds its lock before it writes a
    // control file, rather than starting a recorder beside it.
    // Method: remove a real control file and hold each of the two locks alone.
    for lock in ["recorder.lock", "persister.lock"] {
        let fixture = Controlled::new();
        std::fs::remove_file(fixture.root.join("recorder.control")).unwrap();
        let _held = fixture.hold(lock);

        let source = health::Health::new().read(&fixture.root, None).unwrap();

        assert!(source.recording == RecordingStatus::Finishing, "{lock}");
    }
}

#[test]
fn an_unreadable_control_file_with_a_held_recorder_or_persister_lock_reads_as_finishing() {
    // Goal: a launch waits for a recorder or persister whose control file it cannot read,
    // rather than starting a recorder beside it.
    // Method: give a real control file another MAGIC and hold each of the two locks alone.
    for lock in ["recorder.lock", "persister.lock"] {
        let fixture = Controlled::new();
        fixture.change_word(0, 0);
        let _held = fixture.hold(lock);

        let source = health::Health::new().read(&fixture.root, None).unwrap();

        assert!(source.recording == RecordingStatus::Finishing, "{lock}");
    }
}

#[test]
fn a_recorder_this_app_started_reads_as_its_own_before_it_replaces_another_builds_file() {
    // Goal: the recorder this app just started is never taken for another build's helper while
    // it has its lock but has yet to replace the control file another build left.
    // Method: stamp a real control file with another build, hold the recorder's lock, and read
    // it as a session that owns a recorder.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let _recorder = fixture.hold("recorder.lock");

    let source = health::Health::new()
        .read(&fixture.root, Some(std::process::id()))
        .unwrap();

    assert_eq!(policy::Build::Expected, source.build);
}

#[test]
fn a_starting_session_keeps_its_recorder_before_it_replaces_another_builds_file() {
    // Goal: a launch never stops the recorder it just started for another build's control file.
    // Method: stamp a real control file with another build, hold the recorder's lock, and step
    // the user's own window once it launched a recorder.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let _recorder = fixture.hold("recorder.lock");
    let mut session = fixture.session(true);
    session
        .0
        .policy
        .launched(std::process::id(), std::time::Duration::ZERO);

    session.tick();

    assert_eq!(None, session.failure());
}

#[test]
fn the_own_window_asks_another_builds_running_recording_to_stop() {
    // Goal: a launch after an upgrade stops the older build's helpers without a shell command.
    // Method: stamp a real control file with another build, hold the collector's lock, and take
    // the first step of the user's own window.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let _collector = fixture.hold("collector.lock");
    let mut session = fixture.session(true);

    session.tick();

    let written = Control::read_across_builds(&fixture.root).unwrap();
    assert!(written.stopping);
    assert!(session.failure().is_none());
    assert!(session.0.child.is_none());
}

#[test]
fn the_own_window_asks_another_builds_recording_to_stop_while_its_registration_is_held() {
    // Goal: the app's step that stops another build's helpers waits for no other process's
    // registration, such as a recorder creating the recording through many full syncs.
    // Method: stamp a real control file with another build, hold the collector's lock and the
    // registration lock, and take the first step of the user's own window.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let _collector = fixture.hold("collector.lock");
    let _registration = fixture.hold("registration.lock");
    let mut session = fixture.session(true);

    session.tick();

    assert!(Control::read_across_builds(&fixture.root).unwrap().stopping);
    assert!(session.failure().is_none());
}

#[test]
fn a_refused_stop_of_another_build_fails_with_the_pkill_line() {
    // Goal: older helpers this app may not stop are left to the user, with the command to do it.
    // Method: raise the writer the recording requires past this build's, stamp another build,
    // and take the first step of the user's own window.
    let fixture = Controlled::new();
    let identity = std::fs::read_to_string(fixture.root.join("identity")).unwrap();
    let mut lines: Vec<&str> = identity.lines().collect();
    let newer = format!("{:08x}", collector::recording::format::WRITER_PROTOCOL + 1);
    lines[2] = &newer;
    let raised = format!("{}\n", lines.join("\n"));
    collector::recording::private::atomic_write(&fixture.root, "identity", raised.as_bytes())
        .unwrap();
    fixture.stamp_build(OTHER_BUILD);
    let _collector = fixture.hold("collector.lock");
    let mut session = fixture.session(true);

    session.tick();

    let failure = session.failure().map(str::to_owned);
    assert_eq!(failure, Some(policy::other_build_failure(OTHER_BUILD)));
    assert!(!Control::read_across_builds(&fixture.root).unwrap().stopping);
}

#[test]
fn another_window_leaves_another_builds_recording_running() {
    // Goal: a window that only observes the recording never stops another build's helpers.
    // Method: stamp a real control file with another build, hold the collector's lock, and take
    // the first step of a window that is not the user's own on the default recording.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let _collector = fixture.hold("collector.lock");
    let mut session = fixture.session(false);

    session.tick();

    let failure = session.failure().map(str::to_owned);
    assert_eq!(failure, Some(policy::other_build_failure(OTHER_BUILD)));
    assert!(!Control::read_across_builds(&fixture.root).unwrap().stopping);
}

#[test]
fn a_quit_of_the_own_window_on_a_recording_without_a_control_file_reports_nothing() {
    // Goal: a quit before any recorder wrote its control file is no error the user sees.
    // Method: remove a real control file, then quit the user's own window on the recording.
    let fixture = Controlled::new();
    std::fs::remove_file(fixture.root.join("recorder.control")).unwrap();
    let mut session = fixture.session(true);

    let quit = session.quit();

    quit.unwrap();
}

#[test]
fn a_quit_of_the_own_window_asks_the_stop_while_another_process_holds_the_registration() {
    // Goal: the quit, which runs on the app's main thread, waits for no other process's
    // registration, such as a recorder creating the recording through many full syncs.
    // Method: hold the registration lock of a real recording, then quit the user's own window.
    let fixture = Controlled::new();
    let _registration = fixture.hold("registration.lock");
    let mut session = fixture.session(true);

    let quit = session.quit();

    quit.unwrap();
    assert!(Control::open(&fixture.root).unwrap().stopping());
}

#[test]
fn a_quit_of_the_own_window_on_another_builds_recording_reports_nothing_and_asks_nothing() {
    // Goal: a quit leaves another build's helpers to the launch that replaces them, and is no
    // error the user sees.
    // Method: stamp a real control file with another build, then quit the user's own window.
    let fixture = Controlled::new();
    fixture.stamp_build(OTHER_BUILD);
    let mut session = fixture.session(true);

    let quit = session.quit();

    quit.unwrap();
    assert!(!Control::read_across_builds(&fixture.root).unwrap().stopping);
}

#[test]
fn a_launch_waits_for_a_controller_that_is_stopping() {
    // Goal: a launch during a long stop waits for it rather than failing and starting nothing.
    // Method: publish a live controller's stop, and read what the launch's discovery sees.
    let fixture = Recording::managed();
    let mut controller = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Controller,
    )
    .unwrap();
    controller.set_state(WorkerState::Stopping).unwrap();

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == policy::RecordingStatus::Finishing);
}

#[test]
fn a_launch_waits_for_a_running_controller_whose_stop_was_asked() {
    // Goal: a launch right after a quit waits for the recording the quit asked to stop, rather
    // than attaching to helpers whose controller has yet to publish that it stops.
    // Method: publish a live controller running, ask the stop through the control file, and
    // read what the launch's discovery sees.
    let fixture = Recording::managed();
    let mut controller = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Controller,
    )
    .unwrap();
    controller.set_state(WorkerState::Running).unwrap();
    Control::open_writable(&fixture.root)
        .unwrap()
        .request_stop()
        .unwrap();

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == policy::RecordingStatus::Finishing);
}

#[test]
fn a_retry_on_a_recording_older_than_this_version_starts_nothing_and_says_how_to_recover() {
    // Goal: a recording that could not go at launch, which only a new launch can delete, never
    // leaves the user retrying a recorder that refuses it.
    // Method: discover an older root that nothing holds, as a retry finds it once its holder quit.
    let parent = scratch::directory().join(format!(
        "flightdeck-lifecycle-{}",
        identity_text(random_identity().unwrap())
    ));
    let root = parent.join("flightdeck.recording");
    collector::recording::private::create_private_dir(&parent).unwrap();
    collector::recording::private::create_private_dir(&root).unwrap();
    collector::recording::private::atomic_write(
        &root,
        "identity",
        b"00000000000000010000000000000002\n",
    )
    .unwrap();
    let mut session = CollectorSession::new(Configuration {
        root,
        mode: Mode::Auto,
        own_default_recording: false,
        binary: std::env::current_exe().unwrap(),
        ring_in_recording: false,
    });

    session.tick();

    let spawned = session.0.child.is_some();
    let failure = session.failure().map(str::to_owned);
    std::fs::remove_dir_all(parent).unwrap();
    assert!(!spawned);
    assert!(failure.unwrap().contains("open it again"));
}

#[test]
fn a_launch_over_a_root_with_no_identity_starts_a_recorder() {
    // Goal: a recorder that died before it wrote the root's identity cannot block every launch.
    // Method: discover an empty private directory.
    let root = scratch::directory().join(format!(
        "flightdeck-lifecycle-{}",
        identity_text(random_identity().unwrap())
    ));
    collector::recording::private::create_private_dir(&root).unwrap();

    let source = health::Health::new().read(&root, None).unwrap();

    std::fs::remove_dir_all(&root).unwrap();
    assert!(source.recording == policy::RecordingStatus::Ready);
}

#[test]
fn a_ring_refused_for_a_run_nothing_holds_does_not_block_a_launch() {
    // Goal: a stale ring of a finished run, which rings outlive until a reboot, starts no failure.
    // Method: point the finished run's registration at another run's ring, so its identity differs.
    let mut fixture = Recording::new();
    let other = Recording::new();
    let ring = fixture.finish();
    let runs = std::fs::read_to_string(fixture.root.join("runs")).unwrap();
    assert!(runs.contains(&ring));
    collector::recording::private::atomic_write(
        &fixture.root,
        "runs",
        runs.replace(&ring, other.writer.as_ref().unwrap().name())
            .as_bytes(),
    )
    .unwrap();

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == policy::RecordingStatus::Ready);
    assert!(!source.producer_alive);
}

#[test]
fn an_interrupted_controller_health_write_preserves_independent_worker_health() {
    // Goal: a controller dying during publication cannot hide healthy acquisition status.
    // Method: leave its real mapped sequence odd while another role publishes a complete record.
    use std::os::unix::fs::FileExt;
    let fixture = Recording::managed();
    let mut collector = Reporter::new(
        Control::open_writable(&fixture.root).unwrap(),
        Role::Collector,
    )
    .unwrap();
    collector
        .update(WorkerState::Running, fixture.run(), 7)
        .unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(fixture.root.join("recorder.control"))
        .unwrap();
    file.write_all_at(&1_u64.to_ne_bytes(), 16 * 8).unwrap();
    let mut session = fixture.session(Mode::Auto);

    session.tick();

    let (notice, _) = session.status().unwrap();
    assert!(notice.contains("Acquisition: running ·"), "{notice}");
    assert!(notice.contains("Recovery: unavailable"), "{notice}");
}

/// Reads the complete records of all three roles once, then leaves `role`'s real mapped sequence
/// odd, as a writer paused between its two stores does, and reads again. Returns the notice of
/// each read and the second read's retry and failure.
fn notices_across_an_interrupted_read(
    role: Role,
    sequence_byte: u64,
) -> (String, String, bool, Option<String>) {
    use std::os::unix::fs::FileExt;
    let (fixture, _reporters, mut session) = running_recorder(7);
    let (first, _) = session.status().unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(fixture.root.join("recorder.control"))
        .unwrap();
    file.write_all_at(&1_u64.to_ne_bytes(), sequence_byte)
        .unwrap();
    assert_eq!(
        Control::open(&fixture.root)
            .unwrap()
            .read(role)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );

    session.tick();

    let (second, retry) = session.status().unwrap();
    (first, second, retry, session.0.policy.failure.clone())
}

#[test]
fn an_interrupted_health_read_keeps_a_healthy_controller_available() {
    // Goal: catching a live controller mid-publication does not report it unavailable.
    // Method: refuse only the controller's second read through its real mapped sequence.
    let (first, second, retry, failure) =
        notices_across_an_interrupted_read(Role::Controller, 16 * 8);

    assert!(second.contains("Recovery: available"), "{second}");
    assert_eq!(first, second);
    assert!(!retry);
    assert_eq!(failure, None);
}

#[test]
fn an_interrupted_health_read_keeps_a_healthy_collector_running() {
    // Goal: catching a live collector mid-publication does not report acquisition unavailable.
    // Method: refuse only the collector's second read through its real mapped sequence.
    let (first, second, _, failure) = notices_across_an_interrupted_read(Role::Collector, 32 * 8);

    assert!(second.contains("Acquisition: running ·"), "{second}");
    assert_eq!(first, second);
    assert_eq!(failure, None);
}

#[test]
fn an_interrupted_health_read_keeps_a_healthy_persister_running() {
    // Goal: catching a live persister mid-publication does not report durability unavailable.
    // Method: refuse only the persister's second read through its real mapped sequence.
    let (first, second, _, failure) = notices_across_an_interrupted_read(Role::Persister, 48 * 8);

    assert!(second.contains("Durable recording: running"), "{second}");
    assert_eq!(first, second);
    assert_eq!(failure, None);
}

#[test]
fn a_collector_whose_readings_advance_keeps_the_status() {
    // Goal: a second in which every helper stays healthy changes no status text, so the page,
    // which redraws its window when the status changes, redraws for no such second.
    // Method: advance the collector's reading through its real mapped record between two health
    // reads, as a tick does, while the persister has saved no further.
    let (fixture, mut reporters, mut session) = running_recorder(7);
    let (first, _) = session.status().unwrap();

    reporters[COLLECTOR]
        .update(WorkerState::Running, fixture.run(), 8)
        .unwrap();
    session.tick();

    let (second, _) = session.status().unwrap();
    assert_eq!(session.observed_publication(), Some(8));
    assert!(second.contains("Acquisition: running ·"), "{second}");
    assert_eq!(first, second);
}

#[test]
fn a_persister_that_saves_further_names_the_reading_it_saved_through() {
    // Goal: the status shows how far the recording is saved, which nothing else on the page
    // does, and a later health read replaces what the one before it read.
    // Method: move the persister's saved reading through its real mapped record between two
    // health reads.
    let (fixture, mut reporters, mut session) = running_recorder(7);
    let (first, _) = session.status().unwrap();

    reporters[PERSISTER]
        .update(WorkerState::Running, fixture.run(), 9)
        .unwrap();
    session.tick();

    let (second, _) = session.status().unwrap();
    assert!(
        first.contains("Durable recording: running; reading 7 ·"),
        "{first}"
    );
    assert!(
        second.contains("Durable recording: running; reading 9 ·"),
        "{second}"
    );
}

#[test]
fn a_helper_with_no_reading_yet_awaits_its_first_progress() {
    // Goal: a helper that runs and has reached no reading reads differently from one that has,
    // and names no reading.
    // Method: report every role running at reading 0 through its real mapped record.
    let (_fixture, _reporters, session) = running_recorder(0);

    let (notice, _) = session.status().unwrap();
    assert!(
        notice.contains("Acquisition: running; awaiting first progress ·"),
        "{notice}"
    );
    assert!(
        notice.contains("Durable recording: running; awaiting first progress ·"),
        "{notice}"
    );
}

#[test]
fn a_persister_that_failed_names_no_reading() {
    // Goal: only a persister that runs names the reading it saved through, as before the
    // collector's reading left the status.
    // Method: fail the persister through its real mapped record after it saved a reading.
    let (fixture, mut reporters, mut session) = running_recorder(7);

    reporters[PERSISTER]
        .update(WorkerState::Failed, fixture.run(), 7)
        .unwrap();
    session.tick();

    let (notice, _) = session.status().unwrap();
    assert!(notice.contains("Durable recording: failed ("), "{notice}");
    assert!(!notice.contains("reading 7"), "{notice}");
}

const COLLECTOR: usize = 1;
const PERSISTER: usize = 2;

/// A managed recording whose controller, collector and persister, in that order, say they run
/// and have reached `publication`, with a session that has read their health once.
fn running_recorder(publication: u64) -> (Recording, [Reporter; 3], CollectorSession) {
    let fixture = Recording::managed();
    let mut reporters = [Role::Controller, Role::Collector, Role::Persister]
        .map(|role| Reporter::new(Control::open_writable(&fixture.root).unwrap(), role).unwrap());
    for reporter in &mut reporters {
        reporter
            .update(WorkerState::Running, fixture.run(), publication)
            .unwrap();
    }
    let mut session = fixture.session(Mode::Auto);
    session.tick();

    (fixture, reporters, session)
}

#[test]
fn paused_selection_does_not_freeze_owned_collector_health() {
    // Goal: inspecting publication one cannot terminate a healthy owned producer.
    // Method: publish twice to a real registered ring while presenting the first snapshot.
    let mut fixture = Recording::new();
    fixture.publish();
    let paused = fixture.snapshot();
    let mut session = fixture.session(Mode::Explicit);
    session
        .0
        .policy
        .launched(std::process::id(), Duration::ZERO);
    session.tick();
    fixture.publish();

    session.tick();

    assert!(session.ready());
    assert_eq!(paused.catalog["latest_observation"]["publication"], 1);
    session.0.started = Instant::now()
        .checked_sub(STARTUP_LIMIT + Duration::from_secs(1))
        .unwrap();
    fixture.publish();
    session.tick();
    assert!(session.ready());
}

#[test]
fn opening_another_recording_does_not_change_auto_discovery_root() {
    // Goal: presented recordings cannot replace the configured collector's control plane.
    // Method: advance the configured ring while presenting another root's snapshot.
    let mut configured = Recording::new();
    let mut presented = Recording::new();
    configured.publish();
    presented.publish();
    let mut session = configured.session(Mode::Auto);
    session.tick();
    configured.publish();

    session.tick();

    assert_eq!(session.0.policy.state, State::Attached);
    assert_eq!(session.owned_pid(), None);
    session.begin_stop();
    assert!(session.finished());
}

#[test]
fn registry_rollover_requires_advancement_from_the_new_run() {
    // Goal: cached health mappings cannot mistake a new run's first publication for progress.
    // Method: replace a real registered writer between observations, then advance its new ring.
    let mut fixture = Recording::new();
    fixture.publish();
    let mut session = fixture.session(Mode::Auto);
    session.tick();
    fixture.rollover();
    fixture.publish();
    session.tick();
    assert_eq!(session.0.policy.state, State::Discovering);

    fixture.publish();
    session.tick();

    assert_eq!(session.0.policy.state, State::Attached);
    assert_eq!(session.owned_pid(), None);
}

#[test]
fn a_foreign_registered_identity_fails_without_spawning() {
    // Goal: another recording's registry metadata never becomes ownership or readiness evidence.
    // Method: change only the persisted recording identity and use the production health path.
    let mut fixture = Recording::new();
    fixture.publish();
    let mut registry = collector::recording::Registry::read(&fixture.root).unwrap();
    registry.runs[0].identity.recording = random_identity().unwrap();
    registry.write(&fixture.root).unwrap();
    let mut session = fixture.session(Mode::Auto);

    session.tick();

    assert!(session.failure().is_some());
    assert_eq!(session.0.policy.state, State::Failed);
    assert_eq!(session.owned_pid(), None);
}

#[test]
fn a_missing_ring_with_a_live_pid_stays_unknown_until_its_fixed_deadline() {
    // Goal: unavailable metadata from a live registration cannot launch a competing owner.
    // Method: unlink only this fixture's generation and cross discovery's absolute bound.
    let mut fixture = Recording::new();
    fixture.publish();
    collector::ring::unlink_generation(fixture.writer.as_ref().unwrap().name()).unwrap();
    let mut session = fixture.session(Mode::Auto);
    session.tick();
    session.0.started = Instant::now()
        .checked_sub(STARTUP_LIMIT + Duration::from_secs(1))
        .unwrap();

    session.tick();

    assert!(session.failure().is_some());
    assert_eq!(session.0.policy.state, State::Failed);
    assert_eq!(session.owned_pid(), None);
}

#[test]
fn a_completed_shared_collector_offers_recovery_without_taking_ownership() {
    // Goal: a shared producer stopping after attachment exposes an explicit recovery action.
    // Method: complete its real registered ring after two advancing observations, and tick
    // once more a health interval later, since an attached app reads health once a second.
    let mut recording = Recording::new();
    let mut session = recording.session(Mode::Auto);
    recording.publish();
    session.tick();
    recording.publish();
    session.tick();
    recording.writer.as_mut().unwrap().finish();
    session.0.started = session
        .0
        .started
        .checked_sub(policy::ATTACHED_HEALTH_INTERVAL)
        .unwrap();

    session.tick();

    assert!(session.status().unwrap().1);
    assert_eq!(session.owned_pid(), None);
    session.begin_stop();
    assert!(session.finished());
}

#[test]
fn a_stalled_shared_collector_offers_recovery() {
    // Goal: shared health is independent of the selected observation.
    // Method: keep a real registered producer alive without publishing through the deadline.
    let mut recording = Recording::new();
    let mut session = recording.session(Mode::Auto);
    recording.publish();
    session.tick();
    recording.publish();
    session.tick();
    session.0.started = Instant::now()
        .checked_sub(policy::DISCOVERY_LIMIT + Duration::from_secs(1))
        .unwrap();

    session.tick();

    assert!(session.status().unwrap().1);
    assert_eq!(session.owned_pid(), None);
}

#[test]
fn a_registered_pid_is_not_alive_once_its_collector_lets_go_of_the_recording() {
    // Goal: a pid macOS gave another process cannot pass for the collector it registered.
    // Method: drop the writer unfinished, so the registered pid, this test's own, stays alive.
    let mut fixture = Recording::new();
    fixture.publish();
    drop(fixture.writer.take());

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(!source.producer_alive);
    assert!(source.recording == RecordingStatus::Ready);
}

/// A build no code of this repository fingerprints to, standing for another checkout's.
const OTHER_BUILD: u64 = 7;

#[test]
fn a_collector_announcing_another_build_is_reported_and_not_read() {
    // Goal: the app learns that the running collector's code differs before reading its ring.
    // Method: replace the fixture's announcement with one naming its run and another build.
    let fixture = Recording::new();
    fixture.announce(fixture.run(), OTHER_BUILD);

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert_eq!(policy::Build::Other(OTHER_BUILD), source.build);
    assert!(!source.producer_alive);
}

#[test]
fn the_owned_collector_announcing_another_build_is_reported() {
    // Goal: the app learns at once that the collector it started is a stale executable.
    // Method: announce another build while owning the pid that registered the run.
    let fixture = Recording::new();
    fixture.announce(fixture.run(), OTHER_BUILD);

    let source = health::Health::new()
        .read(&fixture.root, Some(std::process::id()))
        .unwrap();

    assert_eq!(policy::Build::Other(OTHER_BUILD), source.build);
}

#[test]
fn another_builds_announcement_is_ignored_while_this_app_starts_its_own_collector() {
    // Goal: an announcement left by an earlier holder cannot fail this app's own startup.
    // Method: read another build's announcement while owning a child of another pid.
    let fixture = Recording::new();
    fixture.announce(fixture.run(), OTHER_BUILD);

    let source = health::Health::new()
        .read(&fixture.root, Some(std::process::id() + 1))
        .unwrap();

    assert_eq!(policy::Build::Expected, source.build);
}

#[test]
fn an_announcement_of_an_older_run_reads_as_a_holder_yet_to_announce() {
    // Goal: an announcement the next holder has yet to withdraw cannot pass for that holder.
    // Method: roll over to a second run, then announce the first run under the second's lock.
    let mut fixture = Recording::new();
    let older = fixture.run();
    fixture.rollover();
    fixture.announce(older, BUILD);

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert_eq!(policy::Build::Unannounced, source.build);
    assert!(source.recording == RecordingStatus::Pending);
    assert!(!source.producer_alive);
}

#[test]
fn a_completed_run_announced_under_a_held_recording_is_finishing() {
    // Goal: a run that ended reads as a holder still finishing, never as a recording to
    // restart.
    // Method: finish the announced run's ring while its writer keeps holding the recording.
    let mut fixture = Recording::new();
    fixture.writer.as_mut().unwrap().finish();

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert!(source.recording == RecordingStatus::Finishing);
    assert!(!source.producer_alive);
}

#[test]
fn a_holder_announcing_in_another_format_is_unrecognized() {
    // Goal: a collector of a version that changed the announcement is refused, never misread.
    // Method: replace the fixture's announcement with a later version's header.
    let fixture = Recording::new();
    fixture.announce_text("flightdeck-collector-2\n");

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert_eq!(policy::Build::Unrecognized, source.build);
    assert!(source.recording == RecordingStatus::Pending);
}

#[test]
fn a_held_recording_without_an_announcement_is_pending() {
    // Goal: a starting or older collector holding the recording reads as one yet to announce.
    // Method: remove the fixture's announcement while its writer holds the recording.
    let fixture = Recording::new();
    std::fs::remove_file(fixture.root.join("collector.announcement")).unwrap();

    let source = health::Health::new().read(&fixture.root, None).unwrap();

    assert_eq!(policy::Build::Unannounced, source.build);
    assert!(source.recording == RecordingStatus::Pending);
}

#[test]
fn a_saved_ring_goes_with_its_lock_file() {
    // Goal: a ring whose readings the recording saved leaves nothing in Application Support,
    // where each ring would hold about 800 MB of address space until someone removed it.
    // Method: retire a registered ring as the persister does, then remove it as the app does
    // once the collector of a session on a recording of its own exits.
    let mut fixture = Recording::new();
    let ring = fixture.retire();

    remove_finished_ring(&fixture.root, &fixture.place()).unwrap();

    assert!(!fixture.place().lock_path.exists());
    let opened = RingReader::open_generation(&ring);
    assert_eq!(
        std::io::ErrorKind::NotFound,
        opened.err().map(|error| error.kind()).unwrap()
    );
}

#[test]
fn an_unsaved_ring_stays_with_its_lock_file() {
    // Goal: a ring may hold readings the recording never saved, so it stays where the user
    // can find it through its lock file.
    // Method: finish a registered ring without retiring it, then remove it as the app does.
    let mut fixture = Recording::new();
    let ring = fixture.finish();

    remove_finished_ring(&fixture.root, &fixture.place()).unwrap();

    assert!(fixture.place().lock_path.exists());
    assert!(RingReader::open_generation(&ring).is_ok());
}

#[test]
fn a_session_on_a_recording_of_its_own_removes_its_saved_ring_once_its_collector_exits() {
    // Goal: every run of the app on a recording of its own cleans up after its collector, as
    // runs on scratch recordings once left hundreds of rings behind.
    // Method: retire a ring under the name the app gives the recording's own ring, then let the
    // session see a child process exit.
    let mut fixture = Recording::with_ring(RECORDING_RING);
    fixture.retire();
    let mut session = fixture.session(Mode::Explicit);
    let child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    session.0.policy.launched(child.id(), Duration::ZERO);
    session.0.child = Some(child);

    for _attempt in 0..400 {
        session.poll_child().unwrap();
        if session.0.child.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(session.0.child.is_none());
    assert!(!recording_ring_directory(&fixture.root).exists());
}

#[test]
fn the_collector_starts_with_the_library_thread_defaults() {
    // Goal: the collector, and the persister it starts, keep the library's thread defaults
    // whatever the app runs with, since the app sizes its own Polars threads for its charts.
    // Method: build the collector's command and read the environment it sets on the child.
    let configuration = Configuration {
        root: PathBuf::from("/recording"),
        binary: PathBuf::from("/collector"),
        ring_in_recording: true,
        mode: Mode::Explicit,
        own_default_recording: false,
    };

    let command = spawn_command(&configuration, "ring");

    let defaults = persistence::engine::THREAD_DEFAULTS.environment();
    let expected: BTreeMap<_, _> = defaults
        .iter()
        .map(|(option, count)| {
            (
                std::ffi::OsStr::new(option),
                Some(std::ffi::OsStr::new(count)),
            )
        })
        .collect();
    let environment: BTreeMap<_, _> = command.get_envs().collect();
    assert_eq!(environment, expected);
    assert!(
        !command
            .get_args()
            .any(|argument| argument == "--parent-pid")
    );
}

#[test]
fn a_session_on_a_recording_of_its_own_keeps_its_rings_lock_beside_the_recording() {
    // Goal: the collector of a session on a recording of its own keeps its ring's lock file in
    // a directory of that recording's own, which every later session on it takes up, and the
    // user's own ring keeps its place.
    // Method: build the collector's command for such a session and for the user's own
    // recording, and read the ring directory each names.
    let in_recording = Configuration {
        root: PathBuf::from("/recording"),
        binary: PathBuf::from("/collector"),
        ring_in_recording: true,
        mode: Mode::Explicit,
        own_default_recording: false,
    };
    let own = Configuration {
        root: PathBuf::from("/recording"),
        binary: PathBuf::from("/collector"),
        ring_in_recording: false,
        mode: Mode::Auto,
        own_default_recording: true,
    };

    let in_recording_command = spawn_command(&in_recording, RECORDING_RING);
    let own_command = spawn_command(&own, "flightdeck");

    let in_recording_arguments: Vec<_> = in_recording_command.get_args().collect();
    let own_arguments: Vec<_> = own_command.get_args().collect();

    let directory = in_recording_arguments
        .iter()
        .position(|argument| *argument == "--ring-directory")
        .map(|index| in_recording_arguments[index + 1]);
    assert_eq!(Some(std::ffi::OsStr::new("/recording.ring")), directory);
    assert!(!own_arguments.contains(&std::ffi::OsStr::new("--ring-directory")));
}

#[test]
fn a_collector_that_cannot_start_is_named_in_the_failure() {
    // Goal: the failure the window shows names the collector binary the app could not start,
    // so a build that lacks its collector reads as that and not as a missing recording.
    // Method: start a session whose binary does not exist on a recording not yet made, and
    // read its failure.
    let token = identity_text(random_identity().unwrap());
    let root = scratch::directory().join(format!("flightdeck-lifecycle-{token}"));
    let binary = root.join("collector");
    let mut session = CollectorSession::new(Configuration {
        root,
        binary: binary.clone(),
        ring_in_recording: true,
        mode: Mode::Explicit,
        own_default_recording: false,
    });

    session.tick();

    let failure = session.failure().unwrap();
    assert!(failure.contains(binary.to_str().unwrap()));
}

/// A recording of the test's own, whose rings' lock files are beside it, as a session on a
/// recording of its own keeps them, so the test leaves nothing in Application Support.
struct Recording {
    root: PathBuf,
    ring: String,
    writer: Option<Writer>,
    publication: u64,
}

impl Recording {
    fn new() -> Self {
        let token = identity_text(random_identity().unwrap());
        Self::with_ring(&format!("gpui-health-{token}"))
    }

    fn with_ring(ring: &str) -> Self {
        Self::with_ring_control(ring, false)
    }

    fn managed() -> Self {
        let token = identity_text(random_identity().unwrap());
        Self::with_ring_control(&format!("gpui-managed-{token}"), true)
    }

    fn with_ring_control(ring: &str, managed: bool) -> Self {
        let token = identity_text(random_identity().unwrap());
        let root = scratch::directory().join(format!("flightdeck-lifecycle-{token}"));
        if managed {
            collector::recording::private::create_private_dir(&root).unwrap();
            Control::create(&root).unwrap();
        }
        let place = Place::in_directory(&recording_ring_directory(&root), ring).unwrap();
        let (writer, registered) = Registration::start(&root, &place, Self::shape(), 1)
            .unwrap()
            .into_parts();
        registered.unwrap();
        Self {
            root,
            ring: ring.to_owned(),
            writer: Some(writer),
            publication: 0,
        }
    }

    fn shape() -> Shape {
        Shape {
            slot_count: 4,
            cpu_capacity: 1,
            interface_capacity: 1,
            core_capacity: 1,
            state_capacity: 1,
            fan_capacity: 1,
            process_capacity: 1,
            coalition_capacity: 1,
            event_capacity: 1,
        }
    }

    fn publish(&mut self) {
        self.writer.as_mut().unwrap().publish(&Readings {
            run_tick: self.publication,
            cpus: &[collector::machine::CPUTicks::default()],
            memory: &collector::machine::Memory::default(),
            interfaces: &[],
            ioreport: None,
            smc: None,
            processes: &[],
            processes_refused: 0,
            processes_gone: 0,
            coalitions: &[],
            events: &[],
            dropped: collector::ring::Dropped::default(),
        });
        self.publication += 1;
    }

    fn snapshot(&self) -> Snapshot {
        let identity = self.writer.as_ref().unwrap().identity().unwrap();
        Snapshot {
            generation: 1,
            catalog: json!({"path":self.root, "collector_completed":false,
                "latest_collector_pid":std::process::id(), "latest_observation":{
                "run":identity_text(identity.run).to_string(),
                "boot":identity_text(identity.boot).to_string(),
                "publication":self.publication}}),
            selection: crate::live_source::Presentation::Legacy(viewer::Selection::from_json(
                json!({"second":1000,"selected":{
                "run":identity_text(identity.run).to_string(),
                "boot":identity_text(identity.boot).to_string(),
                "publication":self.publication}}),
            )),
            apps: None,
            detail: None,
            history: None,
            cpu_detail: None,
            cpu_history: None,
            resident_history: None,
            app_attribution_history: None,
            overview_app_histories: None,
            histories_pending: false,
            points_keeping: crate::live_source::PointsKeeping::Kept,
            app_chart_source: crate::live_source::AppChartSource::Reading,
            process_history: None,
            rankings: None,
            app_ranks: None,
            app_parts: None,
            read_ms: 0.0,
        }
    }

    fn session(&self, mode: Mode) -> CollectorSession {
        CollectorSession::new(Configuration {
            root: self.root.clone(),
            binary: std::env::current_exe().unwrap(),
            ring_in_recording: true,
            mode,
            own_default_recording: false,
        })
    }

    fn place(&self) -> Place {
        Place::in_directory(&recording_ring_directory(&self.root), &self.ring).unwrap()
    }

    /// Ends the ring's run and returns the ring's name, as its collector does at exit.
    fn finish(&mut self) -> String {
        let mut writer = self.writer.take().unwrap();
        writer.finish();
        writer.name().to_owned()
    }

    /// Ends the ring's run and marks it saved, as the persister does once it has sealed the
    /// run's last readings, and returns the ring's name.
    fn retire(&mut self) -> String {
        let identity = self.writer.as_ref().unwrap().identity().unwrap();
        let ring = self.finish();
        Registry::retire(&self.root, &identity).unwrap();
        ring
    }

    fn run(&self) -> Identity {
        self.writer.as_ref().unwrap().identity().unwrap().run
    }

    fn stamp_control(&self, build: u64) {
        use std::os::unix::fs::FileExt;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(self.root.join("recorder.control"))
            .unwrap();
        file.write_all_at(&build.to_ne_bytes(), 6 * 8).unwrap();
        assert_eq!(
            Control::open(&self.root).err().unwrap().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    fn announce(&self, run: Identity, build: u64) {
        self.announce_text(&format!(
            "flightdeck-collector-1\n{}\n{build:016x}\n",
            identity_text(run)
        ));
    }

    fn announce_text(&self, text: &str) {
        collector::recording::private::atomic_write(
            &self.root,
            "collector.announcement",
            text.as_bytes(),
        )
        .unwrap();
    }

    fn rollover(&mut self) {
        let mut previous = self.writer.take().unwrap();
        previous.finish();
        drop(previous);
        let token = identity_text(random_identity().unwrap());
        self.ring = format!("gpui-health-{token}");
        let place = self.place();
        let (writer, registered) = Registration::start(&self.root, &place, Self::shape(), 1)
            .unwrap()
            .into_parts();
        registered.unwrap();
        self.writer = Some(writer);
        self.publication = 0;
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.as_mut() {
            writer.finish();
        }
        let registry = collector::recording::Registry::read(&self.root).unwrap();
        for registered in registry.runs.iter().take(2) {
            match collector::ring::unlink_generation(&registered.ring_name) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("Fixture ring cleanup failed: {error}"),
            }
        }
        std::fs::remove_dir_all(&self.root).unwrap();
        // A test whose session removed the ring's directory already leaves none.
        match std::fs::remove_dir_all(recording_ring_directory(&self.root)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("Fixture ring directory cleanup failed: {error}"),
        }
    }
}
