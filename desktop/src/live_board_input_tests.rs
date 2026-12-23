//! What a pointer, a key and a picked range do on the board.
use gpui::{Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext};

use super::everything_tests::recording;
use super::tests::{MORNING, window_from_files_on};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::EVERYTHING_ROUTE;

#[path = "live_board_edit_input_tests.rs"]
mod edit;
#[path = "live_simple_input_tests.rs"]
mod simple;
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
        let clock = MORNING + 6;
        let (page, mut context) =
            window_from_files_on(cx, EVERYTHING_ROUTE, recording(label), clock);
        page.update(&mut context, |page, cx| {
            page.set_range(crate::time_range::Range::Last(6), cx);
        });
        context.run_until_parked();
        Self { page, context }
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
fn a_board_redraws_for_no_age_it_does_not_show(cx: &mut TestAppContext) {
    // Goal: the window draws again when what it shows of its source changes, and a board's bar
    // shows no age, whose every second would draw the whole board again.
    // Method: ask what the board shows of its source at a reading and two seconds after it.
    let board = Board::open(cx, "board-age");
    let at = |second| {
        board.page.read_with(&board.context, |page, _| {
            page.source_status_at(super::tests::wall_second(second))
        })
    };

    let shown = at(MORNING + 6);

    assert_eq!(shown, at(MORNING + 8));
    assert_eq!(shown, ("Live".to_owned(), None));
    board.close();
}

#[gpui::test]
fn pointing_at_one_chart_makes_every_module_read_that_second(cx: &mut TestAppContext) {
    // Goal: the board answers for one moment wherever the pointer rests.
    // Method: rest it on the memory chart before Surge started, and read the processor's key,
    // which counts Surge at half a core in the newest second.
    let mut board = Board::open(cx, "board-input-point");
    assert!(board.shows("board-key-reading:board-cpu:Surge:0.5"));

    board.point_at("board-memory-plot", MORNING + 2);

    assert!(board.shows("chart-tooltip:board-memory"));
    assert!(board.shows("board-key-reading:board-cpu:Surge:0"));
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
    assert!(board.shows("board-key-reading:board-cpu:Steady:0.2"));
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

#[gpui::test]
fn pressing_an_app_opens_its_page_and_pressing_a_heading_sorts(cx: &mut TestAppContext) {
    // Goal: the table leads from a reading to its App, by any of its columns.
    // Method: press the heading of the names twice, which puts Surge first, then press Surge.
    let mut board = Board::open(cx, "board-input-open");
    for _ in 0..2 {
        let heading = board.context.debug_bounds("board-sort:Name").unwrap();
        board
            .context
            .simulate_click(heading.center(), Modifiers::none());
        board.context.run_until_parked();
    }
    let top = |board: &mut Board, selector| board.context.debug_bounds(selector).unwrap().top();
    assert!(top(&mut board, "board-app:Surge") < top(&mut board, "board-app:Steady"));

    let surge = board.context.debug_bounds("board-app:Surge").unwrap();
    board
        .context
        .simulate_click(surge.center(), Modifiers::none());
    board.context.run_until_parked();

    let (route, app) = board.page.read_with(&board.context, |page, _| {
        (page.request.route.clone(), page.request.app.clone())
    });
    assert_eq!(route, "apps");
    assert!(app.is_some());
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
    // Method: turn to the last dashboard in a narrow window as the menu does, and compare its tab
    // with what stands beside it.
    let mut board = Board::open(cx, "board-tab-narrow");
    let narrow = gpui::size(gpui::px(900.0), gpui::px(900.0));
    board.context.simulate_resize(narrow);

    board.page.update(&mut board.context, |page, cx| {
        page.navigate("power-dashboard", cx);
    });
    board.context.run_until_parked();

    let tab = board.context.debug_bounds("board-tab-power-dashboard");
    let back = board.context.debug_bounds("board-back").unwrap();
    assert!(tab.unwrap().right() <= back.left());
    board.close();
}
