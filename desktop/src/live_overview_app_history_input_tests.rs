use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{Second, Tick};

use super::super::{OPENED_SECOND, SECOND_NS};
use super::*;
use crate::live_projection::files_projection::tests::{
    append_every_reading, appender_start, files_value,
};

#[path = "live_app_machine_reference_input_tests.rs"]
mod machine_reference;

/// The plots of the Overview's four App histories, in the order it draws them.
const HISTORY_PLOTS: [&str; 4] = [
    "live-cpu-apps-plot",
    "live-memory-app-resident-plot",
    "live-disk-apps-plot",
    "live-power-apps-plot",
];

macro_rules! overview_history_width_case {
    ($name:ident, $width:literal, $assertion:ident) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the Overview lays its four App histories out for the window's width, between
            // the top Apps and the resource context. Method: open it over recorded seconds at
            // one width and compare the cards' bounds.
            let mut harness = InputHarness::setup_route(cx, "overview");

            harness.driver.show_overview_at($width);

            $assertion(&mut harness.driver);
            assert_overview_histories_order(&mut harness.driver);
            harness.teardown();
        }
    };
}

overview_history_width_case!(
    overview_app_histories_pair_at_1100,
    1100.0,
    assert_overview_histories_paired
);
overview_history_width_case!(
    overview_app_histories_stack_at_639,
    639.0,
    assert_overview_histories_stacked
);

macro_rules! overview_history_hover_case {
    ($name:ident, $plot:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: hovering one App history holds all four, and the top Apps, at the hovered
            // second, and leaving the plot returns them to the newest. Method: hover the second
            // before the newest over recorded seconds, then leave for the sidebar.
            let mut harness = InputHarness::setup_route(cx, "overview");
            harness.driver.show_overview_at(1100.0);
            let bounds = harness.driver.chart_bounds($plot);

            harness.driver.hover_previous_second_on($plot);

            assert_overview_histories_at(&harness.driver, OPENED_SECOND - 2);
            assert!(harness.driver.reading_is_visible("ranking:CPU:Every:0.4%"));
            assert_eq!(harness.driver.chart_bounds($plot), bounds);
            harness.driver.leave_plot($plot, PlotExit::Sidebar);
            assert_overview_histories_at(&harness.driver, OPENED_SECOND - 1);
            assert!(harness.driver.reading_is_visible("ranking:CPU:Every:0.6%"));
            assert!(!harness.driver.cursor_is_visible($plot));
            assert_eq!(harness.driver.chart_bounds($plot), bounds);
            harness.teardown();
        }
    };
}

overview_history_hover_case!(
    overview_cpu_history_synchronizes_every_history,
    "live-cpu-apps-plot"
);
overview_history_hover_case!(
    overview_resident_history_synchronizes_every_history,
    "live-memory-app-resident-plot"
);
overview_history_hover_case!(
    overview_disk_history_synchronizes_every_history,
    "live-disk-apps-plot"
);
overview_history_hover_case!(
    overview_power_history_synchronizes_every_history,
    "live-power-apps-plot"
);

#[gpui::test]
fn overview_history_gap_withholds_all_four_selected_readings(cx: &mut TestAppContext) {
    // Goal: a second the recording missed shows no reading in any of the four App histories.
    // Method: record two runs with one second between them and hover that second.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_every_reading(&opened, [1; 16], OPENED_SECOND - 7);
    append_every_reading(&opened, [2; 16], OPENED_SECOND - 3);
    let mut harness = InputHarness::open_over(cx, "overview", recording);
    harness.driver.show_overview_at(1100.0);
    let gap = harness
        .driver
        .second_position("live-disk-apps-plot", 896.5 / 900.0);

    harness.driver.hover_position(gap);

    for id in HISTORY_PLOTS.map(|plot| plot.trim_end_matches("-plot")) {
        let (second, reading) = harness.driver.chart_accessibility_reading(id);
        assert_eq!(second, Some(OPENED_SECOND - 4), "{id}");
        assert!(reading.contains("; Unavailable"), "{reading}");
    }
    harness.teardown();
}

#[gpui::test]
fn overview_history_data_and_legend_keep_each_resource_reading(cx: &mut TestAppContext) {
    // Goal: the Disk history's Data table lists its own readings, and hiding an App from the
    // legend leaves it out of the table. Method: open the table, close it, hide Every with the
    // legend's key, and open the table again.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.show_overview_at(1100.0);

    harness
        .driver
        .click_resident_legend("chart-data:live-disk-apps");

    assert!(harness.driver.reading_is_visible("6 MB/s"));
    assert!(harness.driver.reading_is_visible("Available samples"));
    harness.driver.click_resident_legend("chart-data-close");
    harness
        .driver
        .focus_resident_legend("chart-legend:live-disk-apps:Every:6 MB/s");
    harness.driver.press("space");
    harness.driver.release_legend_key("space");
    harness
        .driver
        .click_resident_legend("chart-data:live-disk-apps");
    assert!(!harness.driver.reading_is_visible("6 MB/s"));
    harness.teardown();
}

fn history_card(driver: &mut InputDriver, id: &'static str) -> gpui::Bounds<gpui::Pixels> {
    // Selectors are static strings, so the few this builds are leaked for the test's life.
    let chart: &'static str = Box::leak(format!("chart-card:{id}").into_boxed_str());
    driver.chart_bounds(chart)
}

fn history_cards(driver: &mut InputDriver) -> [gpui::Bounds<gpui::Pixels>; 4] {
    [0, 1, 2, 3].map(|slot| {
        history_card(
            driver,
            crate::live_app_charts::overview_app_history_slot(slot).0,
        )
    })
}

fn assert_overview_histories_paired(driver: &mut InputDriver) {
    let cards = history_cards(driver);
    for pair in cards.chunks(2) {
        assert_eq!(pair[0].top(), pair[1].top());
        assert_eq!(pair[1].left() - pair[0].right(), px(8.0));
    }
    assert!(cards[0].bottom() < cards[2].top());
}

fn assert_overview_histories_stacked(driver: &mut InputDriver) {
    let cards = history_cards(driver);
    let primary = driver.plot_bounds("live-cpu-plot");
    for id in HISTORY_PLOTS {
        let history = driver.plot_bounds(id);
        assert_eq!(history.left(), primary.left());
        assert_eq!(history.right(), primary.right());
    }
    for pair in cards.windows(2) {
        assert_eq!(pair[0].left(), pair[1].left());
        assert!(pair[0].bottom() < pair[1].top());
    }
}

fn assert_overview_histories_order(driver: &mut InputDriver) {
    let top = driver.chart_bounds("Top apps at the selected time");
    let heading = driver.chart_bounds("App resource histories");
    let cards = history_cards(driver);
    let context = driver.chart_bounds("More resource context");
    let macbook = driver.chart_bounds("MacBook");
    assert!(top.bottom() < heading.top());
    assert!(heading.bottom() < cards[0].top());
    assert!(cards[3].bottom() < context.top());
    assert!(context.bottom() < macbook.top());
    driver.view.read_with(&driver.context, |dashboard, _| {
        let slots: Vec<_> = dashboard
            .rows
            .iter()
            .filter_map(|row| {
                if let crate::live_dashboard::Row::OverviewAppHistories(slots) = row {
                    Some(slots.as_slice())
                } else {
                    None
                }
            })
            .flatten()
            .copied()
            .collect();
        assert_eq!(slots, [0, 1, 2, 3]);
    });
}

/// Asserts each of the Overview's four App histories reads second `second`.
fn assert_overview_histories_at(driver: &InputDriver, second: u64) {
    for id in HISTORY_PLOTS.map(|plot| plot.trim_end_matches("-plot")) {
        assert_eq!(
            driver.chart_accessibility_reading(id).0,
            Some(second),
            "{id}"
        );
    }
}

impl InputDriver {
    /// Shows the whole Overview in a window `width` wide.
    fn show_overview_at(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(12000.0)));
        self.context.run_until_parked();
    }
}
