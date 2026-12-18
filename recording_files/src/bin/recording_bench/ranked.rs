//! A ranked hour for the desktop's Live replay.
use std::fs::DirBuilder;
use std::io::{self, Write};
use std::ops::Range;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use recording_files::names::{date_name, minute_name};
use recording_files::second::{FOOTPRINT_BYTES, RESIDENT_BYTES, SYSTEM_NS, Second, USER_NS};

use super::{GeneratedMinute, converted, minute_sealed, uncached_write, usage};

pub(super) fn generate(directory: &Path, end: u64) -> io::Result<()> {
    let hour = Hour::new(end)?;
    hour.write(directory, hour.seconds())?;
    writeln!(
        io::stdout(),
        "ranked {}..{end} processes {PROCESSES} changing 25% peak {} pid 101 fd_probe_a",
        hour.seconds().start,
        hour.peak()
    )
}

const PROCESSES: u64 = 1_000;
// The ordinary programs use entries 0..333. A multiple of three would belong to Generated.app.
const PROBE_PROGRAM: u64 = PROCESSES / 3 + 1;
const _: () = assert!(!PROBE_PROGRAM.is_multiple_of(3));

struct Hour {
    end: u64,
}

impl Hour {
    fn new(end: u64) -> io::Result<Self> {
        // Each tick is also a wall second, recorded in nanoseconds.
        if !(3_600..=u64::MAX / 1_000_000_000 + 1).contains(&end) {
            return Err(usage());
        }
        Ok(Self { end })
    }

    fn seconds(&self) -> Range<u64> {
        self.end - 3_600..self.end
    }

    fn peak(&self) -> u64 {
        self.end - 600
    }

    fn write(&self, directory: &Path, seconds: Range<u64>) -> io::Result<()> {
        assert!(!seconds.is_empty());
        assert!(self.seconds().start <= seconds.start);
        assert!(seconds.end <= self.end);
        let recording = directory.join("recording");
        let mut private = DirBuilder::new();
        private.mode(0o700).create(directory)?;
        private.create(&recording)?;
        private.create(recording.join("open"))?;

        let mut names: Vec<_> = (0..PROBE_PROGRAM)
            .map(|program| format!("generated-tool-{program}"))
            .collect();
        names.push("fd_probe_a".to_owned());
        for wall_minute in seconds.start / 60..seconds.end.div_ceil(60) {
            let start = seconds.start.max(wall_minute * 60);
            let stop = seconds.end.min((wall_minute + 1) * 60);
            let part = converted(wall_minute - self.seconds().start / 60);
            let minute = GeneratedMinute {
                ticks: start..stop,
                first_part: part,
                peak: Some(self.peak()),
                processes: PROCESSES,
                changing: 25,
                names: &names,
            };
            let stamp = stop - 1;
            let parts = minute_sealed(minute, stamp)?;
            let [sealed] = parts.as_slice() else {
                return Err(io::Error::other("ranked minute must fit in one part"));
            };
            let day = recording.join(date_name(wall_minute / 1_440).as_str());
            private.recursive(true).create(&day)?;
            let file = minute_name(wall_minute, [0xAB; 16], part, stamp);
            uncached_write(&day.join(file.as_str()), sealed)?;
        }
        Ok(())
    }
}

/// Keep PID 101 separate from all other processes, including those sharing its original
/// program. Give it twelve CPU seconds on the eighteen-core Mac, idle on either side.
pub(super) fn probe(second: &mut Second, peak: u64) {
    let process = &mut second.processes[1];
    assert_eq!(process.identity.pid, 101);
    process.program = converted(PROBE_PROGRAM);
    let values = &mut process.usage.values;
    if second.tick.tick == peak {
        values[USER_NS] = 11_000_000_000;
        values[SYSTEM_NS] = 1_000_000_000;
        values[RESIDENT_BYTES] = 1_536 << 20;
        values[FOOTPRINT_BYTES] = 768 << 20;
        for reading in &mut second.machine {
            match reading.series.reading {
                30 => reading.value = 90,
                31 | 32 => reading.value = 0,
                33 => reading.value = 10,
                _ => {}
            }
        }
    } else {
        values[USER_NS] = 0;
        values[SYSTEM_NS] = 0;
    }
}

#[cfg(test)]
mod tests {
    use recording_files::level::Level;
    use recording_files::lines::Line;
    use recording_files::read::{Points, Reader};

    use super::Hour;

    #[test]
    fn ranked_requires_a_whole_hour_of_representable_wall_times() {
        // Goal: refuse a clock the encoder cannot represent. Method: try both bounds and
        // the adjacent seconds before creating any files.
        let last = u64::MAX / 1_000_000_000;
        assert!(Hour::new(3_599).is_err());
        assert_eq!(Hour::new(3_600).unwrap().seconds(), 0..3_600);
        assert_eq!(
            Hour::new(last + 1).unwrap().seconds(),
            last - 3_599..last + 1
        );
        assert!(Hour::new(last + 2).is_err());
    }

    #[test]
    fn ranked_keeps_the_peak_across_midnight_and_clips_both_parts() {
        // Goal: find one known process at the CPU peak, ten minutes before the hour ends.
        // Method: seal just the three seconds around a midnight peak and ask for five.
        let midnight = 20_000 * 86_400;
        let hour = Hour::new(midnight + 600).unwrap();
        let directory = scratch::directory().join("ranked");
        let mut points = Points::with_apps(&[Line::CpuBusy], &[0, 1, 8]);
        hour.write(&directory, midnight - 1..midnight + 2).unwrap();

        Reader::new()
            .read_at(
                &directory.join("recording"),
                midnight - 2..midnight + 3,
                Level::Second,
                &mut points,
            )
            .unwrap();

        assert_eq!(points.count(), 3);
        assert_eq!(
            [0, 1, 2].map(|index| points.place(index).part),
            [49, 50, 50]
        );
        let peak = points.place(1).name();
        assert_eq!(peak.wall_second, midnight);
        assert_eq!(points.value(1, Line::CpuBusy), Some(90.0));
        for index in [0, 2] {
            assert!(points.value(index, Line::CpuBusy).unwrap() < 90.0);
        }
        for (measure, expected) in [(0, 12_000_000_000), (1, 1_536 << 20), (8, 768 << 20)] {
            let owners = points.ranked_apps_of(measure, peak).unwrap();
            let probe = owners
                .ranked()
                .iter()
                .find(|owner| owner.key == b"fd_probe_a")
                .unwrap();
            assert_eq!(owners.reading(probe).known, Some(1));
            assert_eq!(owners.reading(probe).sum, expected);
            if measure == 0 {
                assert_eq!(owners.ranked()[0].key, b"fd_probe_a");
            }
        }
        assert_eq!(
            hour.write(&directory, midnight..midnight + 1)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
    }
}
