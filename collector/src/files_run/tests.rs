use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use collector::clock::Timebase;
use collector::collector::Collector;
use collector::cost::Meter;
use collector::disks::{Disks, ScanState};
use collector::files::facts_encode_of;
use collector::processes;
use collector::schedule::Schedule;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::exit::ExitCPU;
use recording_files::facts::facts_decode;
use recording_files::lifecycle::{Appender, AppenderStart, Recording, Run, Shared};
use recording_files::machine::code;
use recording_files::open_file::{DecodedFile, OpenFileReader};
use recording_files::second::SOURCE_DISKS;

mod seal_clock;

#[test]
fn a_seal_pass_identifies_the_boot_by_its_session_uuid() {
    // A wall clock change must never read as a reboot. Compare the seal pass's boot with
    // all 32 hexadecimal digits of the session UUID that sysctl reports.
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.bootsessionuuid"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let session = String::from_utf8(output.stdout).unwrap();

    let reading = super::reading(Timebase::read().unwrap()).unwrap();

    assert_eq!(
        format!("{:032x}", reading.boot),
        session.trim().replace('-', "").to_ascii_lowercase()
    );
}

fn options_of(arguments: &[&str]) -> Result<super::FilesOptions, String> {
    let arguments: Vec<String> = arguments.iter().map(|&text| text.to_owned()).collect();
    super::options(&arguments)
}

#[test]
fn a_run_naming_no_recording_is_refused() {
    // Goal: the collector records only into the files, so a run that names none is a usage
    // error rather than a run of another kind.
    // Method: parse `--seconds 5` with no `--files`.
    let parsed = options_of(&["--seconds", "5"]);

    assert!(parsed.is_err(), "{parsed:?}");
}

#[test]
fn the_files_mode_refuses_a_recording_named_twice() {
    // Goal: a run records where it was told, never the last of two places named.
    // Method: parse `--files` given twice.
    let parsed = options_of(&["--files", "a", "--files", "b"]);

    assert!(parsed.is_err(), "{parsed:?}");
}

#[test]
fn the_files_mode_refuses_a_run_of_no_seconds() {
    // Goal: `--seconds 0` asks for nothing the run could do, so it is refused rather than run
    // a tick.
    // Method: parse `--seconds 0`.
    let parsed = options_of(&["--files", "a", "--seconds", "0"]);

    assert!(parsed.is_err(), "{parsed:?}");
}

#[test]
fn the_files_mode_takes_a_recording_and_its_seconds() {
    // Goal: the flags a test run gives reach the run.
    // Method: parse `--files a --seconds 5`.
    let parsed = options_of(&["--files", "a", "--seconds", "5"]);

    assert_eq!(
        parsed,
        Ok(super::FilesOptions {
            path: "a".into(),
            seconds: Some(5),
            until_input_ends: false,
            trial_exit_cpu: false,
            trial_network: false,
            events: super::Events::Inline,
            #[cfg(feature = "process-history")]
            descriptors: None,
            #[cfg(feature = "incident-probe")]
            benchmark: None,
        })
    );
}

#[test]
fn the_files_mode_takes_a_stop_at_the_end_of_its_input() {
    // Goal: the app that starts the process can tie the process's life to its own.
    // Method: parse `--until-input-ends` after the recording.
    let parsed = options_of(&["--files", "a", "--until-input-ends"]);

    assert_eq!(
        parsed,
        Ok(super::FilesOptions {
            path: "a".into(),
            seconds: None,
            until_input_ends: true,
            trial_exit_cpu: false,
            trial_network: false,
            events: super::Events::Inline,
            #[cfg(feature = "process-history")]
            descriptors: None,
            #[cfg(feature = "incident-probe")]
            benchmark: None,
        })
    );
}

#[test]
fn the_files_mode_takes_a_trial_of_exit_cpu() {
    // Goal: a person can ask a run to record exit CPU evidence without the incident probe's
    // jobs manifest or feature.
    // Method: parse `--trial-exit-cpu` after the recording.
    let parsed = options_of(&["--files", "a/files", "--trial-exit-cpu"]);

    assert_eq!(
        parsed,
        Ok(super::FilesOptions {
            path: "a/files".into(),
            seconds: None,
            until_input_ends: false,
            trial_exit_cpu: true,
            trial_network: false,
            events: super::Events::Inline,
            #[cfg(feature = "process-history")]
            descriptors: None,
            #[cfg(feature = "incident-probe")]
            benchmark: None,
        })
    );
}

#[test]
fn the_files_mode_refuses_a_trial_of_exit_cpu_asked_twice() {
    // Goal: each flag is given at most once, so a repeated trial flag is a usage error.
    // Method: parse `--trial-exit-cpu` given twice.
    let parsed = options_of(&["--files", "a/files", "--trial-exit-cpu", "--trial-exit-cpu"]);

    assert!(parsed.is_err(), "{parsed:?}");
}

#[test]
fn an_ordinary_run_records_into_the_recording_as_before() {
    // Goal: with neither the trial flag nor the incident probe, a run opens the recording at its
    // path as it always has.
    // Method: choose the isolation of a run with neither.
    let isolation = super::Isolation::of(false, false, false);

    assert_eq!(isolation, super::Isolation::Ordinary);
}

#[test]
fn a_trial_of_exit_cpu_records_into_a_private_recording() {
    // Goal: the trial flag alone isolates the run, so its exit evidence never reaches a
    // recording a reader opens.
    // Method: choose the isolation of a run with the flag and no probe.
    let isolation = super::Isolation::of(true, false, false);

    assert_eq!(
        isolation,
        super::Isolation::Trial {
            exit_cpu: true,
            network: false
        }
    );
}

#[test]
fn an_incident_probe_records_into_a_private_recording() {
    // Goal: the incident probe keeps the isolation it had before the trial flag existed.
    // Method: choose the isolation of a run the probe watches without the flag.
    let isolation = super::Isolation::of(false, true, false);

    assert_eq!(
        isolation,
        super::Isolation::Trial {
            exit_cpu: true,
            network: false
        }
    );
}

#[test]
fn an_ordinary_run_reopens_a_recording_it_made() {
    // Goal: the default keeps recording into the recording already at its path.
    // Method: open the same path twice as an ordinary run.
    let directory = ScratchDirectory::new("ordinary-reopen");
    let path = directory.recording();
    drop(super::recording_open(&path, super::Isolation::Ordinary).unwrap());

    let reopened = super::recording_open(&path, super::Isolation::Ordinary);

    assert!(reopened.is_ok());
}

#[test]
fn a_trial_refuses_a_recording_that_already_exists() {
    // Goal: a trial writes its exit evidence only into a directory it made, so it never adds
    // to a recording a reader may open.
    // Method: make an ordinary recording, then start a trial at its path.
    let directory = ScratchDirectory::new("trial-existing");
    let path = directory.recording();
    drop(super::recording_open(&path, super::Isolation::Ordinary).unwrap());

    let opened = super::recording_open(
        &path,
        super::Isolation::Trial {
            exit_cpu: true,
            network: false,
        },
    );

    let kind = match opened {
        Err(super::StartRefusal::Io(error)) => Some(error.kind()),
        _ => None,
    };
    assert_eq!(kind, Some(std::io::ErrorKind::AlreadyExists));
}

#[test]
fn a_trial_refuses_a_recording_not_named_files() {
    // Goal: a trial records only into a directory named `files`, as the probe's trials do.
    // Method: start a trial at a fresh path with another name.
    let directory = ScratchDirectory::new("trial-name");

    let opened = super::recording_open(
        &directory.0.join("other"),
        super::Isolation::Trial {
            exit_cpu: true,
            network: false,
        },
    );

    assert!(
        matches!(opened, Err(super::StartRefusal::DirectoryRefused)),
        "{:?}",
        opened.err()
    );
}

#[test]
fn a_stop_after_an_append_still_records_the_start_in_hand() {
    // Goal: Quit must keep a start admitted for the next tick without extending the
    // recording again when more processes start during that tick's write.
    // Method: at the first stop check, admit a child through the real tracker and reap
    // it. Keep requesting Quit and check the last appended tick for that one start.
    use collector::tracker::EVENTS_PER_TICK_MAX;
    use recording_files::second::EventKind;

    let mut run = AcquisitionRun::open("quit-after-append", super::Isolation::Ordinary);
    let checkpoints = run.checkpoints();
    let mut pid = None;
    let mut requests = 0;
    run.acquisition
        .record(
            &mut run.collector,
            &mut run.appender,
            &run.recording,
            &checkpoints,
            &super::AtomicBool::new(true),
            |collector| {
                requests += 1;
                assert!(requests <= 2, "Quit ran past its final tick");
                if pid.is_none() {
                    let mut child = OwnedChild::sleeping();
                    pid = Some(child.pid);
                    let deadline = super::clock::now() + run.timebase.ticks(20_000_000).unwrap();
                    collector
                        .wait_until(deadline, EVENTS_PER_TICK_MAX, &mut Meter::default())
                        .unwrap();
                    child.end();
                }
                true
            },
        )
        .unwrap();
    checkpoints
        .finish(&mut super::checkpoint::Position::default())
        .unwrap();

    let recorded = run.acquisition.reporter.current;
    assert_eq!(requests, 2);
    assert_eq!(recorded.appended, run.acquisition.last_tick);
    let starts = run.acquisition.second.events.iter().filter(|event| {
        Some(event.identity.pid) == pid && matches!(event.kind, EventKind::Start { .. })
    });
    assert_eq!(starts.count(), 1);
}

#[test]
fn a_trial_records_exit_evidence_with_an_exit() {
    // Goal: a trial run's exits carry their CPU evidence with no jobs manifest or feature.
    // Method: read a tick with a child of the test alive, reap the child, which the kernel
    // reports as an exit before the reaping returns, and read the next tick.
    let (lifetime, event) = exit_of_a_child(
        "trial-evidence",
        super::Isolation::Trial {
            exit_cpu: true,
            network: false,
        },
    );

    let evidence = event.exit.unwrap();
    assert_eq!(evidence.watched_unique_id.unwrap().get(), lifetime);
    assert!(matches!(
        evidence.cpu,
        ExitCPU::Verified(_) | ExitCPU::Minimum { .. }
    ));
}

#[test]
fn an_ordinary_run_keeps_the_childs_lifetime_without_trial_counters() {
    // Goal: reaping cannot erase the verified lifetime or enable trial measurements.
    // Method: match the exit to the child's live reading whichever read won the race.
    let (lifetime, event) = exit_of_a_child("ordinary-evidence", super::Isolation::Ordinary);

    match event.exit {
        None => assert_eq!(event.identity.unique_id, lifetime),
        Some(evidence) => {
            assert_eq!(evidence.watched_unique_id.unwrap().get(), lifetime);
            assert_eq!(evidence.pid_version, None);
            assert_eq!(evidence.parent, None);
            assert!(matches!(evidence.cpu, ExitCPU::Unavailable(_)));
        }
    }
}

/// Sample the child alive, reap it and collect the next tick's exit.
fn exit_of_a_child(
    name: &str,
    isolation: super::Isolation,
) -> (u64, recording_files::second::SecondEvent) {
    let mut child = OwnedChild::sleeping();
    let mut run = AcquisitionRun::open(name, isolation);
    let schedule = Schedule::starting_now(1).unwrap();
    run.tick(&schedule, 1, schedule.deadline(1));
    let lifetime = run
        .acquisition
        .second
        .processes
        .iter()
        .find(|row| row.identity.pid == child.pid)
        .unwrap()
        .identity
        .unique_id;
    assert_ne!(lifetime, 0);
    child.end();

    run.tick(&schedule, 2, schedule.deadline(2));

    let event = run
        .acquisition
        .second
        .events
        .iter()
        .find(|event| {
            event.identity.pid == child.pid
                && matches!(event.kind, recording_files::second::EventKind::Exit(_))
        })
        .unwrap();
    (lifetime, *event)
}

/// A child of the test, killed and reaped however the test ends, so none outlives it.
struct OwnedChild {
    process: std::process::Child,
    pid: i32,
}

impl OwnedChild {
    /// A child that sleeps until it is killed, or a minute at most.
    fn sleeping() -> Self {
        let process = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = i32::try_from(process.id()).unwrap();
        Self { process, pid }
    }

    /// Kills the child and reaps it.
    fn end(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        // A reaped child gives its status again, so only a child still running is ended.
        if matches!(self.process.try_wait(), Ok(None)) {
            let ended = self.process.kill().and_then(|()| self.process.wait());
            // A second panic while the test unwinds would abort the run, so only a test that
            // passed reports a failure to end its child.
            if !std::thread::panicking() {
                ended.unwrap();
            }
        }
    }
}

#[test]
fn a_stopped_line_past_a_pipe_s_atomic_write_is_cut_to_one() {
    // Goal: the reason a process gives the app arrives whole, in one write a pipe never splits
    // (`PIPE_BUF` of <limits.h>), however long the error that ended the run.
    // Method: make the stopped line of an error whose message is 1,000 three-byte characters.
    let error = std::io::Error::other("€".repeat(1_000));

    let line = super::stopped_line(&error);

    assert!(
        line.len() < collector::files::told::LINE_BYTES_MAX,
        "{}",
        line.len()
    );
    assert!(line.starts_with("stopped: €"));
    assert!(line.ends_with('€'));
}

#[test]
fn a_repair_reports_the_end_of_a_backlog_only_once() {
    // Goal: a repair clears a previous warning and another failure can raise it again.
    // Method: pass through two failures with a quiet pass on either side of the repair.
    let mut unsaved = false;

    assert_eq!(super::seal_change(&mut unsaved, false), None);
    assert_eq!(super::seal_change(&mut unsaved, true), Some("unsaved"));
    assert_eq!(super::seal_change(&mut unsaved, true), None);
    assert_eq!(super::seal_change(&mut unsaved, false), Some("saved"));
    assert_eq!(super::seal_change(&mut unsaved, false), None);
    assert_eq!(super::seal_change(&mut unsaved, true), Some("unsaved"));
}

#[test]
fn a_start_that_fails_for_want_of_space_says_the_disk_is_full() {
    // Goal: a recovery that fails at start for a full disk tells the app the disk is full, not
    // the debug text of the failure.
    // Method: make the error of a start whose seal failed with `StorageFull`, and its line.
    let failure = recording_files::lifecycle::Failure::Io(std::io::ErrorKind::StorageFull.into());

    let error = super::start_error(failure);

    assert_eq!(super::stopped_line(&error), "stopped: the disk is full");
}

#[test]
fn a_recording_path_past_the_builder_s_bound_says_so() {
    // Goal: a recording whose path the builder cannot be given stops with that reason, not the
    // text of an error kind.
    // Method: ask for the builder of a recording whose path passes the bound, and its line.
    let path = "a".repeat(recording_files::lifecycle::RECORDING_PATH_BYTES_MAX + 1);

    let refused = super::run_builder(std::path::Path::new(&path))
        .err()
        .unwrap();

    assert_eq!(
        super::stopped_line(&refused),
        format!(
            "stopped: the recording's path passes {} bytes",
            recording_files::lifecycle::RECORDING_PATH_BYTES_MAX
        )
    );
}

#[test]
fn the_children_s_cpu_over_a_span_is_what_it_grew_by_less_the_marker_s() {
    // Goal: the report gives the builders' CPU over the span it covers as what the children's
    // CPU time grew by, less the last marker child's, which is the run's child too.
    // Method: give the span a start and an end of the children's CPU time, and a marker's.
    let spent = super::report_children_spent(3_000, 200_003_000, Some(1_000_000)).unwrap();

    assert_eq!(Some(Duration::from_millis(199)), spent);
}

#[test]
fn the_children_s_cpu_is_not_measured_when_the_last_marker_s_is_unknown() {
    // Goal: a last marker child that failed may still have spent CPU the children's time
    // holds, so the builders' CPU is not given rather than given with the marker's in it.
    // Method: give the span a start and an end of the children's CPU time and no marker's.
    let spent = super::report_children_spent(3_000, 200_003_000, None).unwrap();

    assert_eq!(None, spent);
}

#[test]
fn a_children_s_cpu_time_that_went_back_is_an_error() {
    // Goal: a children's CPU time lower than before is an error, never a subtraction that traps.
    // Method: end the span a nanosecond before it began.
    let spent = super::report_children_spent(3_000, 2_999, Some(0));

    assert_eq!(std::io::ErrorKind::InvalidData, spent.unwrap_err().kind());
}

#[test]
fn a_marker_that_spent_more_than_the_children_grew_by_is_an_error() {
    // Goal: a marker child's CPU time past what all children spent over the span is an error,
    // never a subtraction that traps.
    // Method: give the marker a nanosecond more than the span grew by.
    let spent = super::report_children_spent(3_000, 4_000, Some(1_001));

    assert_eq!(std::io::ErrorKind::InvalidData, spent.unwrap_err().kind());
}

#[test]
fn a_recording_describes_the_host_and_keeps_its_disk_scan() {
    // Goal: keep the host's actual readings even when a virtual Mac exposes no usable disks.
    // Method: compare one recorded second with sysctl and the scan that supplied that tick.
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.machine", "hw.physicalcpu_max", "hw.memsize"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let host = String::from_utf8(output.stdout).unwrap();
    let mut fields = host.lines();
    let architecture = fields.next().unwrap();
    let cores = fields.next().unwrap().parse::<u32>().unwrap();
    let memory = fields.next().unwrap().parse::<u64>().unwrap();
    let mut run = AcquisitionRun::open("host", super::Isolation::Ordinary);

    let recorded = run.first_second();

    let facts = facts_decode(&recorded.tables.facts).unwrap();
    let reading = |name| {
        let wanted = code(name);
        recorded
            .machine
            .iter()
            .find(|row| row.series.reading == wanted)
            .map(|row| row.value)
    };
    assert_eq!(facts.architecture, Some(architecture.as_bytes()));
    assert_eq!(facts.cpu_cores, Some(cores));
    assert_eq!(facts.memory_bytes, Some(memory));
    assert_eq!(
        reading("memory_total_bytes"),
        Some(i64::try_from(memory).unwrap())
    );

    // Every disk has a failure flag even on the first tick, before rates are available.
    let scan = run.collector.disks.as_ref().map(Disks::snapshot);
    let state = scan.map(|snapshot| snapshot.state);
    let failed = code("disk_failed");
    let count = recorded
        .machine
        .iter()
        .filter(|row| row.series.reading == failed)
        .count();
    eprintln!(
        "recorded architecture={architecture} cores={cores} memory_bytes={memory} \
         disk_scan={state:?} disks={count}"
    );
    assert_eq!(
        recorded.tables.ticks[0].sources & SOURCE_DISKS != 0,
        scan.is_some()
    );
    assert_eq!(
        reading("disks_scan_state"),
        state.map(|state| match state {
            ScanState::Complete => 0,
            ScanState::Failed => 1,
            ScanState::Exhausted => 2,
            ScanState::Partial => 3,
        })
    );
    assert_eq!(count, scan.map_or(0, |snapshot| snapshot.count));
}

#[test]
fn a_tick_read_long_after_its_deadline_takes_the_number_of_the_tick_it_was_read_in() {
    // Goal: a tick read long past its deadline, as after the Mac sleeps, is numbered by the tick
    // whose time it was read in, so the ticks it missed are a gap in the numbers and no change in
    // its second spans them as one interval (docs/recording-format.md, What one second holds).
    // Method: on a clock the test sets, read tick 1 on time and tick 2 an hour of ticks late.
    let mut run = AcquisitionRun::open("late-tick", super::Isolation::Ordinary);
    let schedule = Schedule::starting_now(1).unwrap();
    run.tick(&schedule, 1, schedule.deadline(1));

    let recorded = run.tick(&schedule, 2, schedule.deadline(3_601));

    assert_eq!(run.acquisition.second.tick.tick, 3_601);
    assert_eq!(run.acquisition.second.tick.elapsed_ns, None);
    assert_eq!(recorded.following, 3_602);
}

#[test]
fn a_tick_stands_in_the_wall_second_it_fell_due_in() {
    // Goal: a tick's wall time is when it fell due, however late its read began, so ticks a second
    // apart stand in seconds of their own (docs/recording-format.md, Two ticks in one wall second).
    // Method: read tick 1 of a schedule after a wall time that itself came after the tick was due.
    let mut run = AcquisitionRun::open("tick-due", super::Isolation::Ordinary);
    let schedule = Schedule::starting_now(1).unwrap();
    std::thread::sleep(Duration::from_millis(1));
    let after_due = collector::recording::observation_times(run.timebase).unwrap();

    run.tick(&schedule, 1, schedule.deadline(1));

    let tick = run.acquisition.second.tick;
    assert!(tick.continuous_ns > after_due.continuous_ns);
    assert!(tick.wall_ns <= after_due.wall_ns);
}

#[test]
fn the_sweep_names_the_part_that_took_the_tick() {
    // Goal: a user can locate a sample after the wall clock rolls back within a minute.
    // Method: append two real sweeps to the same minute in reverse wall order.
    let mut run = AcquisitionRun::open("identity-part", super::Isolation::Ordinary);
    let checkpoints = run.checkpoints();
    let boot = super::reading(run.timebase).unwrap().boot;
    for (tick, wall_ns, part) in [(1, 2_000_000_000, 0), (2, 1_000_000_000, 1)] {
        let acquired = &mut run.acquisition;
        let mut times = acquired
            .record_read(&mut run.collector, run.timebase, tick, u64::MAX)
            .unwrap();
        times.wall_ns = wall_ns;
        let outcome = acquired
            .record_append(
                &mut run.collector,
                &mut run.appender,
                &checkpoints,
                super::TickDue {
                    tick,
                    next_deadline: u64::MAX,
                },
                &times,
                &mut super::deadline::Timing::start(collector::clock::now),
            )
            .unwrap();
        assert_eq!(outcome, super::Outcome::Written);
        let sample = acquired
            .fill
            .observations(&acquired.second, &run.collector)
            .next()
            .unwrap();
        assert_eq!(sample.position.tick, tick);
        assert_eq!(sample.position.part, Some(part));
        assert_eq!(sample.position.boot, boot);
        assert_eq!(sample.position.run, [1; 16]);
        assert_eq!(sample.observed.wall_ns, wall_ns);
    }
    checkpoints
        .finish(&mut super::checkpoint::Position::default())
        .unwrap();
}

#[test]
fn a_failed_append_replaces_the_good_state_and_retries_with_the_same_sources() {
    // Goal: a write refusal with free space is a gap and cannot leave the app saying recording.
    // Method: close the first part, refuse new files for two ticks, then restore write access.
    use collector::files::told::Reason;
    use std::os::unix::fs::PermissionsExt;

    let mut run = AcquisitionRun::open("gap-retry", super::Isolation::Ordinary);
    let checkpoints = run.checkpoints();
    let open = run.directory.recording().join("open");
    let steps = [
        (1, 0o700, Reason::Recording, 1, 0),
        (2, 0o500, Reason::Gap, 1, 1),
        (3, 0o500, Reason::Gap, 1, 2),
        (5, 0o700, Reason::Recording, 5, 3),
    ];

    for (tick, mode, reason, appended, lost) in steps {
        run.appender.close();
        std::fs::set_permissions(&open, PermissionsExt::from_mode(mode)).unwrap();
        let times = run
            .acquisition
            .record_read(&mut run.collector, run.timebase, tick, u64::MAX)
            .unwrap();
        let due = super::TickDue {
            tick,
            next_deadline: u64::MAX,
        };
        run.acquisition
            .record_append(
                &mut run.collector,
                &mut run.appender,
                &checkpoints,
                due,
                &times,
                &mut super::deadline::Timing::start(collector::clock::now),
            )
            .unwrap();

        let report = run.acquisition.reporter.current;
        assert_eq!(report.sampled, tick);
        assert_eq!(report.appended, appended);
        assert_eq!(report.reason, reason);
        assert_eq!(report.lost_ticks, lost);
    }
    checkpoints
        .finish(&mut super::checkpoint::Position::default())
        .unwrap();
}

/// An acquisition appending to a recording of its own, which it removes when dropped.
struct AcquisitionRun {
    acquisition: super::Acquisition,
    collector: Collector,
    appender: Appender,
    shared: Arc<Shared>,
    timebase: Timebase,
    recording: Recording,
    directory: ScratchDirectory,
}

impl AcquisitionRun {
    /// A run into a recording made as `isolation` asks in a scratch directory named for `name`.
    fn open(name: &str, isolation: super::Isolation) -> Self {
        let directory = ScratchDirectory::new(name);
        let timebase = Timebase::read().unwrap();
        let recording = super::recording_open(&directory.recording(), isolation).unwrap();
        let meter = Meter::default();
        let (collector, _) = Collector::new_with_identity(timebase).unwrap();
        let run = Run {
            identity: [1; 16],
            boot: super::reading(timebase).unwrap().boot,
            shared: Shared::new(),
        };
        let shared = Arc::clone(&run.shared);
        let mut facts = vec![0; FACTS_BYTES_MAX];
        let facts_length = facts_encode_of(&collector, &mut facts);
        let start = AppenderStart {
            retention_offset_ns: 0,
            facts: &facts[..facts_length],
        };
        let appender = Appender::new(&recording, run, &start).unwrap();
        let acquisition = super::Acquisition::new(
            &collector,
            meter,
            processes::own_pid().unwrap(),
            isolation,
            None,
        );
        Self {
            acquisition,
            collector,
            appender,
            shared,
            timebase,
            recording,
            directory,
        }
    }

    fn checkpoints(&self) -> super::checkpoint::Checkpoints {
        super::checkpoint::Checkpoints::start(
            &self.appender,
            self.timebase,
            self.recording.startup_sync(),
        )
        .unwrap()
    }

    /// Append the first tick to a fresh recording and read it back from its only part.
    fn first_second(&mut self) -> DecodedFile {
        let schedule = Schedule::starting_now(1).unwrap();
        self.tick(&schedule, 1, schedule.deadline(1));
        let mut files = std::fs::read_dir(self.directory.recording().join("open")).unwrap();
        let part = std::fs::File::open(files.next().unwrap().unwrap().path()).unwrap();
        assert!(files.next().is_none());
        let mut recorded = DecodedFile::new();
        let read = OpenFileReader::new().read(&part, &mut recorded);
        assert_eq!(read.unreadable, None);
        assert!(!read.stopped_early);
        assert_eq!(recorded.seconds.len(), 1);
        recorded
    }

    /// Records tick `requested` of `schedule`, read when the clock reads `read_at`.
    fn tick(&mut self, schedule: &Schedule, requested: u64, read_at: u64) -> super::TickRecorded {
        let checkpoints = self.checkpoints();
        let result = self
            .acquisition
            .record_tick(
                &mut self.collector,
                &mut self.appender,
                schedule,
                &checkpoints,
                requested,
                || read_at,
            )
            .unwrap();
        checkpoints
            .finish(&mut super::checkpoint::Position::default())
            .unwrap();
        result.unwrap()
    }
}

struct ScratchDirectory(PathBuf);

impl ScratchDirectory {
    /// A new empty directory in the scratch directory, named for `name` and this process.
    fn new(name: &str) -> Self {
        let path = scratch::directory().join(format!("fd-files-run-{}-{name}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// The recording a run makes in the directory, named `files` as a trial requires.
    fn recording(&self) -> PathBuf {
        self.0.join("files")
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        scratch::test_directory_removed(&self.0);
    }
}

#[test]
fn ordinary_recording_starts_network_queries_without_assuming_a_zero_baseline() {
    // Start through the ordinary options and read back the first tick. macOS
    // may refuse a query, but the collector must attempt it in either case.
    let options = options_of(&["--files", "test/recording"]).unwrap();
    let mut run = AcquisitionRun::open("network", options.isolation(false));
    let snapshot = |run: &AcquisitionRun| {
        collector::cost::Snapshot::take(&run.acquisition.meter, run.timebase).unwrap()
    };
    let before = snapshot(&run);
    let recorded = run.first_second();
    let cost = snapshot(&run).cost_since(&before).unwrap();

    assert!(cost.ms_per_second(collector::cost::Source::Network) > 0.0);
    assert!(recorded.network.is_empty());
}

#[test]
fn the_network_trial_still_requires_a_fresh_recording() {
    // Goal: a network trial stays separate and does not turn on exit CPU.
    // Method: parse a trial, check its isolation and refuse a repeated flag.
    let parsed = options_of(&["--files", "test/files", "--trial-network"]).unwrap();
    let isolation = parsed.isolation(false);
    assert_eq!(
        isolation,
        super::Isolation::Trial {
            exit_cpu: false,
            network: true
        }
    );
    assert!(
        options_of(&[
            "--files",
            "test/files",
            "--trial-network",
            "--trial-network"
        ])
        .is_err()
    );
    let directory = ScratchDirectory::new("network-existing");
    let path = directory.recording();
    drop(super::recording_open(&path, super::Isolation::Ordinary).unwrap());
    assert!(
        matches!(super::recording_open(&path, isolation), Err(super::StartRefusal::Io(error))
        if error.kind() == std::io::ErrorKind::AlreadyExists)
    );
}

#[test]
fn the_trial_event_writer_requires_the_probe_and_an_explicit_flag() {
    // Check both builds and make sure an accidental duplicate flag fails.
    let parsed = options_of(&["--files", "a/files", "--trial-events"]);
    if cfg!(feature = "incident-probe") {
        assert_eq!(parsed.unwrap().events, super::Events::Journal);
    } else {
        assert!(parsed.is_err());
    }
    assert!(options_of(&["--files", "a/files", "--trial-events", "--trial-events"]).is_err());
}

#[cfg(feature = "incident-probe")]
#[test]
fn process_history_reserves_synthetic_replay_for_controlled_trials() {
    // A folder name alone must never allow a replay in a live session.
    let can_replay = |path, scope| {
        options_of(&[
            "--files",
            path,
            "--process-history",
            scope,
            "--until-input-ends",
        ])
        .unwrap()
        .controlled_replay()
    };
    let trial = "a/history-trial/recording";
    assert!(!can_replay(trial, "all"));
    assert!(!can_replay("a/recording", "children:123"));
    assert!(!can_replay(
        "a/other-history-trial/recording",
        "children:123"
    ));
    assert!(can_replay(trial, "children:123"));
}

#[cfg(feature = "incident-probe")]
#[test]
fn process_history_benchmark_cannot_resume_an_existing_recording() {
    // Even the correct directory suffix must not let a second benchmark
    // inject into the first one's data. Ordinary restart must still work.
    let directory = ScratchDirectory::new("history-existing");
    let root = directory.0.join("history-trial");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("recording");
    let options = options_of(&[
        "--files",
        path.to_str().unwrap(),
        "--until-input-ends",
        "--process-history",
        "children:123",
        "--trial-cpu",
        "smoke:1",
    ])
    .unwrap();
    drop(options.open_recording(super::Isolation::Ordinary).unwrap());

    let next = options.open_recording(super::Isolation::Ordinary);

    let exists = std::io::ErrorKind::AlreadyExists;
    assert!(matches!(next, Err(super::StartRefusal::Io(error)) if error.kind() == exists));
    drop(Recording::open(&path).unwrap());
}

mod process_history_benchmark {
    use super::options_of;

    const TRIAL: &str = "a/history-trial/recording";
    const CHILDREN: &str = "children:123";

    fn accepts(path: &str, scope: &str, mode: &str) -> bool {
        options_of(&[
            "--files",
            path,
            "--until-input-ends",
            "--process-history",
            scope,
            "--trial-cpu",
            mode,
        ])
        .is_ok()
    }

    #[test]
    fn smoke_requires_the_probe_build() {
        // Parse a valid controlled trial with and without the probe.
        assert_eq!(
            accepts(TRIAL, CHILDREN, "smoke:1"),
            cfg!(feature = "incident-probe")
        );
    }

    #[test]
    fn smoke_refuses_all_processes() {
        // A trial directory alone cannot authorize a system-wide scan.
        assert!(!accepts(TRIAL, "all", "smoke:1"));
    }

    #[test]
    fn smoke_refuses_an_ordinary_recording() {
        // A controlled child alone cannot authorize synthetic events in user data.
        assert!(!accepts("a/recording", CHILDREN, "smoke:1"));
    }

    #[test]
    fn full_requires_the_probe_build() {
        // Parse a valid controlled trial with and without the probe.
        assert_eq!(
            accepts(TRIAL, CHILDREN, "full:1"),
            cfg!(feature = "incident-probe")
        );
    }

    #[test]
    fn full_refuses_all_processes() {
        // A trial directory alone cannot authorize a system-wide scan.
        assert!(!accepts(TRIAL, "all", "full:1"));
    }

    #[test]
    fn full_refuses_an_ordinary_recording() {
        // A controlled child alone cannot authorize synthetic events in user data.
        assert!(!accepts("a/recording", CHILDREN, "full:1"));
    }

    #[test]
    fn refuses_a_zero_holder() {
        // Zero cannot identify the child holding the handles.
        assert!(!accepts(TRIAL, CHILDREN, "full:0"));
    }

    #[test]
    fn refuses_a_missing_holder() {
        // Omit the identity from a valid mode.
        assert!(!accepts(TRIAL, CHILDREN, "full"));
    }

    #[test]
    fn refuses_an_unknown_mode() {
        // Keep the holder valid and change only the workload.
        assert!(!accepts(TRIAL, CHILDREN, "unknown:1"));
    }
}

#[test]
fn process_history_accepts_the_app_launch_only_in_a_history_build() {
    // Parse the supervisor's ordinary invocation with each feature set.
    let parsed = options_of(&[
        "--files",
        "a/recording",
        "--until-input-ends",
        "--process-history",
        "all",
    ]);

    assert_eq!(
        parsed.map(|options| options.isolation(false)).ok(),
        cfg!(feature = "process-history").then_some(super::Isolation::Ordinary)
    );
}

#[test]
fn process_history_keeps_the_ordinary_recording_and_requires_an_explicit_scope() {
    // History must never create trial grants or widen an invalid selection.
    for (scope, stop) in [
        ("children:123", &["--until-input-ends"][..]),
        ("all", &["--seconds", "600", "--trial-flush-ticks", "1"]),
    ] {
        let mut args = vec!["--files", "a/recording", "--process-history", scope];
        args.extend_from_slice(stop);
        let parsed = options_of(&args);
        assert_eq!(parsed.is_ok(), cfg!(feature = "incident-probe"));
        if let Ok(options) = parsed {
            assert_eq!(options.isolation(false), super::Isolation::Ordinary);
        }
    }
    for tail in [
        &["all"][..],
        &["children:0", "--seconds", "1"],
        &["1234", "--seconds", "1"],
        &[
            "all",
            "--seconds",
            "1",
            "--trial-descriptors",
            "both",
            "all",
        ],
        &["all", "--seconds", "1", "--trial-events"],
        &["all", "--seconds", "1", "--trial-exit-cpu"],
        &["all", "--seconds", "1", "--trial-network"],
        &["all", "--seconds", "1", "--process-history", "all"],
        &["all", "--seconds", "1", "--trial-flush-ticks", "61"],
    ] {
        let mut args = vec!["--files", "a/recording", "--process-history"];
        args.extend_from_slice(tail);
        assert!(options_of(&args).is_err());
    }
    assert!(
        options_of(&[
            "--files",
            "a/files",
            "--process-history",
            "all",
            "--seconds",
            "1"
        ])
        .is_err()
    );
}

#[test]
fn descriptor_trials_require_a_source_scope_and_bounded_duration() {
    // Invalid requests must never fall back to scanning every eligible process.
    for source in ["files", "network", "both"] {
        for scope in ["all", "1234", "children:1234"] {
            let result = options_of(&[
                "--files",
                "a/files",
                "--seconds",
                "315",
                "--trial-flush-ticks",
                "2",
                "--trial-descriptors",
                source,
                scope,
            ]);
            assert_eq!(result.is_ok(), cfg!(feature = "incident-probe"));
            if let Ok(options) = result {
                assert!(matches!(
                    options.isolation(false),
                    super::Isolation::Trial { .. }
                ));
            }
        }
    }
    assert!(options_of(&["--files", "a/files", "--trial-flush-ticks", "1"]).is_err());
    for tail in [
        &["both"][..],
        &["both", "0", "--seconds", "1"],
        &["both", "children:0", "--seconds", "1"],
        &["both", "children:", "--seconds", "1"],
        &["both", "children:all", "--seconds", "1"],
        &["both", "all"],
        &["both", "all", "--seconds", "600"],
        &["both", "all", "--seconds", "2", "--trial-flush-ticks", "0"],
        &["both", "all", "--seconds", "2", "--trial-flush-ticks", "61"],
        &[
            "files",
            "all",
            "--trial-descriptors",
            "both",
            "all",
            "--seconds",
            "1",
        ],
        &["unknown", "all", "--seconds", "1"],
    ] {
        let mut args = vec!["--files", "a/files", "--trial-descriptors"];
        args.extend_from_slice(tail);
        assert!(options_of(&args).is_err());
    }
}

#[cfg(feature = "incident-probe")]
#[test]
fn descriptor_trials_refuse_existing_parents_before_touching_grants() {
    // An empty files path alone cannot protect its siblings. Leave a sentinel
    // where archive recovery would otherwise clean up an old permission.
    let directory = ScratchDirectory::new("descriptor-existing");
    let path = directory.recording();
    let grant = directory.0.join("allow-files");
    std::fs::write(&grant, b"keep").unwrap();
    let request = super::descriptors::Request::parse("both", "42").unwrap();

    let error = request.run(&path, |_, _| unreachable!()).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(grant).unwrap(), b"keep");
    assert!(!path.exists());
}

#[cfg(feature = "incident-probe")]
#[test]
fn descriptor_trials_withdraw_the_first_grant_on_partial_start() {
    // Fail after granting only files and check the permission after the
    // store has dropped. An ordinary drop alone leaves the grant active.
    use collector::descriptors::Source;
    use recording_files::lifecycle::sensitive::descriptors::Store;
    let directory = ScratchDirectory::new("descriptor-partial");
    let parent = directory.0.join("private");
    let path = parent.join("files");
    let moved = directory.0.join("moved");
    let now = super::reading(Timebase::read().unwrap()).unwrap();
    let request = super::descriptors::Request::parse("both", "42").unwrap();

    let error = request
        .run(&path, |root, _| {
            let _recording = Recording::create_trial(&path).unwrap();
            let _store = Store::allow_minutes_in(root, Source::Files, &now).unwrap();
            assert!(parent.join("allow-files").exists());
            std::fs::rename(&parent, &moved).unwrap();
            std::fs::create_dir(&parent).unwrap();
            std::fs::write(parent.join("allow-files"), b"keep").unwrap();
            Err(std::io::ErrorKind::Interrupted.into())
        })
        .unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    assert!(!moved.join("allow-files").exists());
    assert_eq!(std::fs::read(parent.join("allow-files")).unwrap(), b"keep");
}

#[test]
#[cfg(feature = "incident-probe")]
fn descriptor_trials_cannot_transfer_a_replaced_or_withdrawn_grant() {
    // Both choices refer to the same source, boot, directory and time.
    // Only the second grant can start a worker after the replacement.
    use collector::descriptors::Source;
    use recording_files::directory::Directory;
    use recording_files::lifecycle::sensitive::descriptors::Store;
    use std::os::unix::fs::DirBuilderExt;
    let directory = ScratchDirectory::new("trial-transfer");
    let private = directory.0.join("private");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let parent = Directory::open(&private).unwrap();
    let now = super::reading(Timebase::read().unwrap()).unwrap();
    let grant = || Store::grant_trial(&parent, Source::Files, &now).unwrap();
    let withdraw = || Store::revoke_minutes_in(&parent, Source::Files).unwrap();
    let resume = |id| Store::resume_trial(&parent, Source::Files, id, &now);
    let first = grant();
    withdraw();
    let second = grant();

    assert!(resume(first).is_err());
    assert!(resume(second).is_ok());
    withdraw();
    assert!(resume(second).is_err());
}

#[test]
#[cfg(feature = "incident-probe")]
fn descriptor_trials_keep_previous_evidence_when_a_running_source_fails() {
    // A runtime error must not trigger partial-start rollback on either grant.
    use collector::descriptors::Source;
    use recording_files::lifecycle::sensitive::descriptors::Store;
    let directory = ScratchDirectory::new("trial-running-error");
    let parent = directory.0.join("private");
    let path = parent.join("files");
    let now = super::reading(Timebase::read().unwrap()).unwrap();
    let request = super::descriptors::Request::parse("both", "42").unwrap();

    let error = request
        .run(&path, |root, active| {
            let _recording = Recording::create_trial(&path).unwrap();
            let _files = Store::allow_minutes_in(root, Source::Files, &now).unwrap();
            let _network = Store::allow_minutes_in(root, Source::Network, &now).unwrap();
            *active = true;
            Err(std::io::ErrorKind::StorageFull.into())
        })
        .unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
    assert!(parent.join("allow-files").exists());
    assert!(parent.join("allow-network").exists());
}
