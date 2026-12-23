//! What the module that lists What happened shows, and what a press on it does.
use std::path::PathBuf;

use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;

use super::super::everything_tests::process;
use super::super::recordings::two_apps;
use super::super::tests::{MORNING, SECOND_NS, window_from_files_on};
use super::Board;
use crate::live_board::{Module, place};
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};

/// The minute from `MORNING` in which Steady used five cores from the twentieth second to the
/// thirty fifth, and next to nothing before and after.
fn worked_recording(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..60 {
        let mut second = Second::new();
        tick_at(&mut second, MORNING + tick, tick);
        let cpu_ns = if (20..35).contains(&tick) {
            5 * SECOND_NS
        } else {
            SECOND_NS / 100
        };
        second.processes.push(process(0, cpu_ns, 1 << 30));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// A dashboard over that minute with What happened alone.
fn open(cx: &mut TestAppContext, label: &str) -> Board {
    let path = worked_recording(label);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(crate::time_range::Range::Last(60), cx);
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
