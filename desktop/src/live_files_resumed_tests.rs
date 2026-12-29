use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::lifecycle::{Appender, Recording};

use super::super::everything_tests::append_tick;
use super::super::tests::{MORNING, wall_second, window_from_files_after};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_launch::{recorder_install_missing, recorder_tick_missing};
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::live_simple::SIMPLE_ROUTE;
use crate::time_range::Range;

/// The range the window opens with, as the user left it.
const RANGE_SECONDS: u64 = 300;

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
        Self::open_at(cx, EVERYTHING_ROUTE, label, ticks, clock)
    }

    fn open_at(
        cx: &mut TestAppContext,
        route: &'static str,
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
            page.range = Range::Last(RANGE_SECONDS);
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

    /// How many points the first chart draws.
    fn drawn(&self) -> usize {
        self.page.read_with(&self.context, |page, _| {
            let lines = &page.panels[0].lines;
            lines[0].values.iter().flatten().count()
        })
    }

    /// The newest second the page read, counted from `MORNING`.
    fn newest(&self) -> Option<u64> {
        let newest = self
            .page
            .read_with(&self.context, |page, _| page.files_newest_second());
        newest.map(|second| second - MORNING)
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
fn the_simple_page_says_since_when_it_speaks_after_a_pause(cx: &mut TestAppContext) {
    // Goal: the sentence never claims fifteen seconds of a recording that went on three ago.
    // Method: open the page on such a recording, and let it go on until it fills its range.
    let ticks = (0..3).chain(610..613);
    let mut board = Board::open_at(cx, SIMPLE_ROUTE, "resumed-said", ticks, 613);

    let resumed = board.headline();
    for tick in 613..625 {
        board.tick(tick);
    }

    assert!(resumed.contains("since the recording went on"), "{resumed}");
    let filled = board.headline();
    assert!(filled.contains("in the last 15 seconds"), "{filled}");
    board.close();
}

#[gpui::test]
fn a_window_opened_as_the_recorder_starts_draws_no_reading_from_before(cx: &mut TestAppContext) {
    // Goal: the last readings before Flightdeck was closed never show as the Mac's now, only to
    // go as the recorder's first arrives.
    // Method: open five minutes as a recorder starts, ten minutes after the last reading, then
    // record one.
    recorder_install_missing(cx);
    let mut board = Board::open(cx, "resumed-stale", 0..3, 603);

    assert_eq!(board.newest(), None);
    assert_eq!(board.drawn(), 0);

    board.tick(603);

    assert_eq!(board.newest(), Some(603));
    assert_eq!(board.window(), (15, 603));
    board.close();
}

#[gpui::test]
fn a_recorder_that_cannot_start_leaves_the_last_readings_to_see(cx: &mut TestAppContext) {
    // Goal: a recorder that fails takes nothing of what was recorded from the user.
    // Method: open five minutes as a recorder starts, and read again once it said it cannot.
    recorder_install_missing(cx);
    let mut board = Board::open(cx, "resumed-failed", 0..3, 603);
    assert_eq!(board.newest(), None);

    recorder_tick_missing(cx);
    board.read_at(604);

    assert_eq!(board.newest(), Some(2));
    board.close();
}
