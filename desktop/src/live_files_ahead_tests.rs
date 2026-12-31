//! What the pointer over a tab or a range has the files read before the press.
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Modifiers, MouseButton, TestAppContext, px};

use super::super::everything_tests::{append_tick, recording};
use super::super::hold_tests::newest_second;
use super::super::tests::{wall_second, window_from_files_after};
use super::{Board, MORNING};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::range_words::Asked;

const MEMORY: &str = "memory-dashboard";
const MEMORY_TAB: &str = "board-tab-memory-dashboard";

impl Board {
    pub(super) fn point_at_control(&mut self, control: &'static str) {
        let place = self.context.debug_bounds(control).unwrap().center();
        self.move_to(place);
    }

    /// Turns to Memory, and gives whether the frame that answers has its readings, though it waits
    /// for no read that goes on.
    fn memory_at_once(&mut self) -> bool {
        self.context.executor().set_block_on_ticks(1..=1);
        self.page
            .update(&mut self.context, |page, cx| page.navigate(MEMORY, cx));
        self.page
            .read_with(&self.context, |page, _| page.files_answer_shown())
    }

    /// Opens the list of ranges and points at the past minute.
    fn point_at_minute(&mut self) {
        self.press("time-range");
        self.point_at_control("board-range:1m");
    }

    /// Picks the past minute, and gives whether the frame that answers has its readings, though it
    /// waits for no read that goes on.
    fn minute_at_once(&mut self) -> bool {
        self.context.executor().set_block_on_ticks(1..=1);
        self.page.update(&mut self.context, |page, cx| {
            page.show_asked(Asked::Past(60), cx);
        });
        self.page
            .read_with(&self.context, |page, _| page.files_range_read())
    }

    /// Whether the files are read for a page the user has yet to turn to.
    fn reads_ahead(&self) -> bool {
        self.page.read_with(&self.context, |page, _| {
            page.files_chart.as_ref().unwrap().ahead.is_some()
        })
    }

    fn clock_at(&mut self, second: u64) {
        self.page.update(&mut self.context, |page, _| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(second));
        });
    }

    /// Has the files read as a change of them does.
    pub(super) fn wake(&mut self) {
        self.page
            .update(&mut self.context, LiveDashboard::files_chart_wake);
        self.context.run_until_parked();
    }
}

#[gpui::test]
fn a_page_whose_tab_the_pointer_is_over_is_there_as_it_is_pressed(cx: &mut TestAppContext) {
    // Goal: the user waits for no file on the way to another page.
    // Method: turn to Memory while no read ends in time, once with the pointer elsewhere and once
    // after it came to Memory's tab.
    let mut elsewhere = Board::open(cx, "ahead-elsewhere");
    assert!(!elsewhere.memory_at_once());
    elsewhere.close();

    let mut board = Board::open(cx, "ahead");
    board.point_at_control(MEMORY_TAB);
    assert!(board.shows("board-cores-plot"));

    assert!(board.memory_at_once());
    assert!(!board.reads_ahead());
    board.close();
}

#[gpui::test]
fn a_page_read_ahead_reads_every_chart_it_places(cx: &mut TestAppContext) {
    // Goal: a page read ahead lacks nothing the user would then see come in.
    // Method: turn to Memory from its tab, and name the charts its read took.
    let mut board = Board::open(cx, "ahead-charts");
    board.point_at_control(MEMORY_TAB);

    board.memory_at_once();

    let (placed, read) = board.page.read_with(&board.context, |page, _| {
        let chart = page.files_chart.as_ref().unwrap();
        (page.board_placed(), chart.read_shown.clone().unwrap())
    });
    assert_eq!(placed.difference(&read).count(), 0, "{read:?}");
    assert_ne!(placed, BTreeSet::new());
    board.close();
}

#[gpui::test]
fn a_page_read_ahead_keeps_the_watch_on_the_files(cx: &mut TestAppContext) {
    // Goal: the page turned to goes on with the watch of the page before it, so it misses no change
    // between the two.
    // Method: open the board in a window that wakes as its files change, turn to Memory from its
    // tab, and ask whether a watch follows the files, before and after.
    let path = recording("ahead-watch");
    let (page, context) =
        window_from_files_after(cx, EVERYTHING_ROUTE, path, MORNING + 6, |page| {
            page.files_chart_wake_with(Arc::new(|| {}));
        });
    let mut board = Board { page, context };
    let watched = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            page.files_chart.as_ref().unwrap().watch.is_some()
        })
    };
    let before = watched(&board);
    board.point_at_control(MEMORY_TAB);

    assert!(board.memory_at_once());

    assert_eq!([before, watched(&board)], [true, true]);
    board.close();
}

#[gpui::test]
fn a_tab_turns_to_its_page_as_the_button_goes_down(cx: &mut TestAppContext) {
    // Goal: a tab answers the press itself, as the tabs of Safari and Finder do, and not the end of
    // it. Method: hold the button down on Memory's tab, and let it go.
    let mut board = Board::open(cx, "ahead-down");
    let tab = board.context.debug_bounds(MEMORY_TAB).unwrap().center();
    let route = |board: &Board| {
        board
            .page
            .read_with(&board.context, |page, _| page.request.route.clone())
    };
    let (left, keys) = (MouseButton::Left, Modifiers::none());

    board.context.simulate_mouse_down(tab, left, keys);
    let down = route(&board);
    board.context.simulate_mouse_up(tab, left, keys);

    assert_eq!([down.as_str(), route(&board).as_str()], [MEMORY, MEMORY]);
    board.close();
}

#[gpui::test]
fn a_tab_the_pointer_left_has_nothing_read(cx: &mut TestAppContext) {
    // Goal: a pointer that crosses the tabs on its way elsewhere leaves no page in memory.
    // Method: point at Memory's tab, then away from every tab.
    let mut board = Board::open(cx, "ahead-left");
    board.point_at_control(MEMORY_TAB);
    assert!(board.reads_ahead());

    board.move_to(gpui::point(px(1.0), px(1.0)));

    assert!(!board.reads_ahead());
    board.close();
}

#[gpui::test]
fn a_page_read_ahead_follows_the_recording(cx: &mut TestAppContext) {
    // Goal: a page the pointer waited on before the press shows no older second than the page left.
    // Method: record a second more while the pointer is over Memory's tab, and turn to it.
    let (mut board, mut appender) = Board::open_before_surge(cx, "ahead-follows");
    board.point_at_control(MEMORY_TAB);
    append_tick(&mut appender, 6, false);
    appender.close();
    board.wake();

    assert!(board.memory_at_once());

    assert_eq!(newest_second(&board.page, &board.context), MORNING + 6);
    board.close();
}

#[gpui::test]
fn a_pointer_left_on_a_tab_has_its_page_read_for_a_while_alone(cx: &mut TestAppContext) {
    // Goal: a pointer that rests on a tab for good doesn't double what the app costs.
    // Method: point at Memory's tab, and have the files change four and then six seconds on.
    let mut board = Board::open(cx, "ahead-rests");
    board.point_at_control(MEMORY_TAB);

    let kept = [4, 2].map(|seconds| {
        board
            .context
            .executor()
            .advance_clock(Duration::from_secs(seconds));
        board.wake();
        board.reads_ahead()
    });

    assert_eq!(kept, [true, false]);
    board.close();
}

#[gpui::test]
fn a_range_the_pointer_is_over_is_there_as_it_is_pressed(cx: &mut TestAppContext) {
    // Goal: the user waits for no file on the way to another range.
    // Method: pick the past minute while no read ends in time, once with the pointer elsewhere and
    // once after it came to that range in the list.
    let mut elsewhere = Board::open(cx, "ahead-range-elsewhere");
    elsewhere.press("time-range");
    assert!(!elsewhere.minute_at_once());
    elsewhere.close();

    let mut board = Board::open(cx, "ahead-range");
    board.point_at_minute();

    assert!(board.minute_at_once());
    assert!(!board.reads_ahead());
    board.close();
}

#[gpui::test]
fn a_range_read_ahead_follows_the_recording(cx: &mut TestAppContext) {
    // Goal: a range the pointer waited on before the press ends at the newest second, and what was
    // read for it still answers the press.
    // Method: record a second more and move the clock on by one while the pointer is over the past
    // minute, and pick it.
    let (mut board, mut appender) = Board::open_before_surge(cx, "ahead-range-follows");
    board.point_at_minute();
    append_tick(&mut appender, 6, false);
    appender.close();
    board.clock_at(MORNING + 13);
    board.wake();

    assert!(board.minute_at_once());

    assert_eq!(newest_second(&board.page, &board.context), MORNING + 6);
    board.close();
}

#[gpui::test]
fn a_range_read_ahead_of_a_held_second_is_that_of_the_present(cx: &mut TestAppContext) {
    // Goal: a range picked while a second is held lets it go, so what was read for it is the
    // present's.
    // Method: hold a second, point at the past minute, and pick it.
    let mut board = Board::open(cx, "ahead-range-held");
    board.keys("space");
    assert!(
        board
            .page
            .read_with(&board.context, |page, _| page.holds_second())
    );
    board.point_at_minute();

    assert!(board.minute_at_once());

    assert_eq!(newest_second(&board.page, &board.context), MORNING + 5);
    board.close();
}

#[gpui::test]
fn a_range_read_ahead_leaves_the_list_of_every_process(cx: &mut TestAppContext) {
    // Goal: a pointer on a range never has a day's processes listed, which takes seconds the press
    // would then wait for.
    // Method: list the processes, point at the past minute, and pick it.
    let mut board = Board::open(cx, "ahead-range-list");
    board.press("board-lists:Processes");
    board.point_at_minute();

    assert!(board.minute_at_once());

    let awaited = |page: &LiveDashboard, _: &_| page.files_board_processes_awaited();
    assert!(board.page.read_with(&board.context, awaited));
    board.context.run_until_parked();
    assert!(!board.page.read_with(&board.context, awaited));
    board.close();
}

#[gpui::test]
fn a_range_the_pointer_left_has_nothing_read(cx: &mut TestAppContext) {
    // Goal: a pointer that crosses the ranges on its way elsewhere leaves none in memory, and the
    // range the charts show is read once.
    // Method: point at the past minute, then away from the list, and pick it and point at it again.
    let mut board = Board::open(cx, "ahead-range-left");
    board.point_at_minute();
    assert!(board.reads_ahead());

    board.move_to(gpui::point(px(1.0), px(1.0)));
    assert!(!board.reads_ahead());

    board.press("board-range:1m");
    board.point_at_minute();
    assert!(!board.reads_ahead());
    board.close();
}

#[gpui::test]
fn a_range_the_pointer_rested_on_draws_itself(cx: &mut TestAppContext) {
    // Goal: the graphs a press brings are of the range it picked, however many seconds the pointer
    // rested on its row.
    // Method: record two seconds while the pointer is over the past hour, whose points each take
    // several, pick it, and read how long a stretch each graph spans.
    let (mut board, mut appender) = Board::open_before_surge(cx, "ahead-range-rested");
    board.press("time-range");
    board.point_at_control("board-range:1h");
    for tick in [6, 7] {
        append_tick(&mut appender, tick, false);
        board.clock_at(MORNING + tick + 1);
        board.wake();
    }
    appender.close();

    board.context.executor().set_block_on_ticks(1..=1);
    board.page.update(&mut board.context, |page, cx| {
        page.show_asked(Asked::Past(3600), cx);
    });

    let spans = board.page.read_with(&board.context, |page, _| {
        let panels = page.files_chart.as_ref().unwrap().panels.iter();
        let windows = panels.filter_map(|panel| panel.window);
        windows.map(|window| window.span).collect::<BTreeSet<_>>()
    });
    assert_eq!(spans, BTreeSet::from([3600]));
    assert_eq!(newest_second(&board.page, &board.context), MORNING + 7);
    board.close();
}

#[gpui::test]
fn a_page_read_ahead_is_let_go_of_once_settings_hide_what_is_recorded(cx: &mut TestAppContext) {
    // Goal: a page turned to after a while in Settings never shows the second the pointer came to
    // its tab in and then jumps.
    // Method: point at Memory's tab, and have the files change once Settings is open.
    let mut board = Board::open(cx, "ahead-settings");
    board.point_at_control(MEMORY_TAB);
    board
        .page
        .update(&mut board.context, |page, _| page.settings.open = true);

    board.wake();

    assert!(!board.reads_ahead());
    board.close();
}
