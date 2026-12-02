//! The builder process the sealer starts for each hour file, run as the recording process runs
//! it: `recording_build` beside the test, or a program that fails.

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use model::programs::Program;
    use recording_files::lifecycle::{
        Appender, AppenderStart, ChildBuild, Notice, Outcome, Recording, Sealer, SealerRun, Shared,
        no_steps,
    };
    use recording_files::period::{Period, PeriodFile};
    use recording_files::retention::ClockReading;
    use recording_files::second::{
        Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, Usage,
    };

    const SECOND_NS: u64 = 1_000_000_000;
    /// 2026-12-01 at 10:58 UTC.
    const START: u64 = 1_796_122_680;

    #[test]
    fn the_builder_process_writes_the_hour_file_of_an_ended_hour() {
        // Goal: an ended hour gets its file from a builder process the sealer starts and waits for.
        // Method: record from 10:58 to 11:01 with `recording_build` as the builder, and pass.
        let scratch = scratch("builder");
        let builder = ChildBuild::new(Path::new(env!("CARGO_BIN_EXE_recording_build")));

        let (hour_files, notices) = record_and_pass(&scratch, builder);

        assert_eq!(notices, []);
        assert_eq!(hour_files.len(), 1);
        let file = std::fs::File::open(&hour_files[0]).unwrap();
        let places = PeriodFile::read(&file, Period::Hour)
            .unwrap()
            .header()
            .places;
        assert_eq!(places, (1 << 58) | (1 << 59));
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_builder_that_fails_leaves_no_file_and_is_reported() {
        // Goal: a failed build leaves the hour to its minute files and says so.
        // Method: record as above with a builder program that exits 1.
        let scratch = scratch("failing-builder");
        let builder = ChildBuild::new(Path::new("/usr/bin/false"));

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
        std::fs::remove_dir_all(&scratch).unwrap();
    }

    /// Records from 10:58 to 11:01 into a recording in `scratch` and passes once with `builder`,
    /// giving the hour files in its day directory and the pass's notices.
    fn record_and_pass(scratch: &Path, builder: ChildBuild) -> (Vec<PathBuf>, Vec<Notice>) {
        let path = scratch.join("recording");
        let recording = Recording::open(&path).unwrap();
        let shared = Shared::new();
        let mut now = ClockReading {
            boot: 1,
            continuous_ns: 3_600 * SECOND_NS,
            wall_ns: START * SECOND_NS,
        };
        let mut sealer = Sealer::start(
            &recording,
            SealerRun {
                run: [7; 16],
                boot: now.boot,
                shared: Arc::clone(&shared),
            },
            builder,
            &now,
            &mut no_steps,
        )
        .unwrap();
        let mut appender = Appender::new(
            &recording,
            &AppenderStart {
                run: [7; 16],
                boot: now.boot,
                retention_offset_ns: sealer.clock().offset_ns(),
                facts: b"Mac17,8",
            },
            shared,
        )
        .unwrap();
        let mut second = Second::new();
        for tick in 0..7 {
            second_at(&mut second, &now, tick);
            let outcome = appender.append(&second, |_| Program {
                executable_name: b"tool",
                app_path: None,
            });
            assert_eq!(outcome, Outcome::Written);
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
        (hours, notices)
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

    /// A new directory under the temporary directory, named for this test.
    fn scratch(label: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("recording-files-{label}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        path
    }
}
