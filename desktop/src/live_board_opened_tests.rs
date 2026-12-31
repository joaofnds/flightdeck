//! The processes under a row opened in the list, over ranges whose graphs are quicker to read than
//! the processes are.
use std::path::PathBuf;
use std::sync::Arc;

use gpui::TestAppContext;
use recording_files::lifecycle::Recording;

use super::super::board_processes::LET_GO;
use super::super::everything_tests::append_tick_holding;
use super::super::tests::{newest_chosen, wall_second};
use super::super::{FilesChart, Laid};
use super::{Board, MORNING};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::live_projection::{Opened, TableList, TableListed};
use crate::range_words::Asked;

const GIB: i64 = 1 << 30;
const HOUR_SECONDS: u64 = 3_600;
/// The first tick of the seconds recorded last, in which Surge holds less.
const LATER: u64 = 3 * HOUR_SECONDS;
/// A range whose graphs draw averages, and which holds the first seconds recorded or the last.
const RANGE_SECONDS: u64 = 2 * HOUR_SECONDS;

/// A recording in which Surge held 2 GiB three hours ago and holds 1 GiB now.
fn surge_recording(label: &str) -> PathBuf {
    let path = recording_path(label);
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in 0..6 {
        append_tick_holding(&mut appender, tick, Some(2 * GIB));
    }
    for tick in LATER..LATER + 6 {
        append_tick_holding(&mut appender, tick, Some(GIB));
    }
    appender.close();
    path
}

fn surge_program() -> Opened {
    Opened::Program {
        app: None,
        executable: b"surge".to_vec(),
    }
}

impl Board {
    /// The board over the last two hours of that recording, with the process of Surge's program
    /// under its row.
    fn open_surge(cx: &mut TestAppContext, label: &str) -> Self {
        let mut board = Self::list_programs(cx, label);
        board.press("board-open:surge");
        board
    }

    /// The board over the last two hours of that recording, with every program listed.
    fn list_programs(cx: &mut TestAppContext, label: &str) -> Self {
        let mut board = Self::open_at(cx, surge_recording(label), MORNING + LATER + 6);
        board.page.update(&mut board.context, |page, cx| {
            page.follow_seconds(RANGE_SECONDS, cx);
        });
        board.context.run_until_parked();
        board.press("board-lists:Programs");
        board
    }

    fn show_first(&mut self) {
        self.page.update(&mut self.context, |page, cx| {
            page.show_seconds(MORNING, RANGE_SECONDS, cx);
        });
    }

    /// Shows the first two hours, and runs the page's tasks one at a time until the graphs do.
    fn show_first_until_drawn(&mut self) {
        self.reads_take_long();
        self.show_first();
        assert!(self.runs_until(LiveDashboard::files_range_read));
    }

    /// The GiB each process listed under a row holds.
    pub(super) fn under(&self) -> Vec<f64> {
        self.page.read_with(&self.context, |page, _| {
            let table = page.files_board_table().unwrap();
            let processes = table.opened.values().flatten();
            let held = processes.map(|process| process.memory_bytes.unwrap() / 1_073_741_824.0);
            held.collect()
        })
    }

    pub(super) fn awaits(&self) -> bool {
        let awaits = |page: &LiveDashboard, _: &_| page.files_board_processes_awaited();
        self.page.read_with(&self.context, awaits)
    }
}

#[gpui::test]
fn the_graphs_do_not_wait_for_what_ran_under_an_opened_row(cx: &mut TestAppContext) {
    // Goal: a move through a day draws at once, though reading a row's processes takes seconds,
    // and the row stays open with the ones it had until then.
    // Method: open Surge, show the hours in which it held more, and read its process as the graphs
    // show them and once the page has nothing left to do.
    let mut board = Board::open_surge(cx, "opened-after");
    assert_eq!(board.under(), [1.0]);

    board.show_first_until_drawn();

    assert_eq!(board.under(), [1.0]);
    assert!(board.awaits());
    board.context.run_until_parked();
    assert_eq!(board.under(), [2.0]);
    assert!(!board.awaits());
    board.close();
}

#[gpui::test]
fn another_range_ends_the_read_of_what_ran_under_a_row(cx: &mut TestAppContext) {
    // Goal: quick steps through a day never wait for the processes of a range already left.
    // Method: while Surge's process is read, go back to the last hours, ask whether the page still
    // waits for that read, and read the process once the page has nothing left to do.
    let mut board = Board::open_surge(cx, "opened-ended");
    board.show_first_until_drawn();
    let waited = board.list_waited();
    assert_eq!(waited.strong_count(), 1);

    board.page.update(&mut board.context, |page, cx| {
        page.follow_seconds(RANGE_SECONDS, cx);
    });

    assert_eq!(waited.strong_count(), 0);
    board.context.run_until_parked();
    assert_eq!(board.under(), [1.0]);
    assert!(!board.awaits());
    board.close();
}

#[test]
fn a_read_of_what_ran_under_a_row_ends_once_nobody_waits_for_it() {
    // Goal: a step to another range waits for the file being decoded alone, not for a day of them.
    // Method: read the first hours twice for a page that lists Surge's process, which the second
    // read takes, let go of that read, and read on.
    let mut chart = FilesChart::new(surge_recording("opened-owned"));
    chart.table_listed = TableListed {
        list: TableList::Programs,
        opened: vec![surge_program()],
        ..TableListed::default()
    };
    let owner = Arc::new(());
    chart.window.list_owner = Some(Arc::downgrade(&owner));
    let mut read = || {
        let window = TimeWindow {
            first: MORNING,
            span: RANGE_SECONDS,
        };
        let now = wall_second(MORNING + LATER);
        let read = chart.read(Laid::Held(window), now, &newest_chosen());
        read.map(|_| chart.opened.awaits())
    };
    assert_eq!(read(), Ok(true));
    assert_eq!(read(), Ok(false));

    drop(owner);

    assert_eq!(read(), Err(LET_GO));
}

#[gpui::test]
fn a_range_that_follows_the_clock_reads_what_ran_under_a_row_with_its_graphs(
    cx: &mut TestAppContext,
) {
    // Goal: the rows of a page the user only watches are never those of an earlier range.
    // Method: wake the page and run its tasks one at a time until it has nothing left to do, and
    // ask after each whether a row waits.
    let mut board = Board::open_surge(cx, "opened-follows");
    board.reads_take_long();

    board
        .page
        .update(&mut board.context, LiveDashboard::files_chart_wake);

    assert!(!board.runs_until(LiveDashboard::files_board_processes_awaited));
    assert_eq!(board.under(), [1.0]);
    board.close();
}

#[gpui::test]
fn a_step_away_and_straight_back_still_reads_what_ran_under_a_row(cx: &mut TestAppContext) {
    // Goal: a read the user ended by a step elsewhere never reads as one that failed.
    // Method: while Surge's process is read, show the last hours and the first ones again, and
    // read the process and the page's error once the page has nothing left to do.
    let mut board = Board::open_surge(cx, "opened-back");
    board.show_first_until_drawn();
    let waited = board.list_waited();

    board.page.update(&mut board.context, |page, cx| {
        page.follow_seconds(RANGE_SECONDS, cx);
    });
    board.show_first();
    assert_eq!(waited.strong_count(), 0);
    board.context.run_until_parked();

    assert_eq!(board.under(), [2.0]);
    board.page.read_with(&board.context, |page, _| {
        assert_eq!(page.files_chart_error(), None);
    });
    board.close();
}

#[gpui::test]
fn a_second_held_draws_before_what_ran_under_a_row(cx: &mut TestAppContext) {
    // Goal: a click on a graph shows its second at once, whatever the page was reading.
    // Method: hold a second while Surge's process is read, and ask as the page shows that second
    // whether the process is still to come.
    let mut board = Board::open_surge(cx, "opened-held");
    board.show_first_until_drawn();

    board.page.update(&mut board.context, |page, cx| {
        page.pin_second(MORNING, cx);
    });

    assert!(board.runs_until(|page| {
        let chart = page.files_chart.as_ref().unwrap();
        chart.read_second == Some(MORNING)
    }));
    assert!(board.awaits());
    board.context.run_until_parked();
    assert!(!board.awaits());
    board.close();
}

#[gpui::test]
fn a_click_ends_the_read_a_row_just_opened_began(cx: &mut TestAppContext) {
    // Goal: a click right after a row was opened never waits for a day's processes.
    // Method: open Surge's program, hold a second as its process is read, and ask whether the page
    // still waits for that read.
    let mut board = Board::list_programs(cx, "opened-new");
    board.reads_take_long();
    board.page.update(&mut board.context, |page, cx| {
        page.board_open(&surge_program(), cx);
    });
    assert!(board.runs_until(LiveDashboard::files_board_processes_awaited));
    let waited = board.list_waited();

    board.page.update(&mut board.context, |page, cx| {
        page.pin_second(MORNING + LATER, cx);
    });

    assert_eq!(waited.strong_count(), 0);
    board.context.run_until_parked();
    assert_eq!(board.under(), [1.0]);
    board.close();
}

#[gpui::test]
fn a_range_the_pointer_rests_on_leaves_what_ran_under_a_row(cx: &mut TestAppContext) {
    // Goal: a range is there as its row is pressed, however long the pointer rested on it.
    // Method: point at the past four hours, have the files read twice more, and pick them while no
    // read ends in time.
    let mut board = Board::open_surge(cx, "opened-ahead");
    board.press("time-range");
    board.point_at_control("board-range:4h");
    board.wake();
    board.wake();

    board.context.executor().set_block_on_ticks(1..=1);
    board.page.update(&mut board.context, |page, cx| {
        page.show_asked(Asked::Past(4 * HOUR_SECONDS), cx);
    });

    let drawn = board
        .page
        .read_with(&board.context, |page, _| page.files_range_read());
    assert_eq!([drawn, board.awaits()], [true, true]);
    board.context.run_until_parked();
    assert!(!board.awaits());
    board.close();
}
