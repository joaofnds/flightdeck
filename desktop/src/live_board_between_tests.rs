//! What the page shows between a press and the read that answers it.
use std::time::Duration;

use gpui::{Context, TestAppContext, px, size};

use super::{Board, MORNING, held, table_names};
use crate::live_dashboard::LiveDashboard;
use crate::live_plot::Look;
use crate::live_projection::{AppKeyed, Opened, TableList};
use crate::live_simple::flow::FlowBy;
use crate::live_simple::{Part, SIMPLE_ROUTE};

impl Board {
    /// Picks what the table lists, and draws the window before the files are read for it.
    fn list_at_once(&mut self, list: TableList) {
        self.page
            .update(&mut self.context, |page, cx| page.board_list(list, cx));
    }

    /// Turns to the page `route`, and draws it before the files are read for it.
    fn turn_at_once(&mut self, route: &str) {
        self.page
            .update(&mut self.context, |page, cx| page.navigate(route, cx));
    }

    /// Picks `second`, and draws the window before the files are read for it.
    fn pick_at_once(&mut self, second: u64) {
        self.page
            .update(&mut self.context, |page, cx| page.pin_second(second, cx));
    }

    /// Shows the `span` seconds from `first`, and draws the window before the files are read for
    /// them.
    pub(super) fn show_at_once(&mut self, first: u64, span: u64) {
        self.page.update(&mut self.context, |page, cx| {
            page.show_seconds(first, span, cx);
        });
    }

    /// The App the page splits into its programs, none until a read brings them.
    fn app_split(&self) -> Option<String> {
        self.page
            .read_with(&self.context, |page, _| page.board_programs()?.app_name())
    }

    /// The key of the App named Surge.
    pub(super) fn surge(&self) -> AppKeyed {
        self.page.read_with(&self.context, |page, _| {
            let apps = &page.files_board_table().unwrap().apps;
            let surge = apps.iter().find(|app| app.name == "Surge").unwrap();
            surge.key.clone()
        })
    }

    /// How many lines mark a second across the charts.
    fn marks(&mut self) -> usize {
        self.context.update(|window, _| {
            let inks = [crate::charts::cursor_color(), crate::charts::held_color()];
            let inks = inks.map(gpui::Background::from);
            let widest = px(2.0).scale(window.scale_factor());
            let quads = window.painted_quads().into_iter();
            let lines = quads.filter(|quad| inks.contains(&quad.background));
            lines
                .filter(|quad| quad.bounds.size.width <= widest)
                .count()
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
fn the_flow_keeps_the_part_it_splits_until_the_one_picked_is_read(cx: &mut TestAppContext) {
    // Goal: Where it went never lies otherwise for a moment on its way from one part to another.
    // Method: pick Memory on the Apps page, whose reads take long, and read which part it draws
    // before the files are read for it, once the user waits for them, and after.
    let mut board = Board::open(cx, "between-flow");
    board.page.update(&mut board.context, |page, cx| {
        page.navigate("apps-dashboard", cx);
    });
    board.context.run_until_parked();
    board.reads_take_long();
    let drawn = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            page.programs_part_drawn(page.flow_part().unwrap())
        })
    };

    board.page.update(&mut board.context, |page, cx| {
        page.flow_pick(Part::Memory, cx);
    });
    let brief = drawn(&board);
    board.time_passes(Duration::from_millis(500));
    let long = drawn(&board);
    board.context.run_until_parked();

    assert_eq!(
        [brief, long, drawn(&board)],
        [Part::Processor, Part::Memory, Part::Memory]
    );
    board.close();
}

#[gpui::test]
fn a_second_picked_on_a_page_still_read_waits_for_its_programs(cx: &mut TestAppContext) {
    // Goal: a press during a read, which lets go of the rows of the charts before it, never ends
    // the app. Method: turn to the Simple page, whose reads take long, pick the one second Surge
    // led before its read ends, and read whose programs the page has then and after.
    let mut board = Board::open_programs(cx, "between-programs");
    board.turn_at_once("memory-dashboard");
    board.context.run_until_parked();
    board.reads_take_long();

    board.turn_at_once(SIMPLE_ROUTE);
    board.pick_at_once(MORNING + 4);
    let meanwhile = board.app_split();
    board.context.run_until_parked();

    assert_eq!(meanwhile, None);
    assert_eq!(board.app_split().as_deref(), Some("Surge"));
    board.close();
}

#[gpui::test]
fn a_second_picked_on_the_charts_before_a_range_is_read_keeps_them(cx: &mut TestAppContext) {
    // Goal: the page never holds a second its charts do not reach. The last thing the user did was
    // to pick it, so the charts they saw it on stay.
    // Method: move from six seconds to the first two, pick the fifth on the charts still shown, and
    // read the window and the second held. Then go back to the two seconds. Move from two seconds
    // to the newest three, and pick the first on the charts still shown.
    let mut board = Board::open(cx, "between-picked-outside");
    board.reads_take_long();

    board.show_at_once(MORNING, 2);
    board.pick_at_once(MORNING + 4);
    board.context.run_until_parked();
    assert_eq!(board.window(), (MORNING, MORNING + 5, false));
    assert_eq!(held(&board), Some(MORNING + 4));

    board.keys("cmd-z");
    assert_eq!(board.window(), (MORNING, MORNING + 1, false));

    board
        .page
        .update(&mut board.context, |page, cx| page.follow_seconds(3, cx));
    board.pick_at_once(MORNING);
    board.context.run_until_parked();
    assert_eq!(board.window(), (MORNING, MORNING + 1, false));
    assert_eq!(held(&board), Some(MORNING));
    board.close();
}

#[gpui::test]
fn a_second_picked_before_its_range_is_read_stays_in_that_range(cx: &mut TestAppContext) {
    // Goal: a press on a range is not undone by a second picked in it a moment too early.
    // Method: move from six seconds to the first three, pick the second of them on the charts still
    // shown, and read the window and the second held.
    let mut board = Board::open(cx, "between-picked-inside");
    board.reads_take_long();

    board.show_at_once(MORNING, 3);
    board.pick_at_once(MORNING + 1);
    board.context.run_until_parked();

    assert_eq!(board.window(), (MORNING, MORNING + 2, false));
    assert_eq!(held(&board), Some(MORNING + 1));
    board.close();
}

#[gpui::test]
fn a_second_neither_range_reaches_moves_the_one_asked_for(cx: &mut TestAppContext) {
    // Goal: a second held from elsewhere, which the charts still shown do not reach either, is on
    // the charts all the same.
    // Method: move from the newest three seconds to the newest two, hold the second of the six
    // before they are read, and read the window and the second held.
    let mut board = Board::open_at_three(cx, "between-picked-elsewhere");
    board.reads_take_long();

    board
        .page
        .update(&mut board.context, |page, cx| page.follow_seconds(2, cx));
    board.pick_at_once(MORNING + 1);
    board.context.run_until_parked();

    assert_eq!(board.window(), (MORNING + 1, MORNING + 2, false));
    assert_eq!(held(&board), Some(MORNING + 1));
    board.close();
}

#[gpui::test]
fn an_arrow_pressed_before_a_range_is_read_stops_at_its_edge(cx: &mut TestAppContext) {
    // Goal: an arrow moves the second held and never the range, so one pressed right after a zoom
    // does not bring back the charts of before it.
    // Method: move from six seconds to the first two, step right past their edge and then left on
    // the charts still shown, and read the window and the second held.
    let mut board = Board::open(cx, "between-stepped");
    board.reads_take_long();

    board.show_at_once(MORNING, 2);
    board.page.update(&mut board.context, |page, cx| {
        page.chart_step(1, cx);
        assert_eq!(page.pinned_second(), None);
        page.chart_step(-1, cx);
    });
    board.context.run_until_parked();

    assert_eq!(board.window(), (MORNING, MORNING + 1, false));
    assert_eq!(held(&board), Some(MORNING));
    board.close();
}

#[gpui::test]
fn the_bar_names_the_range_picked_while_the_charts_are_read_for_it(cx: &mut TestAppContext) {
    // Goal: a press on a range is never answered by the name of the range before it, however long
    // the files take to read.
    // Method: hold two seconds and then follow the last minute, and in the frame after each read
    // the bar, and whether the charts still wait for their readings. The recording is an old one,
    // so the bar would say that it waits for readings had they been read.
    let mut board = Board::open(cx, "between-ranges");
    board.reads_take_long();
    let names = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            (
                page.board_range_label(),
                page.status(),
                page.page_updating(),
            )
        })
    };
    let newest = MORNING + 5;
    let mut shown = Vec::new();

    let held = |page: &mut LiveDashboard, cx: &mut Context<LiveDashboard>| {
        page.show_seconds(newest - 2, 2, cx);
    };
    board.page.update(&mut board.context, held);
    shown.push(names(&board));
    board.context.run_until_parked();
    board
        .page
        .update(&mut board.context, |page, cx| page.follow_seconds(60, cx));
    shown.push(names(&board));
    board.context.run_until_parked();

    let stretch = crate::live_board_bar::board_span_text(&(newest - 2..newest));
    let paused = (stretch, "Paused".to_owned(), true);
    let live = ("Last minute".to_owned(), "Live".to_owned(), true);
    assert_eq!(shown, [paused, live]);
    board.close();
}

#[gpui::test]
fn no_line_marks_a_second_nobody_picked_while_another_range_is_read(cx: &mut TestAppContext) {
    // Goal: a range ends in no line that is gone again once the next range is read, which flickered
    // on every chart as the strip was dragged.
    // Method: hold two ranges in turn, and count the lines in the frame after the second. Then
    // pick a second and hold the first range again, whose charts keep its line until they are read.
    let mut board = Board::open(cx, "between-cursor");
    board.reads_take_long();
    let show = |board: &mut Board, first: u64| {
        board.page.update(&mut board.context, |page, cx| {
            page.show_seconds(first, 2, cx);
        });
    };

    show(&mut board, MORNING + 2);
    board.context.run_until_parked();
    show(&mut board, MORNING + 1);
    assert_eq!(board.marks(), 0);
    board.context.run_until_parked();
    assert_eq!(board.marks(), 0);

    board.page.update(&mut board.context, |page, cx| {
        page.pin_second(MORNING + 1, cx);
    });
    board.context.run_until_parked();
    let picked = board.marks();
    show(&mut board, MORNING + 3);
    assert_eq!(board.marks(), picked);
    assert!(picked > 0);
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
fn a_split_by_who_started_it_that_is_long_to_read_says_so(cx: &mut TestAppContext) {
    // Goal: Where it went never goes blank under the choice just made, nor passes the bands of the
    // other for it once the user waits. Method: make the choice, and tick the window just before
    // the wait is long and at it.
    let mut board = Board::open_programs(cx, "between-long-started");
    board.reads_take_long();
    board.page.update(&mut board.context, |page, cx| {
        page.flow_by_pick(FlowBy::Starter, cx);
    });
    let mut after = |passed| {
        board.time_passes(Duration::from_millis(passed));
        let split = board.shows("flow:steady helper:20%");
        let notice = board.page.read_with(&board.context, |page, _| {
            page.flow_started_notice(Part::Processor)
        });
        (split, notice)
    };

    assert_eq!(after(499), (true, None));
    assert_eq!(after(1), (false, Some("Loading")));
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

#[gpui::test]
fn a_plot_is_as_wide_as_its_readings_are_spread_for_while_an_app_is_singled_out(
    cx: &mut TestAppContext,
) {
    // Goal: the readings of a graph are read and glide for the plot they are drawn in, which stays
    // where the stack was while an App is singled out.
    // Method: single Surge out in windows of three widths, and compare the plot the page is to draw
    // of what the Apps used with the one it drew.
    let mut board = Board::open(cx, "between-widths");
    let surge = board.surge();
    board.page.update(&mut board.context, |page, cx| {
        page.board_single_out(&surge, cx);
    });

    for width in [1_100.0, 1_320.0, 1_710.0] {
        (board.context).simulate_resize(size(px(width), px(900.0)));
        board.context.run_until_parked();

        let told = board.page.read_with(&board.context, |page, _| {
            page.board_plot_widths()[&Look::Page.key("board-cpu")]
        });
        let drawn = board.context.debug_bounds("board-cpu-plot").unwrap();
        let drawn = crate::charts::plot_bounds(drawn).size.width;
        assert!((told - drawn).abs() < px(1.0), "{told} for {drawn}");
    }
    board.close();
}
