//! The finer spans a board's graphs pick from.
use gpui::TestAppContext;
use recording_files::level::Level;
use recording_files::lifecycle::Recording;

use super::super::everything_tests::append_tick;
use super::super::tests::{HOUR_SECONDS, MORNING, window_from_files_on};
use super::super::{FilesChart, TOO_FINE_SECONDS, TooFine};
use super::Reads;
use crate::charts::condense::Condense;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::time_range::Range;

const DAY_SECONDS: u64 = 24 * HOUR_SECONDS;

#[gpui::test]
fn graphs_that_show_a_part_of_a_point_read_spans_shorter_than_the_table_s(cx: &mut TestAppContext) {
    // Goal: over a long range a point picks its busiest stretch among several readings, the table
    // keeps every App over its own spans, and a graph draws the readings a hover finds.
    // Method: show four hours of a recording with one App that starts late, first as averages and
    // then as busiest stretches, and compare the points with the processor's graph.
    let path = recording_path("board-finer");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..=120 {
        append_tick(&mut appender, tick, tick > 90);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 121);
    let levels = |page: &crate::live_dashboard::LiveDashboard| {
        let chart = page.files_chart_shown().unwrap();
        (chart.points.level(), chart.graphed().level())
    };

    page.update(&mut context, |page, cx| {
        page.set_range(Range::Last(4 * HOUR_SECONDS), cx);
    });
    context.run_until_parked();
    let averages = page.read_with(&context, |page, _| levels(page));
    page.update(&mut context, |page, cx| {
        page.board_condense(Condense::BusiestStretch, cx);
    });
    context.run_until_parked();

    assert_eq!(averages, (Level::Minute, Level::Minute));
    page.read_with(&context, |page, _| {
        assert_eq!(levels(page), (Level::Minute, Level::TenSeconds));
        let mut names: Vec<_> = page.files_board_table().unwrap().apps.iter().collect();
        names.sort_by(|one, other| one.name.cmp(&other.name));
        let names: Vec<_> = names.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Steady", "Surge"]);

        let chart = page.files_chart_shown().unwrap();
        let panel = chart.panels.iter().find(|panel| panel.id == "board-cpu");
        let drawn = panel.unwrap().lines[0].values.len();
        assert!(chart.points.count() < drawn);
        assert!(page.files_point_span(drawn).is_none());
        let newest = page.files_point_span(drawn - 1).unwrap();
        assert_eq!(newest.end - newest.start, 10);
        assert_eq!(page.files_point_index(newest.start, None), Some(drawn - 1));
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_busy_hour_read_by_minutes_ends_at_the_same_second(cx: &mut TestAppContext) {
    // Goal: an hour too busy to read by ten seconds keeps the first and last moments it has
    // otherwise, since one that ended with the newest minute lost as many seconds at its start.
    // Method: show the hour of a recording whose newest second is 35 s into a minute, refuse its
    // ten-second spans, and compare the seconds the graphs cover before and after.
    let path = recording_path("board-finer-busy-hour");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..=95 {
        append_tick(&mut appender, tick, false);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 96);
    let drawn = |page: &crate::live_dashboard::LiveDashboard| {
        let chart = page.files_chart_shown().unwrap();
        let levels = (chart.points.level(), chart.graphed().level());
        (levels, chart.panels_seconds.clone())
    };
    let hour = Range::Last(HOUR_SECONDS);

    page.update(&mut context, |page, cx| page.set_range(hour, cx));
    context.run_until_parked();
    let (levels, seconds) = page.read_with(&context, |page, _| drawn(page));
    page.update(&mut context, |page, cx| {
        page.set_range(Range::Last(HOUR_SECONDS / 2), cx);
    });
    context.run_until_parked();
    page.update(&mut context, |page, cx| {
        page.files_chart.as_mut().unwrap().too_fine = Some(TooFine {
            seconds: HOUR_SECONDS,
            level: Level::TenSeconds,
            retried_from: MORNING + TOO_FINE_SECONDS,
        });
        page.set_range(hour, cx);
    });
    context.run_until_parked();

    assert_eq!(levels, (Level::TenSeconds, Level::TenSeconds));
    assert_eq!(seconds, MORNING + 100 - HOUR_SECONDS..MORNING + 100);
    let busy = page.read_with(&context, |page, _| drawn(page));
    assert_eq!(busy, ((Level::Minute, Level::TenSeconds), seconds));
    close_dashboard_window(&mut context, &page);
}

#[test]
fn a_finer_read_past_one_read_s_memory_stays_coarser_for_a_while() {
    // Goal: a range whose graphs together took more memory than one read may divides them among
    // more reads, tries the next spans once a measure alone took too much, and starts over once
    // the collector may have summarized the range.
    // Method: show a day, refuse its minutes each way in turn, and ask for the ways left then and
    // ten minutes later.
    let mut chart = FilesChart::new(std::path::PathBuf::new());
    chart.read_width = 684;
    chart.condense = Condense::BusiestStretch;
    let day = chart.range_level(DAY_SECONDS, MORNING);
    assert_eq!(day, Level::TenMinutes);
    let every = [Reads::One, Reads::RowsTogether, Reads::Each].map(|reads| (Level::Minute, reads));
    assert_eq!(chart.board_finer_ways(DAY_SECONDS, MORNING, day), every);

    for (place, (level, reads)) in every.into_iter().enumerate() {
        let refused = TooFine {
            seconds: DAY_SECONDS,
            level,
            retried_from: MORNING + TOO_FINE_SECONDS,
        };
        chart.finer.refused = Some((refused, reads));
        let left = chart.board_finer_ways(DAY_SECONDS, MORNING, day);
        assert_eq!(left, every[place + 1..]);
    }

    let later = MORNING + TOO_FINE_SECONDS;
    assert_eq!(chart.board_finer_ways(DAY_SECONDS, later, day), every);
}

#[gpui::test]
fn graphs_read_a_measure_at_a_time_draw_what_one_read_of_all_draws(cx: &mut TestAppContext) {
    // Goal: a day too busy for one read of every graph draws the same graphs from a read of each
    // measure.
    // Method: show four hours of two Apps as busiest stretches, refuse the read of all the graphs
    // together, and compare every graph's lines before and after.
    let path = recording_path("board-finer-apart");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..=120 {
        append_tick(&mut appender, tick, tick > 60);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 121);
    let drawn = |page: &crate::live_dashboard::LiveDashboard| {
        let chart = page.files_chart_shown().unwrap();
        assert_eq!(chart.graphed().level(), Level::TenSeconds);
        let panels = chart.panels.iter().map(|panel| {
            let lines = panel.lines.iter();
            let lines = lines.map(|line| (line.name.clone(), line.values.clone()));
            (panel.id.clone(), lines.collect::<Vec<_>>())
        });
        panels.collect::<Vec<_>>()
    };

    page.update(&mut context, |page, cx| {
        page.board_condense(Condense::BusiestStretch, cx);
        page.set_range(Range::Last(4 * HOUR_SECONDS), cx);
    });
    context.run_until_parked();
    let together = page.read_with(&context, |page, _| drawn(page));
    page.update(&mut context, |page, cx| {
        page.set_range(Range::Last(HOUR_SECONDS / 2), cx);
    });
    context.run_until_parked();
    page.update(&mut context, |page, cx| {
        let refused = TooFine {
            seconds: HOUR_SECONDS,
            level: Level::TenSeconds,
            retried_from: MORNING + TOO_FINE_SECONDS,
        };
        page.files_chart.as_mut().unwrap().finer.refused = Some((refused, Reads::RowsTogether));
        page.set_range(Range::Last(4 * HOUR_SECONDS), cx);
    });
    context.run_until_parked();

    let apart = page.read_with(&context, |page, _| drawn(page));
    let by_app =
        |(_, lines): &&(String, Vec<(String, _)>)| lines.iter().any(|(name, _)| name == "Surge");
    assert!(apart.iter().filter(by_app).count() > 1);
    assert_eq!(apart, together);
    close_dashboard_window(&mut context, &page);
}
