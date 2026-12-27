//! Goal: the menu bar keeps up with the recording at the least cost, with no window, and shows what
//! the user chose.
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
    append_every_reading_of_apps_by, recording_path,
};

/// What a core works for in a second.
const CORE_NS: i64 = 1_000_000_000;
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
    fn asks_again_for_the_same_tick_once_the_graphs_look_otherwise() {
        let mut schedule = read(4, 100);

        schedule.again();

        assert!(schedule.due(100));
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
    // The next read comes once five more seconds are written, and a busy Mac holds it up by one.
    let recording = recording_path("menu-bar-trails");
    append(&recording, [1; 16], 7, 2);
    let showing = install(cx, &recording);

    follow(cx, 10.5, 10);

    let showing = showing.borrow();
    let way = &showing.values().next().unwrap().way;
    let next_read = way.from + Duration::from_secs(6);
    assert!(way.at(next_read) <= seconds_f64(FIRST + 10));
}

#[gpui::test]
fn it_reads_the_two_points_its_line_bends_in_from(cx: &mut TestAppContext) {
    // A read a second past a point holds the least of the first one.
    let recording = recording_path("menu-bar-bends");
    append(&recording, [1; 16], 8, 2);
    let showing = install(cx, &recording);
    let read = GraphReader::new(recording, AppColors::default(), wanted()).read(FIRST + 12, &[]);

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

    cx.update(|cx| super::follow(clock(5.5), None, None, cx));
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

mod what_the_seconds_read {
    use collector::files::told::{Apps, Readings};
    use recording_files::lines::Line;

    use super::*;
    use crate::menu_bar_recent::tests::readings;

    /// Has the menu bar show a Mac whose graphics were busy for `percent` in each second from
    /// `FIRST` up to the one `seconds` after it, and gives the graphics' share it then shows.
    fn told(cx: &TestAppContext, seconds: u64, percent: f64) -> Option<f64> {
        let mut recent = Recent::default();
        for tick in 0..=seconds {
            let read = readings(tick, &[(Line::GpuActive, percent)]);
            let read = Readings {
                wall_second: FIRST + tick,
                ..read
            };
            recent.take(Duration::from_secs(tick), &read);
        }
        cx.update(|cx| super::super::follow(clock(5.5), None, Some(&recent), cx));
        graphics(cx)
    }

    fn graphics(cx: &TestAppContext) -> Option<f64> {
        cx.read(|cx| {
            let mut showings = cx.global::<MenuBar>().showings.iter();
            let graphics = showings.find(|showing| showing.reading == Reading::Graphics);
            graphics.unwrap().share
        })
    }

    #[gpui::test]
    fn shows_in_the_bars(cx: &mut TestAppContext) {
        install(cx, &recording_path("menu-bar-told"));

        assert_eq!(told(cx, 3, 50.0), Some(0.5));
    }

    #[gpui::test]
    fn takes_the_graph_on_without_the_files(cx: &mut TestAppContext) {
        let recording = recorded("menu-bar-heard");
        let showing = install(cx, &recording);
        follow(cx, 3.5, 2);
        let newest = || {
            let showing = showing.borrow();
            let way = &showing.values().next().unwrap().way;
            way.steps.last().unwrap().1
        };
        let read = newest();
        std::fs::remove_dir_all(&recording).unwrap();
        let mut recent = Recent::default();
        for tick in 0..=9 {
            let cores = [(Line::CpuBusySum, 20.0), (Line::LogicalCpus, 18.0)];
            let read = Readings {
                wall_second: FIRST + tick,
                ..readings(tick, &cores)
            };
            recent.take(Duration::from_secs(tick), &read);
            let apps = Apps::parse(&format!("apps 1 {tick} 1000000000 0 0"));
            recent.take_apps(&apps.unwrap());
        }

        cx.update(|cx| super::super::follow(clock(10.5), Some(9), Some(&recent), cx));
        cx.run_until_parked();

        assert!(newest() > read);
    }

    #[gpui::test]
    fn stays_until_the_next_is_due(cx: &mut TestAppContext) {
        // A new user has the bars change every two seconds.
        install(cx, &recording_path("menu-bar-stays"));
        told(cx, 2, 50.0);

        assert_eq!(told(cx, 3, 80.0), Some(0.5));
        assert_eq!(told(cx, 4, 80.0), Some(0.8));
    }

    #[gpui::test]
    fn names_a_second_the_bars_are_yet_to_show(cx: &mut TestAppContext) {
        // The bars change every two seconds, and the popover counts from the last one read.
        install(cx, &recording_path("menu-bar-between"));
        told(cx, 4, 50.0);

        told(cx, 5, 50.0);

        assert_eq!(cx.read(newest_second), Some(FIRST + 5));
    }

    #[gpui::test]
    fn names_the_newest_second_without_a_graph(cx: &mut TestAppContext) {
        // The popover says since when nobody read the Mac, whatever the menu bar shows.
        install(cx, &recording_path("menu-bar-newest"));

        told(cx, 4, 50.0);

        assert_eq!(cx.read(newest_second), Some(FIRST + 4));
    }

    #[gpui::test]
    fn gives_a_graph_the_color_of_a_level_at_once(cx: &mut TestAppContext) {
        // The recorder wrote no tick since the graph was read, which alone would have it wait.
        let mut choice = Choice::default();
        choice.of_mut(Reading::Processor).paint = Paint::Level;
        cx.update(|cx| cx.set_global(Chosen(choice)));
        install(cx, &recorded("menu-bar-level"));
        follow(cx, 5.5, 3);
        let usual = graph_color(cx);

        let busy = readings(9, &[(Line::CpuBusySum, 1000.0), (Line::LogicalCpus, 10.0)]);
        let mut recent = Recent::default();
        recent.take(Duration::from_secs(9), &busy);
        cx.update(|cx| super::super::follow(clock(5.5), Some(3), Some(&recent), cx));
        cx.run_until_parked();

        assert_ne!(graph_color(cx), usual);
    }

    /// The color of the one line of the processor's graph.
    fn graph_color(cx: &TestAppContext) -> String {
        cx.read(|cx| {
            let graphs = &cx.global::<MenuBar>().graphs;
            let lines = &graphs[0].panel.as_ref().unwrap().lines;
            assert_eq!(lines.len(), 1);
            lines[0].color.clone()
        })
    }

    #[gpui::test]
    fn goes_once_nobody_reads_the_mac(cx: &mut TestAppContext) {
        install(cx, &recording_path("menu-bar-untold"));
        told(cx, 3, 50.0);

        cx.update(|cx| super::super::follow(clock(9.5), None, None, cx));

        assert_eq!(graphics(cx), None);
    }
}

mod a_choice {
    use super::*;
    use crate::menu_bar_choice::{Form, GraphWidth};

    /// A choice of the processor's number alone, which needs nothing of the files.
    fn number() -> Choice {
        let mut choice = Choice::of_kept(&serde_json::json!({"readings": []}));
        choice.of_mut(Reading::Processor).toggle(Form::Number);
        choice
    }

    #[gpui::test]
    fn comes_back_in_the_next_run(cx: &mut TestAppContext) {
        let path = scratch::directory().join("menu-bar-chosen.json");
        cx.update(|cx| preferences::install(path.clone(), cx));
        cx.update(|cx| choose(number(), cx));

        cx.update(|cx| {
            preferences::remember_colors(cx);
            cx.set_global(Chosen::default());
            preferences::install(path, cx);
            install_choice(cx);
        });

        assert_eq!(cx.read(choice), number());
    }

    #[gpui::test]
    fn of_what_flightdeck_ships_is_not_kept(cx: &mut TestAppContext) {
        // A later Flightdeck may ship another, which a user who chose nothing then gets.
        let path = scratch::directory().join("menu-bar-shipped.json");
        cx.update(|cx| preferences::install(path, cx));
        cx.update(|cx| choose(number(), cx));

        cx.update(|cx| choose(Choice::default(), cx));

        assert_eq!(cx.read(preferences::menu_bar), None);
    }

    #[gpui::test]
    fn made_while_the_recorder_is_stopped_shows_in_the_graph(cx: &mut TestAppContext) {
        let recording = recorded("menu-bar-stopped");
        let first = install(cx, &recording);
        follow(cx, 5.5, 3);
        assert_eq!(first.borrow().len(), 1);

        let mut wide = Choice::default();
        wide.graph_width = GraphWidth::Wide;
        let second = Showing::default();
        cx.update(|cx| {
            choose(wide, cx);
            arranged(vec![(Reading::Processor, Some(studio(&second)))], cx);
            super::super::follow(clock(6.5), None, None, cx);
        });
        cx.run_until_parked();

        assert_eq!(second.borrow().len(), 1);
    }

    #[gpui::test]
    fn without_a_reading_forgets_what_each_app_had_of_it(cx: &mut TestAppContext) {
        // The reading may come back hours later, when its Apps have others at work.
        install(cx, &recorded("menu-bar-left-out"));
        follow(cx, 5.5, 3);
        let kept = |cx: &TestAppContext| {
            let apps = cx.read(|cx| cx.global::<MenuBar>().apps.clone());
            apps.contains_key(&Reading::Processor)
        };
        assert!(kept(cx));

        let mut without = Choice::default();
        without.of_mut(Reading::Processor).toggle(Form::Graph);
        cx.update(|cx| {
            choose(without, cx);
            arranged(Vec::new(), cx);
        });

        assert!(!kept(cx));
    }

    #[gpui::test]
    fn without_a_graph_leaves_the_files_unread(cx: &mut TestAppContext) {
        let recording = recorded("menu-bar-numbers");
        let showing = install(cx, &recording);
        cx.update(|cx| {
            choose(number(), cx);
            arranged(Vec::new(), cx);
        });

        follow(cx, 5.5, 3);

        assert!(showing.borrow().is_empty());
        assert!(cx.read(|cx| cx.global::<MenuBar>().reader.is_none()));
    }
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

/// Has `run` read `apps` Apps in three seconds from `seconds` after `FIRST`, each of which kept at
/// least a core busy, since the menu bar shows nothing of one that did next to nothing.
fn append(recording: &Path, run: [u8; 16], seconds: u64, apps: usize) {
    let recording = Recording::open(recording).unwrap();
    append_every_reading_of_apps_by(&recording, run, (FIRST + seconds, CORE_NS), apps);
}

/// What a new user's graphs need of the files.
fn wanted() -> Wanted {
    Wanted::of(&Choice::default()).unwrap()
}

/// Has the app keep the graph of `recording`, and gives what its layers are told.
fn install(cx: &TestAppContext, recording: &Path) -> Showing {
    let showing = Showing::default();
    let studios = vec![(Reading::Processor, Some(studio(&showing)))];
    cx.update(|cx| super::install(recording.to_path_buf(), studios, cx));
    showing
}

/// A studio whose layers tell `showing` what they are told.
fn studio(showing: &Showing) -> Studio {
    Studio {
        stage: Some(Box::new(Told(Rc::clone(showing)))),
        spaces: spaces(),
    }
}

/// Passes a tick of the app's timer `seconds` after `FIRST`, by which the recorder has written
/// `appended` ticks.
fn follow(cx: &TestAppContext, seconds: f64, appended: u64) {
    cx.update(|cx| super::follow(clock(seconds), Some(appended), None, cx));
    cx.run_until_parked();
}
