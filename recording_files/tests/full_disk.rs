//! The recording on a disk that fills, a 2 MiB disk image attached for the test and always
//! detached after, so the appender meets a real `ENOSPC` (docs/recording-format.md, When a write
//! fails).

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use model::programs::Program;
    use recording_files::bounds::FACTS_BYTES_MAX;
    use recording_files::facts::{Facts, facts_encode};
    use recording_files::full_disk::{Disk, fill, free};
    use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
    use recording_files::open_file::{DecodedFile, OpenFileReader};
    use recording_files::second::{
        Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Tick, Usage,
    };

    const SECOND_NS: u64 = 1_000_000_000;
    /// 2026-12-01 at 10:00 UTC.
    const START: u64 = 1_796_119_200;

    #[test]
    fn a_full_disk_pauses_appending_and_a_minute_later_with_room_it_resumes() {
        // Goal: a full disk ends no process: its seconds are a gap, and the recording resumes on
        // its own once there is room, with no torn record left behind.
        // Method: on a 2 MiB disk image, fill the disk, append two seconds, free the room,
        // append in the next minute, and read the open files back.
        let disk = Disk::attached("pause", 2).unwrap();
        let path = disk.mount().join("recording");
        let recording = Recording::open(&path).unwrap();
        let run = Run {
            identity: [3; 16],
            boot: 1,
            shared: Shared::new(),
        };
        let mut facts = [0; FACTS_BYTES_MAX];
        let facts_length = facts_encode(&Facts::default(), &mut facts).unwrap();
        let start = AppenderStart {
            retention_offset_ns: 0,
            facts: &facts[..facts_length],
        };
        let mut appender = Appender::new(&recording, run, &start).unwrap();
        let mut second = Second::new();
        append(&mut appender, &mut second, 0, 0);
        let filler = disk.mount().join("filler");
        fill(&filler).unwrap();

        let full = append(&mut appender, &mut second, 1, 1);
        let still_full = append(&mut appender, &mut second, 2, 2);
        free(&filler).unwrap();
        let same_minute = append(&mut appender, &mut second, 3, 3);
        let next_minute = append(&mut appender, &mut second, 4, 61);
        drop(appender);

        assert_eq!(full, Outcome::Paused);
        assert_eq!(still_full, Outcome::Paused);
        assert_eq!(same_minute, Outcome::Paused);
        assert_eq!(next_minute, Outcome::Written);
        assert_eq!(ticks(&path.join("open")), [0, 4]);
        drop(recording);
    }

    #[test]
    fn a_disk_dropped_as_a_test_fails_leaves_no_image_attached() {
        // Goal: a test that fails while its disk image is attached leaves no image attached and
        // no directory behind, so a failed run costs the machine nothing.
        // Method: attach a disk in a thread that panics holding it, carrying the mount out in the
        // panic, then look for the mount among the images hdiutil lists.
        let failed = std::thread::spawn(|| {
            let disk = Disk::attached("failing", 2).unwrap();
            std::panic::panic_any(disk.mount().to_owned())
        })
        .join();

        let mount = failed.unwrap_err().downcast::<PathBuf>().unwrap();
        let listed = Command::new("hdiutil").arg("info").output().unwrap();
        let listed = String::from_utf8(listed.stdout).unwrap();
        assert!(!listed.contains(mount.to_str().unwrap()), "{listed}");
        assert!(!mount.parent().unwrap().exists(), "{}", mount.display());
    }

    #[test]
    fn a_filler_freed_while_another_process_holds_it_open_leaves_room() {
        // Goal: room freed on a full disk is room at once, even where another process, such as
        // one that indexes a new volume, holds the filler open, which a removal alone leaves
        // taken until that process closes it.
        // Method: fill a disk image, hold the filler open as another process would, free it, and
        // write a file of 64 KiB.
        let disk = Disk::attached("free", 2).unwrap();
        let filler = disk.mount().join("filler");
        fill(&filler).unwrap();
        let held = std::fs::File::open(&filler).unwrap();

        free(&filler).unwrap();
        let written = std::fs::write(disk.mount().join("after"), vec![0; 65_536]);

        drop(held);
        assert!(written.is_ok(), "{written:?}");
    }

    fn append(appender: &mut Appender, second: &mut Second, tick: u64, offset: u64) -> Outcome {
        second.clear();
        let at = (START + offset) * SECOND_NS;
        second.tick = Tick {
            tick,
            wall_ns: at,
            continuous_ns: at,
            awake_ns: at,
            elapsed_ns: None,
            sources: 0,
        };
        // Two thousand processes of values that compress poorly, so a second's record passes the
        // room left in the open file's last block.
        for pid in 1..2_000 {
            let mut values = [0; PROCESS_READINGS];
            for (reading, value) in values.iter_mut().enumerate() {
                let seed =
                    u64::try_from(pid).unwrap() << 20 | tick << 8 | u64::try_from(reading).unwrap();
                *value = i64::try_from(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 24).unwrap();
            }
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid,
                    unique_id: u64::try_from(pid).unwrap(),
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program: 0,
                usage: Usage::read(values),
                attribution: Attribution::App,
            });
        }
        appender.append(second, |_| Program {
            executable_name: b"tool",
            app_path: None,
        })
    }

    /// The tick numbers of every whole second in the open files of `open`, in order.
    fn ticks(open: &Path) -> Vec<u64> {
        let mut ticks = Vec::new();
        for entry in std::fs::read_dir(open).unwrap() {
            let file = std::fs::File::open(entry.unwrap().path()).unwrap();
            let mut decoded = DecodedFile::new();
            let recovered = OpenFileReader::new().read(&file, &mut decoded);
            assert!(!recovered.stopped_early, "{recovered:?}");
            ticks.extend(decoded.tables.ticks.iter().map(|tick| tick.tick));
        }
        ticks.sort_unstable();
        ticks
    }
}
