//! What singling an App out does to the graphs, the table and Where it went.
use gpui::TestAppContext;
use recording_files::lifecycle::Recording;

use super::super::everything_tests::append_tick_holding;
use super::{Board, MORNING};
use crate::live_board::{Module, place};
use crate::live_projection::files_projection::tests::{appender_start, recording_path};

impl Board {
    /// The layers of the graph `id` and the line they end at, each with its color.
    fn layers(&self, id: &str) -> Vec<(String, String)> {
        self.page.read_with(&self.context, |page, _| {
            let mut panels = page.panels.iter();
            let panel = panels.find(|panel| panel.id == id).unwrap();
            let lines = panel.lines.iter();
            let lines = lines.map(|line| (line.name.clone(), line.color.clone()));
            lines.collect()
        })
    }

    /// The colors the table names its Apps in.
    fn table_colors(&self) -> Vec<(String, Option<&'static str>)> {
        self.page.read_with(&self.context, |page, _| {
            let apps = &page.files_board_table().unwrap().apps;
            let apps = apps.iter().map(|app| (app.name.clone(), app.color));
            apps.collect()
        })
    }
}

#[gpui::test]
fn pressing_an_app_draws_it_alone_in_every_graph(cx: &mut TestAppContext) {
    // Goal: one App is followed from graph to graph, the graphs that cannot follow it say whose
    // they are, and letting it go brings the others back as they were.
    // Method: press Surge in the table, then again, and read a graph of each reading by App.
    let mut board = Board::open(cx, "single-press");
    let before = (board.layers("board-cpu"), board.layers("board-memory"));
    let surge = before.0.iter().find(|(name, _)| name == "Surge").unwrap();
    let surge = surge.clone();

    board.press("board-app:Surge");

    for id in ["board-cpu", "board-memory"] {
        assert_eq!(board.layers(id), std::slice::from_ref(&surge), "{id}");
    }
    assert!(board.shows("board-reading:board-cpu:25% now"));
    let colors = board.table_colors();
    let colored: Vec<_> = colors.iter().filter(|(_, color)| color.is_some()).collect();
    assert_eq!(colored.len(), 1);
    assert_eq!(colored[0].0, "Surge");
    assert!(board.shows("board-whole-mac:board-cores"));
    assert!(!board.shows("board-whole-mac:board-cpu"));

    board.press("board-app:Surge");

    assert!(!board.shows("board-whole-mac:board-cores"));

    assert_eq!(
        (board.layers("board-cpu"), board.layers("board-memory")),
        before
    );
    board.close();
}

#[gpui::test]
fn the_recorder_s_graph_beside_an_app_singled_out_is_not_called_the_whole_mac_s(
    cx: &mut TestAppContext,
) {
    // Goal: "Whole Mac" stands on no graph of what one program used. Method: single Surge out on a
    // page of the recorder's two graphs and of swap, which no App has a part of.
    let mut board = Board::open(cx, "single-recorder");
    let surge = board.surge();
    let recorder = ["board-flightdeck-cpu", "board-flightdeck-memory"];

    board.page.update(&mut board.context, |page, cx| {
        let graphs = recorder.into_iter().chain(["board-swap"]);
        let placed = graphs.zip([0, 4, 8]).map(|(graph, column)| {
            let graph = Module::Chart(graph.into());
            (graph, place(column, 0, 4, 5))
        });
        page.board.dashboard.modules = placed.collect();
        page.board_single_out(&surge, cx);
    });
    board.context.run_until_parked();

    assert!(board.shows("board-whole-mac:board-swap"));
    assert!(!board.shows("board-whole-mac:board-flightdeck-cpu"));
    assert!(!board.shows("board-whole-mac:board-flightdeck-memory"));
    assert!(recorder.iter().all(|graph| !board.layers(graph).is_empty()));
    board.close();
}

#[gpui::test]
fn pressing_a_process_draws_it_alone_in_every_graph(cx: &mut TestAppContext) {
    // Goal: one process is followed from graph to graph as an App is, a second before it started
    // reads as that and not as nothing used, and letting it go brings the Apps back as they were.
    // Method: list every process, press Surge's, which ran in the last second alone, read a graph
    // of each reading, point at a missed second and at one before Surge ran, and press it again.
    let mut board = Board::open(cx, "single-process");
    let before = (board.layers("board-cpu"), board.layers("board-memory"));
    board.press("board-lists:Processes");

    board.press("board-app:surge");

    for id in ["board-cpu", "board-memory"] {
        let names = board.layers(id).into_iter().map(|(name, _)| name);
        let names: Vec<_> = names.collect();
        assert_eq!(names, ["surge 101"], "{id}");
    }
    let color = |id| board.layers(id)[0].1.clone();
    assert_eq!(color("board-cpu"), color("board-memory"));
    assert!(board.shows("board-reading:board-cpu:25% now"));

    board.point_at("board-cpu-plot", MORNING + 3);
    assert!(board.shows("chart-tooltip-row:board-cpu:surge 101:No reading"));
    board.point_at("board-cpu-plot", MORNING + 2);
    assert!(board.shows("chart-tooltip-row:board-cpu:surge 101:Not running"));

    board.press("board-app:surge");
    board.point_at("board-cpu-plot", MORNING + 5);

    let after = (board.layers("board-cpu"), board.layers("board-memory"));
    assert_eq!(after, before);
    board.close();
}

#[gpui::test]
fn a_process_whose_memory_was_never_read_is_not_said_to_have_rested(cx: &mut TestAppContext) {
    // Goal: no graph says a process did not run in a second another graph shows its work in.
    // Method: follow Surge, which exited in the last second before its memory was read, and read
    // the memory graph at that second, at one before Surge ran, and over a range that holds both.
    let path = recording_path("single-unread");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    for tick in 0..6 {
        append_tick_holding(&mut appender, tick, (tick == 5).then_some(0));
    }
    appender.close();
    let mut board = Board::open_on(cx, path);
    board.press("board-lists:Processes");
    board.press("board-app:surge");
    let notice = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let mut panels = page.panels.iter();
            let panel = panels.find(|panel| panel.id == "board-memory").unwrap();
            page.board_chart_notice(panel).map(str::to_owned)
        })
    };

    assert!(board.shows("board-reading:board-cpu:25% now"));
    assert!(board.shows("board-reading:board-memory:No reading"));
    assert_eq!(notice(&board).as_deref(), Some("No readings"));
    board.point_at("board-memory-plot", MORNING + 2);
    assert!(board.shows("chart-tooltip-row:board-memory:surge 101:Not running"));
    board.point_at("board-memory-plot", MORNING + 5);
    assert!(board.shows("chart-tooltip-row:board-memory:surge 101:No reading"));

    board.drag("board-cpu-plot", MORNING + 1, MORNING + 5);
    assert!(board.shows("board-reading:board-memory:No reading"));
    board.close();
}

#[gpui::test]
fn a_process_that_ran_in_no_second_of_a_range_has_no_average_of_it(cx: &mut TestAppContext) {
    // Goal: a heading never says that something was not running on average. Method: follow Surge,
    // which ran in the last second alone, and pick the seconds before it.
    let mut board = Board::open(cx, "single-range");
    board.press("board-lists:Processes");
    board.press("board-app:surge");

    board.drag("board-cpu-plot", MORNING, MORNING + 4);

    assert!(board.shows("board-reading:board-cpu:Not running"));
    board.close();
}

#[gpui::test]
fn an_app_singled_out_reads_a_dash_at_a_missed_second(cx: &mut TestAppContext) {
    // Goal: a missed second never reads as a zero of the App singled out, and a second it didn't
    // run in does.
    // Method: single out Surge, which ran in the last second alone, and rest the pointer on the
    // second missed and on one before Surge ran.
    let mut board = Board::open(cx, "single-missed");
    board.press("board-app:Surge");

    board.point_at("board-cpu-plot", MORNING + 3);
    assert!(board.shows("chart-tooltip-row:board-cpu:Surge:No reading"));

    board.point_at("board-cpu-plot", MORNING + 2);
    assert!(board.shows("chart-tooltip-row:board-cpu:Surge:0%"));
    board.close();
}

#[gpui::test]
fn a_legend_singles_an_app_out_and_it_and_escape_end_it(cx: &mut TestAppContext) {
    // Goal: the App is a press away where its color is seen, the way out is the same press, and
    // neither moves a graph.
    // Method: press Surge in the processor's legend and then its name there alone, and do it again
    // with Escape.
    let mut board = Board::open(cx, "single-legend");
    let surge = "board-key-reading:board-cpu:Surge:25%";
    assert!(!board.shows("board-single-end:board-cpu"));

    let places = |board: &mut Board| {
        ["board-strip", "board-cpu-plot", "board-memory-plot"]
            .map(|place| board.context.debug_bounds(place).unwrap())
    };
    let before = places(&mut board);

    board.press(surge);
    assert_eq!(places(&mut board), before);
    assert_eq!(board.layers("board-memory").len(), 1);
    assert_eq!(board.layers("board-memory")[0].0, "Surge");
    board.press("board-single-end:board-cpu");
    assert!(!board.shows("board-single-end:board-cpu"));
    assert_eq!(board.layers("board-memory").len(), 5);

    board.press(surge);
    assert!(board.shows("board-single-end:board-cpu"));
    board.keys("escape");
    assert!(!board.shows("board-single-end:board-cpu"));
    board.close();
}

#[gpui::test]
fn a_look_at_settings_ends_where_it_began(cx: &mut TestAppContext) {
    // Goal: Escape and a second press leave Settings, and the App singled out behind them stays.
    // Method: single an App out from a legend, then open Settings and leave them each way.
    let mut board = Board::open(cx, "single-settings");
    board.press("board-key-reading:board-cpu:Surge:25%");
    assert!(board.shows("board-single-end:board-cpu"));

    board.press("board-settings");
    assert!(board.shows("settings-page"));
    board.keys("escape");
    assert!(!board.shows("settings-page"));
    assert!(board.shows("board-single-end:board-cpu"));

    board.press("board-settings");
    assert!(board.shows("settings-page"));
    board.press("board-settings");
    assert!(!board.shows("settings-page"));
    assert!(board.shows("board-single-end:board-cpu"));
    board.close();
}

#[gpui::test]
fn where_it_went_splits_the_app_singled_out(cx: &mut TestAppContext) {
    // Goal: singling an App out answers which of its programs did the work, whichever App did more.
    // Method: on the dashboard of Apps, single out Surge from Where it went, whose one program did
    // less than Steady's two, and then Steady.
    let mut board = Board::open_programs(cx, "single-flow");
    board.press("simple-see-all");
    assert!(board.shows("flow:steady helper:20%"));

    board.press("board-app:Surge");
    assert!(!board.shows("flow:steady helper:20%"));
    assert!(board.shows("flow:Surge:10%"));
    // It ran one program, so the other App shows how much of the work it did.
    assert!(board.shows("flow:Steady:30%"));

    board.press("board-app:Steady");
    assert!(board.shows("flow:steady helper:20%"));
    assert!(!board.shows("flow:Surge:10%"));
    assert!(!board.shows("flow:Other apps:5.0%"));
    board.close();
}
