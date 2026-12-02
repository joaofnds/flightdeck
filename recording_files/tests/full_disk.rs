//! The recording on a disk that fills, a 2 MiB disk image attached for the test and always
//! detached after, so the appender meets a real `ENOSPC` (docs/recording-format.md, When a write
//! fails).

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use model::programs::Program;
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
        let disk = Disk::attached();
        let path = disk.mount.join("recording");
        let recording = Recording::open(&path).unwrap();
        let run = Run {
            identity: [3; 16],
            boot: 1,
            shared: Shared::new(),
        };
        let start = AppenderStart {
            retention_offset_ns: 0,
            facts: b"Mac17,8",
        };
        let mut appender = Appender::new(&recording, run, &start).unwrap();
        let mut second = Second::new();
        append(&mut appender, &mut second, 0, 0);
        let filler = disk.mount.join("filler");
        fill(&filler);

        let full = append(&mut appender, &mut second, 1, 1);
        let still_full = append(&mut appender, &mut second, 2, 2);
        std::fs::remove_file(&filler).unwrap();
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

    /// Writes zeros to `path` until the disk refuses more.
    fn fill(path: &Path) {
        let mut file = std::fs::File::create(path).unwrap();
        // Each size down to a byte, so no room a smaller write could take is left.
        for size in [4_096, 512, 1] {
            let chunk = vec![0_u8; size];
            for _chunk in 0..1_024 * 1_024 {
                if let Err(error) = file.write_all(&chunk) {
                    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
                    break;
                }
            }
        }
    }

    /// The tick numbers of every whole second in the open files of `open`, in order.
    fn ticks(open: &Path) -> Vec<u64> {
        let mut ticks = Vec::new();
        for entry in std::fs::read_dir(open).unwrap() {
            let file = std::fs::File::open(entry.unwrap().path()).unwrap();
            let mut decoded = DecodedFile::new();
            let recovered = OpenFileReader::new().read(&file, &mut decoded);
            assert!(!recovered.stopped_early, "{recovered:?}");
            ticks.extend(decoded.seconds.iter().map(|second| second.tick.tick));
        }
        ticks.sort_unstable();
        ticks
    }

    /// A 2 MiB disk image attached under a scratch directory, detached and removed when dropped.
    struct Disk {
        scratch: PathBuf,
        mount: PathBuf,
    }

    impl Disk {
        fn attached() -> Self {
            let scratch = std::env::temp_dir()
                .join(format!("recording-files-full-disk-{}", std::process::id()));
            std::fs::create_dir(&scratch).unwrap();
            let image = scratch.join("disk.dmg");
            let mount = scratch.join("mount");
            let disk = Self {
                scratch: scratch.clone(),
                mount: mount.clone(),
            };
            run(Command::new("hdiutil")
                .args([
                    "create", "-quiet", "-size", "2m", "-fs", "HFS+", "-layout", "NONE",
                ])
                .args(["-volname", "fdfull"])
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
            disk
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            if self.mount.exists() {
                let detached = Command::new("hdiutil")
                    .args(["detach", "-quiet", "-force"])
                    .arg(&self.mount)
                    .status();
                // A detach that fails while a failed test unwinds is reported, not asserted, so
                // the test's own failure is the one that shows.
                if std::thread::panicking() {
                    if !detached.is_ok_and(|status| status.success()) {
                        eprintln!("the disk image at {} stayed attached", self.mount.display());
                    }
                    return;
                }
                assert!(detached.is_ok_and(|status| status.success()));
            }
            std::fs::remove_dir_all(&self.scratch).unwrap();
        }
    }

    fn run(command: &mut Command) {
        let status = command.status().unwrap();
        assert!(status.success(), "{command:?}: {status}");
    }
}
