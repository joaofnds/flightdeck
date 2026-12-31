//! What a pointer, a key and a picked range do on the board.
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Entity, Focusable, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    point, px,
};
use recording_files::lifecycle::{Appender, Recording};

use super::everything_tests::{append_tick, recording};
use super::tests::{MORNING, window_from_files_on};
use crate::live_board::WINDOW_SIZE_MIN;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::TableList;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::native_input::TextInput;
use crate::time_range::Range;

#[path = "live_files_ahead_tests.rs"]
mod ahead;
#[path = "live_board_asked_input_tests.rs"]
mod asked;
#[path = "live_bar_control_tests.rs"]
mod bar_control;
#[path = "live_board_begun_tests.rs"]
mod begun;
#[path = "live_board_between_tests.rs"]
mod between;
#[path = "live_board_condense_tests.rs"]
mod condense;
#[path = "live_board_data_tests.rs"]
mod data;
#[path = "live_board_edit_input_tests.rs"]
mod edit;
#[path = "live_files_edit_tests.rs"]
mod files_edit;
#[path = "live_simple_flow_started_tests.rs"]
mod flow_started;
#[path = "live_board_glance_tests.rs"]
mod glance;
#[path = "live_happened_input_tests.rs"]
mod happened;
#[path = "live_lasting_input_tests.rs"]
mod lasting;
#[path = "live_board_opened_tests.rs"]
mod opened;
#[path = "live_board_processes_late_tests.rs"]
mod processes_late;
#[path = "live_purpose_input_tests.rs"]
mod purpose;
#[path = "live_repeats_input_tests.rs"]
mod repeats;
#[path = "live_simple_input_tests.rs"]
mod simple;
#[path = "live_board_single_tests.rs"]
mod single;
#[path = "live_board_strip_tests.rs"]
mod strip;
#[path = "live_board_time_tests.rs"]
mod time;

struct Board {
    page: Entity<LiveDashboard>,
    context: VisualTestContext,
}

impl Board {
    /// The board over the six seconds from `MORNING`, the fourth of which was missed.
    fn open(cx: &mut TestAppContext, label: &str) -> Self {
        Self::open_on(cx, recording(label))
    }

    /// The board over the same six seconds of `recording`.
    fn open_on(cx: &mut TestAppContext, recording: PathBuf) -> Self {
        Self::open_at(cx, recording, MORNING + 6)
    }

    /// The board over the last six seconds of `recording` as wall second `clock` begins.
    fn open_at(cx: &mut TestAppContext, recording: PathBuf, clock: u64) -> Self {
        let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, clock);
        page.update(&mut context, |page, cx| {
            page.board_find_begin(cx);
            page.set_range(crate::time_range::Range::Last(6), cx);
        });
        context.run_until_parked();
        Self { page, context }
    }

    /// The board over six seconds Steady led, and what goes on recording the six after them.
    fn open_before_surge(cx: &mut TestAppContext, label: &str) -> (Self, Appender) {
        let path = recording_path(label);
        let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
        for tick in 0..6 {
            append_tick(&mut appender, tick, tick == 5);
        }
        (Self::open_at(cx, path, MORNING + 12), appender)
    }

    /// Records six seconds in which Surge passes Steady, and reads them.
    fn surge_passes(&mut self, appender: Appender) {
        self.goes_on(appender, |_| true);
    }

    /// Records the six seconds after the first six, in each of which Surge runs where `surge` says
    /// so of its place in the recording, and reads them.
    fn goes_on(&mut self, mut appender: Appender, surge: impl Fn(u64) -> bool) {
        for tick in 6..12 {
            append_tick(&mut appender, tick, surge(tick));
        }
        appender.close();
        self.page
            .update(&mut self.context, LiveDashboard::files_chart_read);
        self.context.run_until_parked();
    }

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

    fn at(&mut self, plot: &'static str, second: u64) -> Point<Pixels> {
        let window = self
            .page
            .read_with(&self.context, |page, _| page.view_window().unwrap());
        let bounds = self.context.debug_bounds(plot).unwrap();
        let bounds = crate::charts::plot_bounds(bounds);
        let fraction = window.fraction_of(second).unwrap();
        gpui::point(
            bounds.left() + bounds.size.width * fraction,
            bounds.center().y,
        )
    }

    fn point_at(&mut self, plot: &'static str, second: u64) {
        let place = self.at(plot, second);
        self.move_to(place);
    }

    fn move_to(&mut self, place: Point<Pixels>) {
        self.context
            .simulate_mouse_move(place, None, Modifiers::none());
        self.context.run_until_parked();
    }

    fn drag(&mut self, plot: &'static str, from: u64, to: u64) {
        let (from, to) = (self.at(plot, from), self.at(plot, to));
        let (left, keys) = (MouseButton::Left, Modifiers::none());
        self.context.simulate_mouse_down(from, left, keys);
        self.context.simulate_mouse_move(to, Some(left), keys);
        self.context.simulate_mouse_up(to, left, keys);
        // The pointer leaves the chart, which would otherwise read the second under it.
        let away = gpui::point(gpui::px(1.0), gpui::px(1.0));
        self.context.simulate_mouse_move(away, None, keys);
        self.context.run_until_parked();
    }

    fn press(&mut self, selector: &'static str) {
        let bounds = self
            .context
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector}"));
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    fn keys(&mut self, keys: &str) {
        self.context.simulate_keystrokes(keys);
        self.context.run_until_parked();
    }

    /// Presses `key` and lets it go, which is when a button takes it. `keys` lets go of none.
    fn strike(&mut self, key: &str) {
        self.keys(key);
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        self.context.simulate_event(gpui::KeyUpEvent { keystroke });
        self.context.run_until_parked();
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.context.debug_bounds(selector).is_some()
    }

    fn apps(&self) -> (Option<u64>, Vec<String>) {
        self.page.read_with(&self.context, |page, _| {
            let table = page.files_board_table().unwrap();
            let names = table.apps.iter().map(|app| app.name.clone());
            (table.second, names.collect())
        })
    }

    fn close(mut self) {
        close_dashboard_window(&mut self.context, &self.page);
    }
}

#[gpui::test]
fn pointing_at_one_chart_makes_every_module_read_that_second(cx: &mut TestAppContext) {
    // Goal: the board answers for one moment wherever the pointer rests.
    // Method: rest it on the memory chart before Surge started, and read the processor's key,
    // which counts Surge at half a core in the newest second.
    let mut board = Board::open(cx, "board-input-point");
    assert!(board.shows("board-key-reading:board-cpu:Surge:25%"));

    board.point_at("board-memory-plot", MORNING + 2);

    assert!(board.shows("chart-tooltip:board-memory"));
    assert!(board.shows("board-key-reading:board-cpu:Surge:0%"));
    assert_eq!(board.apps(), (Some(MORNING + 2), vec!["Steady".to_owned()]));
    board.close();
}

#[gpui::test]
fn pointing_at_a_missed_second_reads_a_dash(cx: &mut TestAppContext) {
    // Goal: a second the recording missed never reads as a zero.
    // Method: rest the pointer on the missed second.
    let mut board = Board::open(cx, "board-input-missed");

    board.point_at("board-cpu-plot", MORNING + 3);

    assert!(board.shows("board-key-reading:board-cpu:Steady:–"));
    assert_eq!(board.apps(), (Some(MORNING + 3), Vec::new()));
    board.close();
}

#[gpui::test]
fn the_card_over_a_missed_second_says_once_that_nothing_was_read(cx: &mut TestAppContext) {
    // Goal: a gap reads as one gap, not as a list of what was not read, and no unit stands over
    // it.
    // Method: rest the pointer on the missed second of the memory chart, whose card names the
    // whole Mac, the other Apps and the rest, and then on a second it has.
    let mut board = Board::open(cx, "board-input-missed-card");

    board.point_at("board-memory-plot", MORNING + 3);
    let missed = [
        board.shows("chart-tooltip-unread:board-memory:No reading"),
        board.shows("chart-tooltip-row:board-memory:Whole Mac:No reading"),
        board.shows("chart-tooltip-unit:board-memory"),
    ];
    board.point_at("board-memory-plot", MORNING + 2);

    assert_eq!(missed, [true, false, false]);
    assert!(!board.shows("chart-tooltip-unread:board-memory:No reading"));
    assert!(board.shows("chart-tooltip-unit:board-memory"));
    board.close();
}

#[gpui::test]
fn dragging_across_a_chart_shows_that_range(cx: &mut TestAppContext) {
    // Goal: a picked range shows itself, not the second the page stood at outside it.
    // Method: drag over the first five seconds, before Surge started, and read the table and the
    // processor's key.
    let mut board = Board::open(cx, "board-input-drag");

    board.drag("board-memory-plot", MORNING, MORNING + 4);

    let window = board
        .page
        .read_with(&board.context, |page, _| page.view_window().unwrap());
    assert_eq!((window.first, window.span), (MORNING, 5));
    assert_eq!(board.apps(), (None, vec!["Steady".to_owned()]));
    assert!(board.shows("board-key-reading:board-cpu:Steady:13%"));
    board.close();
}

#[gpui::test]
fn a_click_on_a_chart_gives_the_arrow_keys_and_escape_to_it(cx: &mut TestAppContext) {
    // Goal: a click holds a second, and the keys go on from there with no other press.
    // Method: press a control, click the second tick, step back once, let go with Escape, and read
    // the second held each time.
    let mut board = Board::open(cx, "board-input-click-keys");
    board.press("board-lists:Processes");
    let place = board.at("board-cpu-plot", MORNING + 1);

    board.context.simulate_click(place, Modifiers::none());
    board.context.run_until_parked();
    let clicked = held(&board);
    board.keys("left");
    let stepped = held(&board);
    board.keys("escape");

    assert_eq!([clicked, stepped], [Some(MORNING + 1), Some(MORNING)]);
    assert_eq!(held(&board), None);
    board.close();
}

#[gpui::test]
fn escape_goes_on_from_a_pause_made_by_space(cx: &mut TestAppContext) {
    // Goal: Escape follows the newest second again where no chart was pressed.
    // Method: pause with Space and press Escape, reading after each whether the page is paused.
    let mut board = Board::open(cx, "board-input-space-escape");

    board.keys("space");
    let spaced = paused(&board);
    board.keys("escape");

    assert_eq!([spaced, paused(&board)], [true, false]);
    board.close();
}

#[gpui::test]
fn escape_lets_go_of_a_second_from_a_control(cx: &mut TestAppContext) {
    // Goal: a press on a list after a second was picked leaves Escape its use.
    // Method: click the second tick, press a list, then Escape.
    let mut board = Board::open(cx, "board-input-control-escape");
    let place = board.at("board-cpu-plot", MORNING + 1);
    board.context.simulate_click(place, Modifiers::none());
    board.press("board-lists:Processes");
    let picked = held(&board);

    board.keys("escape");

    assert_eq!(picked, Some(MORNING + 1));
    assert_eq!(held(&board), None);
    board.close();
}

#[gpui::test]
fn a_second_escape_asks_for_nothing_while_the_first_is_read(cx: &mut TestAppContext) {
    // Goal: Escape only ever goes on. Pressed twice while a long range is read, it paused again.
    // Method: pause with Space, have every read take long, and press Escape twice.
    let mut board = Board::open(cx, "board-input-escape-twice");
    board.keys("space");
    let spaced = paused(&board);
    board.reads_take_long();

    board.keys("escape escape");

    assert_eq!([spaced, paused(&board)], [true, false]);
    board.close();
}

#[gpui::test]
fn the_keys_reach_the_page_after_a_button_that_went_away(cx: &mut TestAppContext) {
    // Goal: a button that its own press takes away leaves the page its keys.
    // Method: press Edit, which gives way to Done, and end the edit with its key.
    let mut board = Board::open(cx, "board-input-gone");
    board.press("board-edit");
    let editing = board.shows("board-edit-done");

    board.keys("e");

    assert!(editing);
    assert!(board.shows("board-edit"));
    board.close();
}

#[gpui::test]
fn a_space_in_an_edit_pauses_with_a_graph_chosen(cx: &mut TestAppContext) {
    // Goal: what the user presses in an edit leaves Space its use, though it chooses a graph.
    // Method: take a graph off the page, which chooses its neighbor, and press Space.
    let mut board = Board::open(cx, "board-input-edit-space");
    board.keys("e");
    board.press("edit-remove:board-memory");

    board.strike("space");

    assert!(paused(&board));
    board.close();
}

#[gpui::test]
fn a_drag_across_a_chart_gives_the_arrow_keys_to_the_range(cx: &mut TestAppContext) {
    // Goal: the arrow keys move the range the user just picked, also after a click on a chart.
    // Method: click a chart, let the second go, drag over the last seconds, and press the key.
    let mut board = Board::open(cx, "board-input-drag-keys");
    let place = board.at("board-cpu-plot", MORNING + 1);
    board.context.simulate_click(place, Modifiers::none());
    board.keys("escape");
    board.drag("board-cpu-plot", MORNING + 1, MORNING + 5);

    board.keys("left");

    let range = board.page.read_with(&board.context, |page, _| page.range);
    assert_eq!(held(&board), None);
    assert!(
        matches!(range, Range::Between { first, .. } if first < MORNING + 1),
        "{range:?}"
    );
    board.close();
}

#[gpui::test]
fn a_range_picked_around_a_picked_second_keeps_it(cx: &mut TestAppContext) {
    // Goal: zooming in on a second the user picked still answers for that second.
    // Method: click the second tick, then drag over the first five seconds.
    let mut board = Board::open(cx, "board-input-kept");
    let place = board.at("board-cpu-plot", MORNING + 1);
    board.context.simulate_click(place, Modifiers::none());
    board.context.run_until_parked();

    board.drag("board-cpu-plot", MORNING, MORNING + 4);

    assert_eq!(board.apps().0, Some(MORNING + 1));
    board.close();
}

fn paused(board: &Board) -> bool {
    let page = &board.page;
    page.read_with(&board.context, |page, _| page.displayed_pause())
}

fn held(board: &Board) -> Option<u64> {
    let page = &board.page;
    page.read_with(&board.context, |page, _| page.pinned_second())
}

fn table_names(board: &Board) -> Vec<String> {
    let page = &board.page;
    page.read_with(&board.context, |page, _| page.board_table_names())
}

/// The Apps of the open data of a graph, from the top row down.
fn data_names(board: &mut Board) -> [&'static str; 2] {
    let mut top = |line: &'static str| board.context.debug_bounds(line).unwrap().top();
    if top("chart-data-line:Steady") < top("chart-data-line:Surge") {
        ["Steady", "Surge"]
    } else {
        ["Surge", "Steady"]
    }
}

#[gpui::test]
fn pressing_a_heading_sorts_and_pressing_a_chevron_opens_an_app_into_its_programs(
    cx: &mut TestAppContext,
) {
    // Goal: the table leads from a reading to its App by any column, and from the App to the
    // programs that did it.
    // Method: press the heading of the names twice, which puts Surge first, then press what opens
    // Surge twice.
    let mut board = Board::open(cx, "board-input-open");
    board.press("board-sort:Name");
    board.press("board-sort:Name");
    assert_eq!(table_names(&board), ["Surge", "Steady"]);

    board.press("board-open:Surge");

    assert_eq!(table_names(&board), ["Surge", "- surge", "Steady"]);
    assert!(board.shows("board-part:surge"));
    board.press("board-open:Surge");
    assert_eq!(table_names(&board), ["Surge", "Steady"]);
    board.close();
}

#[gpui::test]
fn no_row_moves_from_under_the_pointer_while_the_recording_goes_on(cx: &mut TestAppContext) {
    // Goal: a press lands on the row the user aimed at, and the rest of the time the table is in
    // order. Method: point at Steady, which leads, have Surge pass it for six seconds, and point
    // elsewhere.
    let (mut board, appender) = Board::open_before_surge(cx, "board-input-still");
    let steady = board.context.debug_bounds("board-app:Steady").unwrap();
    board.move_to(steady.center());

    board.surge_passes(appender);

    assert_eq!(table_names(&board), ["Steady", "Surge"]);
    board.move_to(gpui::point(gpui::px(1.0), gpui::px(1.0)));
    assert_eq!(table_names(&board), ["Surge", "Steady"]);
    board.close();
}

#[gpui::test]
fn the_data_of_a_graph_lists_the_largest_app_first_and_keeps_its_rows_under_the_pointer(
    cx: &mut TestAppContext,
) {
    // Goal: the App that used the most is the first one read, however late it came, and a press
    // lands on the row the user aimed at. Method: open the data of the processor's graph while
    // Steady leads, have Surge pass it for six seconds with the pointer on Steady's row, and point
    // elsewhere.
    let (mut board, appender) = Board::open_before_surge(cx, "board-input-data-still");
    board.press("board-title:board-cpu");
    assert_eq!(data_names(&mut board), ["Steady", "Surge"]);
    let steady = board.context.debug_bounds("chart-data-line:Steady");
    board.move_to(steady.unwrap().center());

    board.surge_passes(appender);

    assert_eq!(data_names(&mut board), ["Steady", "Surge"]);
    board.move_to(gpui::point(gpui::px(1.0), gpui::px(1.0)));
    assert_eq!(data_names(&mut board), ["Surge", "Steady"]);
    board.close();
}

#[gpui::test]
fn rows_the_wheel_scrolls_stay_where_they_are(cx: &mut TestAppContext) {
    // Goal: a user who scrolls through the rows with the pointer at rest finds each where it was.
    // Method: turn the wheel over the table, and over the data of the processor's graph, without a
    // move of the pointer, and have Surge pass Steady.
    for (label, title) in [
        ("board-input-wheel", None),
        ("board-input-data-wheel", Some("board-title:board-cpu")),
    ] {
        let (mut board, appender) = Board::open_before_surge(cx, label);
        let steady = title.map_or("board-app:Steady", |title| {
            board.press(title);
            "chart-data-line:Steady"
        });
        let place = board.context.debug_bounds(steady).unwrap().center();
        board.context.simulate_event(gpui::ScrollWheelEvent {
            position: place,
            ..Default::default()
        });

        board.surge_passes(appender);

        let names = match title {
            Some(_) => data_names(&mut board).map(String::from).to_vec(),
            None => table_names(&board),
        };
        assert_eq!(names, ["Steady", "Surge"], "{steady}");
        board.close();
    }
}

#[gpui::test]
fn a_pointer_that_comes_from_a_graph_finds_the_rows_in_the_order_of_the_range(
    cx: &mut TestAppContext,
) {
    // Goal: the rows are held in the order of what they read, and not of the second the pointer
    // left on its way to them. Method: point at the last second, in which Surge led, and move onto
    // the table, whose means over the range Steady leads, before the files are read again.
    let mut board = Board::open(cx, "board-input-from-graph");
    board.point_at("board-cpu-plot", MORNING + 5);
    assert_eq!(table_names(&board), ["Surge", "Steady"]);
    let row = board.context.debug_bounds("board-app:Surge").unwrap();

    for nudge in [0.0, 1.0] {
        let place = row.center() + gpui::point(gpui::px(nudge), gpui::px(0.0));
        board
            .context
            .simulate_mouse_move(place, None, Modifiers::none());
    }
    board.context.run_until_parked();

    assert_eq!(table_names(&board), ["Steady", "Surge"]);
    board.close();
}

#[gpui::test]
fn a_process_singled_out_leads_to_its_card_and_back_to_the_dashboard(cx: &mut TestAppContext) {
    // Goal: the user follows an App into the one process that did the work, and returns.
    // Method: open Surge, then its program by its row, press the process, then its details, and
    // press the button that leads back.
    let mut board = Board::open(cx, "board-input-process");
    board.press("board-open:Surge");
    board.press("board-part:surge");
    let names = table_names(&board);
    assert_eq!(names, ["Steady", "Surge", "- surge", "- - PID 101"]);

    board.press("board-part:PID 101");
    board.press("board-single-details");

    assert!(board.shows("process-detail:surge:101:1:101"));
    board.press("Back to Everything");
    assert_eq!(table_names(&board), names);
    board.close();
}

#[gpui::test]
fn an_opened_app_reads_the_second_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: a program's readings are of the same time as its App's.
    // Method: open Surge, which ran in the last second alone, and rest the pointer on that second
    // and on one before it.
    let mut board = Board::open(cx, "board-input-open-second");
    board.press("board-open:Surge");
    let used = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let table = page.files_board_table().unwrap();
            let programs = table.opened.values().next().unwrap();
            (
                table.second,
                programs
                    .first()
                    .and_then(|program| program.processor_percent),
            )
        })
    };

    board.point_at("board-cpu-plot", MORNING + 5);
    assert_eq!(used(&board), (Some(MORNING + 5), Some(25.0)));

    board.point_at("board-cpu-plot", MORNING + 2);
    assert_eq!(used(&board), (Some(MORNING + 2), None));
    board.close();
}

#[gpui::test]
fn the_table_lists_every_program_and_finds_one_by_name(cx: &mut TestAppContext) {
    // Goal: the user finds a program without knowing its App.
    // Method: press Programs, type a name one of the two has, then empty the field.
    let mut board = Board::open(cx, "board-input-programs");

    board.press("board-lists:Programs");
    assert_eq!(table_names(&board), ["steady", "surge"]);

    board.press("board-find");
    board.context.simulate_input("st");
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["steady"]);

    board.keys("backspace backspace");
    board.press("board-lists:Apps");
    assert_eq!(table_names(&board), ["Steady", "Surge"]);
    board.close();
}

#[gpui::test]
fn the_table_lists_every_process_and_leads_to_those_it_leaves_out(cx: &mut TestAppContext) {
    // Goal: the user reads which process works most without opening its App and its program first.
    // Method: press Processes, look for a name no process has, then press the row that is left.
    let mut board = Board::open(cx, "board-input-processes");

    board.press("board-lists:Processes");
    assert_eq!(table_names(&board), ["steady", "surge", "Search"]);

    board.press("board-find");
    board.context.simulate_input("nobody");
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["Search"]);

    board.press("board-search");
    let searched = |page: &LiveDashboard, _: &_| page.inspecting_processes();
    assert!(board.page.read_with(&board.context, searched));
    board.close();
}

#[gpui::test]
fn the_list_of_every_process_reads_the_second_held(cx: &mut TestAppContext) {
    // Goal: the user reads what every process did at a peak, and no row moves away under a pointer
    // that only crosses the graphs.
    // Method: list the processes, one of which ran in the last second alone, point at a second
    // before it, then press it.
    let mut board = Board::open(cx, "board-input-processes-second");
    board.press("board-lists:Processes");
    let read = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let table = page.files_board_table().unwrap();
            let every = table.owners(TableList::Processes).unwrap();
            (table.second, every.len())
        })
    };

    board.point_at("board-cpu-plot", MORNING + 2);
    assert_eq!(read(&board), (None, 2));

    board.drag("board-cpu-plot", MORNING + 2, MORNING + 2);
    assert_eq!(read(&board), (Some(MORNING + 2), 1));
    board.close();
}

#[gpui::test]
fn every_list_says_it_averages_the_range_shown(cx: &mut TestAppContext) {
    // Goal: the bar names the range, and no list beside it gives the same one other ends.
    // Method: read what each list says it averages, over the last seconds and over a range picked
    // on a graph.
    let mut board = Board::open(cx, "board-input-list-notes");
    let notes = |board: &mut Board| {
        ["board-lists:Processes", "board-lists:Apps"].map(|list| {
            board.press(list);
            let page = &board.page;
            page.read_with(&board.context, |page, _| page.board_table_note())
        })
    };

    assert_eq!(notes(&mut board), ["range averages"; 2]);
    board.drag("board-cpu-plot", MORNING, MORNING + 4);
    assert_eq!(notes(&mut board), ["range averages"; 2]);
    board.close();
}

#[gpui::test]
fn a_narrow_window_keeps_the_search_that_leaves_out_rows(cx: &mut TestAppContext) {
    // Goal: the user always sees why rows are missing, and can empty the search that hides them.
    // Method: find one App of two, narrow the window to where the table has about its least room,
    // then empty the search.
    let mut board = Board::open(cx, "board-input-find-narrow");
    board.press("board-find");
    board.context.simulate_input("st");
    let narrow = gpui::size(gpui::px(1024.0), gpui::px(900.0));
    board.context.simulate_resize(narrow);
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["Steady"]);
    assert!(board.shows("board-find"));

    board.keys("backspace backspace");

    assert_eq!(table_names(&board), ["Steady", "Surge"]);
    board.close();
}

#[gpui::test]
fn a_large_graph_always_says_what_its_points_stand_for(cx: &mut TestAppContext) {
    // Goal: a reading beside the title that the line doesn't reach is explained where it is read,
    // and no other graph repeats the words.
    // Method: open Everything, whose processor graph is large, with the pointer on no graph.
    let mut board = Board::open(cx, "board-input-points");

    assert!(board.shows("board-points:board-cpu"));
    assert!(!board.shows("board-points:board-disk"));
    board.close();
}

#[gpui::test]
fn escape_empties_the_search_and_then_leaves_it(cx: &mut TestAppContext) {
    // Goal: the user gets every row back without deleting a name letter by letter.
    // Method: single an App out and find a name, then press Escape three times.
    let mut board = Board::open(cx, "board-input-find-escape");
    board.press("board-app:Surge");
    board.press("board-find");
    board.context.simulate_input("st");
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["Steady"]);

    board.keys("escape");
    assert_eq!(table_names(&board), ["Steady", "Surge"]);
    assert!(find_focused(&mut board));
    assert!(singled(&board));

    board.keys("escape");
    assert!(!find_focused(&mut board));
    assert!(singled(&board));

    board.keys("escape");
    assert!(!singled(&board));
    board.close();
}

#[gpui::test]
fn the_search_has_a_button_that_empties_it_only_while_it_holds_a_name(cx: &mut TestAppContext) {
    // Goal: the pointer alone can take a name back too, and the user can type the next one at once.
    // Method: find a name, press the button, and type another.
    let mut board = Board::open(cx, "board-input-find-clear");
    assert!(!board.shows("board-find:clear"));
    board.press("board-find");
    board.context.simulate_input("st");
    board.context.run_until_parked();

    board.press("board-find:clear");
    assert_eq!(table_names(&board), ["Steady", "Surge"]);
    assert!(!board.shows("board-find:clear"));

    board.context.simulate_input("su");
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["Surge"]);
    board.close();
}

#[gpui::test]
fn command_f_types_a_new_name_over_the_last(cx: &mut TestAppContext) {
    // Goal: the search is one shortcut away, as in every other app.
    // Method: press it, type a name, press it again and type another.
    let mut board = Board::open(cx, "board-input-find-shortcut");

    board.keys("cmd-f");
    board.context.simulate_input("st");
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["Steady"]);

    board.keys("cmd-f");
    board.context.simulate_input("su");
    board.context.run_until_parked();
    assert_eq!(table_names(&board), ["Surge"]);
    board.close();
}

#[gpui::test]
fn a_drag_over_the_search_selects_what_it_passes(cx: &mut TestAppContext) {
    // Goal: the pointer picks part of a name to type over, as in any other field, and lets go of
    // it with the button.
    // Method: drag from the start of a typed name past the end of its field, move on without the
    // button, and type.
    let mut board = Board::open(cx, "board-input-find-drag");
    board.press("board-find");
    board.context.simulate_input("steady");
    board.context.run_until_parked();
    let field = board.context.debug_bounds("board-find").unwrap();
    let start = point(field.left() + px(8.0), field.center().y);
    let past = point(field.right() + px(40.0), field.bottom() + px(60.0));
    let none = Modifiers::none();

    board
        .context
        .simulate_mouse_down(start, MouseButton::Left, none);
    board
        .context
        .simulate_mouse_move(past, MouseButton::Left, none);
    let dragged = find_selection(&board);
    board
        .context
        .simulate_mouse_up(past, MouseButton::Left, none);
    board.context.simulate_mouse_move(start, None, none);
    board.context.run_until_parked();
    let after = find_selection(&board);
    board.context.simulate_input("su");
    board.context.run_until_parked();

    assert_eq!(dragged, 0..6);
    assert_eq!(after, dragged);
    assert_eq!(table_names(&board), ["Surge"]);
    board.close();
}

#[gpui::test]
fn option_and_delete_take_a_word_back(cx: &mut TestAppContext) {
    // Goal: the keys that move and delete by words work in the search as in any other field.
    // Method: type two words and press Option and Delete, then Command and Delete.
    let mut board = Board::open(cx, "board-input-find-words");
    board.press("board-find");
    board.context.simulate_input("steady one");

    board.keys("alt-backspace");
    assert_eq!(find_text(&board), "steady ");
    board.keys("cmd-backspace");

    assert_eq!(find_text(&board), "");
    board.close();
}

fn find_selection(board: &Board) -> std::ops::Range<usize> {
    find_read(board, |field| field.text.selection.clone())
}

fn find_text(board: &Board) -> String {
    find_read(board, |field| field.text.content.clone())
}

fn find_read<T>(board: &Board, read: impl FnOnce(&TextInput) -> T) -> T {
    board.page.read_with(&board.context, |page, cx| {
        read(page.board.table.find.as_ref().unwrap().read(cx))
    })
}

fn find_focused(board: &mut Board) -> bool {
    board
        .page
        .update_in(&mut board.context, |page, window, cx| {
            let find = page.board.table.find.as_ref().unwrap();
            find.focus_handle(cx).is_focused(window)
        })
}

fn singled(board: &Board) -> bool {
    let singled = |page: &LiveDashboard, _: &_| page.board.singled.is_some();
    board.page.read_with(&board.context, singled)
}

#[gpui::test]
fn a_letter_typed_in_the_search_is_no_shortcut(cx: &mut TestAppContext) {
    // Goal: a name can hold the letter that opens the ranges.
    // Method: type that letter in the field.
    let mut board = Board::open(cx, "board-input-find-letter");
    board.press("board-find");

    board.keys("t");

    let open = |page: &LiveDashboard| page.native.time_menu_open;
    assert!(!board.page.read_with(&board.context, |page, _| open(page)));
    board.close();
}

#[gpui::test]
fn a_tab_turns_to_its_dashboard(cx: &mut TestAppContext) {
    // Goal: every dashboard is one press away.
    // Method: press the tab of Memory on Everything, which has no graph of what memory holds.
    let mut board = Board::open(cx, "board-tab");
    assert!(!board.shows("board-memory-kinds-plot"));

    board.press("board-tab-memory-dashboard");

    assert!(board.shows("board-memory-kinds-plot"));
    board.close();
}

#[gpui::test]
fn a_narrow_window_shows_the_whole_tab_of_its_page(cx: &mut TestAppContext) {
    // Goal: the bar never cuts the name of the page the user is on.
    // Method: turn to the last dashboard in the narrowest window as the menu does, and compare its
    // tab with what stands beside it.
    let mut board = Board::open(cx, "board-tab-narrow");
    board.context.simulate_resize(WINDOW_SIZE_MIN);

    board.page.update(&mut board.context, |page, cx| {
        page.navigate("power-dashboard", cx);
    });
    board.context.run_until_parked();

    let tab = board.context.debug_bounds("board-tab-power-dashboard");
    let earlier = board.context.debug_bounds("board-earlier").unwrap();
    assert!(tab.unwrap().right() <= earlier.left());
    board.close();
}

#[gpui::test]
fn the_last_tab_stands_apart_from_the_button_after_it(cx: &mut TestAppContext) {
    // Goal: the tab of the page shown and the button beside it read as two in the narrowest window.
    // Method: turn to the last page there, and compare where its tab ends with where the button
    // that goes back to the live Mac starts.
    let mut board = Board::open(cx, "board-tab-apart");
    board.context.simulate_resize(WINDOW_SIZE_MIN);

    board.page.update(&mut board.context, |page, cx| {
        page.navigate("repeats-dashboard", cx);
    });
    board.context.run_until_parked();

    let tab = board.context.debug_bounds("board-tab-repeats-dashboard");
    let follow = board.context.debug_bounds("board-follow").unwrap();
    assert_eq!(follow.left() - tab.unwrap().right(), px(4.0));
    board.close();
}

#[gpui::test]
fn the_tab_of_the_page_shown_stays_in_sight_as_the_window_narrows(cx: &mut TestAppContext) {
    // Goal: the bar always says which page is shown. Method: turn to a page among the last in a
    // wide window, whose tabs all fit, and make the window as narrow as it goes.
    let mut board = Board::open(cx, "board-tab-narrowed");
    board.page.update(&mut board.context, |page, cx| {
        page.navigate("power-dashboard", cx);
    });
    board.context.run_until_parked();

    board.context.simulate_resize(WINDOW_SIZE_MIN);
    board.context.update(gpui::Window::simulate_next_frame);
    board.context.run_until_parked();

    let tab = board.context.debug_bounds("board-tab-power-dashboard");
    let earlier = board.context.debug_bounds("board-earlier").unwrap();
    assert!(tab.unwrap().right() <= earlier.left());
    board.close();
}

#[gpui::test]
fn no_tab_stands_under_the_window_buttons(cx: &mut TestAppContext) {
    // Goal: the buttons that close and resize the window stay readable however narrow it is.
    // Method: compare where the first tab stands in the narrowest window and in a wide one.
    let mut board = Board::open(cx, "board-tab-buttons");
    let first = |board: &mut Board| {
        let tabs = board.context.debug_bounds("board-tab-simple");
        tabs.unwrap().left()
    };
    let wide = first(&mut board);

    board.context.simulate_resize(WINDOW_SIZE_MIN);

    assert_eq!(first(&mut board), wide);
    board.close();
}

/// The widths, from a small laptop's up, at which the bar cuts a tab while the page holds a day
/// with a range before it and, where `after`, one after it. It writes with the Mac's own letters,
/// since what fits turns on how wide they stand.
fn widths_that_cut_a_tab(label: &'static str, after: bool) -> Vec<u16> {
    let letters = std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
    let dispatcher = gpui::TestDispatcher::new(0);
    let mut cx = TestAppContext::build_with_text_system(dispatcher, Some(label), letters);
    let mut board = Board::open(&mut cx, label);
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(crate::time_range::Range::Last(86_400), cx);
        if after {
            page.set_range(crate::time_range::Range::Last(900), cx);
            page.time_move(crate::live_dashboard::Move::Back, cx);
        }
        page.pause(cx);
    });
    board.context.run_until_parked();
    assert!(board.shows("board-back"));
    assert_eq!(board.shows("board-forward"), after);

    let mut cut = Vec::new();
    for width in (1_200_u16..=1_700).step_by(4) {
        let size = gpui::size(gpui::px(f32::from(width)), gpui::px(900.0));
        board.context.simulate_resize(size);
        board.context.update(gpui::Window::simulate_next_frame);
        if board.shows("tabs-fade-after") || board.shows("tabs-fade-before") {
            cut.push(width);
        }
    }
    board.close();
    cx.quit();
    cut
}

#[test]
fn a_held_day_cuts_no_tab() {
    // Goal: a reader who looks at an earlier day still reads the name of every page. Method: hold
    // a day, whose dates take the most room, and look for a cut tab at each width.
    assert_eq!(widths_that_cut_a_tab("board-tabs-day", false), [0_u16; 0]);
}

#[test]
fn a_held_day_with_a_range_to_go_forward_to_cuts_no_tab() {
    // Goal: the same, with both buttons that lead to other ranges in the bar. Method: go back to
    // the day from a shorter range.
    assert_eq!(widths_that_cut_a_tab("board-tabs-days", true), [0_u16; 0]);
}

#[gpui::test]
fn no_fade_covers_the_tab_of_the_page_shown(cx: &mut TestAppContext) {
    // Goal: the name of the page the user is on reads whole beside tabs the window cuts.
    // Method: go through the pages and back in the narrowest window, and compare where the tab of
    // each and the fades stand.
    const PAGES: [(&str, &str); 7] = [
        ("simple", "board-tab-simple"),
        ("everything", "board-tab-everything"),
        ("apps-dashboard", "board-tab-apps-dashboard"),
        ("memory-dashboard", "board-tab-memory-dashboard"),
        ("disk-dashboard", "board-tab-disk-dashboard"),
        ("power-dashboard", "board-tab-power-dashboard"),
        ("repeats-dashboard", "board-tab-repeats-dashboard"),
    ];
    let mut board = Board::open(cx, "board-tab-shown");
    board.context.simulate_resize(WINDOW_SIZE_MIN);

    let mut covered = Vec::new();
    for (route, tab) in PAGES.into_iter().chain(PAGES.into_iter().rev()) {
        board.page.update(&mut board.context, |page, cx| {
            page.navigate(route, cx);
        });
        board.context.run_until_parked();
        board.context.update(gpui::Window::simulate_next_frame);
        let tab = board.context.debug_bounds(tab).unwrap();
        let before = board.context.debug_bounds("tabs-fade-before");
        let after = board.context.debug_bounds("tabs-fade-after");
        if before.is_some_and(|fade| tab.left() < fade.right())
            || after.is_some_and(|fade| tab.right() > fade.left())
        {
            covered.push(route);
        }
    }

    assert_eq!(covered, [""; 0]);
    board.close();
}

#[gpui::test]
fn a_tab_the_bar_cuts_fades_out(cx: &mut TestAppContext) {
    // Goal: a tab cut by a narrow window reads as one more to scroll to, not as a broken name.
    // Method: look for the fades at both ends of the tabs in a wide window, then in the first frame
    // of a narrow one on the first page and on the last, and of a wide one again.
    let mut board = Board::open(cx, "board-tab-fade");
    let fades = |board: &mut Board| {
        [
            board.shows("tabs-fade-before"),
            board.shows("tabs-fade-after"),
        ]
    };
    let wide = fades(&mut board);

    board.context.simulate_resize(WINDOW_SIZE_MIN);
    let first = fades(&mut board);
    board.page.update(&mut board.context, |page, cx| {
        page.navigate("repeats-dashboard", cx);
    });
    board.context.run_until_parked();
    let last = fades(&mut board);
    let room = gpui::size(gpui::px(1600.0), gpui::px(900.0));
    board.context.simulate_resize(room);
    let widened = fades(&mut board);

    assert_eq!(wide, [false, false]);
    assert_eq!(first, [false, true]);
    assert_eq!(last, [true, false]);
    assert_eq!(widened, [false, false]);
    board.close();
}
