//! What the page shows between a press and the read that answers it.
use std::time::Duration;

use gpui::TestAppContext;

use super::{Board, table_names};
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::{AppKeyed, Opened, TableList};

impl Board {
    /// Has every read take longer than a frame waits for one.
    fn reads_take_long(&self) {
        self.context.executor().set_block_on_ticks(0..=0);
    }

    /// Moves the clock on by `passed` and ticks the window, while what it reads goes on.
    fn time_passes(&mut self, passed: Duration) {
        let scheduler = self.context.dispatcher.scheduler();
        scheduler.clock().advance(passed);
        self.page
            .update(&mut self.context, LiveDashboard::files_chart_tick);
    }

    /// Picks what the table lists, and draws the window before the files are read for it.
    fn list_at_once(&mut self, list: TableList) {
        self.page
            .update(&mut self.context, |page, cx| page.board_list(list, cx));
    }

    /// The key of the App named Surge.
    fn surge(&self) -> AppKeyed {
        self.page.read_with(&self.context, |page, _| {
            let apps = &page.files_board_table().unwrap().apps;
            let surge = apps.iter().find(|app| app.name == "Surge").unwrap();
            surge.key.clone()
        })
    }

    /// What the table says in place of rows.
    fn table_notice(&self) -> Option<String> {
        self.page
            .read_with(&self.context, |page, _| page.board_table_notice())
    }
}

#[gpui::test]
fn the_table_keeps_its_rows_until_those_of_the_list_picked_are_read(cx: &mut TestAppContext) {
    // Goal: the table never empties for a moment on the way from one list to the other.
    // Method: pick each list in turn, and read the rows before the files are read for it and
    // after.
    let mut board = Board::open(cx, "between-lists");
    board.reads_take_long();
    let mut shown = Vec::new();

    for list in [TableList::Programs, TableList::Processes, TableList::Apps] {
        board.list_at_once(list);
        assert_eq!(board.table_notice(), None);
        shown.push(table_names(&board));
        board.context.run_until_parked();
        shown.push(table_names(&board));
    }

    let apps = ["Steady", "Surge"].as_slice();
    let programs = ["steady", "surge"].as_slice();
    let processes = ["steady", "surge", "Search"].as_slice();
    // Every read brings the Apps, so nothing is awaited for them.
    assert_eq!(shown, [apps, programs, programs, processes, apps, apps]);
    board.close();
}

#[gpui::test]
fn the_first_frame_of_a_list_picked_has_its_rows(cx: &mut TestAppContext) {
    // Goal: a list that is quick to read never follows the tab that picks it a moment later.
    // Method: pick each list in turn, and read the rows of the very next frame.
    let mut board = Board::open(cx, "between-lists-quick");
    board.context.executor().set_block_on_ticks(1_000..=1_000);
    let mut shown = Vec::new();

    for list in [TableList::Programs, TableList::Processes, TableList::Apps] {
        board.list_at_once(list);
        shown.push(table_names(&board));
    }

    let programs = ["steady", "surge"].as_slice();
    let processes = ["steady", "surge", "Search"].as_slice();
    assert_eq!(shown, [programs, processes, &["Steady", "Surge"]]);
    board.close();
}

#[gpui::test]
fn a_list_that_is_long_to_read_says_so(cx: &mut TestAppContext) {
    // Goal: the rows of another list never pass for those picked once the user waits for them.
    // Method: pick the programs, and tick the window just before the wait is long and at it.
    let mut board = Board::open(cx, "between-long-list");
    board.reads_take_long();
    board.list_at_once(TableList::Programs);

    board.time_passes(Duration::from_millis(499));
    let brief = (table_names(&board), board.table_notice());
    board.time_passes(Duration::from_millis(1));
    let long = (table_names(&board), board.table_notice());

    assert_eq!(brief, (vec!["Steady".to_owned(), "Surge".to_owned()], None));
    assert_eq!(long, (Vec::new(), Some("Loading".to_owned())));
    board.close();
}

#[gpui::test]
fn an_app_opened_says_that_it_loads_only_once_that_takes_long(cx: &mut TestAppContext) {
    // Goal: a row that is gone again a moment later never flickers under an App just opened.
    // Method: open Surge, and tick the window just before the wait is long and at it.
    let mut board = Board::open(cx, "between-opened");
    board.reads_take_long();
    let opened = Opened::App(board.surge());
    board
        .page
        .update(&mut board.context, |page, cx| page.board_open(&opened, cx));

    board.time_passes(Duration::from_millis(499));
    let brief = table_names(&board);
    board.time_passes(Duration::from_millis(1));
    let long = table_names(&board);
    board.context.run_until_parked();

    assert_eq!(brief, ["Steady", "Surge"]);
    assert_eq!(long, ["Steady", "Surge", "- Loading"]);
    assert_eq!(table_names(&board), ["Steady", "Surge", "- surge"]);
    board.close();
}

#[gpui::test]
fn a_graph_that_is_to_follow_an_app_never_says_it_shows_the_whole_mac(cx: &mut TestAppContext) {
    // Goal: "Whole Mac" stands on the graphs that cannot follow the App singled out, and never
    // flashes on the others while they are read for it.
    // Method: single Surge out, and look at a graph of each kind before the files are read for it
    // and after.
    let mut board = Board::open(cx, "between-singled");
    board.reads_take_long();
    let surge = board.surge();
    let says = |board: &mut Board| {
        ["board-whole-mac:board-cores", "board-whole-mac:board-cpu"]
            .map(|selector| board.shows(selector))
    };

    board.page.update(&mut board.context, |page, cx| {
        page.board_single_out(&surge, cx);
    });
    let meanwhile = says(&mut board);
    board.context.run_until_parked();

    assert_eq!(meanwhile, [true, false]);
    assert_eq!(says(&mut board), [true, false]);
    board.close();
}
