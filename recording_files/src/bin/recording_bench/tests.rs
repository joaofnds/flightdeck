use std::fs;

use recording_files::facts::facts_decode;
use recording_files::lines::{Line, SecondReadings, line_each};
use recording_files::minute::MinuteFile;
use recording_files::open_file::DecodedFile;
use recording_files::read::{Points, Reader};
use recording_files::second::Second;

use super::{
    NEWEST_HOUR, OVERVIEW_PIXELS, facts_m5_pro, minute_bytes, minute_parts_write, second_fill,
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
    let recording = scratch::directory().join("recording_bench-generated-lines");
    fs::create_dir_all(recording.join("open")).unwrap();
    let names: Vec<String> = (0..10).map(|program| format!("tool-{program}")).collect();
    let wall_minute = NEWEST_HOUR * 60;
    minute_parts_write(
        &recording,
        wall_minute,
        &minute_bytes(wall_minute, 10, 25, &names).unwrap(),
    )
    .unwrap();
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
