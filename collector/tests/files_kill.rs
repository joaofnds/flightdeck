//! The collector's files mode run as a process of its own, killed in the middle of a minute and
//! started again (docs/recording-format.md, Recovery).

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use collector::files::channel::{STARTING, channel_paths};
    use recording_files::minute::MinuteFile;
    use recording_files::names::{FileName, name_parse};
    use recording_files::open_file::{DecodedFile, OpenFileReader};

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_collector");

    #[test]
    fn a_start_after_a_kill_mid_minute_seals_the_minute_up_to_its_last_whole_record() {
        // Goal: a crash costs at most the record it was writing (AC #1).
        // Method: record until the open file holds three seconds, kill the collector, tear a
        // record onto its open file as a kill mid-write would, start it again for two seconds,
        // and compare the killed run's seconds in its minute files with its whole records.
        let scratch = Scratch::new();
        let recording = scratch.0.join("recording");
        let mut first = Running(collector(COLLECTOR.as_ref(), &recording, None));
        assert!(wait_for_seconds(&recording, 3));
        first.0.kill().unwrap();
        first.0.wait().unwrap();
        let (run, whole) = open_seconds(&recording);
        tear(&recording);

        let status = Running(collector(COLLECTOR.as_ref(), &recording, Some(2)))
            .0
            .wait()
            .unwrap();

        assert!(status.success());
        assert!(whole.values().sum::<usize>() >= 3);
        assert_eq!(minute_seconds(&recording, run), whole);
        let left: Vec<_> = open_names(&recording)
            .into_iter()
            .filter(|(_, file_run, _)| *file_run == run)
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_start_without_the_builder_beside_it_is_refused_with_the_reason() {
        // Goal: a collector whose builder program is missing says so at its start, rather than
        // record with every hour and day build failing.
        // Method: copy the collector alone into a scratch directory, start it there, and read
        // the state it serves on its channel.
        let scratch = Scratch::new();
        let alone = scratch.0.join("collector");
        std::fs::copy(COLLECTOR, &alone).unwrap();
        let recording = scratch.0.join("recording");
        let _running = Running(collector(&alone, &recording, Some(1)));

        let state = served_past_starting(&recording);

        assert_eq!(state, "refused: the builder program is missing");
    }

    /// The first state past the start that the process on `recording` serves, read from its
    /// channel once it serves one, within thirty seconds.
    fn served_past_starting(recording: &Path) -> String {
        use std::io::BufRead;
        let socket = channel_paths(recording).unwrap().socket;
        let deadline = Instant::now() + Duration::from_secs(30);
        let stream = loop {
            match std::os::unix::net::UnixStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(error) => {
                    assert!(Instant::now() < deadline, "no channel: {error}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let lines = std::io::BufReader::new(stream).lines().map(Result::unwrap);
        let served: Vec<String> = lines
            .skip(1)
            .filter(|line| line != STARTING)
            .take(1)
            .collect();
        served.into_iter().next().unwrap()
    }

    /// A collector started by a test, killed and waited for when the test ends, whether it
    /// passed or not, so none outlives its test.
    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            // A collector that has exited refuses the kill, which leaves nothing to do.
            if self.0.kill().is_ok() {
                self.0.wait().unwrap();
            }
        }
    }

    fn collector(program: &Path, recording: &Path, seconds: Option<u64>) -> Child {
        let mut command = Command::new(program);
        command.arg("--files").arg(recording);
        if let Some(seconds) = seconds {
            command.arg("--seconds").arg(seconds.to_string());
        }
        command.stdout(Stdio::null()).spawn().unwrap()
    }

    /// Waits up to 30 s for the open files to hold `count` whole seconds.
    fn wait_for_seconds(recording: &Path, count: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if recording.join("open").exists() {
                let (_, seconds) = open_seconds(recording);
                if seconds.values().sum::<usize>() >= count {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// The open files in `open/`: each name, run and part.
    fn open_names(recording: &Path) -> Vec<(String, [u8; 16], u32)> {
        std::fs::read_dir(recording.join("open"))
            .unwrap()
            .filter_map(|entry| {
                let name = entry.unwrap().file_name().into_string().unwrap();
                match name_parse("open", &name) {
                    Ok(FileName::Open { run, part, .. }) => Some((name, run, part)),
                    _ => None,
                }
            })
            .collect()
    }

    /// The run of the open files, and the whole seconds of each of its parts.
    fn open_seconds(recording: &Path) -> ([u8; 16], BTreeMap<u32, usize>) {
        let mut run = [0; 16];
        let mut seconds = BTreeMap::new();
        for (name, file_run, part) in open_names(recording) {
            let file = std::fs::File::open(recording.join("open").join(name)).unwrap();
            let mut decoded = DecodedFile::new();
            OpenFileReader::new().read(&file, &mut decoded);
            run = file_run;
            seconds.insert(part, decoded.seconds.len());
        }
        (run, seconds)
    }

    /// The seconds of each part of `run` in the recording's minute files.
    fn minute_seconds(recording: &Path, run: [u8; 16]) -> BTreeMap<u32, usize> {
        let mut seconds = BTreeMap::new();
        for day in std::fs::read_dir(recording).unwrap() {
            let day = day.unwrap();
            let date = day.file_name().into_string().unwrap();
            if !day.file_type().unwrap().is_dir() || date == "open" {
                continue;
            }
            for entry in std::fs::read_dir(day.path()).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                if let Ok(FileName::Minute {
                    run: file_run,
                    part,
                    ..
                }) = name_parse(&date, &name)
                    && file_run == run
                {
                    let file = std::fs::File::open(day.path().join(&name)).unwrap();
                    let header_seconds = MinuteFile::read(&file).unwrap().header().seconds;
                    *seconds.entry(part).or_default() += header_seconds;
                }
            }
        }
        seconds
    }

    /// Writes half a record onto the end of the newest open file.
    fn tear(recording: &Path) {
        use std::io::Write;
        let newest = open_names(recording)
            .into_iter()
            .max_by_key(|(_, _, part)| *part)
            .unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(recording.join("open").join(newest.0))
            .unwrap();
        file.write_all(&[0x40, 0, 0, 0, 1, 2, 3]).unwrap();
    }

    /// A new directory under the temporary directory, removed when dropped with the files of the
    /// channel of its recording, which lie in the user's temporary directory and which a killed
    /// collector leaves.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let since = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            let path = std::env::temp_dir().join(format!(
                "collector-files-kill-{}-{}",
                std::process::id(),
                since.as_nanos()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let channel = channel_paths(&self.0.join("recording")).unwrap();
            for path in [&channel.socket, &channel.lock] {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => eprintln!("{} stayed: {error}", path.display()),
                }
            }
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
}
