use std::collections::BTreeSet;

use gpui::{Entity, TestAppContext, VisualTestContext};
use num_traits::ToPrimitive;

use super::super::{LiveDashboard, Presence};
use super::NEWEST_TRAIL_SECONDS;
use super::tests::{
    page_files_read, page_from_files, recording_ending_now, recording_of_a_morning_run,
    window_from_files_on,
};
use crate::live_dashboard::input_tests::close_dashboard_window;

macro_rules! hidden_window_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a window macOS hides reads none of the files on any page they draw, since
            // nobody sees what the read would draw (TASK-224 AC #5).
            // Method: append three seconds ending a second ago, open the page drawing from the
            // files, hide it, and tick it.
            let recording = recording_ending_now(concat!("files-view-hidden-", $route));
            let page = page_from_files(cx, $route, recording);
            page.update(cx, |page, _| page.presence = Presence::Hidden);

            page.update(cx, LiveDashboard::tick);

            let read = page.read_with(cx, |page, _| page.files_chart.as_ref().map(page_files_read));
            assert_eq!(read, Some(0));
        }
    )*};
}

hidden_window_cases! {
    a_hidden_overview_reads_no_file, "overview";
    a_hidden_cpu_page_reads_no_file, "cpu";
    a_hidden_memory_page_reads_no_file, "memory";
    a_hidden_gpu_page_reads_no_file, "gpu";
    a_hidden_storage_page_reads_no_file, "storage";
    a_hidden_energy_page_reads_no_file, "energy";
    a_hidden_network_page_reads_no_file, "network";
    a_hidden_battery_page_reads_no_file, "battery";
    a_hidden_apps_page_reads_no_file, "apps";
    a_hidden_computer_page_reads_no_file, "computer";
    a_hidden_self_page_reads_no_file, "self";
}

macro_rules! scrolled_into_view_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: on every page the files draw, a chart out of view reads the files once it
            // scrolls into view, so each chart reads while it is on screen and only then
            // (TASK-224 AC #5; decision.md decision 6).
            // Method: draw the page of a morning run in a window too short to show every chart,
            // scroll it a row at a time to its end, letting the window draw each scroll as a
            // scroll wheel does, and compare the charts the files drew before the scroll and at
            // any row of it with every chart of the page.
            let (recording, newest) =
                recording_of_a_morning_run(concat!("files-view-scrolled-", $route));
            let clock_second = newest + NEWEST_TRAIL_SECONDS;
            let (page, mut context) = window_from_files_on(cx, $route, recording, clock_second);
            context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(SHORT_POINTS)));
            context.run_until_parked();
            let at_the_top = charts_drawn(&page, &context);

            let scrolled = charts_drawn_scrolling_to_the_end(&page, &mut context);

            let every = every_chart(&page, &context);
            assert_ne!(at_the_top, every);
            assert_eq!(scrolled, every);
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

scrolled_into_view_cases! {
    an_overview_chart_reads_when_it_scrolls_into_view, "overview";
    a_cpu_page_chart_reads_when_it_scrolls_into_view, "cpu";
    a_memory_page_chart_reads_when_it_scrolls_into_view, "memory";
    a_gpu_page_chart_reads_when_it_scrolls_into_view, "gpu";
    a_storage_page_chart_reads_when_it_scrolls_into_view, "storage";
    an_energy_page_chart_reads_when_it_scrolls_into_view, "energy";
    a_network_page_chart_reads_when_it_scrolls_into_view, "network";
    a_battery_page_chart_reads_when_it_scrolls_into_view, "battery";
}

macro_rules! measured_plot_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: on every page with charts, the files' charts read for the widest plot the
            // page drew, in the display's pixels, so a level's span is no wider than one pixel's
            // time of any chart on screen (TASK-224 AC #3).
            // Method: draw the page of a morning run in a window, and compare the width the
            // charts read for with the widest plot the frame measured, at the window's scale.
            let (recording, newest) =
                recording_of_a_morning_run(concat!("files-view-measured-", $route));
            let clock_second = newest + NEWEST_TRAIL_SECONDS;
            let (page, mut context) = window_from_files_on(cx, $route, recording, clock_second);

            let (read_for, widest, scale) = context.update(|window, cx| {
                let page = page.read(cx);
                let read_for = page.files_chart.as_ref().map(|chart| chart.window.plot_pixels);
                (read_for, page.plots.widest(cx), window.scale_factor())
            });

            let widest = widest.map(f32::from);
            assert!(widest.is_some_and(|widest| widest > 0.0));
            assert_eq!(read_for, widest.and_then(|widest| (widest * scale).round().to_u32()));
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

measured_plot_cases! {
    an_overview_reads_for_its_widest_plot, "overview";
    a_cpu_page_reads_for_its_widest_plot, "cpu";
    a_memory_page_reads_for_its_widest_plot, "memory";
    a_gpu_page_reads_for_its_widest_plot, "gpu";
    a_storage_page_reads_for_its_widest_plot, "storage";
    an_energy_page_reads_for_its_widest_plot, "energy";
    a_network_page_reads_for_its_widest_plot, "network";
    a_battery_page_reads_for_its_widest_plot, "battery";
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

/// Every chart of `page`, by id.
fn every_chart(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> BTreeSet<String> {
    page.read_with(context, |page, _| {
        page.panels.iter().map(|panel| panel.id.clone()).collect()
    })
}

/// The charts of `page` that drew from the files at any row of a scroll a row at a time from
/// its first row to its last, each scroll drawn as the window draws it.
fn charts_drawn_scrolling_to_the_end(
    page: &Entity<LiveDashboard>,
    context: &mut VisualTestContext,
) -> BTreeSet<String> {
    let rows = page.read_with(context, |page, _| page.rows.len());
    let mut drawn = BTreeSet::new();
    for row in 0..rows {
        page.update(context, |page, cx| {
            page.list.scroll_to(gpui::ListOffset {
                item_ix: row,
                offset_in_item: gpui::px(0.0),
            });
            cx.notify();
        });
        context.run_until_parked();
        drawn.extend(charts_drawn(page, context));
    }
    drawn
}
