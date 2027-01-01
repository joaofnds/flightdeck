//! What the module that lists What happened shows, and what a press on it does.
use std::path::PathBuf;

use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{MachineValue, Second};

use super::super::everything_tests::process;
use super::super::recordings::two_apps;
use super::super::tests::{MORNING, SECOND_NS, window_from_files_on};
use super::Board;
use crate::live_board::{Module, place};
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};

/// The minute from `MORNING` in which Steady used one of two cores from the twentieth second to
/// the thirty fifth, and most of the other in one of them, and next to nothing before and after.
fn worked_recording(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..60 {
        let mut second = Second::new();
        tick_at(&mut second, MORNING + tick, tick);
        let cpu_ns = match tick {
            25 => 8 * SECOND_NS / 5,
            20..35 => SECOND_NS,
            _ => SECOND_NS / 100,
        };
        second.processes.push(process(0, cpu_ns, 1 << 30));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// The four minutes from `MORNING` in whose every second the Mac read what `reading` gives.
fn machine_recording(label: &str, reading: impl Fn(u64) -> MachineValue) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..240 {
        let mut second = Second::new();
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(reading(tick));
        second.processes.push(process(0, SECOND_NS / 100, 1 << 30));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// A dashboard over that minute with What happened alone.
fn open(cx: &mut TestAppContext, label: &str) -> Board {
    open_over(cx, worked_recording(label), (MORNING + 60, 60))
}

/// The same over the last `seconds` of the recording at `path`, whose newest reading is that before
/// `end`.
fn open_over(cx: &mut TestAppContext, path: PathBuf, (end, seconds): (u64, u64)) -> Board {
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, end);
    page.update(&mut context, |page, cx| {
        page.set_range(crate::time_range::Range::Last(seconds), cx);
        page.board.dashboard.modules = vec![(Module::Happened, place(0, 0, 6, 8))];
        page.submit();
        cx.notify();
    });
    context.run_until_parked();
    Board { page, context }
}

#[gpui::test]
fn it_lists_what_graphs_that_are_not_on_the_dashboard_read(cx: &mut TestAppContext) {
    // Goal: the module says what happened wherever the user puts it. Method: put it on a dashboard
    // without a graph, over a minute in which an App worked hard for fifteen seconds.
    let mut board = open(cx, "happened-alone");

    let list = board
        .page
        .read_with(&board.context, |page, _| page.happened_list().unwrap());

    assert_eq!(list.len(), 1);
    assert_eq!(list[0].title, "Steady worked hard");
    assert_eq!(list[0].seconds, MORNING + 20..MORNING + 35);
    assert!(board.shows("board-happening:0"));
    board.close();
}

#[gpui::test]
fn it_says_how_far_a_reading_went_where_the_graphs_read_means(cx: &mut TestAppContext) {
    // Goal: "up to" names the highest second and not the highest mean the graphs draw.
    // Method: read the fans over two hours, in spans of a minute, faster in one second.
    let path = machine_recording("happened-highest", |tick| {
        let speed = match tick {
            90 => 5_600.0,
            60..180 => 5_200.0,
            _ => 1_350.0,
        };
        files_value("fan_rpm", 0, speed)
    });
    let board = open_over(cx, path, (MORNING + 240, 7_200));

    let list = board
        .page
        .read_with(&board.context, |page, _| page.happened_list().unwrap());

    let fans = list.iter().find(|told| told.title == "The fans spun up");
    assert_eq!(fans.unwrap().details[0], "Up to 5,600 rpm");
    board.close();
}

#[gpui::test]
fn it_tells_of_busy_graphics(cx: &mut TestAppContext) {
    // Goal: what the graphics read reaches the list. Method: keep them busy for the second and
    // third of four minutes.
    let path = machine_recording("happened-graphics", |tick| {
        let busy = (60..180).contains(&tick);
        let active_ns = if busy { 900_000_000.0 } else { 100_000_000.0 };
        files_value("gpu_state_active_ns", 0, active_ns)
    });
    let board = open_over(cx, path, (MORNING + 240, 240));

    let list = board
        .page
        .read_with(&board.context, |page, _| page.happened_list().unwrap());

    assert_eq!(list.len(), 1);
    assert_eq!(list[0].title, "The graphics were busy");
    assert_eq!(list[0].seconds, MORNING + 60..MORNING + 180);
    board.close();
}

#[gpui::test]
fn what_an_app_did_is_still_told_while_it_is_singled_out(cx: &mut TestAppContext) {
    // Goal: following one App loses none of what it did. Method: single out the App that worked
    // hard, and read the list before and after.
    let mut board = open(cx, "happened-singled");
    let list = |board: &Board| {
        let page = &board.page;
        page.read_with(&board.context, |page, _| page.happened_list().unwrap())
    };
    let before = list(&board);

    board.page.update(&mut board.context, |page, cx| {
        let steady = page.files_board_table().unwrap().apps[0].key.clone();
        page.board_single_out(&steady, cx);
    });
    board.context.run_until_parked();

    assert_eq!(before[0].title, "Steady worked hard");
    assert_eq!(list(&board), before);
    board.close();
}

#[gpui::test]
fn a_press_shows_the_stretch_in_every_graph(cx: &mut TestAppContext) {
    // Goal: the list leads to what the graphs show of each thing on it. Method: press the only one,
    // and read the seconds the graphs then show.
    let mut board = open(cx, "happened-press");

    board.press("board-happening:0");

    let window = board
        .page
        .read_with(&board.context, |page, _| page.view_window().unwrap());
    assert_eq!(window.first, MORNING + 10);
    assert_eq!(window.span, 35);
    board.close();
}

#[gpui::test]
fn a_narrow_list_leaves_out_what_it_has_no_room_for_whole(cx: &mut TestAppContext) {
    // Goal: no reader meets a number cut short. Method: narrow the module until not all said of the
    // one thing on it fits, and see where each part of that stands.
    let mut board = open(cx, "happened-narrow");
    let lines = |board: &mut Board| {
        ["board-happening:0:0", "board-happening:0:1"]
            .map(|said| board.context.debug_bounds(said).unwrap())
            .map(|said| (said.top(), said.right()))
    };
    let wide = lines(&mut board);
    board.page.update(&mut board.context, |page, cx| {
        for (module, place) in &mut page.board.dashboard.modules {
            if *module == Module::Happened {
                place.columns = 3;
            }
        }
        cx.notify();
    });
    board.context.run_until_parked();
    let row = board.context.debug_bounds("board-happening:0").unwrap();
    let narrow = lines(&mut board);

    assert_eq!(wide[0].0, wide[1].0);
    assert!(narrow[0].1 <= row.right());
    assert!(narrow[1].0 > narrow[0].0, "{narrow:?}");
    board.close();
}

#[gpui::test]
fn a_list_that_fits_its_module_leaves_the_wheel_to_the_page(cx: &mut TestAppContext) {
    // Goal: the page scrolls wherever the pointer is, but over a list that scrolls itself, and
    // a list whose last row is in view never looks like one that goes on. Method: stand a list of
    // one over a module that ends below the window, look for the fade over the last row, and turn
    // the wheel down over the list.
    let mut board = open(cx, "happened-wheel");
    board.page.update(&mut board.context, |page, cx| {
        page.board
            .dashboard
            .modules
            .push((Module::ThisMac, place(0, 8, 6, 60)));
        cx.notify();
    });
    board.context.run_until_parked();
    let happening = board.context.debug_bounds("board-happening:0").unwrap();

    let fades = board.context.debug_bounds("rows-fade").is_some();
    board.context.simulate_event(gpui::ScrollWheelEvent {
        position: happening.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-40.0))),
        ..Default::default()
    });
    board.context.run_until_parked();

    let scrolled = board
        .page
        .read_with(&board.context, |page, _| page.board.scrolled);
    assert_eq!((fades, scrolled), (false, gpui::px(40.0)));
    board.close();
}
