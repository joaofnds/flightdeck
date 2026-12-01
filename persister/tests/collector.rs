//! Tests of the collector binary, run as a process of its own beside the persister it starts.
//! They live in the persister's package, since cargo builds a package's own binaries for its
//! tests and the collector starts the persister from its own directory.

#[cfg(test)]
mod saved_windows;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::ffi::{CString, c_char, c_int};
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Output};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use collector::recording::STOP_LIMIT_SECONDS;
    use collector::ring::{Found, Place, Reader};

    /// How often a test looks again at a collector it waits for.
    const POLL_INTERVAL: Duration = Duration::from_millis(10);
    /// How long a test waits for a collector's second publication. The collector promises no
    /// limit on its start, which full-syncs the recording's metadata and so waits on every other
    /// process writing to the disk, and its longest measured wait for this was 10 seconds.
    const PUBLICATION_LIMIT: Duration = Duration::from_secs(120);
    /// What a test waits past the collector's stop limit, for the alarm that ends it there.
    const STOP_ALARM_MARGIN_SECONDS: u32 = 30;
    /// How long a test waits for a binary another cargo build is replacing to be back.
    const REPLACE_LIMIT: Duration = Duration::from_secs(10);

    unsafe extern "C" {
        fn shm_unlink(name: *const c_char) -> c_int;
        fn kill(pid: c_int, signal: c_int) -> c_int;
    }

    /// A ring name only one test uses, and a directory of its own holding the copies of the
    /// collector and the persister it runs, so another process's cargo build cannot replace
    /// them under it, and the collector's output. Its lock file, ring and directories are
    /// removed when the test ends, since a shared-memory object outlives the process that
    /// made it.
    struct TestRing {
        name: String,
        place: Place,
        recording: PathBuf,
        directory: PathBuf,
    }

    impl TestRing {
        fn new(test: &str) -> Self {
            let name = format!("fdc{}{test}", std::process::id());
            let recording =
                std::env::temp_dir().join(format!("fdc-recording-{}{test}", std::process::id()));
            assert!(!recording.exists());
            let directory =
                std::env::temp_dir().join(format!("fdc-test-{}{test}", std::process::id()));

            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            let place = Place::in_directory(&directory.join("ring"), &name).unwrap();
            copy_executable(built_collector_executable(), &directory.join("collector"));
            copy_executable(
                &built_collector_executable().with_file_name("recorder"),
                &directory.join("recorder"),
            );
            copy_executable(
                Path::new(env!("CARGO_BIN_EXE_persister")),
                &directory.join("persister"),
            );

            Self {
                name,
                place,
                recording,
                directory,
            }
        }

        /// The collector this test runs, which starts the persister copied beside it.
        fn collector_executable(&self) -> PathBuf {
            self.directory.join("collector")
        }

        /// The directory of the ring's lock file, inside the test's own directory.
        fn ring_directory(&self) -> &Path {
            self.place.lock_path.parent().unwrap()
        }
    }

    impl Drop for TestRing {
        fn drop(&mut self) {
            if !workers_stopped(&self.recording) {
                eprintln!(
                    "Owned fixture retained with live workers: {}",
                    self.recording.display()
                );
                assert!(
                    std::thread::panicking(),
                    "owned workers survived fixture cleanup"
                );
                return;
            }
            // The lock file names the ring, as the writer recorded it, so a change to how rings
            // are named cannot leave one behind unseen.
            match fs::read(&self.place.lock_path) {
                Ok(name) if !name.is_empty() => {
                    let ring = CString::new(name).unwrap();
                    assert_eq!(0, unsafe { shm_unlink(ring.as_ptr()) }, "unlink {ring:?}");
                }
                Ok(_) => {}
                Err(error) => assert_eq!(std::io::ErrorKind::NotFound, error.kind()),
            }
            // The lock file is in the ring directory, inside the test's own.
            fs::remove_dir_all(&self.directory).unwrap();
            if self.recording.exists() {
                fs::remove_dir_all(&self.recording).unwrap();
            }
        }
    }

    /// The collector binary, built by cargo into the directory of the persister this package's
    /// tests run, once for all of them in this process.
    fn built_collector_executable() -> &'static Path {
        static BUILT: OnceLock<PathBuf> = OnceLock::new();
        BUILT.get_or_init(|| {
            let persister = Path::new(env!("CARGO_BIN_EXE_persister"));
            let profile_directory = persister.parent().unwrap();
            let target_directory = profile_directory.parent().unwrap();
            // Cargo writes the dev and test profiles into debug, the release and bench profiles
            // into release, and any other profile into a directory of its name.
            let profile = match profile_directory.file_name().unwrap().to_str().unwrap() {
                "debug" => "dev",
                other => other,
            };

            let built = Command::new(env!("CARGO"))
                .args(["build", "--locked"])
                .args([
                    "--package",
                    "collector",
                    "--package",
                    "persister",
                    "--bin",
                    "collector",
                    "--bin",
                    "recorder",
                    "--bin",
                    "persister",
                ])
                .args(["--profile", profile])
                .arg("--target-dir")
                .arg(target_directory)
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output()
                .unwrap();

            assert!(
                built.status.success(),
                "{}",
                String::from_utf8_lossy(&built.stderr)
            );
            profile_directory.join("collector")
        })
    }

    /// Copies the executable at `source` to `target`. A cargo build in any process replaces
    /// each binary it builds, even one already up to date, by removing it and linking it again,
    /// so the copy waits out the moment `source` is missing.
    fn copy_executable(source: &Path, target: &Path) {
        let copied = wait_until(REPLACE_LIMIT, || match fs::copy(source, target) {
            Ok(bytes) => {
                assert!(bytes > 0, "{source:?}");
                true
            }
            Err(error) => {
                assert_eq!(std::io::ErrorKind::NotFound, error.kind(), "{source:?}");
                false
            }
        });

        assert!(copied, "{source:?} stayed missing for {REPLACE_LIMIT:?}");
    }

    fn stdout(output: &Output) -> &str {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::str::from_utf8(&output.stdout).unwrap()
    }

    /// A collector running until the test stops it. Its output goes to files rather than
    /// pipes, since the persister it starts shares them and may outlive it, which would hold a
    /// pipe open past any limit the test sets.
    struct RunningCollector {
        child: Option<Child>,
        stdout: PathBuf,
        stderr: PathBuf,
        recording: PathBuf,
    }

    impl RunningCollector {
        fn start(ring: &TestRing) -> Self {
            Self::start_command(
                ring,
                Command::new(ring.collector_executable())
                    .arg("--ring")
                    .arg(&ring.name)
                    .arg("--ring-directory")
                    .arg(ring.ring_directory())
                    .arg("--recording")
                    .arg(&ring.recording),
            )
        }

        fn start_command(ring: &TestRing, command: &mut Command) -> Self {
            let stdout = ring.directory.join("stdout");
            let stderr = ring.directory.join("stderr");

            let child = command
                .stdout(fs::File::create_new(&stdout).unwrap())
                .stderr(fs::File::create_new(&stderr).unwrap())
                .process_group(0)
                .spawn()
                .unwrap();

            Self {
                child: Some(child),
                stdout,
                stderr,
                recording: ring.recording.clone(),
            }
        }

        fn interrupt_group(&self) {
            const SIGINT: c_int = 2;
            let pid = i32::try_from(self.child.as_ref().unwrap().id()).unwrap();
            assert_eq!(0, unsafe { kill(-pid, SIGINT) });
        }

        /// Sends SIGTERM to the collector and to each child it started, as macOS does to every
        /// process at logout or shutdown.
        fn terminate_with_children(&self) {
            const SIGTERM: c_int = 15;
            let pid = self.child.as_ref().unwrap().id();
            let mut children = String::new();
            // The controller starts the persister a step after it first finds the collector
            // working, which a collector's own publications do not wait for.
            let started = wait_until(PUBLICATION_LIMIT, || {
                let listed = Command::new("/usr/bin/pgrep")
                    .args(["-P", &pid.to_string()])
                    .output()
                    .unwrap();
                children = String::from_utf8(listed.stdout).unwrap();
                children.lines().count() == 2
            });
            assert!(started, "{children}");

            for child in children.lines() {
                assert_eq!(0, unsafe { kill(child.parse().unwrap(), SIGTERM) });
            }
            assert_eq!(0, unsafe { kill(i32::try_from(pid).unwrap(), SIGTERM) });
        }

        /// Waits for the collector to exit, for its stop limit and the alarm's margin. Its drain
        /// waits on the disk, and so on every other process writing to it, so a shorter wait
        /// fails a collector that keeps its limit.
        fn finish(&mut self) -> Output {
            let limit =
                Duration::from_secs(u64::from(STOP_LIMIT_SECONDS + STOP_ALARM_MARGIN_SECONDS));

            let exited = wait_until(limit, || {
                self.child.as_mut().unwrap().try_wait().unwrap().is_some()
            });

            assert!(
                exited,
                "collector outlived its stop limit, {limit:?} with its margin"
            );
            Output {
                status: self.child.take().unwrap().wait().unwrap(),
                stdout: fs::read(&self.stdout).unwrap(),
                stderr: fs::read(&self.stderr).unwrap(),
            }
        }
    }

    impl Drop for RunningCollector {
        fn drop(&mut self) {
            if self.recording.join("recorder.control").exists() {
                match collector::recording::control::Control::open_writable(&self.recording) {
                    Ok(control) => control.request_stop().unwrap(),
                    Err(error) => eprintln!("Owned fixture stop mapping refused: {error}"),
                }
            }
            let stopped = wait_until(Duration::from_secs(30), || {
                let controller = self
                    .child
                    .as_mut()
                    .is_none_or(|child| child.try_wait().unwrap().is_some());
                controller && workers_stopped(&self.recording)
            });
            if !stopped {
                eprintln!(
                    "Owned fixture exceeded bounded stop: {}",
                    self.recording.display()
                );
            }
            if let Some(mut child) = self.child.take() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                    assert!(wait_until(Duration::from_secs(10), || child
                        .try_wait()
                        .unwrap()
                        .is_some()));
                }
            }
        }
    }

    fn workers_stopped(root: &Path) -> bool {
        ["collector.lock", "persister.lock"]
            .iter()
            .all(|name| !collector::recording::private::FileLock::held(&root.join(name)).unwrap())
    }

    fn wait_for_publications(ring: &TestRing) {
        let published = wait_until(
            PUBLICATION_LIMIT,
            || match collector::ring::RingReader::open(&ring.place.lock_path) {
                Ok(reader) => reader.publication_newest().unwrap() >= 2,
                Err(error) => {
                    assert_eq!(std::io::ErrorKind::NotFound, error.kind());
                    false
                }
            },
        );

        assert!(
            published,
            "collector did not publish its first scheduled tick in {PUBLICATION_LIMIT:?}"
        );
    }

    /// Polls `ready` every `POLL_INTERVAL` until it holds or `limit` has passed, and tells
    /// whether it held.
    fn wait_until(limit: Duration, mut ready: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        let attempts = limit.as_millis().div_ceil(POLL_INTERVAL.as_millis()) + 1;
        for _attempt in 0..attempts {
            if ready() {
                return true;
            }
            if start.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        false
    }

    fn committed_range(root: &Path) -> std::ops::Range<u64> {
        let registry = collector::recording::Registry::read(root).unwrap();
        let run = registry.runs[0].identity;
        let mut saved = crate::saved_windows::saved_manifests(root, &run);
        assert_eq!(saved.len(), 1);
        let manifest = saved.swap_remove(0);
        manifest.publication_first..manifest.publication_end
    }

    /// What the test read of one publication.
    #[derive(Debug)]
    struct Published {
        publication: u64,
        tick: u64,
        processes: usize,
        coalitions: usize,
    }

    /// The line "whole run, ticks F-L: ..., N slips" of the collector's summary `out`.
    fn assert_stopped(root: &Path) {
        let control = collector::recording::control::Control::open(root).unwrap();
        for role in [
            collector::recording::control::Role::Controller,
            collector::recording::control::Role::Collector,
            collector::recording::control::Role::Persister,
        ] {
            let health = control.read(role).unwrap();
            assert_eq!(health.state, collector::recording::control::State::Stopped);
            assert!(!health.alive().unwrap());
        }
        assert!(
            control
                .read(collector::recording::control::Role::Persister)
                .unwrap()
                .publication
                > 0
        );
    }

    fn whole_run(out: &str) -> &str {
        out.lines()
            .find(|line| line.starts_with("whole run, ticks "))
            .unwrap()
    }

    /// The last tick of the run the collector's summary `out` reports.
    fn last_tick(out: &str) -> u64 {
        let span = whole_run(out).trim_start_matches("whole run, ticks ");
        let (_, rest) = span.split_once('-').unwrap();
        let (last, _) = rest.split_once(':').unwrap();
        last.parse().unwrap()
    }

    /// The ticks the run the collector's summary `out` reports slipped, and so never ran.
    fn slips(out: &str) -> u64 {
        let line = whole_run(out).trim_end_matches(" slips");
        let (_, count) = line.rsplit_once(' ').unwrap();
        count.parse().unwrap()
    }

    /// Every publication the ring of `place` holds, read until the reader finds none, at most
    /// `count_max` of them, with none missed.
    fn read_all(place: &Place, count_max: u64) -> Vec<Published> {
        let mut reader = Reader::open(&place.lock_path).unwrap();
        let mut found = Vec::new();
        for _ in 0..count_max {
            match reader.read().unwrap() {
                Found::Publication { publication, tick } => found.push(Published {
                    publication,
                    tick,
                    processes: reader.tick().processes.len(),
                    coalitions: reader.tick().coalitions.len(),
                }),
                Found::Missed { first, end } => panic!("missed publications {first}..{end}"),
                Found::Nothing => break,
            }
        }
        found
    }

    #[test]
    fn publishes_each_tick_to_the_ring() {
        // Goal: the collector hands each tick it runs to the ring, the warm-up tick 0
        // included and every tick it did not slip, with the processes and coalitions it read,
        // and numbers the publications without a gap whatever ticks the run slipped.
        // Method: run the collector for two seconds under a ring name of this test's own, then
        // read every publication of the ring it left, in this process.
        let ring = TestRing::new("ticks");
        let mut collected = RunningCollector::start_command(
            &ring,
            Command::new(ring.collector_executable())
                .args(["--seconds", "2", "--ring", &ring.name])
                .arg("--ring-directory")
                .arg(ring.ring_directory())
                .arg("--recording")
                .arg(&ring.recording),
        );
        let collected = collected.finish();
        let last_tick = last_tick(stdout(&collected));
        let slips = slips(stdout(&collected));

        let found = read_all(&ring.place, last_tick + 2);

        let numbers: Vec<u64> = found
            .iter()
            .map(|published| published.publication)
            .collect();
        let ticks: Vec<u64> = found.iter().map(|published| published.tick).collect();
        assert_eq!(
            (1..=u64::try_from(found.len()).unwrap()).collect::<Vec<u64>>(),
            numbers
        );
        // The summary's slips count a tick that slipped after the run's last one too, which a
        // slow last tick leaves, so the ticks missing up to the last are at most the slips.
        assert!(
            u64::try_from(found.len()).unwrap() + slips > last_tick,
            "{ticks:?} with {slips} slips"
        );
        assert_eq!(Some(&0), ticks.first());
        assert_eq!(Some(&last_tick), ticks.last());
        assert!(
            ticks.is_sorted_by(|earlier, later| earlier < later),
            "{ticks:?}"
        );
        assert!(
            found.iter().all(|published| published.processes > 0),
            "{found:?}"
        );
        assert!(
            found.iter().all(|published| published.coalitions > 0),
            "{found:?}"
        );
        assert_stopped(&ring.recording);
        assert_eq!(1..last_tick + 2, committed_range(&ring.recording));
    }

    #[test]
    fn launches_its_real_sibling_when_invoked_through_a_symlink() {
        // Goal: an invocation directory cannot substitute a different persistence executable.
        // Method: place a failing sibling beside a collector symlink and inspect the seal.
        let ring = TestRing::new("symlink");
        // Inside the fixture's directory, so the fixture's cleanup removes it.
        let launch = ring.directory.join("launch");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&launch)
            .unwrap();
        let collector = launch.join("collector");
        symlink(ring.collector_executable(), &collector).unwrap();
        symlink("/usr/bin/false", launch.join("persister")).unwrap();

        let mut running = RunningCollector::start_command(
            &ring,
            Command::new(collector)
                .args(["--seconds", "1", "--ring", &ring.name])
                .arg("--ring-directory")
                .arg(ring.ring_directory())
                .arg("--recording")
                .arg(&ring.recording),
        );
        let output = running.finish();

        assert!(output.status.success(), "{output:?}");
        assert_stopped(&ring.recording);
        let reader = collector::ring::RingReader::open(&ring.place.lock_path).unwrap();
        assert_eq!(
            reader.publication_first()..reader.publication_newest().unwrap() + 1,
            committed_range(&ring.recording)
        );
    }

    #[test]
    fn drains_its_partial_recording_when_its_process_group_is_interrupted() {
        // Goal: an ordinary terminal stop seals the tail instead of killing both processes.
        // Method: interrupt a real collector's group after publications, then inspect disk.
        let ring = TestRing::new("interrupt");
        let mut collector = RunningCollector::start(&ring);
        wait_for_publications(&ring);

        collector.interrupt_group();
        let output = collector.finish();

        assert!(output.status.success(), "{output:?}");
        let reader = collector::ring::RingReader::open(&ring.place.lock_path).unwrap();
        assert!(reader.completed());
        assert_eq!(
            reader.publication_first()..reader.publication_newest().unwrap() + 1,
            committed_range(&ring.recording)
        );
        assert_stopped(&ring.recording);
        assert!(!stdout(&output).contains("persister failed during drain"));
    }

    #[test]
    fn drains_its_partial_recording_when_every_process_is_terminated() {
        // Goal: the tail is sealed when macOS terminates every process at logout or shutdown,
        // which the persister outside the collector's group meets too.
        // Method: terminate a real collector and its persister after publications, then inspect
        // disk.
        let ring = TestRing::new("terminate");
        let mut collector = RunningCollector::start(&ring);
        wait_for_publications(&ring);

        collector.terminate_with_children();
        let output = collector.finish();

        assert!(output.status.success(), "{output:?}");
        assert_stopped(&ring.recording);
        assert!(
            !stdout(&output).contains("persister failed during drain"),
            "{output:?}"
        );
        let reader = collector::ring::RingReader::open(&ring.place.lock_path).unwrap();
        assert!(reader.completed());
        assert_eq!(
            reader.publication_first()..reader.publication_newest().unwrap() + 1,
            committed_range(&ring.recording)
        );
    }
}
