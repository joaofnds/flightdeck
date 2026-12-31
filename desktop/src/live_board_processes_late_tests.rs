//! The list of every process over a long range, which comes after the graphs beside it.
use std::sync::{Arc, Weak};
use std::time::Duration;

use gpui::TestAppContext;

use super::super::everything_tests::append_tick;
use super::super::tests::wall_second;
use super::{Board, MORNING, table_names};
use crate::charts::condense::Condense;
use crate::live_dashboard::LiveDashboard;

/// More tasks than any read here takes.
const TASKS_MAX: usize = 1_000;
const HOUR_SECONDS: u64 = 3_600;

impl Board {
    /// The board over the hour the recording's six seconds end, whose every process it lists.
    fn list_hour(cx: &mut TestAppContext, label: &str) -> Self {
        let mut board = Self::open(cx, label);
        board.list_hour_processes();
        board
    }

    fn list_hour_processes(&mut self) {
        self.follow(HOUR_SECONDS);
        self.context.run_until_parked();
        self.press("board-lists:Processes");
    }

    fn follow(&mut self, seconds: u64) {
        self.page.update(&mut self.context, |page, cx| {
            page.follow_seconds(seconds, cx);
        });
    }

    /// Shows the first two seconds, in which Surge had not started, and runs the page's tasks one
    /// at a time until the graphs show them.
    fn show_two_until_drawn(&mut self) {
        self.reads_take_long();
        self.page.update(&mut self.context, |page, cx| {
            page.show_seconds(MORNING, 2, cx);
        });
        assert!(self.runs_until(LiveDashboard::files_range_read));
    }

    /// Runs the page's tasks one at a time until the page is as `reached` says. Whether it came to
    /// be.
    pub(super) fn runs_until(&self, reached: impl Fn(&LiveDashboard) -> bool) -> bool {
        (0..TASKS_MAX).any(|_| {
            self.context.executor().tick();
            self.page.read_with(&self.context, |page, _| reached(page))
        })
    }

    /// The read under way of every process, which the page lets go of where it is gone.
    pub(super) fn list_waited(&self) -> Weak<()> {
        self.page.read_with(&self.context, |page, _| {
            let chart = page.files_chart.as_ref().unwrap();
            Arc::downgrade(chart.work.list_owner())
        })
    }

    fn note(&self) -> String {
        self.page
            .read_with(&self.context, |page, _| page.board_table_note())
    }
}

#[gpui::test]
fn the_graphs_do_not_wait_for_the_list_of_every_process(cx: &mut TestAppContext) {
    // Goal: a move through a day draws at once, though listing the day's processes takes seconds.
    // Method: list the processes, show two seconds in which Surge had not started, and read the
    // list as the graphs show them and once the page has nothing left to do.
    let mut board = Board::list_hour(cx, "list-after");

    board.show_two_until_drawn();

    assert_eq!(table_names(&board), ["steady", "surge", "Search"]);
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["steady", "Search"]);
    board.close();
}

#[gpui::test]
fn the_first_frame_of_a_range_picked_waits_for_its_graphs_alone(cx: &mut TestAppContext) {
    // Goal: a frame that could draw the graphs is never held up for the list beside them.
    // Method: show two seconds while a frame waits as long as any read takes, and ask right after
    // whether it had the graphs and whether the list was still to come.
    let mut board = Board::list_hour(cx, "list-frame");
    board.context.executor().set_block_on_ticks(1_000..=1_000);

    board.page.update(&mut board.context, |page, cx| {
        page.show_seconds(MORNING, 2, cx);
    });

    let drawn = board.page.read_with(&board.context, |page, _| {
        [
            page.files_range_read(),
            page.files_board_processes_awaited(),
        ]
    });
    assert_eq!(drawn, [true, true]);
    board.close();
}

#[gpui::test]
fn a_list_of_the_range_before_says_it_is_read_again(cx: &mut TestAppContext) {
    // Goal: no row passes for a reading of a range it is not of, and no word flickers over a list
    // that comes at once.
    // Method: show another range, read the note before and after the read of the list became long,
    // and once it ended.
    let mut board = Board::list_hour(cx, "list-note");
    let before = board.note();
    board.show_two_until_drawn();

    let brief = board.note();
    board.time_passes(Duration::from_millis(500));
    let long = board.note();
    board.context.run_until_parked();

    assert_eq!([brief, long], [before, "loading".to_owned()]);
    assert_ne!(board.note(), "loading");
    board.close();
}

#[gpui::test]
fn another_range_ends_the_list_of_the_one_before(cx: &mut TestAppContext) {
    // Goal: quick steps through a day never wait for the list of a range already left.
    // Method: while a list is read, wake the page and then show the hour again, and ask each time
    // whether the page still waits for that list.
    let mut board = Board::list_hour(cx, "list-ended");
    board.show_two_until_drawn();
    let waited = board.list_waited();

    board
        .page
        .update(&mut board.context, LiveDashboard::files_chart_wake);
    let woken = waited.strong_count();
    board.follow(HOUR_SECONDS);

    assert_eq!([woken, waited.strong_count()], [1, 0]);
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["steady", "surge", "Search"]);
    board.close();
}

#[gpui::test]
fn a_window_shown_again_lists_the_processes_since(cx: &mut TestAppContext) {
    // Goal: a window that comes back after minutes never keeps the processes it left with.
    // Method: record a second two minutes on, in which Surge runs, have the first frame of a window
    // shown again read the files, and let the page run on without a tick.
    let (mut board, mut appender) = Board::open_before_surge(cx, "list-shown");
    board.list_hour_processes();
    assert_eq!(table_names(&board), ["steady", "surge", "Search"]);
    append_tick(&mut appender, 126, true);
    appender.close();
    board.page.update(&mut board.context, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 127));
        page.files_chart_read_page(cx);
        assert!(page.files_board_processes_awaited());
    });

    board.context.run_until_parked();

    let awaited = |page: &LiveDashboard, _: &_| page.files_board_processes_awaited();
    assert!(!board.page.read_with(&board.context, awaited));
    board.close();
}

#[gpui::test]
fn a_second_held_draws_before_the_list_it_ended(cx: &mut TestAppContext) {
    // Goal: a click on a graph shows its second at once, whatever list the page was reading.
    // Method: hold a second while a list is read, and ask whether the next frame still waits for
    // that list, and as the page shows the second whether the list is still to come.
    let mut board = Board::list_hour(cx, "list-held");
    board.show_two_until_drawn();
    let waited = board.list_waited();

    board.page.update(&mut board.context, |page, cx| {
        page.pin_second(MORNING, cx);
    });
    board.context.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let ended = waited.strong_count() == 0;
    let shown = board.runs_until(|page| {
        let chart = page.files_chart.as_ref().unwrap();
        chart.read_second == Some(MORNING)
    });

    let awaited = |page: &LiveDashboard, _: &_| page.files_board_processes_awaited();
    assert_eq!([ended, shown], [true, true]);
    assert!(board.page.read_with(&board.context, awaited));
    board.close();
}

#[gpui::test]
fn another_way_to_draw_a_point_ends_the_list_under_way(cx: &mut TestAppContext) {
    // Goal: a choice of how the graphs draw never waits for a list that takes seconds.
    // Method: have each point show its busiest stretch while a list is read, and ask whether the
    // page still waits for that list.
    let mut board = Board::list_hour(cx, "list-points");
    board.show_two_until_drawn();
    let waited = board.list_waited();

    board.page.update(&mut board.context, |page, cx| {
        page.board_condense(Condense::BusiestStretch, cx);
    });

    assert_eq!(waited.strong_count(), 0);
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["steady", "Search"]);
    board.close();
}
