//! The builder process the sealer starts for each seal and each hour file, run as the recording
//! process runs it: `recording_build` beside the test, or a program that fails.

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use model::programs::Program;
    use recording_files::build_process::Sealed;
    use recording_files::lifecycle::{
        Appender, AppenderStart, Build, BuildRequest, ChildBuild, Notice, Outcome, Recording, Run,
        SEAL_DEADLINE, SealRequest, Sealer, Shared, no_steps,
    };
    use recording_files::period::{LeftOut, Period, PeriodFile};
    use recording_files::retention::ClockReading;
    use recording_files::second::{
        Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, Usage,
    };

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
        let scratch = scratch("builder");
        let builder = recording_build(never);

        let (hour_files, notices) = record_and_pass(&scratch, builder);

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
    fn a_builder_that_fails_leaves_no_file_and_is_reported() {
        // Goal: a failed build leaves the hour to its minute files and says so.
        // Method: record as above with a builder program that exits 1.
        let scratch = scratch("failing-builder");
        let builder = builds_by(ChildBuild::new(
            Path::new("/usr/bin/false"),
            DEADLINE,
            never,
        ));

        let (hour_files, notices) = record_and_pass(&scratch, builder);

        assert!(hour_files.is_empty());
        assert!(matches!(
            notices[..],
            [Notice::BuildFailed {
                period: Period::Hour,
                ..
            }]
        ));
        let open: Vec<_> = std::fs::read_dir(scratch.join("recording/open"))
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
        let scratch = scratch("hanging-builder");
        let builder = builds_by(ChildBuild::new(
            Path::new("/usr/bin/yes"),
            Duration::from_millis(500),
            never,
        ));
        let started = Instant::now();

        let (hour_files, notices) = record_and_pass(&scratch, builder);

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
        let scratch = scratch("abandoned-builder");
        let builder = builds_by(ChildBuild::new(
            Path::new("/usr/bin/yes"),
            DEADLINE,
            stopped,
        ));
        let started = Instant::now();
        let stopping = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            STOPPED.store(true, std::sync::atomic::Ordering::Relaxed);
        });

        let (hour_files, notices) = record_and_pass(&scratch, builder);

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

    #[test]
    fn the_builder_process_seals_each_minute_beside_its_open_file() {
        // Goal: the recording process seals no minute itself: the builder process writes each
        // minute file the sealer renames into its day, and the open files are deleted after.
        // Method: record from 10:58 to 11:01 with `recording_build` as the builder, pass, and
        // list the day directory and `open/`.
        let scratch = scratch("builder-seals");
        let builder = recording_build(never);

        record_and_pass(&scratch, builder);

        let day = names_in(&scratch.join("recording/2026-12-01"));
        let minutes = day
            .iter()
            .filter(|name| extension(name) == "minute")
            .count();
        assert_eq!(minutes, 3, "{day:?}");
        let open = names_in(&scratch.join("recording/open"));
        assert_eq!(open.len(), 1, "{open:?}");
        assert!(extension(&open[0]) == "open", "{open:?}");
    }

    #[test]
    fn a_seal_runs_after_the_run_stops() {
        // Goal: a stop ends any build under way and starts none, but still seals the run's last
        // file, so a quit loses no minute (docs/recording-format.md, How the app runs the
        // recording process).
        // Method: record as above with a builder whose run has stopped, and pass.
        let scratch = scratch("stopped-seals");
        let builder = recording_build(always);

        let (hour_files, notices) = record_and_pass(&scratch, builder);

        let day = names_in(&scratch.join("recording/2026-12-01"));
        let minutes = day
            .iter()
            .filter(|name| extension(name) == "minute")
            .count();
        assert_eq!(minutes, 3, "{day:?}");
        assert!(hour_files.is_empty());
        assert!(matches!(
            notices[..],
            [Notice::BuildFailed {
                error: std::io::ErrorKind::Interrupted,
                ..
            }]
        ));
    }

    #[test]
    fn a_seal_whose_builder_fails_leaves_the_open_file_and_no_temporary() {
        // Goal: a seal the builder process cannot finish keeps every second for the next try
        // (docs/recording-format.md, Sealing).
        // Method: record as above with a builder program that exits 1, pass, and list `open/`.
        let scratch = scratch("failing-seal");
        let builder = ChildBuild::new(Path::new("/usr/bin/false"), DEADLINE, never).unwrap();

        let (_, notices) = record_and_pass(&scratch, builder);

        let open = names_in(&scratch.join("recording/open"));
        assert_eq!(open.len(), 4, "{open:?}");
        assert!(
            open.iter().all(|name| extension(name) == "open"),
            "{open:?}"
        );
        let failed = notices
            .iter()
            .filter(|notice| matches!(notice, Notice::SealFailed { .. }))
            .count();
        assert_eq!(failed, 3, "{notices:?}");
    }

    #[test]
    fn a_seal_past_its_deadline_is_killed_and_its_open_file_kept() {
        // Goal: a builder that hangs holds a seal no longer than the seal's deadline, which a
        // quit's wait allows, and its minute is kept for the next try.
        // Method: record as above with a builder program that writes without end, `yes`, and
        // time the pass.
        let scratch = scratch("hanging-seal");
        let builder = ChildBuild::new(Path::new("/usr/bin/yes"), DEADLINE, never).unwrap();
        let started = Instant::now();

        let (_, notices) = record_and_pass(&scratch, builder);

        let took = started.elapsed();
        assert!(matches!(
            notices[..],
            [
                Notice::SealFailed {
                    error: std::io::ErrorKind::TimedOut,
                    ..
                },
                ..
            ]
        ));
        let open = names_in(&scratch.join("recording/open"));
        assert!(
            open.iter().all(|name| extension(name) == "open"),
            "{open:?}"
        );
        let seals = u32::try_from(notices.len()).unwrap();
        assert!(took >= SEAL_DEADLINE, "{took:?}");
        assert!(took < SEAL_DEADLINE * (seals + 1), "{took:?}");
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

    /// A run that has stopped.
    fn always() -> bool {
        true
    }

    /// `recording_build` beside the test, as the recording process runs it.
    fn recording_build(stopped: fn() -> bool) -> ChildBuild {
        ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            DEADLINE,
            stopped,
        )
        .unwrap()
    }

    /// A builder whose builds `builds` makes and whose seals `recording_build` makes, so a test
    /// of a failing build program still has its minutes sealed.
    struct BuildsBy {
        builds: ChildBuild,
        seals: ChildBuild,
    }

    fn builds_by(builds: std::io::Result<ChildBuild>) -> BuildsBy {
        BuildsBy {
            builds: builds.unwrap(),
            seals: recording_build(never),
        }
    }

    impl Build for BuildsBy {
        fn build(
            &mut self,
            recording: &Path,
            request: &BuildRequest<'_>,
        ) -> std::io::Result<LeftOut> {
            self.builds.build(recording, request)
        }

        fn seal(&mut self, recording: &Path, request: &SealRequest<'_>) -> std::io::Result<Sealed> {
            self.seals.seal(recording, request)
        }
    }

    /// The part of `name` after its last dot.
    fn extension(name: &str) -> &str {
        name.rsplit('.').next().unwrap_or_default()
    }

    /// The names in `directory`, sorted.
    fn names_in(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_builder_process_reports_what_it_left_out() {
        // Goal: what a builder process leaves out reaches the recording process, which reports
        // it, rather than a count it made up (docs/recording-format.md, Building one).
        // Method: from 10:30, set the wall clock back a second at each of 122 ticks, so each
        // opens a minute file of its own, two past the build's bound, and pass until the hour
        // has its file.
        let scratch = scratch("builder-left-out");
        let path = scratch.join("recording");
        let recording = Recording::open(&path).unwrap();
        let mut now = ClockReading {
            boot: 1,
            continuous_ns: 3_600 * SECOND_NS,
            wall_ns: (START - 28 * 60) * SECOND_NS,
        };
        let builder = recording_build(never);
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
    fn record_and_pass(scratch: &Path, builder: impl Build) -> (Vec<PathBuf>, Vec<Notice>) {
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
        let day = path.join("2026-12-01");
        if !day.exists() {
            return (Vec::new(), notices);
        }
        let hours = std::fs::read_dir(day)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| {
                file.extension()
                    .is_some_and(|extension| extension == "hour")
            })
            .collect();
        (hours, notices)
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
    fn sealer_started<Builder: Build>(
        recording: &Recording,
        run: &Run,
        builder: Builder,
        now: &ClockReading,
    ) -> Sealer<Builder> {
        Sealer::start(recording, run.clone(), builder, now, &mut no_steps).unwrap()
    }

    /// The appender of `run` over `recording`, beside `sealer`.
    fn appender_of<Builder: Build>(
        recording: &Recording,
        run: &Run,
        sealer: &Sealer<Builder>,
    ) -> Appender {
        let start = AppenderStart {
            retention_offset_ns: sealer.clock().offset_ns(),
            facts: b"Mac17,8",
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

    /// A new directory under the temporary directory, named for this test, removed when
    /// dropped, whether the test passed or not.
    struct Scratch(PathBuf);

    impl std::ops::Deref for Scratch {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // A directory a failed test left half written is still removed; a failure to remove
            // it while that test unwinds is not asserted, so its own failure shows.
            let removed = std::fs::remove_dir_all(&self.0);
            if !std::thread::panicking() {
                removed.unwrap();
            }
        }
    }

    fn scratch(label: &str) -> Scratch {
        let path =
            std::env::temp_dir().join(format!("recording-files-{label}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Scratch(path)
    }
}
