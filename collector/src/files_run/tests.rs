use std::path::PathBuf;
use std::time::Duration;

use collector::clock::Timebase;
use collector::collector::Collector;
use collector::cost::Meter;
use collector::files::{FilesDictionary, facts_encode_of};
use collector::processes;
use collector::schedule::Schedule;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::lifecycle::{Appender, AppenderStart, Recording, Run, Shared};

#[test]
fn a_pass_names_its_boot_by_the_boot_session_as_todays_retention_does() {
    // Goal: a step of the wall clock within one boot never reads as a reboot, so the files key
    // a boot as today's retention does, by its session UUID, which macOS keeps for the boot
    // whatever the wall clock does (docs/recording-format.md, Retention).
    // Method: read the clocks as a seal pass does, and compare its boot with the session's 128
    // bits read by today's rule.
    let session = collector::recording::boot_identity().unwrap();

    let reading = super::reading(Timebase::read().unwrap()).unwrap();

    let expected = (u128::from(session.0[0]) << 64) | u128::from(session.0[1]);
    assert_eq!(expected, reading.boot);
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
        })
    );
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
fn a_tick_read_long_after_its_deadline_takes_the_number_of_the_tick_it_was_read_in() {
    // Goal: a tick read long past its deadline, as after the Mac sleeps, is numbered by the tick
    // whose time it was read in, so the ticks it missed are a gap in the numbers and no change in
    // its second spans them as one interval (docs/recording-format.md, What one second holds).
    // Method: on a clock the test sets, read tick 1 on time and tick 2 an hour of ticks late.
    let mut run = AcquisitionRun::open("late-tick");
    let schedule = Schedule::starting_now(1).unwrap();
    run.tick(&schedule, 1, schedule.deadline(1));

    let recorded = run.tick(&schedule, 2, schedule.deadline(3_601));

    assert_eq!(run.acquisition.second.tick.tick, 3_601);
    assert_eq!(run.acquisition.second.tick.elapsed_ns, None);
    assert_eq!(recorded.following, 3_602);
}

#[test]
fn the_sweep_names_the_part_that_took_the_tick() {
    // Goal: a user can locate a sample after the wall clock rolls back within a minute.
    // Method: append two real sweeps to the same minute in reverse wall order.
    let mut run = AcquisitionRun::open("identity-part");
    let checkpoints = run.checkpoints();
    let boot = super::reading(run.timebase).unwrap().boot;
    for (tick, wall_ns, part) in [(1, 2_000_000_000, 0), (2, 1_000_000_000, 1)] {
        let acquired = &mut run.acquisition;
        let mut times = acquired
            .record_read(&mut run.collector, run.timebase)
            .unwrap();
        times.wall_ns = wall_ns;
        let outcome = acquired
            .record_append(
                &run.collector,
                &mut run.appender,
                &checkpoints,
                super::TickDue {
                    tick,
                    next_deadline: u64::MAX,
                },
                &times,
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

    let mut run = AcquisitionRun::open("gap-retry");
    let checkpoints = run.checkpoints();
    let open = run.directory.0.join("open");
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
            .record_read(&mut run.collector, run.timebase)
            .unwrap();
        let due = super::TickDue {
            tick,
            next_deadline: u64::MAX,
        };
        run.acquisition
            .record_append(&run.collector, &mut run.appender, &checkpoints, due, &times)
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
    timebase: Timebase,
    recording: Recording,
    directory: ScratchDirectory,
}

impl AcquisitionRun {
    fn open(name: &str) -> Self {
        let directory = ScratchDirectory(
            scratch::directory().join(format!("fd-files-run-{}-{name}", std::process::id())),
        );
        let timebase = Timebase::read().unwrap();
        let recording = Recording::open(&directory.0).unwrap();
        let mut meter = Meter::default();
        let mut dictionary = FilesDictionary::new();
        let (collector, _) =
            Collector::new_with_identity(timebase, Duration::ZERO, &mut meter, &mut dictionary)
                .unwrap();
        let run = Run {
            identity: [1; 16],
            boot: super::reading(timebase).unwrap().boot,
            shared: Shared::new(),
        };
        let mut facts = vec![0; FACTS_BYTES_MAX];
        let facts_length = facts_encode_of(&collector, &mut facts);
        let start = AppenderStart {
            retention_offset_ns: 0,
            facts: &facts[..facts_length],
        };
        let appender = Appender::new(&recording, run, &start).unwrap();
        let acquisition =
            super::Acquisition::new(&collector, meter, dictionary, processes::own_pid().unwrap());
        Self {
            acquisition,
            collector,
            appender,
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

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
