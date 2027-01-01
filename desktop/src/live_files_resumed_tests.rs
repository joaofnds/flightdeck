use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::lifecycle::{Appender, Recording};

use super::super::everything_tests::append_tick;
use super::super::tests::{MORNING, wall_second, window_from_files_after};
use crate::data::Panel;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::board_time::Move;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_launch::{recorder_install_missing, recorder_tick_missing};
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::live_simple::{Part, SIMPLE_ROUTE};
use crate::time_range::Range;

/// The range the window opens with, as the user left it.
const RANGE_SECONDS: u64 = 300;

fn cores(page: &LiveDashboard) -> &Panel {
    let mut panels = page.panels.iter();
    panels.find(|panel| panel.id == "board-cores").unwrap()
}

/// A board over a recording that stopped after three seconds, in a window opened later.
struct Board {
    appender: Appender,
    page: Entity<LiveDashboard>,
    context: VisualTestContext,
}

impl Board {
    /// The board once the recording holds the seconds from `MORNING` that `ticks` names, a second
    /// after the last of them.
    fn open(
        cx: &mut TestAppContext,
        label: &str,
        ticks: impl IntoIterator<Item = u64>,
        clock: u64,
    ) -> Self {
        Self::open_at(cx, (EVERYTHING_ROUTE, RANGE_SECONDS), label, ticks, clock)
    }

    fn open_at(
        cx: &mut TestAppContext,
        (route, seconds): (&'static str, u64),
        label: &str,
        ticks: impl IntoIterator<Item = u64>,
        clock: u64,
    ) -> Self {
        let path = recording_path(label);
        let recording = Recording::open(&path).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        for tick in ticks {
            append_tick(&mut appender, tick, false);
        }
        let clock = MORNING + clock;
        let (page, context) = window_from_files_after(cx, route, path, clock, |page| {
            page.range = Range::Last(seconds);
        });
        Self {
            appender,
            page,
            context,
        }
    }

    /// Records the second `tick` after `MORNING` and reads it a second later.
    fn tick(&mut self, tick: u64) {
        append_tick(&mut self.appender, tick, false);
        self.read_at(tick + 1);
    }

    /// Reads the recording as the clock's second `clock` after `MORNING` begins.
    fn read_at(&mut self, clock: u64) {
        self.page.update(&mut self.context, |page, cx| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(MORNING + clock));
            page.files_chart_read(cx);
        });
        self.context.run_until_parked();
    }

    fn choose(&mut self, range: Range) {
        self.page
            .update(&mut self.context, |page, cx| page.set_range(range, cx));
        self.context.run_until_parked();
    }

    /// How many seconds the charts show, and the last of them, counted from `MORNING`.
    fn window(&self) -> (u64, u64) {
        self.page.read_with(&self.context, |page, _| {
            let window = page.view_window().unwrap();
            (window.span, window.first + window.span - 1 - MORNING)
        })
    }

    /// How many seconds the graph of the cores draws, which every test tick reads.
    fn drawn(&self) -> usize {
        self.page.read_with(&self.context, |page, _| {
            cores(page).lines[0].values.iter().flatten().count()
        })
    }

    /// The newest second the page read, counted from `MORNING`.
    fn newest(&self) -> Option<u64> {
        let newest = self
            .page
            .read_with(&self.context, |page, _| page.files_newest_second());
        newest.map(|second| second - MORNING)
    }

    /// What each graph is called.
    fn titles(&self) -> Vec<String> {
        self.page.read_with(&self.context, |page, _| {
            let titles = page.panels.iter().map(|panel| panel.title.clone());
            titles.collect()
        })
    }

    /// What the heading of the graph of the cores says.
    fn reading(&self) -> String {
        self.page.read_with(&self.context, |page, _| {
            let last = cores(page).reached().lines[0].values.len().checked_sub(1);
            page.board_chart_reading(cores(page), last)
        })
    }

    /// What the facts under the graph of the processor say after their names.
    #[cfg(feature = "automation")]
    fn facts(&self) -> Vec<String> {
        self.page.read_with(&self.context, |page, _| {
            let report = page.board_report();
            let charts = report["charts"].as_array().unwrap();
            let processor = charts.iter().find(|chart| chart["id"] == "board-cpu");
            let facts = processor.unwrap()["facts"].as_array().unwrap();
            let readings = facts.iter().map(|fact| fact["reading"].as_str().unwrap());
            readings.map(str::to_owned).collect()
        })
    }

    fn status(&self) -> String {
        self.page.read_with(&self.context, |page, _| {
            let clock = &page.files_chart.as_ref().unwrap().window.clock;
            page.files_status_at(clock())
        })
    }

    fn headline(&self) -> String {
        self.page
            .read_with(&self.context, |page, _| page.simple_spoken())
            .unwrap()
            .headline
    }

    fn label(&self) -> String {
        self.page
            .read_with(&self.context, |page, _| page.range_label())
    }

    fn close(mut self) {
        self.appender.close();
        close_dashboard_window(&mut self.context, &self.page);
    }
}

#[gpui::test]
fn a_recording_that_went_on_after_a_long_pause_fills_its_charts(cx: &mut TestAppContext) {
    // Goal: a window opened after Flightdeck was closed for a while shows its first seconds wide
    // enough to read, whatever range the user had left it at.
    // Method: open five minutes on a recording that went on three seconds ago after ten minutes
    // without one, and let it go on past the length its charts have then.
    let ticks = (0..3).chain(610..613);
    let mut board = Board::open(cx, "resumed-long", ticks, 613);

    assert_eq!(board.window(), (15, 612));
    assert_eq!(board.label(), "Last 15 seconds");

    for tick in 613..626 {
        board.tick(tick);
    }

    assert_eq!(board.window(), (30, 625));
    board.close();
}

#[gpui::test]
fn charts_that_reach_back_past_a_pause_keep_their_range(cx: &mut TestAppContext) {
    // Goal: a pause shorter than the range leaves the range, which then holds readings of before.
    // Method: open five minutes on a recording that begins in a pause of two and a half minutes.
    let ticks = (0..100).chain(250..403);
    let board = Board::open(cx, "resumed-short", ticks, 403);

    assert_eq!(board.window(), (RANGE_SECONDS, 402));
    assert_eq!(board.label(), "Last 5 minutes");
    board.close();
}

#[gpui::test]
fn a_range_picked_after_the_pause_stays_as_long_as_it_was_picked(cx: &mut TestAppContext) {
    // Goal: the range menu gives the length it names, though the recording fills little of it.
    // Method: choose five minutes on a recording that just went on, and record another second.
    let ticks = (0..3).chain(600..603);
    let mut board = Board::open(cx, "resumed-picked", ticks, 603);

    board.choose(Range::Last(RANGE_SECONDS));
    let picked = board.window();
    board.tick(603);

    assert_eq!(picked, (RANGE_SECONDS, 602));
    assert_eq!(board.window(), (RANGE_SECONDS, 603));
    board.close();
}

#[gpui::test]
fn a_graph_that_still_draws_a_reading_never_says_it_has_none(cx: &mut TestAppContext) {
    // Goal: a graph says it has no readings only once the last of them left its plot, which trails
    // the range.
    // Method: as a recorder starts, choose five minutes that begin two seconds after the last
    // reading, with graphs that glide.
    recorder_install_missing(cx);
    let mut board = Board::open(cx, "resumed-leaving", 0..100, 401);
    board.context.update(|_, cx| cx.set_reduce_motion(false));

    board.choose(Range::Last(RANGE_SECONDS));

    assert_eq!(board.window(), (RANGE_SECONDS, 400));
    assert_eq!(board.drawn(), 0);
    let now = board.context.executor().now();
    board.page.read_with(&board.context, |page, _| {
        let axis = page.plots.axis("board-cores", now).unwrap();
        assert!(axis.fraction_of(MORNING + 99).is_some());
        assert_eq!(page.board_chart_notice(cores(page)), None);
    });
    board.close();
}

#[gpui::test]
fn the_simple_page_says_since_when_it_speaks_after_a_pause(cx: &mut TestAppContext) {
    // Goal: the sentence never claims fifteen seconds of a recording that went on three ago.
    // Method: open the page on such a recording, and let it go on until it fills its range.
    let ticks = (0..3).chain(610..613);
    let mut board = Board::open_at(
        cx,
        (SIMPLE_ROUTE, RANGE_SECONDS),
        "resumed-said",
        ticks,
        613,
    );

    let resumed = board.headline();
    for tick in 613..625 {
        board.tick(tick);
    }

    assert!(resumed.contains("since the recording resumed"), "{resumed}");
    let filled = board.headline();
    assert!(filled.contains("in the last 15 seconds"), "{filled}");
    board.close();
}

#[gpui::test]
fn a_window_opened_as_the_recorder_starts_draws_no_reading_from_before(cx: &mut TestAppContext) {
    // Goal: the last readings before Flightdeck was closed never show as the Mac's now, only to
    // go as the recorder's first arrives, and the graphs have the clock's time from the first
    // frame on.
    // Method: open five minutes as a recorder starts, ten minutes after the last reading, then
    // record one.
    recorder_install_missing(cx);
    let mut board = Board::open(cx, "resumed-stale", 0..3, 603);

    assert_eq!(board.newest(), None);
    assert_eq!(board.drawn(), 0);
    assert_eq!(board.window(), (15, 602));
    assert_eq!(board.status(), "Live");
    let titles = board.titles();

    board.tick(603);

    assert_eq!(board.titles(), titles);

    assert_eq!(board.newest(), Some(603));
    assert_eq!(board.window(), (15, 603));
    board.close();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn readings_from_before_a_short_pause_stand_at_their_time_as_the_recorder_starts(
    cx: &mut TestAppContext,
) {
    // Goal: where the range reaches back past the pause, its older readings stand where they stay
    // once the recorder goes on, so the graphs neither move nor clear, and no heading gives one of
    // them as the Mac's now.
    // Method: open five minutes as a recorder starts, two and a half after the last reading, read
    // once more before it appended a second, and then as it appends its first two.
    recorder_install_missing(cx);
    let mut board = Board::open(cx, "resumed-near", 0..100, 250);

    // The first tick of a run has no rate.
    assert_eq!(board.drawn(), 99);
    assert_eq!(board.window(), (RANGE_SECONDS, 249));
    assert_eq!(board.status(), "Live");
    assert_eq!(board.newest(), None);
    assert_eq!(board.reading(), "");
    assert_eq!(board.facts(), ["", "", ""]);

    board.read_at(251);

    assert_eq!(board.window(), (RANGE_SECONDS, 250));
    assert_eq!(board.newest(), None);

    board.tick(251);

    assert_eq!(board.window(), (RANGE_SECONDS, 251));
    assert_eq!(board.newest(), Some(251));
    assert_eq!(board.reading(), "");

    board.read_at(252);

    assert_eq!(board.reading(), "");

    board.tick(252);

    let read = board.reading();
    assert!(read.contains('%'), "{read}");
    assert!(board.facts()[1].contains('%'));
    board.close();
}

#[gpui::test]
fn the_simple_page_speaks_of_its_range_as_the_recorder_starts(cx: &mut TestAppContext) {
    // Goal: the sentence speaks of the whole range, so it stands from the first frame on, while no
    // part in the list beside it reads the Mac's now from before the pause.
    // Method: open the page as a recorder starts, two and a half minutes after the last reading.
    recorder_install_missing(cx);
    let at = (SIMPLE_ROUTE, RANGE_SECONDS);
    let board = Board::open_at(cx, at, "resumed-parts", 0..100, 250);

    let headline = board.headline();
    let parts = board.page.read_with(&board.context, |page, _| {
        Part::ALL.map(|part| page.simple_part_text(part))
    });

    assert!(headline.contains("in the last"), "{headline}");
    assert_eq!(parts, Part::ALL.map(|_| ""));
    board.close();
}

#[gpui::test]
fn a_range_of_an_hour_says_the_mac_s_now_from_the_second_tick_on(cx: &mut TestAppContext) {
    // Goal: where a point holds ten seconds, the headings read the Mac as soon as they do in a
    // range of single seconds, and never what was read before the pause.
    // Method: open an hour as a recorder starts, ten minutes after the last reading, read it twice
    // before the first tick, and then record two within one point.
    recorder_install_missing(cx);
    let at = (EVERYTHING_ROUTE, 3600);
    let mut board = Board::open_at(cx, at, "resumed-hour", 0..4000, 4600);
    board.read_at(4601);
    assert_eq!(board.newest(), None);
    assert_eq!(board.window(), (3600, 4600));
    assert_eq!(board.reading(), "");

    board.tick(4601);
    assert_eq!(board.reading(), "");
    board.tick(4602);

    let read = board.reading();
    assert!(read.contains('%'), "{read}");
    board.close();
}

#[gpui::test]
fn a_window_opened_soon_after_the_recording_went_on_says_the_mac_s_now(cx: &mut TestAppContext) {
    // Goal: a point that holds several ticks since the pause is no first tick.
    // Method: open an hour on a recording that went on five seconds ago within one point.
    let ticks = (0..4000).chain(4600..4605);
    let board = Board::open_at(cx, (EVERYTHING_ROUTE, 3600), "resumed-soon", ticks, 4605);

    let read = board.reading();

    assert!(read.contains('%'), "{read}");
    board.close();
}

#[gpui::test]
fn a_recorder_that_cannot_start_leaves_the_last_readings_to_see(cx: &mut TestAppContext) {
    // Goal: a recorder that fails takes nothing of what was recorded from the user.
    // Method: open five minutes as a recorder starts, with a watch on files that then change no
    // more, and have the window tick once the recorder said it cannot.
    recorder_install_missing(cx);
    let mut board = Board::open(cx, "resumed-failed", 0..3, 603);
    board.page.update(&mut board.context, |page, _| {
        page.files_chart_wake_with(Arc::new(|| {}));
    });
    board.read_at(603);
    assert_eq!(board.newest(), None);

    recorder_tick_missing(cx);
    board
        .page
        .update(&mut board.context, LiveDashboard::files_chart_tick);
    board.context.run_until_parked();

    assert_eq!(board.newest(), Some(2));
    board.close();
}

#[gpui::test]
fn the_view_before_comes_back_as_long_as_it_was(cx: &mut TestAppContext) {
    // Goal: going back over a range picked by mistake leaves the charts as they were.
    // Method: open five minutes a little after a pause, of which the recording fills less, pick a
    // minute, and go back.
    let ticks = (0..3).chain(600..604);
    let mut board = Board::open(cx, "resumed-back", ticks, 604);
    let before = board.window();
    assert!(before.0 < RANGE_SECONDS, "{before:?}");
    board.page.update(&mut board.context, |page, cx| {
        page.follow_seconds(60, cx);
    });
    board.context.run_until_parked();
    assert_eq!(board.window().0, 60);

    board.page.update(&mut board.context, |page, cx| {
        page.time_move(Move::Back, cx);
    });
    board.context.run_until_parked();

    assert_eq!(board.window(), before);
    board.close();
}

#[gpui::test]
fn a_second_picked_outside_the_window_leaves_the_range_as_long_as_it_was(cx: &mut TestAppContext) {
    // Goal: a second picked in the menu bar changes which second the page reads and not how much
    // its charts show.
    // Method: open five minutes a little after a pause, of which the recording fills less, and
    // show a second since the pause.
    let ticks = (0..3).chain(600..604);
    let mut board = Board::open(cx, "resumed-second", ticks, 604);
    let before = board.window();

    board.page.update(&mut board.context, |page, cx| {
        page.show_second(MORNING + 602, cx);
    });
    board.context.run_until_parked();

    assert_eq!(board.window(), before);
    board.close();
}

/// The board a little after a pause, of which the recording fills less than its five minutes, with
/// the window it shows, once the user zoomed into a stretch since the pause.
fn zoomed(cx: &mut TestAppContext, label: &str) -> (Board, (u64, u64)) {
    let ticks = (0..3).chain(600..604);
    let mut board = Board::open(cx, label, ticks, 604);
    let before = board.window();
    let stretch = Range::Between {
        first: MORNING + 601,
        last: MORNING + 602,
    };
    board.page.update(&mut board.context, |page, cx| {
        page.select_range(stretch, cx);
    });
    board.context.run_until_parked();
    assert_eq!(board.window().0, 2);
    (board, before)
}

#[gpui::test]
fn letting_go_of_a_zoom_leaves_the_range_as_long_as_it_was(cx: &mut TestAppContext) {
    // Goal: a look at a stretch of a young recording ends in the charts it began from, and never
    // in five minutes that are mostly blank. Method: zoom, and go to the latest reading.
    let (mut board, before) = zoomed(cx, "resumed-zoom");

    board.page.update(&mut board.context, LiveDashboard::pause);
    board.context.run_until_parked();

    assert_eq!(board.window(), before);
    board.close();
}

#[gpui::test]
fn a_second_picked_outside_a_zoom_leaves_the_range_as_long_as_it_was(cx: &mut TestAppContext) {
    // Goal: a second picked in the menu bar while a stretch stands brings back the charts from
    // before it. Method: zoom, and show a second beside the stretch.
    let (mut board, before) = zoomed(cx, "resumed-zoom-second");

    board.page.update(&mut board.context, |page, cx| {
        page.show_second(MORNING + 600, cx);
    });
    board.context.run_until_parked();

    assert_eq!(board.window(), before);
    board.close();
}
