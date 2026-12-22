//! How a board's charts rest between the points of a long range.
use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::lifecycle::{Appender, Recording};

use super::everything_tests::append_tick;
use super::tests::{HOUR_SECONDS, MORNING, wall_second, window_from_files_on};
use super::{FilesChart, Level, Points, TooFine};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::time_range::Range;

/// A board over the hour that ends at the newest second of a recording that goes on.
struct Board {
    appender: Appender,
    page: Entity<LiveDashboard>,
    context: VisualTestContext,
}

impl Board {
    fn open(cx: &mut TestAppContext, label: &str) -> Self {
        let path = recording_path(label);
        let recording = Recording::open(&path).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        for tick in 0..=60 {
            append_tick(&mut appender, tick, false);
        }
        let clock = MORNING + 61;
        let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, clock);
        page.update(&mut context, |page, cx| {
            page.set_range(Range::Last(HOUR_SECONDS), cx);
        });
        context.run_until_parked();
        Self {
            appender,
            page,
            context,
        }
    }

    /// Appends tick `tick` with Surge in it, and reads it a second later.
    fn tick(&mut self, tick: u64) {
        append_tick(&mut self.appender, tick, true);
        self.page.update(&mut self.context, |page, cx| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(MORNING + tick + 1));
            page.files_chart_read(cx);
        });
        self.context.run_until_parked();
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.context.debug_bounds(selector).is_some()
    }

    fn newest(&self) -> Option<u64> {
        self.page
            .read_with(&self.context, |page, _| page.files_newest_second())
    }

    /// The Apps of the table, in the order of their names.
    fn names(&self) -> Vec<String> {
        self.page.read_with(&self.context, |page, _| {
            let table = page.files_board_table().unwrap();
            let mut names: Vec<_> = table.apps.iter().map(|app| app.name.clone()).collect();
            names.sort();
            names
        })
    }

    fn points(&self) -> Arc<Points> {
        self.page.read_with(&self.context, |page, _| {
            Arc::clone(&page.files_chart_shown().unwrap().points)
        })
    }

    /// The clock's second from which the charts are read again.
    fn rests_until(&self) -> u64 {
        self.page.read_with(&self.context, |page, _| {
            let rest = page.files_chart_shown().unwrap().rest.as_ref();
            rest.unwrap().seconds.end
        })
    }

    fn close(mut self) {
        self.appender.close();
        close_dashboard_window(&mut self.context, &self.page);
    }
}

#[gpui::test]
fn a_long_range_keeps_its_charts_until_the_next_point_and_its_readouts_follow(
    cx: &mut TestAppContext,
) {
    // Goal: a second that adds no point to a long range costs no read of the range, and the page
    // still answers for that second.
    // Method: show an hour, append a second in which Surge starts, and compare the points and
    // the newest second. Then append seconds up to the end of the point.
    let mut board = Board::open(cx, "board-rest");
    let before = board.points();
    assert_eq!(before.level(), Level::TenSeconds);
    let until = board.rests_until();
    assert!(until > MORNING + 62);
    assert!(board.shows("board-key-reading:board-cpu:Other apps:0"));

    board.tick(61);

    assert!(Arc::ptr_eq(&before, &board.points()));
    assert_eq!(board.newest(), Some(MORNING + 61));
    assert_eq!(board.names(), ["Steady"]);
    assert!(board.shows("board-key-reading:board-cpu:Other apps:0.5"));

    for tick in 62..until - MORNING {
        board.tick(tick);
    }

    assert!(!Arc::ptr_eq(&before, &board.points()));
    assert_eq!(board.names(), ["Steady", "Surge"]);
    board.close();
}

#[test]
fn a_range_past_one_read_s_memory_stays_coarser_for_a_while() {
    // Goal: a range that took more memory than one read may is not tried at that level again each
    // second, and is once the collector may have summarized it.
    // Method: note a day refused at minutes, then ask for the level of that day, of a week and of
    // an hour, and of the day again ten minutes later.
    let mut chart = FilesChart::new(std::path::PathBuf::new());
    chart.route = EVERYTHING_ROUTE;
    chart.read_pixels = 684;
    let day = 24 * HOUR_SECONDS;
    assert_eq!(chart.range_level(day, MORNING), Level::Minute);

    chart.too_fine = Some(TooFine {
        route: EVERYTHING_ROUTE,
        seconds: day,
        level: Level::Minute,
        retried_from: MORNING + 600,
    });

    assert_eq!(chart.range_level(day, MORNING), Level::TenMinutes);
    assert_eq!(chart.range_level(7 * day, MORNING), Level::TenMinutes);
    assert_eq!(chart.range_level(HOUR_SECONDS, MORNING), Level::TenSeconds);
    assert_eq!(chart.range_level(day, MORNING + 600), Level::Minute);
}
