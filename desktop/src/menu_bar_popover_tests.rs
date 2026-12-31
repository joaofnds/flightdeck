//! Goal: the popover says of a second what the window does, and never gives a missing reading as a
//! zero.
//! Method: each test writes a recording, reads the popover's minutes of it and compares its words
//! or what its plots then have to draw.
use std::path::PathBuf;

use recording_files::lifecycle::Recording;

use super::*;
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, append_run, recording_path,
};

const FIRST: u64 = 1_796_119_200;
/// The newest second of a recording that begins at `FIRST`.
const NEWEST: u64 = FIRST + 2;

fn recorded(label: &str, append: impl Fn(&Recording)) -> PathBuf {
    let path = recording_path(label);
    append(&Recording::open(&path).unwrap());
    path
}

fn read(label: &str, append: impl Fn(&Recording)) -> PopoverRead {
    let mut reader = reader(recorded(label, append), AppColors::default());
    read_with(&mut reader)
}

fn read_with(reader: &mut MinutesReader) -> PopoverRead {
    let minutes = reader.read(NEWEST + 1).unwrap().unwrap();
    PopoverRead::of(minutes).unwrap()
}

/// The popover over seven Apps, each of which does more than the one before it.
fn read_apps(label: &str) -> PopoverRead {
    read(label, |recording| {
        append_every_reading_of_apps(recording, [1; 16], FIRST, 7);
    })
}

#[test]
fn it_names_the_five_apps_that_used_the_most() {
    let said = read_apps("popover-apps").said(None, NEWEST);

    let names: Vec<_> = said.apps.iter().map(|app| &*app.name).collect();
    assert_eq!(names, ["Foxtrot", "Echo", "Delta", "Charlie", "Bravo"]);
}

#[test]
fn a_mean_of_fewer_minutes_than_it_shows_says_of_how_many() {
    // Goal: the popover names an average of five minutes only where it is one. Method: read a
    // recording three seconds old, and one that stood still between two of its seconds for most of
    // the five minutes.
    let begins = NEWEST + 1 - SPAN_SECONDS;
    let over = |label: &str, starts: &[u64]| {
        let read = read(label, |recording| {
            for (run, start) in (1..).zip(starts) {
                append_every_reading_of_apps(recording, [run; 16], *start, 7);
            }
        });
        read.said(None, NEWEST).over
    };

    let young = over("popover-young", &[FIRST]);
    let paused = over("popover-paused", &[begins, FIRST]);

    // The first of a run's three seconds has no rate.
    assert_eq!(young, format!("Average since {}", clock(FIRST + 1, true)));
    assert_eq!(paused, "Average of 4 seconds");
}

#[test]
fn a_mean_of_all_the_minutes_but_a_few_seconds_is_one_of_all_of_them() {
    // Goal: a recorder that started again moments ago, or that keeps starting again, never has
    // the popover claim five minutes nobody read. Method: word the means of five minutes that miss
    // ten seconds, of their first one alone, of two seconds in every twenty, of the last hundred,
    // of the last two hundred but for eighty, and of five that miss thirty seconds at their start
    // and as many later.
    let begins = NEWEST + 1 - SPAN_SECONDS;
    let of = |read: &dyn Fn(u64) -> bool| {
        let seconds = (begins..=NEWEST).filter(|second| read(second - begins));
        average_of(seconds, NEWEST)
    };

    assert_eq!(
        of(&|place| !(100..110).contains(&place)),
        "Average of 5 minutes"
    );
    assert_eq!(of(&|place| place < 60), "Average of 1 minute");
    assert_eq!(of(&|place| place % 20 < 2), "Average of 30 seconds");
    assert_eq!(
        of(&|place| place >= 200),
        format!("Average since {}", clock(begins + 200, true))
    );
    assert_eq!(
        of(&|place| place >= 100 && !(150..230).contains(&place)),
        "Average of 2 minutes"
    );
    assert_eq!(
        of(&|place| place >= 30 && !(100..130).contains(&place)),
        "Average of 4 minutes"
    );
}

#[test]
fn a_mac_without_a_rate_yet_has_no_average() {
    // Goal: the popover claims no average before it has one. Method: read the first second of a
    // recording, which has no second before it to take a rate from.
    let mut reader = reader(
        recorded("popover-first", |recording| {
            append_every_reading_of_apps(recording, [1; 16], FIRST, 7);
        }),
        AppColors::default(),
    );

    let minutes = reader.read(FIRST + 1).unwrap().unwrap();

    let said = PopoverRead::of(minutes).unwrap().said(None, FIRST);
    assert_eq!((&*said.over, said.apps), ("", Vec::new()));
}

#[test]
fn an_app_has_the_color_the_window_gives_it() {
    let window = AppColors::default();
    let recording = recorded("popover-colors", |recording| {
        append_every_reading_of_apps(recording, [1; 16], FIRST, 1);
    });
    let mut reader = reader(recording, window.elsewhere());

    let read = read_with(&mut reader);

    let color = window.board_kept()["bundle:/Applications/Every.app"].clone();
    assert_eq!(read.said(None, NEWEST).apps[0].color, color);
}

#[test]
fn a_second_pointed_at_gives_the_readings_of_that_second() {
    // Every reading of an App grows, so a second and the average of all of them differ.
    let read = read_apps("popover-one-second");

    let said = read.said(Some(FIRST + 1), NEWEST);

    let when = clock(FIRST + 1, true);
    assert_eq!(said.over, when);
    assert!(said.processor.starts_with(&format!("{when}, ")));
}

#[test]
fn a_second_nobody_read_has_no_reading() {
    let read = read_apps("popover-gap");
    let missing = FIRST - 60;

    let said = read.said(Some(missing), NEWEST);

    let when = clock(missing, true);
    assert_eq!(said.processor, format!("{when}, no reading"));
    assert_eq!(said.apps, []);
    let readings = said.rows.iter().map(|row| &*row.reading);
    assert!(readings.into_iter().all(|reading| reading == "No reading"));
}

#[test]
fn the_newest_reading_is_of_now_only_while_the_recorder_writes() {
    let read = read_apps("popover-stopped");

    let late = read.said(None, NEWEST + NOW_SECONDS + 1).processor;

    assert!(read.said(None, NEWEST + 1).processor.starts_with("Now, "));
    assert!(late.starts_with(&format!("{}, ", clock(NEWEST, true))));
}

#[test]
fn the_processor_is_said_as_a_part_of_all_of_it() {
    let said = read_apps("popover-whole").said(None, NEWEST);

    assert_eq!(said.processor, "Now, 40%");
}

#[test]
fn each_other_part_of_the_mac_has_a_line_of_its_own() {
    let read = read_apps("popover-rows");

    let said = read.said(None, NEWEST);

    let names: Vec<_> = said.rows.iter().map(|row| &*row.name).collect();
    assert_eq!(names, ["Memory", "Temperature", "Fans", "Disk", "Network"]);
    assert!(read.rows.iter().all(|row| row.lines.len() == 1));
    assert!(read.rows.iter().all(|row| row.reached().lines.len() == 1));
}

#[test]
fn a_mac_that_gives_no_reading_of_a_part_says_so() {
    // The recording holds what its cores did and nothing else.
    let read = read("popover-cores", |recording| {
        append_run(recording, [1; 16], FIRST);
    });

    let said = read.said(None, NEWEST);

    let readings: Vec<_> = said.rows.iter().map(|row| &*row.reading).collect();
    assert_eq!(readings, ["No reading"; ROWS]);
}

#[test]
fn a_mac_without_fans_has_no_line_for_them() {
    // Goal: a MacBook Air does not show a fan that never reads. Method: take the readings out of
    // the fans' row, and then out of the temperature's as well, as in minutes the part of the Mac
    // that gives both was not read.
    let mut rows = read_apps("popover-fanless").rows;
    let empty = |row: &mut Rc<Panel>| {
        let row = Rc::make_mut(row);
        row.reach = None;
        let mut line = row.lines[0].clone();
        line.values = vec![None; line.values.len()].into();
        row.lines = vec![line].into();
    };
    empty(&mut rows[2]);
    let mut unread = rows.clone();
    empty(&mut unread[1]);

    leave_out_no_fans(&mut rows);
    leave_out_no_fans(&mut unread);

    let titles: Vec<_> = rows.iter().map(|row| &*row.title).collect();
    assert_eq!(titles, ["Memory", "Temperature", "Disk", "Network"]);
    assert_eq!(unread.len(), ROWS);
}

#[test]
fn a_sum_with_a_part_missing_is_not_known() {
    let read = read_apps("popover-sum");
    let mut network = Panel::clone(&read.rows[4]);
    let line = |values: &[Option<f32>]| crate::data::Line {
        values: values.to_vec().into(),
        ..network.lines[0].clone()
    };
    let lines = vec![line(&[Some(1.0), Some(2.0)]), line(&[Some(4.0), None])];
    network.lines = lines.into();
    network.reach = None;

    add_lines_up(&mut network);

    assert_eq!(network.lines.len(), 1);
    assert_eq!(network.lines[0].values, [Some(5.0), None]);
}
