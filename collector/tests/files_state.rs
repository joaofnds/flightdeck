//! What the collector's files mode tells the app that starts it, one line on its standard output
//! at each change (docs/recording-format.md, What the process tells the app).

#[cfg(test)]
#[path = "support/builds.rs"]
mod builds;
#[cfg(test)]
#[path = "support/open_seconds.rs"]
mod open_seconds;
#[cfg(test)]
#[path = "support/scratch.rs"]
mod scratch;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::path::Path;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    use std::os::unix::process::CommandExt;

    use collector::files::told::{Cores, PROGRESS_ENV, PROTOCOL, Progress, Readings, Reason};
    use recording_files::full_disk::{Disk, fill, free};
    use recording_files::lifecycle::Recording;
    use recording_files::parts::Parts;

    use super::builds::{collector_beside_builder, open_file_of_an_ended_hour};
    use super::scratch::Scratch;

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_collector");

    #[test]
    fn a_process_that_records_says_so_once() {
        // Goal: the app learns from the process itself that the recording is under way.
        // Method: record two seconds and read what the process wrote on its standard output.
        let scratch = Scratch::new("files-state-records");
        let recording = scratch.path.join("recording");

        let output = timed(&recording, 2).output().unwrap();

        assert!(output.status.success());
        assert!(recording.join("events").is_dir());
        assert!(!recording.join("events/pending").exists());
        assert!(!recording.join("events/event-buffer").exists());
        assert!(!recording.join("trial-events").exists());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nrecording\n")
        );
    }

    #[cfg(feature = "incident-probe")]
    #[test]
    fn the_event_trial_seals_only_samples_and_publishes_each_sweep() {
        // Run the real CLI and read both sides after shutdown, including quiet groups.
        use recording_files::minute::MinuteFile;
        use recording_files::open_file::{DecodedFile, OpenFileReader};
        use std::fs::{File, read_dir};

        let scratch = Scratch::new("trial-event-writer");
        let recording = scratch.path.join("files");
        let output = timed(&recording, 2).arg("--trial-events").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );

        let mut decoded = DecodedFile::new();
        let mut samples = Vec::new();
        for day in read_dir(&recording).unwrap() {
            let path = day.unwrap().path();
            if !path.is_dir() {
                continue;
            }
            for entry in read_dir(path).unwrap() {
                let part = entry.unwrap().path();
                if part.extension().is_some_and(|ext| ext == "minute") {
                    let file = File::open(part).unwrap();
                    let mut minute = MinuteFile::read(&file).unwrap();
                    minute.decode_whole(&file, &mut decoded).unwrap();
                    assert!(decoded.events.is_empty());
                    samples.extend(decoded.tables.ticks.iter().map(|tick| tick.tick));
                }
            }
        }
        // Shutdown seals the last part only. Crossing a wall minute can
        // leave earlier samples in the backlog until the next startup.
        let last_sealed = samples.iter().copied().max().expect("sealed final sample");
        for (name, _, _) in super::open_seconds::open_names(&recording) {
            let file = File::open(recording.join("open").join(name)).unwrap();
            let read = OpenFileReader::new().read(&file, &mut decoded);
            assert!(read.header && !read.stopped_early);
            assert_eq!(read.unreadable, None);
            assert_eq!(read.whole_length, file.metadata().unwrap().len());
            assert!(decoded.events.is_empty());
            assert!(!decoded.tables.ticks.is_empty());
            for tick in &decoded.tables.ticks {
                assert!(tick.tick < last_sealed);
                samples.push(tick.tick);
            }
        }
        let mut groups = Vec::new();
        for group in read_dir(recording.join("trial-events")).unwrap() {
            let name = group.unwrap().file_name().into_string().unwrap();
            let prefix = name.rsplit_once('.').unwrap().0;
            let tick = prefix
                .rsplit_once('.')
                .unwrap()
                .1
                .rsplit('+')
                .next()
                .unwrap();
            groups.push(tick.parse::<u64>().unwrap());
        }
        samples.sort_unstable();
        groups.sort_unstable();
        assert!(last_sealed >= 2);
        assert_eq!(groups, samples);
        assert!(!recording.join("event-buffer").exists());
    }

    #[test]
    fn progress_distinguishes_sampling_appending_and_the_final_flush() {
        // Goal: a supervisor can tell which work is still in flight after a good tick.
        // Method: request progress for two writes, then inspect the final checkpoint and seal.
        let scratch = Scratch::new("files-progress");

        let recording = scratch.path.join("recording");
        let mut running = Running::started(progress_command(&recording).arg("--until-input-ends"));
        let first = running.until_progress(Reason::Recording, 30);
        let writing = running.until_progress(Reason::Writing, 30);
        let second = running.until_progress(Reason::Recording, 30);
        drop(running.input.take());
        let last = running.last_progress();

        assert!(first.appended > 0);
        assert!(writing.sampled > first.sampled);
        assert_eq!(writing.appended, first.appended);
        assert_eq!(second.appended, writing.sampled);
        assert!(last.appended >= second.appended);
        assert_eq!(last.durable, last.appended);
        assert_eq!(last.sealed, last.appended);
        // Crossing a wall minute can leave the earlier part in the seal backlog.
        let open = super::open_seconds::open_names(&recording);
        if open.is_empty() {
            assert_eq!(last.backlog_ns, 0);
        }
    }

    #[test]
    fn each_written_second_tells_the_app_what_it_read() {
        // Goal: an app that shows the newest second hears its readings as it is written.
        // Method: record with progress asked for until a second has rates, and read this Mac's
        // memory and processor from what the process told of it.
        use recording_files::lines::Line;
        let scratch = Scratch::new("files-readings");
        let recording = scratch.path.join("recording");
        let mut running = Running::started(progress_command(&recording).arg("--until-input-ends"));

        let (read, mut told) = running.until_rates();
        drop(running.input.take());
        told.extend(running.lines.iter());

        let status = running.exit_within(Duration::from_secs(10)).unwrap();
        assert!(status.success());
        let told = || told.iter().map(String::as_str);
        let last = told().filter_map(Readings::parse).next_back().unwrap();
        let appended = told().filter_map(Progress::parse).next_back().unwrap();
        assert_eq!(last.tick, appended.appended);
        assert!(read.value(Line::MemoryTotal).unwrap() > 0.0);
        assert!(read.value(Line::LogicalCpus).unwrap() >= 1.0);
        assert!(read.value(Line::CpuBusySum).unwrap() > 0.0);
        let cores = told()
            .filter_map(Cores::parse)
            .find(|cores| cores.tick == read.tick)
            .unwrap();
        let count = read.value(Line::LogicalCpus);
        assert_eq!(
            count,
            u32::try_from(cores.busy_percents().len())
                .ok()
                .map(f64::from)
        );
        assert!(cores.busy_percents().iter().all(Option::is_some));
    }

    #[test]
    fn refusing_a_corrupt_period_reports_cleanup_separately_from_recording() {
        // Goal: a refused retention policy must never look like all disk space was reclaimed.
        // Method: read the final pass after an invalid policy and after restoring the default.
        let scratch = Scratch::new("files-cleanup-policy");
        let recording = scratch.path.join("recording");
        drop(Recording::open(&recording).unwrap());
        let period = recording.join("period");
        std::fs::write(&period, b"broken").unwrap();

        let invalid = timed(&recording, 1)
            .env(PROGRESS_ENV, "1")
            .output()
            .unwrap();
        std::fs::remove_file(period).unwrap();
        let recovered = timed(&recording, 1)
            .env(PROGRESS_ENV, "1")
            .output()
            .unwrap();

        assert!(invalid.status.success(), "{invalid:?}");
        assert!(recovered.status.success(), "{recovered:?}");
        let failure = String::from_utf8(invalid.stdout).unwrap();
        assert!(failure.lines().any(|line| line == "recording"));
        assert!(
            failure.lines().any(|line| line == "cleanup 1 0 0 1 1"),
            "{failure}"
        );
        let healthy = String::from_utf8(recovered.stdout).unwrap();
        assert!(
            healthy.lines().any(|line| line == "cleanup 1 0 0 0 0"),
            "{healthy}"
        );
    }

    fn progress_command(recording: &Path) -> Command {
        let mut command = Command::new(COLLECTOR);
        command
            .env(PROGRESS_ENV, "1")
            .arg("--files")
            .arg(recording)
            .stdin(Stdio::piped());
        command
    }

    #[test]
    fn progress_repeats_after_a_full_pipe_loses_the_first_transition() {
        // Goal: a supervisor that stopped reading can recover without another state change.
        // Method: share the nonblocking pipe. Keep it full through two observed disk writes.
        use std::io::{ErrorKind, Read, Write};
        let scratch = Scratch::new("files-progress-pipe");
        let recording = scratch.path.join("recording");
        let (reader, mut writer) = std::io::pipe().unwrap();
        let child = progress_command(&recording)
            .args(["--until-input-ends", "--seconds", "60"])
            .process_group(0)
            .stdout(writer.try_clone().unwrap())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(reader);
        let mut greeting = String::new();
        output.read_line(&mut greeting).unwrap();
        assert_eq!(greeting.trim_end(), PROTOCOL);

        let mut bytes = 0;
        for size in [512, 1] {
            for _ in 0..4096 {
                match writer.write(&[b'x'; 512][..size]) {
                    Ok(written) => bytes += written,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) => panic!("{error}"),
                }
            }
        }
        drop(writer);
        assert!(super::open_seconds::wait_for_seconds(&recording, 2));
        let mut filler = vec![0; bytes];
        output.read_exact(&mut filler).unwrap();
        assert!(filler.iter().all(|&byte| byte == b'x'));
        let mut running = Running::reading(child, output);
        let line = running.line(Duration::from_secs(30)).unwrap();
        let report = Progress::parse(&line).unwrap();
        let resumed = running.until_progress(Reason::Recording, 30);
        drop(running.input.take());
        let last = running.last_progress();

        assert!(report.sampled >= 2);
        assert!(resumed.appended > 2);
        assert!(last.durable >= resumed.appended);
        let mut errors = String::new();
        running
            .child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut errors)
            .unwrap();
        assert!(errors.matches("telling the app failed").count() <= 1);
    }

    #[test]
    fn a_full_open_directory_tells_the_app_why_recording_paused() {
        // Goal: a reader never loses access to its last open parts due to silent accumulation.
        // Method: leave only a temporary file slot and inspect the collector's state messages.
        let scratch = Scratch::new("files-state-backlog");
        let recording = scratch.path.join("recording");
        drop(Recording::open(&recording).unwrap());
        let open = recording.join("open");
        for index in 1..recording_files::lifecycle::OPEN_ENTRIES_MAX {
            std::fs::File::create_new(open.join(index.to_string())).unwrap();
        }

        let output = timed(&recording, 2).output().unwrap();

        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\npaused: waiting for room in the open directory\n")
        );
    }

    #[test]
    fn an_invalid_reserve_tells_the_app_why_recording_paused() {
        // Goal: a damaged reserve does not tell the user to free disk space.
        // Method: start with an oversized reserve and read the collector's status.
        let scratch = Scratch::new("files-state-reserve");
        let recording = scratch.path.join("recording");
        drop(Recording::open(&recording).unwrap());
        std::fs::File::create_new(recording.join("reserve"))
            .unwrap()
            .set_len(2 * 1024 * 1024)
            .unwrap();

        let output = timed(&recording, 2).output().unwrap();

        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\npaused: the recording's disk reserve is unavailable\n")
        );
    }

    #[test]
    fn a_process_that_cannot_seal_a_minute_says_it_is_unsaved() {
        // Goal: the app learns that a minute is left unsealed awaiting a retry, so the
        // window does not say all is well while that minute is out of the recording's reach.
        // Method: leave an open file the process cannot read, record two seconds, and read what
        // the process wrote on its standard output.
        let scratch = Scratch::new("files-state-unsaved");
        let recording = scratch.path.join("recording");
        open_file_of_an_ended_hour(&recording);
        let open = only_open_file(&recording);
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o000)).unwrap();

        let output = timed(&recording, 2).output().unwrap();

        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nunsaved\nrecording\n")
        );
    }

    #[test]
    fn a_process_says_nothing_of_a_copy_of_an_open_file() {
        // Goal: a copy of an open file under another part's name holds no minute a run failed
        // to save, so the app is not told one is unsaved, nor that it will be tried again,
        // which it would at every start without end.
        // Method: leave an open file and a copy of it under another part's name, which no seal
        // takes, record two seconds, and read what the process wrote on its standard output.
        let scratch = Scratch::new("files-state-copy");
        let recording = scratch.path.join("recording");
        open_file_of_an_ended_hour(&recording);
        let open = only_open_file(&recording);
        let copy = open.to_str().unwrap().replace("-0.open", "-7.open");
        assert_ne!(Path::new(&copy), open);
        std::fs::copy(&open, &copy).unwrap();

        let output = timed(&recording, 2).output().unwrap();

        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{PROTOCOL}\nrecording\n")
        );
        assert!(Path::new(&copy).exists());
    }

    #[test]
    fn a_recording_left_with_an_open_file_frees_its_lock_while_other_tests_start_processes() {
        // Goal: the recording a test starts from is free for the process the test starts next,
        // even while the other tests of this process start processes of their own, as CI's run
        // of this file failed once when one was not (the lock refused the process).
        // Method: make such recordings while four threads start processes without pause, and
        // open each recording once it is made.
        let scratch = Scratch::new("files-state-lock-freed");
        let stop = std::sync::atomic::AtomicBool::new(false);

        let refused = std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        Command::new("/usr/bin/true").status().unwrap();
                    }
                });
            }
            let refused = (0..50)
                .filter(|index| {
                    let recording = scratch.path.join(index.to_string());
                    open_file_of_an_ended_hour(&recording);
                    Recording::open(&recording).is_err()
                })
                .count();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            refused
        });

        assert_eq!(refused, 0);
    }

    /// The one open file of `recording`.
    fn only_open_file(recording: &Path) -> std::path::PathBuf {
        let mut entries = std::fs::read_dir(recording.join("open")).unwrap();
        let open = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        open
    }

    #[test]
    fn a_second_process_on_a_held_recording_stops_with_the_lock_s_reason() {
        // Goal: a process that cannot take the recording says why, so the app can show it.
        // Method: start a process on a recording another process is recording into.
        let scratch = Scratch::new("files-state-held");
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
    fn a_process_whose_recording_is_moved_away_stops_with_that_reason() {
        // Goal: a recording deleted or moved to the Trash while it records ends its process,
        // which says why, rather than recording for ever where the app no longer looks.
        // Method: move the recording directory away once the process records, and read its
        // last line and its exit.
        let scratch = Scratch::new("files-state-moved");
        let recording = scratch.path.join("recording");
        let mut running = Running::start(&recording);
        assert_eq!(running.line_past_greeting(), Some("recording".to_owned()));

        std::fs::rename(&recording, scratch.path.join("moved")).unwrap();
        let stopped = running.line(Duration::from_secs(10));
        let status = running.exit_within(Duration::from_secs(10));

        assert_eq!(
            stopped.as_deref(),
            Some("stopped: the recording was removed or moved while it recorded")
        );
        assert!(status.is_some_and(|status| !status.success()), "{status:?}");
    }

    #[test]
    fn a_recording_others_may_open_stops_the_process_with_the_refusal() {
        // Goal: a process refused its recording directory says why, so the app can show it.
        // Method: start a process on a recording directory of mode 755.
        let scratch = Scratch::new("files-state-refused");
        let recording = scratch.path.join("recording");
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(&recording)
            .unwrap();
        std::fs::set_permissions(&recording, PermissionsExt::from_mode(0o755)).unwrap();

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
        let disk = Disk::attached("pause", 8).unwrap();
        let running = Running::started(
            Command::new(COLLECTOR)
                .env(PROGRESS_ENV, "1")
                .arg("--files")
                .arg(disk.mount().join("recording")),
        );
        let first = running.until_progress(Reason::Recording, 30);
        let filler = disk.mount().join("filler");
        fill(&filler).unwrap();

        let paused = running.until_progress(Reason::DiskFull, 30);
        free(&filler).unwrap();
        let resumed = running.until_progress(Reason::Recording, 150);

        assert!(paused.appended >= first.appended);
        assert!(paused.sampled > paused.appended);
        assert!(paused.lost_ticks > first.lost_ticks);
        assert!(resumed.appended > paused.sampled);
        assert_eq!(resumed.appended, resumed.sampled);
        assert!(resumed.lost_ticks >= paused.lost_ticks);
    }

    #[test]
    fn a_full_disk_at_start_stops_the_process_with_its_reason() {
        // Goal: a process that cannot make its recording for want of space says why, so the app
        // can show it.
        // Method: fill a small disk image, then start a process on a new recording there.
        let disk = Disk::attached("start", 2).unwrap();
        fill(&disk.mount().join("filler")).unwrap();

        let output = timed(&disk.mount().join("recording"), 3).output().unwrap();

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
        let scratch = Scratch::new("files-state-input");
        let recording = scratch.path.join("recording");
        let mut running = Running::start_held(&recording);
        assert_eq!(running.line_past_greeting(), Some("recording".to_owned()));

        drop(running.input.take());
        let status = running.exit_within(Duration::from_secs(10));

        assert!(status.is_some_and(|status| status.success()), "{status:?}");
        let parts = Parts::listed(&recording).unwrap();
        assert!(parts.last_sealed(), "{parts:?}");
    }

    #[test]
    fn a_process_records_during_a_startup_build_and_leaves_no_builder_on_stop() {
        // Goal: a pending hour holds up neither the first recorded second nor a stop.
        // Method: leave an open file of an ended hour, so the next start builds that hour, with a
        // builder that writes without end, `yes`, beside a copy of the collector; start that
        // collector in a group of its own, wait for two writes while the builder runs, close the
        // collector's input and look for any process left in the group.
        let scratch = Scratch::new("files-state-input-build");
        let recording = scratch.path.join("recording");
        open_file_of_an_ended_hour(&recording);
        let collector =
            collector_beside_builder(COLLECTOR.as_ref(), &scratch.path, Path::new("/usr/bin/yes"));
        let mut command = Command::new(&collector);
        command
            .arg("--files")
            .arg(&recording)
            .arg("--until-input-ends")
            .stdin(Stdio::piped());
        let mut running = Running::started(&mut command);
        let group = running.child.id();
        assert!(builder_runs_in(group), "no builder started");

        let greeting = running.line(Duration::from_secs(10));
        let first = running.line(Duration::from_secs(10));
        let continued = super::open_seconds::wait_for_seconds(&recording, 2);
        let building = builder_runs_in(group);
        drop(running.input.take());
        let status = running.exit_within(Duration::from_secs(10));
        let emptied = group_empties(group);

        assert_eq!(greeting.as_deref(), Some(PROTOCOL));
        assert_eq!(first.as_deref(), Some("recording"));
        assert!(continued, "recording stalled during the build");
        assert!(building, "the builder ended before the second tick");
        assert!(status.is_some_and(|status| status.success()), "{status:?}");
        assert!(emptied, "a process of the group outlived the stop");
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
            let stdout = child.stdout.take().unwrap();
            Self::reading(child, stdout)
        }

        fn reading(mut child: Child, stdout: impl std::io::Read + Send + 'static) -> Self {
            let input = child.stdin.take();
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

        fn last_progress(&mut self) -> Progress {
            let status = self.exit_within(Duration::from_secs(10)).unwrap();
            assert!(status.success());
            self.lines
                .iter()
                .filter_map(|line| Progress::parse(&line))
                .last()
                .unwrap()
        }

        fn until_progress(&self, reason: Reason, seconds: u64) -> Progress {
            let started = Instant::now();
            let deadline = started + Duration::from_secs(seconds);
            let mut last = None;
            for _ in 0..512 {
                // The message says whether the process ended or was only late.
                let line = self
                    .lines
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|end| {
                        panic!("no {reason:?} in {:?}, {end}: {last:?}", started.elapsed())
                    });
                if let Some(report) = Progress::parse(&line)
                    && report.reason == reason
                {
                    return report;
                }
                last = Some(line);
            }
            panic!("no {reason:?} in 512 lines: {last:?}");
        }

        /// What the process told of the first second it read right after another, and every line up
        /// to it. A busy Mac can miss any tick, and the next one has no rates.
        fn until_rates(&self) -> (Readings, Vec<String>) {
            let mut told = Vec::new();
            let mut before: Option<u64> = None;
            for _ in 0..512 {
                let line = self.line(Duration::from_secs(30)).unwrap();
                let readings = Readings::parse(&line);
                told.push(line);
                if let Some(readings) = readings {
                    if before.is_some_and(|tick| tick.strict_add(1) == readings.tick) {
                        return (readings, told);
                    }
                    before = Some(readings.tick);
                }
            }
            panic!("no two ticks in a row in 512 lines: {told:?}");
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
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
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
}
