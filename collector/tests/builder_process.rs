//! The builder process the sealer starts for each hour file, run as the recording process runs
//! it: `recording_build` beside the test, or a program that fails.

#[cfg(test)]
#[path = "support/scratch.rs"]
mod scratch;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use super::scratch::Scratch;
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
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
    /// The share of a core of a builder that never rests, so a test waits for its work alone.
    const CPU_PPM_WHOLE: u32 = 1_000_000;
    /// 2026-12-01 at 10:58 UTC.
    const START: u64 = 1_796_122_680;

    #[test]
    fn the_builder_process_writes_the_hour_file_of_an_ended_hour() {
        // Goal: an ended hour gets its file, mode 600, from a builder process the sealer starts
        // and a later pass asks after.
        // Method: record from 10:58 to 11:01 with `recording_build` as the builder, and pass
        // until no build is under way.
        let scratch = Scratch::new("builder");
        let builder = ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            BUILD,
            CPU_PPM_WHOLE,
            DEADLINE,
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
            CPU_PPM_WHOLE,
            DEADLINE,
        )
        .unwrap();

        let (hour_files, notices, sealer) = record_and_pass_sealer(&scratch.path, builder);

        assert!(hour_files.is_empty());
        assert!(notices.is_empty(), "{notices:?}");
        assert!(sealer.builder_of_another_build());
    }

    #[test]
    fn a_builder_that_fails_leaves_no_file_and_is_reported() {
        // Goal: a failed build leaves the hour to its minute files and says so, at each of its
        // tries and where none is left.
        // Method: record as above with a builder program that exits 1.
        let scratch = Scratch::new("failing-builder");
        let builder =
            ChildBuild::new(Path::new("/usr/bin/false"), BUILD, CPU_PPM_WHOLE, DEADLINE).unwrap();

        let (hour_files, notices) = record_and_pass(&scratch.path, builder);

        assert!(hour_files.is_empty());
        assert_eq!(notices, dropped_after(ErrorKind::Other));
        let open: Vec<_> = std::fs::read_dir(scratch.path.join("recording/open"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(open.len(), 1, "{open:?}");
    }

    #[test]
    fn a_builder_past_its_deadline_is_killed_and_its_build_fails() {
        // Goal: a builder that hangs keeps the hours after it from their files no longer than
        // its deadline (docs/recording-format.md, Building one).
        // Method: record as above with a builder program that writes without end, `yes`, and a
        // deadline of a tenth of a second.
        let scratch = Scratch::new("hanging-builder");
        let builder = ChildBuild::new(
            Path::new("/usr/bin/yes"),
            BUILD,
            CPU_PPM_WHOLE,
            Duration::from_millis(100),
        )
        .unwrap();
        let started = Instant::now();

        let (hour_files, notices) = record_and_pass(&scratch.path, builder);

        let took = started.elapsed();
        assert!(hour_files.is_empty());
        assert_eq!(notices, dropped_after(ErrorKind::TimedOut));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_build_under_way_when_the_run_stops_ends_its_builder_at_once() {
        // Goal: a stop of the recording process, whether the app quit or ended, waits for no
        // build, so the process seals its last file within the app's wait and leaves no builder.
        // Method: record as above with a builder at rest, take the stop's pass while it runs,
        // and look for a process given a path in the test's directory.
        let scratch = Scratch::new("abandoned-builder");
        let (mut sealer, mut appender, now) = recorded(&scratch.path, builder_at_rest());
        sealer.pass(&now, &mut no_steps).unwrap();
        appender.end();
        assert!(runs_in(&scratch.path));
        let started = Instant::now();

        sealer.pass_last(&now, &mut no_steps).unwrap();

        let took = started.elapsed();
        assert!(!runs_in(&scratch.path));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_sealer_let_go_during_a_build_leaves_no_builder() {
        // Goal: a run that ends on an error, which takes no stop's pass, leaves no builder either.
        // Method: record as above with a builder at rest, let the sealer go while it runs,
        // and look for a process given a path in the test's directory.
        let scratch = Scratch::new("let-go-builder");
        let (mut sealer, _appender, now) = recorded(&scratch.path, builder_at_rest());
        sealer.pass(&now, &mut no_steps).unwrap();
        assert!(runs_in(&scratch.path));

        drop(sealer);

        assert!(!runs_in(&scratch.path));
    }

    #[test]
    fn a_build_started_again_reports_nothing_of_the_one_before_it() {
        // Goal: a build ended for a minute sealed into its hour can have written its report, which
        // the next build's must not be read after, or it would count as failed.
        // Method: record as above, pass and wait until the builder has exited, record a second of
        // 10:58 with the wall clock set back, and pass until the hour's second build has ended.
        let scratch = Scratch::new("builder-again");
        let builder = ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            BUILD,
            CPU_PPM_WHOLE,
            DEADLINE,
        )
        .unwrap();
        let (mut sealer, mut appender, now) = recorded(&scratch.path, builder);
        sealer.pass(&now, &mut no_steps).unwrap();
        assert!(ends_in(&scratch.path));
        let back = ClockReading {
            wall_ns: START * SECOND_NS,
            ..now
        };
        let mut second = Second::new();
        second_at(&mut second, &back, 7);
        assert_eq!(appender.append(&second, tool), Outcome::Written);
        appender.close();

        sealer.pass(&now, &mut no_steps).unwrap();
        assert!(sealer.building());
        pass_until_built(&mut sealer, &now);

        let mut notices = Vec::new();
        sealer.notices(|notice| notices.push(notice));
        assert_eq!(notices, []);
        assert_eq!(day_files(&scratch.path, "hour").len(), 1);
    }

    #[test]
    fn a_builder_whose_recording_process_is_gone_ends_without_its_file() {
        // Goal: a builder rests for minutes, so one whose recording process was killed uses no
        // more of the Mac for a file the next start has written again.
        // Method: have a shell start `recording_build` on two minutes at a share of a core so
        // small that its first rest lasts at least twenty seconds, and exit at once, and wait ten
        // seconds at most until no process named for the test's directory is left. The builder
        // gives up with a broken pipe, which tells it from one that refused to start.
        let scratch = Scratch::new("orphan-builder");
        let unused =
            ChildBuild::new(Path::new("/usr/bin/false"), BUILD, CPU_PPM_WHOLE, DEADLINE).unwrap();
        let (mut sealer, _appender, now) = recorded(&scratch.path, unused);
        sealer.pass(&now, &mut no_steps).unwrap();
        // 10:59:30, the last second of the hour.
        let newest = START + 90;
        let report = std::fs::File::create(scratch.path.join("report")).unwrap();
        let errors = std::fs::File::create(scratch.path.join("errors")).unwrap();
        let mut shell = Command::new("/bin/sh");
        shell
            .args(["-c", "\"$@\" &", "sh"])
            .arg(env!("CARGO_BIN_EXE_recording_build"))
            .args(["--period", "hour", "--cpu-ppm", "100"])
            .args(["--stamp", &newest.to_string()])
            .args(["--start", &(START / 3_600).to_string()])
            .args(["--build", &format!("{BUILD:016x}")])
            .args(["--inputs-past-bound", "0", "--output"])
            .arg(scratch.path.join("built"))
            .stdout(report)
            .stderr(errors);
        for minute in day_files(&scratch.path, "minute") {
            shell.arg("--input").arg(minute);
        }

        let started = shell.status().unwrap();
        let ended = ends_in(&scratch.path);

        assert!(started.success());
        assert!(ended);
        let printed = |name| std::fs::read_to_string(scratch.path.join(name)).unwrap();
        assert_eq!(printed("report"), "");
        assert_eq!(printed("errors"), "recording_build: broken pipe\n");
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
            CPU_PPM_WHOLE,
            DEADLINE,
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
        pass_until_built(&mut sealer, &now);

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

    /// Records from 10:58 to 11:01 into a recording in `scratch` and passes with `builder` until
    /// its build has ended, giving the hour files in its day directory and the passes' notices.
    fn record_and_pass(scratch: &Path, builder: ChildBuild) -> (Vec<PathBuf>, Vec<Notice>) {
        let (hours, notices, _) = record_and_pass_sealer(scratch, builder);
        (hours, notices)
    }

    /// As `record_and_pass`, giving the sealer too.
    fn record_and_pass_sealer(
        scratch: &Path,
        builder: ChildBuild,
    ) -> (Vec<PathBuf>, Vec<Notice>, Sealer<ChildBuild>) {
        let (mut sealer, _appender, now) = recorded(scratch, builder);

        sealer.pass(&now, &mut no_steps).unwrap();
        pass_until_built(&mut sealer, &now);

        let mut notices = Vec::new();
        sealer.notices(|notice| notices.push(notice));
        (day_files(scratch, "hour"), notices, sealer)
    }

    /// `recording_build` at a share of a core at which it rests for over twenty seconds once it has
    /// used 2 ms of CPU, longer than a test waits and no more than a failed one leaves it for.
    fn builder_at_rest() -> ChildBuild {
        ChildBuild::new(
            Path::new(env!("CARGO_BIN_EXE_recording_build")),
            BUILD,
            100,
            DEADLINE,
        )
        .unwrap()
    }

    /// Passes until the build under way has ended, and fails after a minute of one.
    fn pass_until_built(sealer: &mut Sealer<ChildBuild>, now: &ClockReading) {
        let started = Instant::now();
        while sealer.building() {
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(1));
            sealer.pass(now, &mut no_steps).unwrap();
        }
    }

    /// A recording in `scratch` of 10:58 to 11:01, with the sealer that has yet to pass over it,
    /// its appender and the clocks at its end.
    fn recorded(
        scratch: &Path,
        builder: ChildBuild,
    ) -> (Sealer<ChildBuild>, Appender, ClockReading) {
        let recording = Recording::open(&scratch.join("recording")).unwrap();
        let mut now = ClockReading {
            boot: 1,
            continuous_ns: 3_600 * SECOND_NS,
            wall_ns: START * SECOND_NS,
        };
        let run = run_of(&now);
        let sealer = sealer_started(&recording, &run, builder, &now);
        let mut appender = appender_of(&recording, &run, &sealer);
        let mut second = Second::new();
        for tick in 0..7 {
            second_at(&mut second, &now, tick);
            assert_eq!(appender.append(&second, tool), Outcome::Written);
            now.wall_ns += 30 * SECOND_NS;
            now.continuous_ns += 30 * SECOND_NS;
        }
        (sealer, appender, now)
    }

    /// What is told of 10:00 where each of its three tries failed with `error`.
    fn dropped_after(error: ErrorKind) -> [Notice; 4] {
        let (period, start) = (Period::Hour, START / 3_600);
        let failed = Notice::BuildFailed {
            period,
            start,
            error,
        };
        let dropped = Notice::BuildDropped { period, start };
        [failed, failed, failed, dropped]
    }

    /// The files of `extension` in the day directory of the recording in `scratch`.
    fn day_files(scratch: &Path, extension: &str) -> Vec<PathBuf> {
        std::fs::read_dir(scratch.join("recording/2026-12-01"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|found| found == extension))
            .collect()
    }

    /// Whether the processes started with a path in `scratch` end within ten seconds.
    fn ends_in(scratch: &Path) -> bool {
        let started = Instant::now();
        while runs_in(scratch) {
            if started.elapsed() > Duration::from_secs(10) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// Whether a process started with a path in `scratch` runs.
    fn runs_in(scratch: &Path) -> bool {
        Command::new("/usr/bin/pgrep")
            .arg("-f")
            .arg(scratch)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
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
