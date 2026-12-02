//! What the collector's files mode serves on its recording's state channel for its whole life
//! (docs/recording-format.md, How the app follows the recording process).

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    use std::os::unix::process::CommandExt;

    use collector::files::channel::{
        ChannelPaths, EXIT_SERVED_ELSEWHERE, PROTOCOL, RETRY, STARTING, channel_paths,
    };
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
    fn a_client_reads_that_the_process_records() {
        // Goal: whoever follows the recording learns from the process itself that it records.
        // Method: start a process on a new recording and follow its channel.
        let scratch = Scratch::new("records");
        let mut running = Running::start(&scratch.path.join("recording"));

        let state = running.follow().state_past_starting();

        assert_eq!(state.as_deref(), Some("recording"));
    }

    #[test]
    fn a_second_process_on_a_served_recording_exits_as_served_elsewhere() {
        // Goal: a process started on a recording another process serves leaves it to that
        // process, and says so by how it exits, so the app follows the one that serves.
        // Method: start a second process on a recording a first one records into, then follow
        // the first.
        let scratch = Scratch::new("served");
        let recording = scratch.path.join("recording");
        let mut first = Running::start(&recording);
        assert_eq!(
            first.follow().state_past_starting().as_deref(),
            Some("recording")
        );

        let second = timed(&recording, 1).status().unwrap();

        assert_eq!(second.code(), Some(EXIT_SERVED_ELSEWHERE));
        assert_eq!(
            first.follow().state_past_starting().as_deref(),
            Some("recording")
        );
    }

    #[test]
    fn a_recording_others_may_open_is_served_as_refused() {
        // Goal: a process refused its recording directory says why for as long as it lives,
        // whoever follows it and whenever, rather than exit with the reason.
        // Method: start a process on a recording directory of mode 755, and follow it twice.
        let scratch = Scratch::new("refused");
        let recording = scratch.path.join("recording");
        shared_directory(&recording);
        let mut running = Running::start(&recording);
        assert_eq!(
            running.follow().state_past_starting().as_deref(),
            Some("refused: the data directory is refused")
        );

        let later = running.follow().state_past_starting();

        assert_eq!(
            later.as_deref(),
            Some("refused: the data directory is refused")
        );
    }

    #[test]
    fn a_retry_once_the_recording_is_private_records() {
        // Goal: the app's Retry starts a refused recording again once the user has fixed it,
        // with no new process.
        // Method: refuse a recording of mode 755, make it 700, send a retry, and read on.
        let scratch = Scratch::new("retry");
        let recording = scratch.path.join("recording");
        shared_directory(&recording);
        let mut running = Running::start(&recording);
        let client = running.follow();
        assert_eq!(
            client.state_past_starting().as_deref(),
            Some("refused: the data directory is refused")
        );
        std::fs::set_permissions(
            &recording,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();

        client.retry();

        assert_eq!(client.state_past_starting().as_deref(), Some("recording"));
    }

    #[test]
    fn a_recording_whose_lock_another_holds_is_served_as_refused() {
        // Goal: a process meets a recording that a process it cannot see records into, such as
        // one started on another path to it, and says why it does not record.
        // Method: hold the recording's lock as a recording process does, then start a process.
        let scratch = Scratch::new("held");
        let recording = scratch.path.join("recording");
        let _held = held(&recording);
        let mut running = Running::start(&recording);

        let state = running.follow().state_past_starting();

        assert_eq!(
            state.as_deref(),
            Some("refused: another recording process holds the lock")
        );
    }

    #[test]
    fn a_full_disk_pauses_the_recording_and_room_a_minute_later_resumes_it() {
        // Goal: whoever follows the recording learns from the process that a full disk paused
        // it and that it resumed on its own once there was room.
        // Method: record on a small disk image, fill the disk, then free it, and read the states
        // the process serves at each change.
        let disk = Disk::attached("pause", "8m");
        let mut running = Running::start(&disk.mount.join("recording"));
        let client = running.follow();
        assert_eq!(client.state_past_starting().as_deref(), Some("recording"));
        let filler = disk.mount.join("filler");
        fill(&filler);

        let paused = client.state(Duration::from_secs(30));
        std::fs::remove_file(&filler).unwrap();
        let resumed = client.state(Duration::from_secs(150));

        assert_eq!(paused.as_deref(), Some("paused: the disk is full"));
        assert_eq!(resumed.as_deref(), Some("recording"));
    }

    #[test]
    fn a_full_disk_at_start_is_served_as_refused() {
        // Goal: a process that cannot make its recording for want of space says why.
        // Method: fill a small disk image, then start a process on a new recording there.
        let disk = Disk::attached("start", "2m");
        fill(&disk.mount.join("filler"));
        let mut running = Running::start(&disk.mount.join("recording"));

        let state = running.follow().state_past_starting();

        assert_eq!(state.as_deref(), Some("refused: the disk is full"));
    }

    #[test]
    fn a_process_whose_input_ends_stops_seals_its_last_file_and_removes_its_socket() {
        // Goal: the recording process ends with the app that started it however the app ends,
        // since the app holds the process's input open and the kernel closes it when the app
        // goes, and it seals its last file and leaves no socket as it stops.
        // Method: start a process told to stop when its piped input ends, wait for it to record,
        // close the input, and wait for the process to exit.
        let scratch = Scratch::new("input");
        let recording = scratch.path.join("recording");
        let mut running = Running::start_held(&recording);
        assert_eq!(
            running.follow().state_past_starting().as_deref(),
            Some("recording")
        );

        drop(running.input.take());
        let status = running.exit_within(Duration::from_secs(10));

        assert!(status.is_some_and(|status| status.success()), "{status:?}");
        assert_eq!(entries_in(&recording.join("open")), 0);
        assert!(!running.channel.socket.exists());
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
        let mut running = Running::started(&mut command, &recording);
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

    /// A recording directory at `path` that other users may open.
    fn shared_directory(path: &Path) {
        std::fs::DirBuilder::new().mode(0o755).create(path).unwrap();
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }

    /// The lock of a new recording at `path`, held as a recording process holds it while the
    /// file lives.
    fn held(path: &Path) -> std::fs::File {
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;
        unsafe extern "C" {
            fn flock(descriptor: i32, operation: i32) -> i32;
        }
        std::fs::DirBuilder::new().mode(0o700).create(path).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path.join("lock"))
            .unwrap();
        // SAFETY: `flock` takes the descriptor of the file just opened, which lives through it.
        assert_eq!(unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) }, 0);
        lock
    }

    /// A collector started by a test on a recording, killed and waited for when the test ends,
    /// whether it passed or not, so none outlives its test, and its channel's files removed.
    struct Running {
        child: Child,
        /// The input the process stops at the end of, where it was started so.
        input: Option<ChildStdin>,
        channel: ChannelPaths,
    }

    impl Running {
        fn start(recording: &Path) -> Self {
            Self::started(
                Command::new(COLLECTOR).arg("--files").arg(recording),
                recording,
            )
        }

        /// A process that stops when its input, which the test holds, ends.
        fn start_held(recording: &Path) -> Self {
            let mut command = Command::new(COLLECTOR);
            command
                .arg("--files")
                .arg(recording)
                .arg("--until-input-ends")
                .stdin(Stdio::piped());
            Self::started(&mut command, recording)
        }

        fn started(command: &mut Command, recording: &Path) -> Self {
            let channel = channel_paths(recording).unwrap();
            let mut child = command.process_group(0).spawn().unwrap();
            let input = child.stdin.take();
            Self {
                child,
                input,
                channel,
            }
        }

        /// A client of the process's channel, connected once the process serves it, within
        /// thirty seconds, which reads the protocol first.
        fn follow(&mut self) -> Client {
            let deadline = Instant::now() + Duration::from_secs(30);
            let stream = loop {
                match UnixStream::connect(&self.channel.socket) {
                    Ok(stream) => break stream,
                    Err(error) => {
                        assert!(Instant::now() < deadline, "no channel to follow: {error}");
                        assert_eq!(self.child.try_wait().unwrap(), None, "the process exited");
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            };
            let reader = stream.try_clone().unwrap();
            let (sender, lines) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(reader).lines() {
                    let Ok(line) = line else {
                        return;
                    };
                    if sender.send(line).is_err() {
                        return;
                    }
                }
            });
            let client = Client { stream, lines };
            assert_eq!(
                client.state(Duration::from_secs(30)).as_deref(),
                Some(PROTOCOL)
            );
            client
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
            for path in [&self.channel.socket, &self.channel.lock] {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => eprintln!("{} stayed: {error}", path.display()),
                }
            }
        }
    }

    /// A test's connection to a process's channel, whose lines a thread of its own reads.
    struct Client {
        stream: UnixStream,
        lines: Receiver<String>,
    }

    impl Client {
        /// The next line the process serves within `limit`, or `None` where none came, since
        /// the state did not change or the process ended.
        fn state(&self, limit: Duration) -> Option<String> {
            self.lines.recv_timeout(limit).ok()
        }

        /// The next state past the start, within thirty seconds.
        fn state_past_starting(&self) -> Option<String> {
            let state = self.state(Duration::from_secs(30));
            if state.as_deref() == Some(STARTING) {
                return self.state(Duration::from_secs(30));
            }
            state
        }

        fn retry(&self) {
            (&self.stream)
                .write_all(format!("{RETRY}\n").as_bytes())
                .unwrap();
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
