//! Goal: the menu bar's graph keeps up with the recording at the least cost, with no window.
//! Method: each test gives it what the app's timer does, the clock and how far the recorder came,
//! and reads what its layers were told to show.
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::TestAppContext;
use recording_files::lifecycle::Recording;

use super::*;
use crate::charts::picture::tests::spaces;
use crate::live_plot::time::seconds_f64;
use crate::live_plot::told::{Showing, Told};
use crate::live_projection::files_projection::AppColors;
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, recording_path,
};

/// A second a point of the graph begins at.
const FIRST: u64 = 1_796_119_200;

mod the_schedule {
    use recording_files::read::ReadingName;

    use super::*;

    /// That of points of five seconds, once a read asked for by tick `asked` found the second
    /// `seconds` after `FIRST` at tick 100 as the newest.
    fn read(seconds: u64, asked: u64) -> Schedule {
        let mut schedule = Schedule::new(5);
        schedule.asks(asked);
        schedule.read(Some(ReadingName {
            wall_second: FIRST + seconds,
            run: [1; 16],
            part: 0,
            tick: 100,
        }));
        schedule
    }

    #[test]
    fn waits_for_every_second_of_the_next_point() {
        let whole = read(4, 100);

        assert!(!whole.due(104));
        assert!(whole.due(105));
    }

    #[test]
    fn waits_for_the_last_second_of_a_point_it_found_short() {
        assert!(read(3, 100).due(101));
    }

    #[test]
    fn asks_once_for_what_the_recorder_wrote() {
        let mut schedule = read(4, 100);

        schedule.asks(105);

        assert!(!schedule.due(105));
    }

    #[test]
    fn asks_a_recorder_that_started_again_at_once() {
        assert!(read(4, 100).due(1));
    }

    #[test]
    fn asks_at_every_tick_until_it_finds_a_reading() {
        let mut schedule = Schedule::new(5);
        schedule.asks(1);

        schedule.read(None);

        assert!(schedule.due(2));
    }
}

#[gpui::test]
fn it_shows_the_newest_minute_with_no_window_open(cx: &mut TestAppContext) {
    let recording = recorded("menu-bar-shown");
    let showing = install(cx, &recording);

    follow(cx, 5.5, 3);

    assert!(cx.read(|cx| cx.windows().is_empty()));
    let ways: Vec<_> = showing
        .borrow()
        .values()
        .map(|layer| layer.way.clone())
        .collect();
    assert_eq!(ways.len(), 1);
}

#[gpui::test]
fn it_never_shows_a_second_it_is_yet_to_read(cx: &mut TestAppContext) {
    // The next read comes once ten more seconds are written, and a busy Mac holds it up by one.
    let recording = recording_path("menu-bar-trails");
    append(&recording, [1; 16], 7, 2);
    let showing = install(cx, &recording);

    follow(cx, 10.5, 10);

    let showing = showing.borrow();
    let way = &showing.values().next().unwrap().way;
    let next_read = way.from + Duration::from_secs(11);
    assert!(way.at(next_read) <= seconds_f64(FIRST + 10));
}

#[gpui::test]
fn it_reads_the_two_points_its_line_bends_in_from(cx: &mut TestAppContext) {
    // A read a second past a point holds the least of the first one.
    let recording = recording_path("menu-bar-bends");
    append(&recording, [1; 16], 8, 2);
    let showing = install(cx, &recording);
    let read = GraphReader::new(recording, AppColors::default()).read(FIRST + 12);

    follow(cx, 11.1, 11);

    let showing = showing.borrow();
    let way = &showing.values().next().unwrap().way;
    let left = way.at(way.from) - 60.0;
    let first_whole = read.unwrap().unwrap().seconds.start.next_multiple_of(5);
    assert!(seconds_f64(first_whole + 2 * 5) <= left);
}

#[gpui::test]
fn it_shows_nothing_before_the_recorder_wrote_anything(cx: &mut TestAppContext) {
    let recording = recorded("menu-bar-unwritten");
    let showing = install(cx, &recording);

    cx.update(|cx| super::follow(clock(5.5), None, cx));
    cx.run_until_parked();

    assert!(showing.borrow().is_empty());
}

#[gpui::test]
fn it_goes_on_after_a_read_that_failed(cx: &mut TestAppContext) {
    // The recorder has yet to make its files as the app starts.
    let recording = recording_path("menu-bar-late");
    let showing = install(cx, &recording);
    follow(cx, 5.5, 1);
    assert!(showing.borrow().is_empty());

    append(&recording, [1; 16], 0, 2);
    follow(cx, 6.5, 2);

    assert_eq!(showing.borrow().len(), 1);
}

#[gpui::test]
fn an_app_first_seen_with_no_window_open_keeps_its_color_in_the_next_run(cx: &mut TestAppContext) {
    let recording = recorded("menu-bar-kept");
    let preferences = scratch::directory().join("menu-bar-kept.json");
    cx.update(|cx| preferences::install(preferences.clone(), cx));
    install(cx, &recording);

    follow(cx, 5.5, 3);

    let given = cx.update(|cx| preferences::colors(cx).board_kept());
    assert_eq!(given.len(), 2);
    assert_eq!(
        saved_colors(&preferences),
        serde_json::to_value(given).unwrap()
    );
}

#[gpui::test]
fn it_saves_the_colors_of_new_apps_together_every_ten_minutes(cx: &mut TestAppContext) {
    // Each save waits for the disk, and a Mac that builds software starts new Apps all the time.
    let recording = recorded("menu-bar-saves");
    let preferences = scratch::directory().join("menu-bar-saves.json");
    cx.update(|cx| preferences::install(preferences.clone(), cx));
    install(cx, &recording);
    follow(cx, 5.5, 3);
    let first = saved_colors(&preferences);

    append(&recording, [2; 16], 5, 3);
    follow(cx, 10.5, 12);
    let soon = saved_colors(&preferences);
    append(&recording, [3; 16], 600, 3);
    follow(cx, 605.5, 1);

    assert_eq!(soon, first);
    let given = cx.update(|cx| preferences::colors(cx).board_kept());
    assert_eq!(given.len(), 3);
    assert_eq!(
        saved_colors(&preferences),
        serde_json::to_value(given).unwrap()
    );
}

#[gpui::test]
fn it_saves_the_colors_of_new_apps_as_flightdeck_quits(cx: &mut TestAppContext) {
    let recording = recorded("menu-bar-quits");
    let preferences = scratch::directory().join("menu-bar-quits.json");
    cx.update(|cx| preferences::install(preferences.clone(), cx));
    install(cx, &recording);
    follow(cx, 5.5, 3);
    append(&recording, [2; 16], 5, 3);
    follow(cx, 10.5, 12);
    let given = cx.update(|cx| preferences::colors(cx).board_kept());
    assert_eq!(given.len(), 3);

    cx.quit();

    assert_eq!(
        saved_colors(&preferences),
        serde_json::to_value(given).unwrap()
    );
}

fn saved_colors(preferences: &Path) -> serde_json::Value {
    let saved = std::fs::read(preferences).unwrap();
    let mut saved: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    saved["app_colors"].take()
}

/// `seconds` after `FIRST`.
fn clock(seconds: f64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(FIRST) + Duration::from_secs_f64(seconds)
}

/// A recording whose three seconds from `FIRST` read two Apps.
fn recorded(label: &str) -> PathBuf {
    let path = recording_path(label);
    append(&path, [1; 16], 0, 2);
    path
}

/// Has `run` read `apps` Apps in three seconds from `seconds` after `FIRST`.
fn append(recording: &Path, run: [u8; 16], seconds: u64, apps: usize) {
    let recording = Recording::open(recording).unwrap();
    append_every_reading_of_apps(&recording, run, FIRST + seconds, apps);
}

/// Has the app keep the graph of `recording`, and gives what its layers are told.
fn install(cx: &TestAppContext, recording: &Path) -> Showing {
    let showing = Showing::default();
    let studio = Studio {
        stage: Some(Box::new(Told(Rc::clone(&showing)))),
        spaces: spaces(),
    };
    cx.update(|cx| super::install(recording.to_path_buf(), studio, cx));
    showing
}

/// Passes a tick of the app's timer `seconds` after `FIRST`, by which the recorder has written
/// `appended` ticks.
fn follow(cx: &TestAppContext, seconds: f64, appended: u64) {
    cx.update(|cx| super::follow(clock(seconds), Some(appended), cx));
    cx.run_until_parked();
}
