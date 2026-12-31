//! What the charts read while the pointer drags the range over the strip of twelve minutes, a sixth
//! of which is two minutes, and what the page says meanwhile.
use std::path::PathBuf;

use gpui::{Modifiers, MouseButton, MouseMoveEvent, PlatformInput, TestAppContext};
use recording_files::level::Level;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::machine::detail::{
    SENSOR_LIST_COMPLETE, TEMPERATURE_AGE_NS, TEMPERATURE_CELSIUS, TEMPERATURE_COUNT,
};
use recording_files::second::{MachineValue, Series};

use super::flow_started::{started_programs, started_second};
use super::{Board, MORNING};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::board_strip::REST;
use crate::live_dashboard::files_chart::tests::window_from_files_on;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::BoardTable;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::live_simple::SIMPLE_ROUTE;
use crate::time_range::Range;

const SECONDS: u64 = 12 * 60;
/// The builder works from here on, and leads the newest five minutes.
const BUILDS_FROM: u64 = 8 * 60;

/// A recording of `SECONDS` from `MORNING`, whose one sensor reads a degree more each second.
fn minutes_recording(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..SECONDS {
        let mut second = started_second(tick, tick >= BUILDS_FROM);
        let celsius = f32::from(u16::try_from(tick).unwrap() + 1).to_bits();
        let sensors = [
            (SENSOR_LIST_COMPLETE, 1),
            (TEMPERATURE_CELSIUS, i64::from(celsius)),
            (TEMPERATURE_AGE_NS, 0),
            (TEMPERATURE_COUNT, 1),
        ];
        (second.machine).extend(sensors.map(|(reading, value)| MachineValue {
            series: Series {
                reading,
                instance: 0,
            },
            value,
        }));
        assert_eq!(appender.append(&second, started_programs), Outcome::Written);
    }
    appender.close();
    path
}

impl Board {
    /// Page `route` over the newest `seconds` of those minutes, once its strip has been read.
    fn open_with_minutes(cx: &mut TestAppContext, route: &str, label: &str, seconds: u64) -> Self {
        let recording = minutes_recording(label);
        let (page, context) = window_from_files_on(cx, route, recording, MORNING + SECONDS);
        let mut board = Self { page, context };
        board.tick();
        board.show(Range::Last(seconds));
        board
    }

    /// Has the pointer that holds the strip stand still for as long as it takes to rest.
    fn rest_on_strip(&mut self) {
        self.context.executor().advance_clock(REST);
        self.context.run_until_parked();
    }

    /// The two Apps the key of the processor's graph names first.
    fn leaders(&self) -> Vec<String> {
        self.page.read_with(&self.context, |page, _| {
            let chart = page.files_chart.as_ref().unwrap();
            let mut panels = chart.panels.iter();
            let panel = panels.find(|panel| panel.id == "board-cpu").unwrap();
            let named = panel.board.owners.named.iter().take(2);
            named.map(|&line| panel.lines[line].name.clone()).collect()
        })
    }

    /// The spans the charts read.
    fn level(&self) -> Level {
        self.page.read_with(&self.context, |page, _| {
            page.files_chart.as_ref().unwrap().points.level()
        })
    }
}

#[gpui::test]
fn the_charts_draw_every_second_once_the_pointer_rests(cx: &mut TestAppContext) {
    // Goal: the charts keep up with a drag, and tell every second of the place it stops at.
    // Method: pull five minutes back, let the pointer stand still, and pull them on, reading the
    // spans the charts drew at each step.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-rests", 300);
    assert_eq!(board.level(), Level::Second);

    board.press_strip(5.0);
    board.pull_strip(4.0);
    let moving = (board.stands(), board.level());
    board.rest_on_strip();
    let resting = (board.stands(), board.level());
    board.pull_strip(3.0);

    assert_eq!(moving, ((300, 599, false), Level::TenSeconds));
    assert_eq!(resting, ((300, 599, false), Level::Second));
    assert_eq!(board.stands(), (180, 479, false));
    assert_eq!(board.level(), Level::TenSeconds);
    board.close();
}

#[gpui::test]
fn the_charts_draw_every_second_once_the_strip_is_let_go(cx: &mut TestAppContext) {
    // Goal: a drag ends in the same charts whether or not the pointer rested before it let go.
    // Method: pull the range and let go at once, and then pull it away and let go where it was.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-let-go", 300);

    board.drag_strip(5.0, 4.0);
    let moved = (board.stands(), board.level());
    board.press_strip(4.0);
    board.pull_strip(3.0);
    let away = board.level();
    board.pull_strip(4.0);
    board.release_strip(4.0);

    assert_eq!(moved, ((300, 599, false), Level::Second));
    assert_eq!(away, Level::TenSeconds);
    assert_eq!((board.stands(), board.level()), moved);
    board.close();
}

#[gpui::test]
fn the_key_names_the_apps_in_order_once_the_strip_is_let_go(cx: &mut TestAppContext) {
    // Goal: the names under a graph read from the App that did most in the range the user let go
    // of, as the table beside it does, and not from the one that led where the drag began.
    // Method: the builder leads the newest five minutes. Pull them three minutes back, to where it
    // ran for the last minute alone and the tool did twice as much, and let go there.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-key", 300);
    assert_eq!(board.leaders(), ["Builder", "tool"]);

    board.press_strip(5.0);
    board.pull_strip(3.5);
    let moving = board.leaders();
    board.release_strip(3.5);

    assert_eq!(board.stands(), (240, 539, false));
    assert_eq!(moving, ["Builder", "tool"]);
    assert_eq!(board.leaders(), ["tool", "Builder"]);
    board.close();
}

#[gpui::test]
fn the_key_of_two_minutes_names_the_apps_in_order_once_the_strip_is_let_go(
    cx: &mut TestAppContext,
) {
    // Goal: as above for a range so short that the drag itself reads every second, so that letting
    // go changes nothing but the order.
    // Method: pull two minutes back in two steps, to where the builder ran for a third of them and
    // the tool did a little more, and let go there.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-key-short", 120);
    assert_eq!(board.leaders(), ["Builder", "tool"]);

    board.press_strip(5.5);
    board.pull_strip(4.75);
    board.pull_strip(3.8125);
    let moving = (board.leaders(), board.level());
    board.release_strip(3.8125);

    assert_eq!(board.stands(), (398, 517, false));
    assert_eq!(
        moving,
        (vec!["Builder".into(), "tool".into()], Level::Second)
    );
    assert_eq!(board.leaders(), ["tool", "Builder"]);
    board.close();
}

#[gpui::test]
fn the_averages_beside_the_graphs_stay_through_a_drag(cx: &mut TestAppContext) {
    // Goal: the row under a graph never goes empty while the user drags the range. Method: pull
    // five minutes back, and count the seconds the processor's average is of before and after.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-averages", 300);
    let averaged = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let graph = page.board_graphs().graph("board-cpu").unwrap();
            let whole = graph.split().unwrap().whole.as_ref().unwrap();
            page.files_board_line_range(whole.line).unwrap().seconds
        })
    };
    let before = averaged(&board);

    board.press_strip(5.0);
    board.pull_strip(4.0);

    assert_eq!(board.stands(), (300, 599, false));
    assert_eq!(board.level(), Level::TenSeconds);
    assert_eq!((before, averaged(&board)), (300, 300));
    board.close();
}

#[gpui::test]
fn a_range_shorter_than_five_minutes_draws_every_second_as_it_moves(cx: &mut TestAppContext) {
    // Goal: a drag of a minute never leaves a handful of points to go by. Method: pull a range a
    // second short of five minutes back.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-short", 299);

    board.press_strip(5.0);
    board.pull_strip(4.0);

    assert_eq!(board.stands(), (301, 599, false));
    assert_eq!(board.level(), Level::Second);
    board.close();
}

#[gpui::test]
fn a_second_picked_is_told_through_a_drag(cx: &mut TestAppContext) {
    // Goal: the page never says a second reads what another one did. Method: pick a second before
    // the builder worked, and pull the range's end on, then to the newest second, which lets go of
    // the one picked, and back.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-picked", 300);
    let (first, last) = (MORNING, MORNING + 359);
    board.show(Range::Between { first, last });
    let picked = MORNING + 100;
    (board.page).update(&mut board.context, |page, cx| page.pin_second(picked, cx));
    board.context.run_until_parked();
    let told = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let table = page.files_board_table().cloned();
            (page.pinned_second(), page.files_summary().cloned(), table)
        })
    };
    let before = told(&board);
    assert_eq!(before.0, Some(picked));

    board.press_strip(3.0);
    board.pull_strip(4.0);
    let pulled = (board.stands(), board.level(), told(&board));
    board.pull_strip(6.0);
    let newest = told(&board);
    board.pull_strip(3.5);

    assert_eq!(pulled.0, (0, 479, false));
    assert_eq!(pulled.1, Level::TenSeconds);
    assert_eq!(pulled.2, before);
    assert_eq!(newest.0, None);
    assert_ne!(newest, before);
    assert_eq!(told(&board), before);
    board.close();
}

#[gpui::test]
fn the_sensors_stay_through_a_drag(cx: &mut TestAppContext) {
    // Goal: the list of the sensors never goes empty under a drag, which would move what stands
    // below it, and never takes the readings of one second for another's.
    // Method: pull the newest five minutes back, reading the list and the second the page says it
    // is of at each step, and then let the pointer rest.
    let mut board = Board::open_with_minutes(cx, "power-dashboard", "glance-sensors", 300);
    let hottest = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let survey = page.files_board_temperatures()?;
            Some((page.readouts_second(), survey.readings[0].celsius?))
        })
    };
    assert_eq!(hottest(&board), Some((None, 720.0)));

    board.press_strip(5.0);
    for to in [4.0, 3.5, 3.0] {
        board.pull_strip(to);
        assert_eq!(board.level(), Level::TenSeconds);
        assert_eq!(hottest(&board), Some((Some(MORNING + 719), 720.0)));
    }
    board.rest_on_strip();
    assert_eq!(hottest(&board), Some((Some(MORNING + 479), 480.0)));
    board.close();
}

#[gpui::test]
fn the_page_asks_what_started_a_program_once_the_pointer_rests(cx: &mut TestAppContext) {
    // Goal: the charts of Simple keep up with a drag past one program after another.
    // Method: pull the newest five minutes, which the builder leads, back to five that a tool
    // Terminal started leads, and read what the page says of it before and after the pointer rests.
    let mut board = Board::open_with_minutes(cx, SIMPLE_ROUTE, "glance-started", 300);
    let says = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let (part, app) = page.simple_leader().unwrap();
            page.started_sentence((part, &app))
        })
    };

    board.press_strip(5.0);
    board.pull_strip(3.0);
    let moving = says(&board);
    board.rest_on_strip();

    assert_eq!(moving, None);
    assert_eq!(says(&board).as_deref(), Some("Terminal started it."));
    board.close();
}

/// Whether the page has yet to list every process of where it stands.
fn awaits_processes(page: &LiveDashboard) -> bool {
    page.files_board_processes_awaited()
}

impl Board {
    /// The processes the page lists.
    fn listed(&self) -> BoardTable {
        let listed = |page: &LiveDashboard, _: &_| page.files_board_table().cloned();
        self.page.read_with(&self.context, listed).unwrap()
    }

    /// Whether the page lists what it did not when it `listed`.
    fn lists_others(&self, listed: &BoardTable) -> bool {
        self.listed() != *listed
    }

    /// Has the pointer that holds the strip rest beside a list of every process, until the page is
    /// as `rested` says, and move on at once to `minutes` into the recording.
    fn move_on_once(&mut self, rested: fn(&LiveDashboard) -> bool, minutes: f32) {
        self.press_strip(5.0);
        self.pull_strip(4.0);
        self.context.dispatcher.scheduler().clock().advance(REST);
        assert!(self.runs_until(rested));

        let position = self.strip_at(minutes);
        self.context.update(|window, cx| {
            let moved = PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            });
            window.dispatch_event(moved, cx);
        });
    }
}

/// Moves the pointer on from where it rested once the page is as `rested` says, and asserts that
/// the graphs follow it before the processes of the place it left are listed.
fn graphs_follow_from(cx: &mut TestAppContext, label: &str, rested: fn(&LiveDashboard) -> bool) {
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, label, 300);

    board.press("board-lists:Processes");
    let listed = board.listed();
    board.move_on_once(rested, 3.0);
    let followed = board.runs_until(|page| {
        let first = page.view_window().map(|window| window.first - MORNING);
        first == Some(180)
    });

    let list_first = board.lists_others(&listed);
    assert_eq!([followed, list_first], [true, false]);
    board.rest_on_strip();
    assert_eq!(
        (board.stands(), board.level()),
        ((180, 479, false), Level::Second)
    );
    assert!(board.lists_others(&listed));
    board.close();
}

#[gpui::test]
fn the_graphs_follow_a_drag_that_goes_on_before_they_were_read(cx: &mut TestAppContext) {
    // Goal: with the processes listed, a pointer that rests on its way and moves on moves the
    // graphs with it. Method: move on while the graphs are read for where it rested.
    graphs_follow_from(cx, "glance-processes-read", LiveDashboard::files_loading);
}

#[gpui::test]
fn the_graphs_follow_a_drag_that_goes_on_before_the_processes_are_listed(cx: &mut TestAppContext) {
    // Goal: as above, though a list of a day takes seconds. Method: move on while the processes of
    // where it rested are listed.
    graphs_follow_from(cx, "glance-processes-list", awaits_processes);
}

#[gpui::test]
fn a_pointer_that_stops_leaves_the_page_nothing_to_read(cx: &mut TestAppContext) {
    // Goal: a page never reads the same place over and over while a drag stands still, with the
    // processes there still to list.
    // Method: over an opened recording, whose graphs are read with every list, move the pointer by
    // less than a second while the graphs are read for where it rested, and wait for the reads
    // to end though the clock stands.
    let label = "glance-processes-stop";
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, label, 300);
    let opened = minutes_recording("glance-processes-opened");
    board.page.update(&mut board.context, |page, cx| {
        page.begin_recording(opened, cx).detach();
    });
    board.context.run_until_parked();
    board.tick();
    board.show(Range::Last(300));
    board.press("board-lists:Processes");

    board.move_on_once(LiveDashboard::files_loading, 4.001);

    assert!(board.runs_until(|page| !page.files_loading()));
    board.rest_on_strip();
    assert!(
        !board
            .page
            .read_with(&board.context, |page, _| awaits_processes(page))
    );
    board.close();
}

#[gpui::test]
fn an_opened_row_keeps_what_ran_under_it_while_the_range_is_dragged(cx: &mut TestAppContext) {
    // Goal: the graphs follow the pointer whatever row is open, the row never closes under it, and
    // it shows its own range once the pointer rests.
    // Method: open a program, pull five minutes back by a third of a minute, and let the pointer
    // stand still, reading what is under the row and whether it is still to be read at each step.
    let mut board = Board::open_with_minutes(cx, EVERYTHING_ROUTE, "glance-opened", 300);
    board.press("board-lists:Programs");
    board.press("board-open:builder");
    let before = board.under();

    board.press_strip(5.0);
    board.pull_strip(4.7);
    let moving = (board.under(), board.awaits());
    board.rest_on_strip();

    assert_eq!(moving, (before, true));
    assert!(!board.awaits());
    board.close();
}
