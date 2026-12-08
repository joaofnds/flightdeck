use std::ops::Range;
use std::path::Path;

use super::tests::cpu_second_at;
use super::{Gap, Points, Reader};
use crate::column::ColumnFile;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, files, recording_path};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::Line;
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, ids};
use crate::names::{FileName, name_parse};
use crate::second::{MachineValue, Second, Series};

const MINUTE: u64 = 60;
/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// Three minutes from 10:00, the middle one the minute the tests damage.
const RANGE: Range<u64> = MORNING..MORNING + 3 * MINUTE;
const DAMAGED: Range<u64> = MORNING + MINUTE..MORNING + 2 * MINUTE;

#[test]
fn a_damaged_column_draws_the_lines_that_read_it_as_a_gap_of_its_minute() {
    // Goal: a column whose bytes fail their checks costs only the lines that read it, for the
    // seconds of its file, and the read names the gap so a hold shows it (TASK-224 AC #9;
    // docs/recording-format.md, Every read checks its bytes and bounds). A line that adds up a
    // reading's series draws no value there, since the sum of the series left would be wrong.
    // Method: record three minutes of CPU ticks and two interfaces' received bytes, seal them,
    // flip a byte of the middle minute's column of the second interface, so its CRC fails, and
    // read the three minutes.
    let scratch = Scratch::new("read-damaged-column");
    let path = recorded(&scratch.0);
    minute_column_damaged(&path, ids::machine(received_bytes(1)));
    let lines = [Line::CpuBusy, Line::NetworkReceived];
    let mut points = Points::new(&lines);

    Reader::new()
        .read(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(
        points.gaps(),
        [Gap {
            line: Line::NetworkReceived,
            seconds: DAMAGED
        }]
    );
    assert_eq!(
        lines.map(|line| values_per_minute(&points, line)),
        [[59, 60, 60], [59, 0, 60]]
    );
}

#[test]
fn a_truncated_minute_file_draws_every_line_as_a_gap_of_its_minute() {
    // Goal: a file whose header or columns lie past its end costs the seconds of that file and
    // no other, and never fails the read (TASK-224 AC #9). Method: record and seal three
    // minutes, cut the middle minute's file in half, and read the three minutes.
    let scratch = Scratch::new("read-truncated-minute");
    let path = recorded(&scratch.0);
    let file = minute_file(&path);
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    let mut points = Points::new(&[Line::CpuBusy, Line::MemoryWired]);

    Reader::new()
        .read(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(
        points.gaps(),
        [Line::CpuBusy, Line::MemoryWired].map(|line| Gap {
            line,
            seconds: DAMAGED
        })
    );
    assert_eq!(
        [Line::CpuBusy, Line::MemoryWired].map(|line| values_per_minute(&points, line)),
        [[59, 0, 60], [60, 0, 60]]
    );
}

/// A recording in `directory` of a run that read CPU ticks, wired memory and two interfaces'
/// received bytes each second from 10:00 to 10:03:10, its first three minutes sealed.
fn recorded(directory: &Path) -> std::path::PathBuf {
    let path = recording_path(directory);
    // A booted Mac's wall clock reads a minute past the second it is given.
    let mut mac = Mac::booted_at(MORNING - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..190 {
        cpu_second_at(&mut second, &mac, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("memory_wired_bytes"),
                instance: 0,
            },
            value: 1_000_000_000 + i64::try_from(tick).unwrap(),
        });
        for interface in 0..2 {
            second.machine.push(MachineValue {
                series: received_bytes(interface),
                value: 1_000,
            });
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    path
}

/// The series of the bytes interface `instance` received.
fn received_bytes(instance: u32) -> Series {
    Series {
        reading: code("interface_received_bytes"),
        instance,
    }
}

/// The path of the minute file of 10:01 in the recording at `path`.
fn minute_file(path: &Path) -> std::path::PathBuf {
    let damaged_minute = DAMAGED.start / MINUTE;
    let found: Vec<std::path::PathBuf> = files(path)
        .into_iter()
        .filter(|(directory, name)| {
            matches!(
                name_parse(directory, name),
                Ok(FileName::Minute { wall_minute, .. }) if wall_minute == damaged_minute
            )
        })
        .map(|(directory, name)| path.join(directory).join(name))
        .collect();
    assert_eq!(found.len(), 1);
    found[0].clone()
}

/// Flips a byte of column `id` of the minute file of 10:01 in the recording at `path`, so the
/// column's CRC no longer matches its bytes and the file's header still does.
fn minute_column_damaged(path: &Path, id: u64) {
    let file = minute_file(path);
    let mut bytes = std::fs::read(&file).unwrap();
    let mut columns = ColumnFile::new();
    columns.read(bytes.as_slice(), MINUTE_MAGIC).unwrap();
    let entry = columns
        .entries()
        .iter()
        .find(|entry| entry.id == id)
        .copied()
        .unwrap();
    let damaged = usize::try_from(entry.offset + entry.stored_bytes / 2).unwrap();
    bytes[damaged] ^= 1;
    std::fs::write(&file, bytes).unwrap();
}

/// How many points of each of the three minutes of `RANGE` give `line` a value.
fn values_per_minute(points: &Points, line: Line) -> [usize; 3] {
    let mut counts = [0; 3];
    for index in 0..points.count() {
        if points.value(index, line).is_some() {
            let minute = (points.wall_second(index) - RANGE.start) / MINUTE;
            counts[usize::try_from(minute).unwrap()] += 1;
        }
    }
    counts
}
