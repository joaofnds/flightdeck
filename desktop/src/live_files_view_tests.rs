use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext};
use num_traits::ToPrimitive;
use recording_files::lifecycle::Recording;

use super::super::LiveDashboard;
use super::tests::{
    MORNING, page_files_read, page_from_files, recording_ending_now, recording_of_a_morning_run,
    window_from_files_on,
};
use super::{NEWEST_TRAIL_SECONDS, PLOT_PIXELS};
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::{append_every_reading, recording_path};
use crate::time_range::Range;

macro_rules! hidden_window_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a window macOS hides reads none of the files on any page they draw, since
            // nobody sees what the read would draw (TASK-224 AC #5).
            // Method: append three seconds ending a second ago, open the page drawing from the
            // files, hide it as macOS reports a hidden window, and tick it.
            let recording = recording_ending_now(concat!("files-view-hidden-", $route));
            let page = page_from_files(cx, $route, recording);
            page.update(cx, |page, cx| page.observe_visibility_callback(false, cx));

            page.update(cx, LiveDashboard::tick);

            let read = page.read_with(cx, |page, _| page.files_chart.as_ref().map(page_files_read));
            assert_eq!(read, Some(0));
        }
    )*};
}

hidden_window_cases! {
    a_hidden_everything_reads_no_file, "everything";
    a_hidden_apps_dashboard_reads_no_file, "apps-dashboard";
    a_hidden_memory_dashboard_reads_no_file, "memory-dashboard";
    a_hidden_disk_dashboard_reads_no_file, "disk-dashboard";
    a_hidden_power_dashboard_reads_no_file, "power-dashboard";
}

macro_rules! out_of_view_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: on every dashboard with a chart below its first rows, which Apps has not, each
            // chart has its readings before it scrolls into view, so a scroll shows none empty.
            // Method: draw the page of a morning run holding every reading a page draws in a
            // window too short to show every chart, and look for every chart of the page among
            // those the files drew.
            let (recording, newest) =
                recording_of_every_reading_in_a_morning(concat!("files-view-short-", $route));
            let clock_second = newest + NEWEST_TRAIL_SECONDS;
            let (page, mut context) = window_from_files_on(cx, $route, recording, clock_second);
            context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(SHORT_POINTS)));
            context.run_until_parked();

            let in_view = page.read_with(&context, |page, _| page.plots.drawn_ids());
            let every = every_chart(&page, &context);
            assert!(in_view.len() < every.len());
            assert!(every.is_subset(&charts_drawn(&page, &context)));
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

out_of_view_cases! {
    a_chart_of_everything_reads_out_of_view, "everything";
    a_chart_of_memory_dashboard_reads_out_of_view, "memory-dashboard";
    a_chart_of_disk_dashboard_reads_out_of_view, "disk-dashboard";
    a_chart_of_power_dashboard_reads_out_of_view, "power-dashboard";
}

macro_rules! measured_plot_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: on every page with charts, the files' charts read for the widest plot the
            // page drew, so no chart on screen has room for more points than were read
            // (TASK-224 AC #3).
            // Method: draw the page of a morning run in a window over 38 minutes, whose points
            // stand for other seconds on the widest plot of each page than at the width a page is
            // read for before its first frame, and compare the width the charts read for with that
            // plot.
            let (recording, newest) =
                recording_of_a_morning_run(concat!("files-view-measured-", $route));
            let clock_second = newest + NEWEST_TRAIL_SECONDS;
            let (page, mut context) = window_from_files_on(cx, $route, recording, clock_second);
            page.update(&mut context, |page, cx| page.set_range(Range::minutes(38), cx));
            context.run_until_parked();

            let widest = widest_plot_drawn(&page, &mut context).map(f32::from);
            let widest = widest.and_then(|widest| widest.round().to_u32()).unwrap();
            let read = page.read_with(&context, |page, _| {
                let chart = page.files_chart_shown().unwrap();
                (chart.read_for_width(widest), chart.read_for_width(PLOT_PIXELS))
            });

            assert_eq!(read, (true, false));
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

measured_plot_cases! {
    everything_reads_for_its_widest_plot, "everything";
    apps_dashboard_reads_for_its_widest_plot, "apps-dashboard";
    memory_dashboard_reads_for_its_widest_plot, "memory-dashboard";
    disk_dashboard_reads_for_its_widest_plot, "disk-dashboard";
    power_dashboard_reads_for_its_widest_plot, "power-dashboard";
}

#[gpui::test]
fn a_scroll_past_the_widest_graph_reads_no_range_again(cx: &mut TestAppContext) {
    // Goal: taking the widest graph of a page out of view leaves the range as it was read, since
    // the narrower graphs need no reading the last read did not take.
    // Method: show Everything over 38 minutes in a window too short for two rows of graphs, whose
    // points stand for other seconds on the Processor's graph than on those under it, scroll that
    // graph out of view, and compare the widths of the plots in view and the width the charts were
    // read for before and after.
    let (recording, newest) = recording_of_a_morning_run("files-view-scrolled-past");
    let clock_second = newest + NEWEST_TRAIL_SECONDS;
    let (page, mut context) = window_from_files_on(cx, "everything", recording, clock_second);
    context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(SHORT_POINTS)));
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(38), cx);
    });
    context.run_until_parked();
    let widths = |page: &LiveDashboard| {
        let chart = page.files_chart_shown().unwrap();
        (page.plots.widest().unwrap(), chart.read_width)
    };
    let (widest, read) = page.read_with(&context, |page, _| widths(page));

    page.update(&mut context, |page, cx| {
        page.list.scroll_by(gpui::px(900.0));
        cx.notify();
    });
    context.run_until_parked();

    let (widest_left, read_since) = page.read_with(&context, |page, _| widths(page));
    assert!(widest_left < widest);
    assert_eq!(read_since, read);
    close_dashboard_window(&mut context, &page);
}

/// A recording of one run of three seconds from `MORNING`, each holding every reading a page
/// draws, and its newest second.
fn recording_of_every_reading_in_a_morning(label: &str) -> (PathBuf, u64) {
    let path = recording_path(label);
    append_every_reading(&Recording::open(&path).unwrap(), [1; 16], MORNING);
    (path, MORNING + 2)
}

/// The height of a window too short to show every chart of a page.
const SHORT_POINTS: f32 = 300.0;

/// The charts of `page` that drew from the files, by id.
fn charts_drawn(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> BTreeSet<String> {
    page.read_with(context, |page, _| {
        let drawn = page.panels.iter().filter(|panel| panel.window.is_some());
        drawn.map(|panel| panel.id.clone()).collect()
    })
}

/// Every chart the dashboard of `page` places, by id.
fn every_chart(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> BTreeSet<String> {
    page.read_with(context, |page, _| {
        page.files_chart_shown().unwrap().placed.clone()
    })
}

/// The width of the widest plot of a chart of `page` the last frame laid out, of those in view.
fn widest_plot_drawn(
    page: &Entity<LiveDashboard>,
    context: &mut VisualTestContext,
) -> Option<gpui::Pixels> {
    let ids = every_chart(page, context);
    let plots = ids.into_iter().filter_map(|id| {
        let bounds = context.debug_bounds(format!("{id}-plot").leak())?;
        Some(crate::charts::plot_bounds(bounds).size.width)
    });
    plots.reduce(gpui::Pixels::max)
}
