//! The builder process the sealer starts for each hour file, run as the recording process runs
//! it: `recording_build` beside the test, or a program that fails.

#[cfg(test)]
#[path = "support/scratch.rs"]
mod scratch;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use super::scratch::Scratch;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use model::programs::Program;
    use recording_files::bounds::FACTS_BYTES_MAX;
    use recording_files::facts::{Facts, facts_encode};
    use recording_files::lifecycle::{
        Appender, AppenderStart, ChildBuild, Notice, Outcome, Recording, Run, Sealer, Shared,
        no_steps,
    };
    use recording_files::period::{Period, PeriodFile};
    use recording_files::retention::ClockReading;
    use recording_files::second::{
        Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, Usage,
    };

    use collector::recording::BUILD;

    const SECOND_NS: u64 = 1_000_000_000;
    /// A deadline no build of these tests' few files comes near.
    const DEADLINE: Duration = Duration::from_secs(60);
    /// 2026-12-01 at 10:58 UTC.
    const START: u64 = 1_796_122_680;

    #[test]
    fn the_builder_process_writes_the_hour_file_of_an_ended_hour() {
        // Goal: an ended hour gets its file, mode 600, from a builder process the sealer starts
        // and waits for.
        // Method: record from 10:58 to 11:01 with `recording_build` as the builder, and pass.
        let scratch = Scratch::new("builder");
        let builder = ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            BUILD,
            DEADLINE,
            never,
        )
        .unwrap();

        let (hour_files, notices) = record_and_pass(&scratch.path, builder);

        assert_eq!(notices, []);
        assert_eq!(hour_files.len(), 1);
        let mode = std::fs::metadata(&hour_files[0])
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let file = std::fs::File::open(&hour_files[0]).unwrap();
        let places = PeriodFile::read(&file, Period::Hour)
            .unwrap()
            .header()
            .places;
        assert_eq!(places, (1 << 58) | (1 << 59));
    }

    #[test]
    fn a_builder_of_another_build_builds_nothing_and_its_refusal_ends_the_run() {
        // Goal: a builder program of another build than the recording process, as a bundle
        // replaced while the process runs holds, builds nothing and fails no build, and the
        // sealer gives its refusal, which ends the run rather than spend the hour's tries.
        // Method: record as above with `recording_build` given another build than its own.
        let scratch = Scratch::new("other-build-builder");
        let builder = ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            BUILD ^ 1,
            DEADLINE,
            never,
        )
        .unwrap();

        let (hour_files, notices, sealer) = record_and_pass_sealer(&scratch.path, builder);

        assert!(hour_files.is_empty());
        assert!(notices.is_empty(), "{notices:?}");
        assert!(sealer.builder_of_another_build());
    }

    #[test]
    fn a_builder_that_fails_leaves_no_file_and_is_reported() {
        // Goal: a failed build leaves the hour to its minute files and says so.
        // Method: record as above with a builder program that exits 1.
        let scratch = Scratch::new("failing-builder");
        let builder = ChildBuild::new(Path::new("/usr/bin/false"), BUILD, DEADLINE, never).unwrap();

        let (hour_files, notices) = record_and_pass(&scratch.path, builder);

        assert!(hour_files.is_empty());
        assert!(matches!(
            notices[..],
            [Notice::BuildFailed {
                period: Period::Hour,
                ..
            }]
        ));
        let open: Vec<_> = std::fs::read_dir(scratch.path.join("recording/open"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(open.len(), 1, "{open:?}");
    }

    #[test]
    fn a_builder_past_its_deadline_is_killed_and_its_build_fails() {
        // Goal: a builder that hangs stops no seal for longer than its deadline
        // (docs/recording-format.md, Building one).
        // Method: record as above with a builder program that writes without end, `yes`, and a
        // deadline of half a second.
        let scratch = Scratch::new("hanging-builder");
        let builder = ChildBuild::new(
            Path::new("/usr/bin/yes"),
            BUILD,
            Duration::from_millis(500),
            never,
        )
        .unwrap();
        let started = Instant::now();

        let (hour_files, notices) = record_and_pass(&scratch.path, builder);

        let took = started.elapsed();
        assert!(hour_files.is_empty());
        assert!(matches!(
            notices[..],
            [Notice::BuildFailed {
                error: std::io::ErrorKind::TimedOut,
                ..
            }]
        ));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_build_under_way_when_the_run_stops_ends_its_builder_at_once() {
        // Goal: a stop of the recording process, whether the app quit or ended, waits for no
        // build, so the process seals its last file within the app's wait and leaves no builder.
        // Method: record as above with a builder that writes without end, `yes`, and a deadline
        // of a minute, and stop the run half a second into the pass.
        let scratch = Scratch::new("abandoned-builder");
        let builder = ChildBuild::new(Path::new("/usr/bin/yes"), BUILD, DEADLINE, stopped).unwrap();
        let started = Instant::now();
        let stopping = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            STOPPED.store(true, std::sync::atomic::Ordering::Relaxed);
        });

        let (hour_files, notices) = record_and_pass(&scratch.path, builder);

        let took = started.elapsed();
        stopping.join().unwrap();
        assert!(hour_files.is_empty());
        assert!(matches!(
            notices[..],
            [Notice::BuildFailed {
                error: std::io::ErrorKind::Interrupted,
                ..
            }]
        ));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    /// Whether the run of the test of an abandoned build has stopped.
    static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn stopped() -> bool {
        STOPPED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A run that never stops.
    fn never() -> bool {
        false
    }

    #[test]
    fn the_builder_process_reports_what_it_left_out() {
        // Goal: what a builder process leaves out reaches the recording process, which reports
        // it, rather than a count it made up (docs/recording-format.md, Building one).
        // Method: from 10:30, set the wall clock back a second at each of 122 ticks, so each
        // opens a minute file of its own, two past the build's bound, and pass until the hour
        // has its file.
        let scratch = Scratch::new("builder-left-out");
        let path = scratch.path.join("recording");
        let recording = Recording::open(&path).unwrap();
        let mut now = ClockReading {
            boot: 1,
            continuous_ns: 3_600 * SECOND_NS,
            wall_ns: (START - 28 * 60) * SECOND_NS,
        };
        let builder = ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            BUILD,
            DEADLINE,
            never,
        )
        .unwrap();
        let run = run_of(&now);
        let mut sealer = sealer_started(&recording, &run, builder, &now);
        let mut appender = appender_of(&recording, &run, &sealer);
        let mut second = Second::new();
        for tick in 0..122 {
            second_at(&mut second, &now, tick);
            assert_eq!(appender.append(&second, tool), Outcome::Written);
            now.wall_ns -= SECOND_NS;
            now.continuous_ns += SECOND_NS;
        }
        appender.close();
        now.wall_ns += 3_600 * SECOND_NS;

        for _pass in 0..34 {
            sealer.pass(&now, &mut no_steps).unwrap();
        }

        let mut notices = Vec::new();
        sealer.notices(|notice| notices.push(notice));
        let left_out = notices.iter().find_map(|notice| match *notice {
            Notice::BuildLeftOut { left_out, .. } => Some(left_out.inputs),
            _ => None,
        });
        assert_eq!(left_out, Some(2), "{notices:?}");
    }

    fn tool(_: u32) -> Program<'static> {
        Program {
            executable_name: b"tool",
            app_path: None,
        }
    }

    /// Records from 10:58 to 11:01 into a recording in `scratch` and passes once with `builder`,
    /// giving the hour files in its day directory and the pass's notices.
    fn record_and_pass(scratch: &Path, builder: ChildBuild) -> (Vec<PathBuf>, Vec<Notice>) {
        let (hours, notices, _) = record_and_pass_sealer(scratch, builder);
        (hours, notices)
    }

    /// As `record_and_pass`, giving the sealer too.
    fn record_and_pass_sealer(
        scratch: &Path,
        builder: ChildBuild,
    ) -> (Vec<PathBuf>, Vec<Notice>, Sealer<ChildBuild>) {
        let path = scratch.join("recording");
        let recording = Recording::open(&path).unwrap();
        let mut now = ClockReading {
            boot: 1,
            continuous_ns: 3_600 * SECOND_NS,
            wall_ns: START * SECOND_NS,
        };
        let run = run_of(&now);
        let mut sealer = sealer_started(&recording, &run, builder, &now);
        let mut appender = appender_of(&recording, &run, &sealer);
        let mut second = Second::new();
        for tick in 0..7 {
            second_at(&mut second, &now, tick);
            assert_eq!(appender.append(&second, tool), Outcome::Written);
            now.wall_ns += 30 * SECOND_NS;
            now.continuous_ns += 30 * SECOND_NS;
        }

        sealer.pass(&now, &mut no_steps).unwrap();

        let mut notices = Vec::new();
        sealer.notices(|notice| notices.push(notice));
        let hours = std::fs::read_dir(path.join("2026-12-01"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| {
                file.extension()
                    .is_some_and(|extension| extension == "hour")
            })
            .collect();
        (hours, notices, sealer)
    }

    /// Run 7, in the boot of `now`.
    fn run_of(now: &ClockReading) -> Run {
        Run {
            identity: [7; 16],
            boot: now.boot,
            shared: Shared::new(),
        }
    }

    /// A sealer of `run` over `recording`, started at `now` with `builder`.
    fn sealer_started(
        recording: &Recording,
        run: &Run,
        builder: ChildBuild,
        now: &ClockReading,
    ) -> Sealer<ChildBuild> {
        Sealer::start(recording, run.clone(), builder, now, &mut no_steps).unwrap()
    }

    /// The appender of `run` over `recording`, beside `sealer`.
    fn appender_of(recording: &Recording, run: &Run, sealer: &Sealer<ChildBuild>) -> Appender {
        let mut facts = [0; FACTS_BYTES_MAX];
        let facts_length = facts_encode(&Facts::default(), &mut facts).unwrap();
        let start = AppenderStart {
            retention_offset_ns: sealer.clock().offset_ns(),
            facts: &facts[..facts_length],
        };
        Appender::new(recording, run.clone(), &start).unwrap()
    }

    fn second_at(second: &mut Second, now: &ClockReading, tick: u64) {
        second.clear();
        second.tick = Tick {
            tick,
            wall_ns: now.wall_ns,
            continuous_ns: now.continuous_ns,
            awake_ns: now.continuous_ns,
            elapsed_ns: (tick > 0).then_some(SECOND_NS),
            sources: 0,
        };
        let mut values = [0; PROCESS_READINGS];
        values[0] = 1_000_000;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 10,
                unique_id: 10,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read(values),
            attribution: Attribution::App,
        });
    }
}
