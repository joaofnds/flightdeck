//! What the collector's files mode tells the app that starts it, one line on its standard output
//! at each change (docs/recording-format.md, What the process tells the app).

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    use collector::files::told::PROTOCOL;

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_collector");

    #[test]
    fn a_process_that_records_says_so_once() {
        // Goal: the app learns from the process itself that the recording is under way.
        // Method: record two seconds and read what the process wrote on its standard output.
        let scratch = Scratch::new("records");

        let output = timed(&scratch.0.join("recording"), 2).output().unwrap();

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
        let recording = scratch.0.join("recording");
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
        let recording = scratch.0.join("recording");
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
    }

    impl Running {
        fn start(recording: &Path) -> Self {
            let mut child = Command::new(COLLECTOR)
                .arg("--files")
                .arg(recording)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = child.stdout.take().unwrap();
            let (sender, lines) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    if sender.send(line.unwrap()).is_err() {
                        return;
                    }
                }
            });
            Self { child, lines }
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
            // A collector that has exited refuses the kill, which leaves nothing to do.
            if self.child.kill().is_ok() {
                self.child.wait().unwrap();
            }
        }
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

    /// A new directory under the temporary directory, removed when dropped.
    struct Scratch(PathBuf);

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
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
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
            let image = scratch.0.join("disk.dmg");
            let mount = scratch.0.join("mount");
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
            // test's own failure is the one that shows.
            if std::thread::panicking() {
                if !detached {
                    eprintln!("the disk image at {} stayed attached", self.mount.display());
                }
                return;
            }
            assert!(detached, "{}", self.mount.display());
            assert!(self.scratch.0.exists());
        }
    }

    fn run(command: &mut Command) {
        let status = command.status().unwrap();
        assert!(status.success(), "{command:?}: {status}");
    }
}
