//! What a run of the collector's files mode reports of itself. On its standard error when it
//! ends, it reports what it cost by each of its sources and the starts it observed. In each
//! second it records, it keeps what its own process spent.

#[cfg(test)]
#[path = "support/builds.rs"]
mod builds;
#[cfg(test)]
#[path = "support/process.rs"]
mod process;
#[cfg(test)]
#[path = "support/scratch.rs"]
mod scratch;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::ops::Range;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use recording_files::machine::code;
    use recording_files::open_file::{DecodedFile, DecodedProcess, OpenFileReader};
    use recording_files::second::{
        COALITION_FOOTPRINT_BYTES, COALITION_NETWORK_SENT_BYTES, FOOTPRINT_BYTES,
        NETWORK_SENT_BYTES, SYSTEM_NS, THREADS, USER_NS,
    };

    use super::builds::{collector_beside_builder, open_file_of_an_ended_hour};
    use super::process::OwnedChild;
    use super::scratch::Scratch;

    const COLLECTOR: &str = env!("CARGO_BIN_EXE_collector");

    #[test]
    fn stopping_flushes_even_the_first_sample_and_reports_the_cost() {
        // Goal: a short run confirms its last append before reporting it durable.
        // Method: stop after one sample and read the checkpoint counts from the run's report.
        let scratch = Scratch::new("files-checkpoint");

        let output = Command::new(COLLECTOR)
            .arg("--files")
            .arg(scratch.path.join("recording"))
            .args(["--seconds", "1"])
            .output()
            .unwrap();

        assert!(output.status.success(), "{output:?}");
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(
            errors.contains("sampled 1, appended 1, durable 1, pending 0"),
            "{errors}"
        );
        assert!(
            errors.contains("1 file syncs, 1 directory syncs"),
            "{errors}"
        );
    }

    #[test]
    fn a_run_that_ends_reports_its_cost_by_source_and_observed_starts() {
        // Goal: a files run reports its cost by source and the starts it observed.
        // Method: record three seconds into a new recording, started where the run ends before
        // the next hour does, and read the standard error.
        let scratch = Scratch::new("files-report-ends");
        hour_end_passed(Duration::from_secs(5));

        let output = Command::new(COLLECTOR)
            .arg("--files")
            .arg(scratch.path.join("recording"))
            .arg("--seconds")
            .arg("3")
            .output()
            .unwrap();

        assert!(output.status.success(), "{output:?}");
        let errors = String::from_utf8(output.stderr).unwrap();
        let report: Vec<&str> = errors
            .lines()
            .skip_while(|line| !line.starts_with("whole run, ticks "))
            .collect();
        assert_eq!(report.len(), 8, "{errors}");
        assert!(report[0].contains(": collector CPU "), "{}", report[0]);
        // A three-second run cannot establish the budget for a minute of process events.
        assert!(!report[0].contains("budget"), "{}", report[0]);
        assert!(
            report[1].starts_with("  ms of CPU a second: processes "),
            "{}",
            report[1]
        );
        assert!(source_ms(report[1], "appending") > 0.0, "{}", report[1]);
        assert!(source_ms(report[1], "sealing") > 0.0, "{}", report[1]);
        assert!(report[2].starts_with("  last tick read "), "{}", report[2]);
        assert!(
            report[3].starts_with("  process starts in samples "),
            "{}",
            report[3]
        );
        // A new recording has no ended hour, and no hour ends in the run, so it starts no
        // builder, and the marker children the report starts are not counted as builders.
        assert_eq!(report[4], "  builder processes 0.00 ms of CPU a second");
        assert!(
            report[5].starts_with("  footprint listings "),
            "{}",
            report[5]
        );
        // The program that reports external traffic runs from before the first tick to the end.
        assert!(
            program_ms(report[6], "external traffic reports") > 0.0,
            "{}",
            report[6]
        );
        assert!(written_bytes(report[7]) > 0, "{}", report[7]);
    }

    #[test]
    fn a_run_that_builds_reports_the_builder_s_cpu() {
        // Goal: the report counts the CPU of the builder processes the run waited for over the
        // ticks it reports.
        // Method: leave an open file of an ended hour beside a collector whose builder is
        // `false`, so the start's build of that hour fails and the stop's pass finds it ended,
        // record three seconds, and read the builders' line of the report.
        let scratch = Scratch::new("files-report-builds");
        let recording = scratch.path.join("recording");
        open_file_of_an_ended_hour(&recording);
        let collector = collector_beside_builder(
            COLLECTOR.as_ref(),
            &scratch.path,
            Path::new("/usr/bin/false"),
        );

        let output = Command::new(collector)
            .arg("--files")
            .arg(&recording)
            .arg("--seconds")
            .arg("3")
            .output()
            .unwrap();

        assert!(output.status.success(), "{output:?}");
        let errors = String::from_utf8(output.stderr).unwrap();
        let builders = errors
            .lines()
            .find(|line| line.starts_with("  builder processes "))
            .unwrap();
        assert!(program_ms(builders, "builder processes") > 0.0, "{errors}");
    }

    /// The ms of CPU a second the report's `line` of sources gives `source`.
    fn source_ms(line: &str, source: &str) -> f64 {
        let sources = line.strip_prefix("  ms of CPU a second: ").unwrap();
        let value = sources
            .split(", ")
            .find_map(|pair| pair.strip_prefix(source)?.strip_prefix(' '))
            .unwrap();
        value.parse().unwrap()
    }

    /// The ms of CPU a second the report's `line` gives the programs it calls `name`.
    fn program_ms(line: &str, name: &str) -> f64 {
        let value = line.strip_prefix(&format!("  {name} ")).unwrap();
        value
            .strip_suffix(" ms of CPU a second")
            .unwrap()
            .parse()
            .unwrap()
    }

    /// The bytes the report's `line` says the process wrote to disk.
    fn written_bytes(line: &str) -> u64 {
        let value = line
            .strip_prefix("  disk written by this process ")
            .unwrap();
        value.strip_suffix(" bytes").unwrap().parse().unwrap()
    }

    #[test]
    fn a_run_of_one_tick_says_it_has_no_ticks_past_the_first_to_report() {
        // Goal: a warm-up tick still counts starts, even though it measures no cost.
        // Method: record one second and read the standard error.
        let scratch = Scratch::new("files-report-one");

        let output = Command::new(COLLECTOR)
            .arg("--files")
            .arg(scratch.path.join("recording"))
            .arg("--seconds")
            .arg("1")
            .output()
            .unwrap();

        assert!(output.status.success());
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(
            errors
                .lines()
                .any(|line| line.starts_with("  process starts in samples ")),
            "{errors}"
        );
        assert!(
            errors
                .lines()
                .any(|line| line == "whole run: no tick past the first to report"),
            "{errors}"
        );
    }

    #[test]
    fn a_run_stopped_by_a_signal_reports_what_it_cost() {
        // Goal: a stop, which most often lands inside a tick's wait, ends the run with its
        // report, as a run that ends after its ticks does (docs/recording-format.md, What the
        // process reports of itself).
        // Method: record until the open file holds three seconds, send SIGTERM, and read the
        // exit status and the standard error; the process is killed if the test fails first.
        let scratch = Scratch::new("files-report-stopped");
        let recording = scratch.path.join("recording");
        let mut collector = OwnedChild::spawn(
            Command::new(COLLECTOR)
                .arg("--files")
                .arg(&recording)
                .stdout(Stdio::null())
                .stderr(Stdio::piped()),
        );
        let errors = text_read(collector.child.stderr.take().unwrap());
        assert!(seconds_recorded_within(
            &recording,
            3,
            Duration::from_secs(30)
        ));
        let pid = i32::try_from(collector.child.id()).unwrap();

        // SAFETY: the child is not yet reaped, so its pid names no other process.
        let sent = unsafe { kill(pid, SIGTERM) };
        assert_eq!(sent, 0);
        let status = collector.wait(Duration::from_secs(10));

        assert!(status.success(), "{status:?}");
        let errors = errors.join().unwrap();
        let report: Vec<&str> = errors
            .lines()
            .skip_while(|line| !line.starts_with("whole run, ticks "))
            .collect();
        assert_eq!(report.len(), 8, "{errors}");
    }

    #[test]
    fn a_run_records_in_each_second_what_its_own_process_spent() {
        // Goal: a second of a files run holds the CPU time and the footprint of the process that
        // recorded it, so the Self page of an opened recording draws what its recording process
        // spent (docs/recording-format.md, What one second holds).
        // Method: record until the open files hold three seconds, kill the run, and compare the
        // newest second's recording readings with the row of the child's pid in that second.
        let scratch = Scratch::new("files-report-own-cost");
        let recording = scratch.path.join("recording");
        let mut collector = OwnedChild::spawn(
            Command::new(COLLECTOR)
                .arg("--files")
                .arg(&recording)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        assert!(seconds_recorded_within(
            &recording,
            3,
            Duration::from_secs(30)
        ));
        let pid = i32::try_from(collector.child.id()).unwrap();
        collector.child.kill().unwrap();
        collector.wait(Duration::from_secs(10));

        let file = newest_open_file(&recording);

        let second = file.seconds.last().unwrap();
        let usage = file.process_rows[indices(&second.processes)]
            .iter()
            .find(|row| file.tables.processes[index(row.process)].identity.pid == pid)
            .unwrap()
            .usage;
        assert!(usage.has(USER_NS));
        assert!(usage.has(SYSTEM_NS));
        assert!(usage.has(FOOTPRINT_BYTES));
        let machine = &file.machine[indices(&second.machine)];
        let recorded = |name: &str| {
            machine
                .iter()
                .find(|value| value.series.reading == code(name))
                .map(|value| value.value)
        };
        assert_eq!(
            (
                recorded("recording_cpu_ns"),
                recorded("recording_footprint_bytes")
            ),
            (
                Some(usage.values[USER_NS] + usage.values[SYSTEM_NS]),
                Some(usage.values[FOOTPRINT_BYTES])
            )
        );
    }

    #[test]
    fn a_run_records_the_memory_of_a_program_macos_refuses_it() {
        // Goal: a second of a files run holds the memory of a program whose processes macOS
        // refuses the recorder, as another program lists it.
        // Method: record until the open files hold some seconds more than a listing takes, kill
        // the run, and find the kernel's own coalition in the newest second.
        let scratch = Scratch::new("files-report-refused-memory");
        let recording = scratch.path.join("recording");
        let mut collector = OwnedChild::spawn(
            Command::new(COLLECTOR)
                .arg("--files")
                .arg(&recording)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        assert!(seconds_recorded_within(
            &recording,
            6,
            Duration::from_secs(30)
        ));
        collector.child.kill().unwrap();
        collector.wait(Duration::from_secs(10));

        let file = newest_open_file(&recording);

        let second = file.seconds.last().unwrap();
        let kernel = file.coalition_rows[indices(&second.coalitions)]
            .iter()
            .find(|row| {
                let coalition = &file.tables.coalitions[index(row.coalition)];
                let program = coalition
                    .program
                    .expect("a coalition with a row has a program");
                let name = &file.tables.programs[index(program)].executable_name;
                file.tables.program_text[indices(name)] == *b"kernel_task"
            })
            .unwrap();
        assert!(kernel.usage.has(COALITION_FOOTPRINT_BYTES));
        assert!(kernel.usage.values[COALITION_FOOTPRINT_BYTES] > 1 << 20);
    }

    #[test]
    fn a_run_records_what_every_program_sent() {
        // Goal: a files run knows what each running process sent in a second, and each program
        // macOS refuses the recorder.
        // Method: record until a second holds it. A recorder moves its ticks for some seconds
        // after its start, which can leave them away from the reports until the program that
        // writes those is started anew.
        let scratch = Scratch::new("files-report-external-traffic");
        let recording = scratch.path.join("recording");
        let mut collector = OwnedChild::spawn(
            Command::new(COLLECTOR)
                .arg("--files")
                .arg(&recording)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        let began = Instant::now();

        let (processes, coalitions) = loop {
            assert!(began.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(500));
            if open_seconds(&recording) == 0 {
                continue;
            }
            let file = newest_open_file(&recording);
            let second = file.seconds.last().unwrap();
            let processes = &file.process_rows[indices(&second.processes)];
            if processes
                .iter()
                .any(|row| row.usage.has(NETWORK_SENT_BYTES))
            {
                let pid =
                    |row: &DecodedProcess| file.tables.processes[index(row.process)].identity.pid;
                let processes: Vec<_> = processes.iter().map(|row| (pid(row), row.usage)).collect();
                let coalitions = &file.coalition_rows[indices(&second.coalitions)];
                break (processes, coalitions.to_vec());
            }
        };
        collector.child.kill().unwrap();
        collector.wait(Duration::from_secs(10));

        // A process that exited in the second holds no threads, and can have sent more than the
        // last report of it says. One whose pid another process had too has neither's bytes.
        for (pid, usage) in &processes {
            let holders = processes.iter().filter(|(other, _)| other == pid);
            if usage.has(THREADS) && holders.count() == 1 {
                assert!(usage.has(NETWORK_SENT_BYTES), "{pid}: {usage:?}");
            }
        }
        assert!(!coalitions.is_empty());
        for row in &coalitions {
            assert!(row.usage.has(COALITION_NETWORK_SENT_BYTES), "{row:?}");
        }
    }

    /// The open file of `recording` whose last whole second is the newest.
    fn newest_open_file(recording: &Path) -> DecodedFile {
        let mut newest: Option<DecodedFile> = None;
        for entry in std::fs::read_dir(recording.join("open")).unwrap() {
            let file = std::fs::File::open(entry.unwrap().path()).unwrap();
            let mut decoded = DecodedFile::new();
            OpenFileReader::new().read(&file, &mut decoded);
            if newest
                .as_ref()
                .is_none_or(|newest| last_tick(newest) < last_tick(&decoded))
            {
                newest = Some(decoded);
            }
        }
        newest.unwrap()
    }

    /// The tick of `file`'s last whole second, none where it holds none.
    fn last_tick(file: &DecodedFile) -> Option<u64> {
        file.tables.ticks.last().map(|tick| tick.tick)
    }

    fn index(value: u32) -> usize {
        usize::try_from(value).unwrap()
    }

    fn indices(range: &Range<u32>) -> Range<usize> {
        index(range.start)..index(range.end)
    }

    /// Reads `stream` to its end on a thread of its own, so a child writing to it never waits
    /// on a full pipe.
    fn text_read(
        mut stream: impl std::io::Read + Send + 'static,
    ) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut text = String::new();
            stream.read_to_string(&mut text).unwrap();
            text
        })
    }

    /// Waits, where the wall clock is within `margin` of the end of an hour, until that hour
    /// has ended, so a run of less than `margin` sees no hour end.
    fn hour_end_passed(margin: Duration) {
        let since_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let into_hour = Duration::from_secs(since_epoch.as_secs() % 3_600);
        let left = Duration::from_secs(3_600).saturating_sub(into_hour);
        if left <= margin {
            std::thread::sleep(left + Duration::from_secs(1));
        }
    }

    /// Whether the open files of `recording` hold `count` whole seconds within `limit`.
    fn seconds_recorded_within(recording: &Path, count: usize, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if open_seconds(recording) >= count {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// The whole seconds the open files of `recording` hold.
    fn open_seconds(recording: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(recording.join("open")) else {
            return 0;
        };
        let mut seconds = 0;
        for entry in entries {
            // A seal may delete an open file between the listing and the open.
            let Ok(file) = std::fs::File::open(entry.unwrap().path()) else {
                continue;
            };
            let mut decoded = DecodedFile::new();
            OpenFileReader::new().read(&file, &mut decoded);
            seconds += decoded.seconds.len();
        }
        seconds
    }

    const SIGTERM: i32 = 15;

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
}
