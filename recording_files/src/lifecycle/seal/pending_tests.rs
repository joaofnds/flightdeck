use super::{Pending, wall_hour};
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{
    Mac, Process, extension, files, period_set, recording_path, second_at,
};
use crate::lifecycle::no_steps;
use crate::names::{FileName, name_parse};
use crate::second::Second;

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
const HOUR: u64 = 3_600;

/// Records one second in each of `hours` hours, an hour apart, in a run that then ends.
fn hours_recorded(path: &std::path::Path, mac: &mut Mac, hours: u64) {
    let mut process = Process::start(path, mac, [1; 16], &mut no_steps).unwrap();
    period_set(path, 7 * 24 * HOUR);
    let mut second = Second::new();
    for tick in 0..hours {
        second_at(&mut second, mac, tick, 2);
        process.append(&second);
        mac.wait(HOUR);
    }
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    for (date, name) in files(path) {
        if extension(&name) != "minute" {
            std::fs::remove_file(path.join(date).join(name)).unwrap();
        }
    }
}

/// The hours of the recording at `path` that have an hour file.
fn hours_with_a_file(path: &std::path::Path) -> Vec<u64> {
    let mut hours: Vec<u64> = files(path)
        .iter()
        .filter_map(|(date, name)| match name_parse(date, name) {
            Ok(FileName::Hour { wall_hour, .. }) => Some(wall_hour),
            _ => None,
        })
        .collect();
    hours.sort_unstable();
    hours
}

#[test]
fn hours_past_the_room_of_the_waiting_list_are_built_once_it_empties() {
    // Goal: an update writes every hour of a long recording again, more than the list of waiting
    // hours holds, and every one of them gets its file without another start.
    // Method: record five hours, take their hour files away, give a start's list room for two,
    // and pass until each hour has had a turn.
    let scratch = Scratch::new("pending-room");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    hours_recorded(&path, &mut mac, 5);
    let first = MORNING / HOUR;

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pending_hours = Pending::new(2);
    process.sealer.discover();
    assert!(process.sealer.pending_hours.dropped());
    for _pass in 0..8 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }

    let expected: Vec<u64> = (first..first + 5).collect();
    assert_eq!(hours_with_a_file(&path), expected);
    assert!(!process.sealer.pending_hours.dropped());
}

#[test]
fn an_hour_ahead_of_a_clock_set_back_before_a_start_gets_its_file_once_it_ends() {
    // Goal: the wall clock is set back past the start of an hour that was recorded, and the
    // process starts again before that hour comes round, so no pass runs in it.
    // Method: record a second of 10:00, take its hour's file away, set the clock back to 09:30,
    // start, sleep until 11:30 and pass once.
    let scratch = Scratch::new("pending-ahead");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    hours_recorded(&path, &mut mac, 1);
    mac.step_wall(-5_400);
    let hour = MORNING / HOUR;
    assert_eq!(wall_hour(&mac.reading()), hour - 1);

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(hours_with_a_file(&path), Vec::<u64>::new());
    mac.wait(2 * HOUR);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(hours_with_a_file(&path), [hour]);
}
