use std::fs;
use std::path::{Path, PathBuf};

use recording_files::facts::facts_decode;
use recording_files::lines::{Line, SecondReadings, line_each};
use recording_files::minute::MinuteFile;
use recording_files::open_file::DecodedFile;
use recording_files::read::{Points, Reader};
use recording_files::second::Second;

use super::{
    NEWEST_HOUR, OVERVIEW_LINES, OVERVIEW_PIXELS, facts_m5_pro, lines_read, minute_bytes,
    minute_parts_write, second_fill,
};

#[test]
fn a_minute_of_more_rows_than_a_file_holds_seals_as_parts_holding_its_60_seconds() {
    // Goal: past the 131,072 process rows an open file holds, the bench's minute is the parts the
    // recording process seals, so no figure is of the seconds the first part held alone. Method: a
    // minute of 2,500 processes, 150,000 rows, sealed and then decoded part by part.
    let names: Vec<String> = (0..2_500)
        .map(|program| format!("generated-tool-{program}"))
        .collect();

    let parts = minute_bytes(NEWEST_HOUR * 60, 2_500, 25, &names).unwrap();

    let seconds: Vec<usize> = parts
        .iter()
        .map(|part| {
            let mut minute = MinuteFile::read(part.as_slice()).unwrap();
            let mut decoded = DecodedFile::new();
            minute.decode_whole(part.as_slice(), &mut decoded).unwrap();
            decoded.seconds.len()
        })
        .collect();
    assert_eq!(seconds, vec![52, 8]);
}

#[test]
fn a_generated_minute_draws_each_line_every_second_and_the_battery_s_once() {
    // Goal: the bench times the reads of what a real recording draws. A real minute gives each
    // line a value every second, except the battery's, which the collector reads once a minute,
    // so a line a generated minute draws less often would be timed reading less than a real one.
    // Method: seal a generated minute into a recording, read it through the crate's reader at the
    // second level, and list each line a generated second draws with the count of the minute's
    // points it has a value at, where that is fewer than 60.
    let (recording, wall_minute) = generated_minute("recording_bench-generated-lines");
    let lines = generated_lines();
    let mut points = Points::new(&lines);

    Reader::new()
        .read(
            &recording,
            wall_minute * 60..(wall_minute + 1) * 60,
            OVERVIEW_PIXELS,
            &mut points,
        )
        .unwrap();

    let drawn_seconds = |line| {
        (0..points.count())
            .filter(|&index| points.value(index, line).is_some())
            .count()
    };
    let fewer: Vec<(Line, usize)> = lines
        .iter()
        .map(|&line| (line, drawn_seconds(line)))
        .filter(|&(_, seconds)| seconds < 60)
        .collect();
    assert_eq!(points.count(), 60);
    assert_eq!(
        fewer,
        [
            (Line::BatteryCharge, 1),
            (Line::BatteryPower, 1),
            (Line::BatteryCharging, 1)
        ]
    );
}

/// A recording of one generated minute of ten processes, under `name` in the test's scratch
/// directory, with its wall minute.
fn generated_minute(name: &str) -> (PathBuf, u64) {
    let recording = scratch::directory().join(name);
    fs::create_dir_all(recording.join("open")).unwrap();
    let names: Vec<String> = (0..10).map(|program| format!("tool-{program}")).collect();
    let wall_minute = NEWEST_HOUR * 60;
    minute_parts_write(
        &recording,
        wall_minute,
        &minute_bytes(wall_minute, 10, 25, &names).unwrap(),
    )
    .unwrap();
    (recording, wall_minute)
}

/// Each line a generated second draws.
fn generated_lines() -> Vec<Line> {
    let mut second = Second::new();
    second_fill(&mut second, 1, 10, 25);
    second.machine.sort_by_key(|value| value.series);
    second.labels.sort_by_key(|label| label.series);
    let facts = facts_m5_pro().unwrap();
    let levels = facts_decode(&facts)
        .unwrap()
        .levels
        .map(|levels| levels.map(|level| level.logical_cpus));
    let readings = SecondReadings::new(&second.tick, &second.machine, levels, &second.labels);
    let mut lines = Vec::new();
    line_each(&readings, |line| lines.push(line));
    lines
}

#[test]
fn a_lines_read_of_a_generated_minute_draws_each_overview_line_every_second() {
    // Goal: the bench times the crate's reader drawing the Overview's lines, so each line it names
    // must be one a generated minute draws, or the timing leaves that line's work out. Method:
    // read the Overview's lines of one generated minute and count the values drawn.
    let (recording, wall_minute) = generated_minute("recording_bench-lines-read");

    let read = lines_read(
        &recording,
        wall_minute * 60..(wall_minute + 1) * 60,
        OVERVIEW_PIXELS,
    )
    .unwrap();

    assert_eq!(read.files, 1);
    assert_eq!(read.values, 60 * OVERVIEW_LINES.len());
}

#[test]
fn a_lines_read_that_draws_a_gap_fails_the_run() {
    // Goal: a file the reader refuses draws as a gap, which reads less, so a run that drew one
    // must fail rather than report a faster time. Method: cut a generated minute file to half
    // its length, so its checks refuse the whole file, and read its lines. A damaged byte would
    // not do, since the reader reads only the columns of the lines asked.
    let (recording, wall_minute) = generated_minute("recording_bench-lines-gap");
    let minute = minute_file_path(&recording);
    let bytes = fs::read(&minute).unwrap();
    fs::write(&minute, &bytes[..bytes.len() / 2]).unwrap();

    let read = lines_read(
        &recording,
        wall_minute * 60..(wall_minute + 1) * 60,
        OVERVIEW_PIXELS,
    );

    assert!(read.is_err());
}

/// The one minute file of a recording `generated_minute` wrote.
fn minute_file_path(recording: &Path) -> PathBuf {
    let mut found = Vec::new();
    for day in fs::read_dir(recording).unwrap() {
        let day = day.unwrap().path();
        if day.file_name().is_some_and(|name| name == "open") {
            continue;
        }
        for file in fs::read_dir(day).unwrap() {
            found.push(file.unwrap().path());
        }
    }
    assert_eq!(found.len(), 1);
    found.remove(0)
}
