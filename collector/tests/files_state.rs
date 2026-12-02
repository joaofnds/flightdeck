//! What the collector's files mode tells the app that starts it, one line on its standard output
//! at each change (docs/recording-format.md, What the process tells the app).

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    use std::os::unix::process::CommandExt;

    use collector::files::told::PROTOCOL;
    use model::programs::Program;
    use recording_files::lifecycle::{
        Appender, AppenderStart, BUILD_DEADLINE, ChildBuild, Outcome, Recording, Run, Sealer,
        Shared, no_steps,
    };
    use recording_files::retention::ClockReading;
    use recording_files::second::{Second, Tick};

    const SECOND_NS: u64 = 1_000_000_000;

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_collector");

    #[test]
    fn a_process_that_records_says_so_once() {
        // Goal: the app learns from the process itself that the recording is under way.
        // Method: record two seconds and read what the process wrote on its standard output.
        let scratch = Scratch::new("records");

        let output = timed(&scratch.path.join("recording"), 2).output().unwrap();

        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nrecording\n")
        );
    }

    #[test]
    fn a_second_process_on_a_held_recording_stops_with_the_lock_s_reason() {
        // Goal: a process that cannot take the recording says why, so the app can show it.
        // Method: start a process on a recording another process is recording into.
        let scratch = Scratch::new("held");
        let recording = scratch.path.join("recording");
        let first = Running::start(&recording);
        assert_eq!(first.line_past_greeting(), Some("recording".to_owned()));

        let output = timed(&recording, 1).output().unwrap();

        assert!(!output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nstopped: another recording process holds the lock\n")
        );
    }

    #[test]
    fn a_recording_others_may_open_stops_the_process_with_the_refusal() {
        // Goal: a process refused its recording directory says why, so the app can show it.
        // Method: start a process on a recording directory of mode 755.
        let scratch = Scratch::new("refused");
        let recording = scratch.path.join("recording");
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(&recording)
            .unwrap();
        std::fs::set_permissions(
            &recording,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();

        let output = timed(&recording, 1).output().unwrap();

        assert!(!output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nstopped: the data directory is refused\n")
        );
    }

    #[test]
    fn a_full_disk_pauses_the_recording_and_room_a_minute_later_resumes_it() {
        // Goal: the app learns from the process that a full disk paused the recording and that
        // it resumed on its own once there was room.
        // Method: record on a small disk image, fill the disk, then free it, and read the lines
        // the process wrote at each change.
        let disk = Disk::attached("pause", "8m");
        let running = Running::start(&disk.mount.join("recording"));
        assert_eq!(running.line_past_greeting(), Some("recording".to_owned()));
        let filler = disk.mount.join("filler");
        fill(&filler);

        let paused = running.line(Duration::from_secs(30));
        std::fs::remove_file(&filler).unwrap();
        let resumed = running.line(Duration::from_secs(150));

        assert_eq!(paused.as_deref(), Some("paused: the disk is full"));
        assert_eq!(resumed.as_deref(), Some("recording"));
    }

    #[test]
    fn a_full_disk_at_start_stops_the_process_with_its_reason() {
        // Goal: a process that cannot make its recording for want of space says why, so the app
        // can show it.
        // Method: fill a small disk image, then start a process on a new recording there.
        let disk = Disk::attached("start", "2m");
        fill(&disk.mount.join("filler"));

        let output = timed(&disk.mount.join("recording"), 3).output().unwrap();

        assert!(!output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nstopped: the disk is full\n")
        );
    }

    #[test]
    fn a_process_whose_input_ends_stops_and_seals_its_last_file() {
        // Goal: the recording process ends with the app that started it however the app ends,
        // since the app holds the process's input open and the kernel closes it when the app
        // goes, and the process seals its last file as it stops.
        // Method: start a process told to stop when its piped input ends, wait for it to record,
        // close the input, and wait for the process to exit.
        let scratch = Scratch::new("input");
        let recording = scratch.path.join("recording");
        let mut running = Running::start_held(&recording);
        assert_eq!(running.line_past_greeting(), Some("recording".to_owned()));

        drop(running.input.take());
        let status = running.exit_within(Duration::from_secs(10));

        assert!(status.is_some_and(|status| status.success()), "{status:?}");
        assert_eq!(entries_in(&recording.join("open")), 0);
    }

    #[test]
    fn a_process_whose_input_ends_while_it_builds_leaves_no_builder() {
        // Goal: the recording process and the builder it started both end when the app's end of
        // the input closes, so an app that ends leaves no process, a build under way included.
        // Method: leave an open file of an ended hour, so the next start builds that hour, with a
        // builder that writes without end, `yes`, beside a copy of the collector; start that
        // collector in a group of its own, close its input once the builder runs, and look for
        // any process left in the group.
        let scratch = Scratch::new("input-build");
        let recording = scratch.path.join("recording");
        open_file_of_an_ended_hour(&recording);
        let collector = collector_beside_a_hanging_builder(&scratch.path);
        let mut command = Command::new(&collector);
        command
            .arg("--files")
            .arg(&recording)
            .arg("--until-input-ends")
            .stdin(Stdio::piped());
        let mut running = Running::started(&mut command);
        let group = running.child.id();
        assert!(builder_runs_in(group), "no builder started");

        drop(running.input.take());
        let status = running.exit_within(Duration::from_secs(10));
        let emptied = group_empties(group);

        assert!(status.is_some_and(|status| status.success()), "{status:?}");
        assert!(emptied, "a process of the group outlived the stop");
    }

    /// A copy of the collector in `directory` with `yes`, which writes without end, beside it
    /// under the builder's name, so every build hangs until it is killed. `yes` is linked, not
    /// copied, since macOS kills a copy of a program of its own at its start.
    fn collector_beside_a_hanging_builder(directory: &Path) -> PathBuf {
        let collector = directory.join("collector");
        std::fs::copy(COLLECTOR, &collector).unwrap();
        std::os::unix::fs::symlink("/usr/bin/yes", directory.join("recording_build")).unwrap();
        collector
    }

    /// Whether a builder runs in the process group `group` within ten seconds.
    fn builder_runs_in(group: u32) -> bool {
        group_meets(group, |commands| {
            commands
                .iter()
                .any(|command| command.ends_with("/recording_build"))
        })
    }

    /// Whether the process group `group` holds no process within ten seconds.
    fn group_empties(group: u32) -> bool {
        group_meets(group, <[String]>::is_empty)
    }

    /// Whether the commands of the processes of `group` meet `met` within ten seconds.
    fn group_meets(group: u32, met: impl Fn(&[String]) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let listed = Command::new("ps")
                .args(["-o", "comm=", "-g"])
                .arg(group.to_string())
                .output()
                .unwrap();
            let commands: Vec<String> = String::from_utf8(listed.stdout)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            if met(&commands) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// Writes, into a new recording at `path`, the open file of a run that ended without a seal
    /// in the hour before this one, an hour that has ended and has no hour file.
    fn open_file_of_an_ended_hour(path: &Path) {
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let past = ClockReading {
            boot: 1,
            continuous_ns: 3_600 * SECOND_NS,
            wall_ns: (now_s / 3_600 - 1) * 3_600 * SECOND_NS + 600 * SECOND_NS,
        };
        let recording = Recording::open(path).unwrap();
        let run = Run {
            identity: [7; 16],
            boot: past.boot,
            shared: Shared::new(),
        };
        let builder = ChildBuild::new(Path::new("/usr/bin/false"), BUILD_DEADLINE, never).unwrap();
        let sealer = Sealer::start(&recording, run.clone(), builder, &past, &mut no_steps).unwrap();
        let start = AppenderStart {
            retention_offset_ns: sealer.clock().offset_ns(),
            facts: b"Mac17,8",
        };
        let mut appender = Appender::new(&recording, run, &start).unwrap();
        let mut second = Second::new();
        for tick in 0..2 {
            second.clear();
            second.tick = Tick {
                tick,
                wall_ns: past.wall_ns + tick * SECOND_NS,
                continuous_ns: past.continuous_ns + tick * SECOND_NS,
                awake_ns: past.continuous_ns + tick * SECOND_NS,
                elapsed_ns: (tick > 0).then_some(SECOND_NS),
                sources: 0,
            };
            let outcome = appender.append(&second, |_| Program {
                executable_name: b"tool",
                app_path: None,
            });
            assert_eq!(outcome, Outcome::Written);
        }
    }

    /// A run that never stops.
    fn never() -> bool {
        false
    }

    /// The entries of the directory at `path`.
    fn entries_in(path: &Path) -> usize {
        std::fs::read_dir(path).unwrap().count()
    }

    /// A collector on `recording` for `seconds` ticks.
    fn timed(recording: &Path, seconds: u64) -> Command {
        let mut command = Command::new(COLLECTOR);
        command
            .arg("--files")
            .arg(recording)
            .arg("--seconds")
            .arg(seconds.to_string());
        command
    }

    /// A collector started by a test with its standard output read line by line, killed and
    /// waited for when the test ends, whether it passed or not, so none outlives its test.
    struct Running {
        child: Child,
        lines: Receiver<String>,
        /// The input the process stops at the end of, where it was started so.
        input: Option<ChildStdin>,
    }

    impl Running {
        fn start(recording: &Path) -> Self {
            Self::started(Command::new(COLLECTOR).arg("--files").arg(recording))
        }

        /// A process that stops when its input, which the test holds, ends.
        fn start_held(recording: &Path) -> Self {
            let mut command = Command::new(COLLECTOR);
            command
                .arg("--files")
                .arg(recording)
                .arg("--until-input-ends")
                .stdin(Stdio::piped());
            Self::started(&mut command)
        }

        fn started(command: &mut Command) -> Self {
            let mut child = command
                .process_group(0)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let input = child.stdin.take();
            let stdout = child.stdout.take().unwrap();
            let (sender, lines) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    if sender.send(line.unwrap()).is_err() {
                        return;
                    }
                }
            });
            Self {
                child,
                lines,
                input,
            }
        }

        /// How the process exited, where it did within `limit`.
        fn exit_within(&mut self, limit: Duration) -> Option<std::process::ExitStatus> {
            let deadline = Instant::now() + limit;
            while Instant::now() < deadline {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return Some(status);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            None
        }

        /// The next line the process writes within `limit`, or `None` where none came, since the
        /// process wrote none or ended.
        fn line(&self, limit: Duration) -> Option<String> {
            self.lines.recv_timeout(limit).ok()
        }

        /// The line the process writes after the line naming its protocol, which it checks.
        fn line_past_greeting(&self) -> Option<String> {
            assert_eq!(
                self.line(Duration::from_secs(30)).as_deref(),
                Some(PROTOCOL)
            );
            self.line(Duration::from_secs(30))
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            // Each collector runs in a group of its own, so a builder it started goes with it. A
            // group that is gone refuses the kill, which leaves nothing to do.
            let group = i32::try_from(self.child.id()).unwrap();
            // SAFETY: the group is the one the test started its collector in, which is not yet
            // reaped, so its id names no other group.
            unsafe { killpg(group, SIGKILL) };
            self.child.wait().unwrap();
        }
    }

    const SIGKILL: i32 = 9;

    unsafe extern "C" {
        fn killpg(group: i32, signal: i32) -> i32;
    }

    /// Writes zeros to `path` until the disk refuses more.
    fn fill(path: &Path) {
        let mut file = std::fs::File::create(path).unwrap();
        // Each size down to a byte, so no room a smaller write could take is left.
        for size in [65_536, 4_096, 512, 1] {
            let chunk = vec![0_u8; size];
            for _chunk in 0..1_024 * 1_024 {
                if let Err(error) = file.write_all(&chunk) {
                    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
                    break;
                }
            }
        }
    }

    /// A new directory under the temporary directory, removed when dropped unless `keep` says to
    /// leave it.
    struct Scratch {
        path: PathBuf,
        keep: bool,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let since = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            let path = std::env::temp_dir().join(format!(
                "collector-files-state-{label}-{}-{}",
                std::process::id(),
                since.as_nanos()
            ));
            std::fs::create_dir(&path).unwrap();
            Self { path, keep: false }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if self.keep {
                return;
            }
            // A failure to remove the directory while a failed test unwinds is reported, not
            // asserted, since a panic during the unwind would abort every test of the binary.
            let removed = std::fs::remove_dir_all(&self.path);
            if std::thread::panicking() {
                if let Err(error) = removed {
                    eprintln!("{} stayed: {error}", self.path.display());
                }
                return;
            }
            removed.unwrap();
        }
    }

    /// A small disk image attached under a scratch directory, detached and removed when
    /// dropped.
    struct Disk {
        scratch: Scratch,
        mount: PathBuf,
    }

    impl Disk {
        fn attached(label: &str, size: &str) -> Self {
            let scratch = Scratch::new(label);
            let image = scratch.path.join("disk.dmg");
            let mount = scratch.path.join("mount");
            run(Command::new("hdiutil")
                .args([
                    "create", "-quiet", "-size", size, "-fs", "HFS+", "-layout", "NONE",
                ])
                .args(["-volname", "fdstate"])
                .arg(&image));
            run(Command::new("hdiutil")
                .args([
                    "attach",
                    "-quiet",
                    "-nobrowse",
                    "-noautoopen",
                    "-mountpoint",
                ])
                .arg(&mount)
                .arg(&image));
            Self { scratch, mount }
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut detached = false;
            // A process killed a moment ago may still hold a file on the disk.
            while !detached && Instant::now() < deadline {
                detached = Command::new("hdiutil")
                    .args(["detach", "-quiet", "-force"])
                    .arg(&self.mount)
                    .status()
                    .is_ok_and(|status| status.success());
                if !detached {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            // A detach that fails while a failed test unwinds is reported, not asserted, so the
            // test's own failure is the one that shows, and the scratch directory is left, since
            // removing it would reach into the disk still mounted there.
            if std::thread::panicking() {
                if !detached {
                    eprintln!("the disk image at {} stayed attached", self.mount.display());
                    self.scratch.keep = true;
                }
                return;
            }
            assert!(detached, "{}", self.mount.display());
            assert!(self.scratch.path.exists());
        }
    }

    fn run(command: &mut Command) {
        let status = command.status().unwrap();
        assert!(status.success(), "{command:?}: {status}");
    }
}
