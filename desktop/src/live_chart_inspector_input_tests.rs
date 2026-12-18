use gpui::{Modifiers, TestAppContext};
use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit, append_readings};

/// The nanojoules in a joule, the energy a watt spends in a second.
const NANOJOULES_A_JOULE: f64 = 1e9;

impl InputHarness {
    /// Opens the Energy page over three seconds ending the second before the window's clock:
    /// the first, in which the Mac read no power, then 90 W of the whole Mac and 100 W of its GPU,
    /// and then 8 W of the whole Mac and 40 W of its GPU.
    fn setup_power_gap(cx: &mut TestAppContext) -> Self {
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 3,
            &[
                &[],
                &[
                    ("power_watts", 0, 90.0),
                    ("gpu_energy_nj", 0, 100.0 * NANOJOULES_A_JOULE),
                ],
                &[
                    ("power_watts", 0, 8.0),
                    ("gpu_energy_nj", 0, 40.0 * NANOJOULES_A_JOULE),
                ],
            ],
        );

        Self::open_over(cx, "energy", recording)
    }
}

#[cfg(feature = "automation")]
#[gpui::test]
fn the_drawn_data_row_includes_the_completed_mean_the_command_reports(cx: &mut TestAppContext) {
    // GPUI looks up only static selectors. The text includes a local clock.
    static SELECTOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    // At dialog layout time the plots have not yet drawn again. The last plot width
    // must still be available, just as it is when the command reads the finished frame.
    let recording = InputHarness::recording();
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        OPENED_SECOND - 60,
        &[&[("power_watts", 0, 8.0)][..]; 60],
    );
    let mut harness = InputHarness::open_over(cx, "energy", recording);
    harness.driver.chart_control("chart-data:live-energy");

    let driver = &mut harness.driver;
    let detail = driver.view.read_with(&driver.context, |page, cx| {
        let (_, table) = page.chart_inspector_shown(cx).unwrap();
        table.lines[0].detail.clone()
    });
    assert!(detail.contains("weighted mean 8 W"), "{detail}");
    let selector = SELECTOR.get_or_init(|| detail);
    assert!(
        driver.context.debug_bounds(selector).is_some(),
        "{selector}"
    );
    harness.teardown();
}

#[gpui::test]
fn inspection_shows_the_selected_reading_and_the_first_peak_in_its_interval(
    cx: &mut TestAppContext,
) {
    // Hover just after the minute begins. All readings tie, so the first tick wins.
    static SELECTOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let first = OPENED_SECOND - 60;
    let recording = InputHarness::recording();
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        first,
        &[&[("power_watts", 0, 8.0)][..]; 60],
    );
    let mut harness = InputHarness::open_over(cx, "energy", recording);
    let driver = &mut harness.driver;
    driver.hover_second_on("live-energy-plot", first + 2);

    let selector = SELECTOR.get_or_init(|| {
        let time = crate::live_presentation::clock(first, true);
        format!("chart-tooltip-stats:live-energy:0:Mean 8 W   ·   Peak 8 W at {time}")
    });
    assert!(driver.reading_is_visible("chart-tooltip-row:live-energy:0:Whole machine:8 W"));
    assert!(
        driver.context.debug_bounds(selector).is_some(),
        "{selector}"
    );
    driver.leave_plot("live-energy-plot", PlotExit::Top);
    assert!(driver.context.debug_bounds(selector).is_none());
    harness.teardown();
}

#[gpui::test]
fn chart_data_opens_the_visible_series_statistics_and_closes(cx: &mut TestAppContext) {
    // Open the production Data control and read the composed sample statistics, then dismiss it.
    let mut harness = InputHarness::setup_power_gap(cx);

    harness.driver.chart_control("chart-data:live-energy");

    assert!(harness.driver.reading_is_visible("Sample mean"));
    assert!(harness.driver.reading_is_visible("Peak"));
    assert!(harness.driver.reading_is_visible("Available samples"));
    assert!(harness.driver.reading_is_visible("49 W"));
    assert!(harness.driver.reading_is_visible("90 W"));
    assert!(harness.driver.reading_is_visible("2 / 3"));
    harness.driver.chart_control("chart-data-close");
    assert!(!harness.driver.reading_is_visible("Sample mean"));
    harness.teardown();
}

#[gpui::test]
fn separate_power_plots_share_inspection_and_remove_the_tooltip_on_exit(cx: &mut TestAppContext) {
    // GPU inspection drives the separate system plot at the same timestamp, then clears on exit.
    let mut harness = InputHarness::setup_power_gap(cx);

    harness
        .driver
        .hover_previous_second_on("live-gpu-power-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip:live-gpu-power")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-gpu-power:0:GPU:100 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-reading:live-energy:90 W")
    );
    assert!(harness.driver.cursor_is_visible("live-energy-plot"));
    harness.driver.hover_selected_second_on("live-energy-plot");
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-energy:0:Whole machine:8 W")
    );
    harness
        .driver
        .leave_plot("live-energy-plot", PlotExit::Sidebar);
    assert!(
        !harness
            .driver
            .reading_is_visible("chart-tooltip:live-energy")
    );
    harness.teardown();
}

#[gpui::test]
fn the_tooltip_follows_the_pointer_and_never_covers_it(cx: &mut TestAppContext) {
    // Goal: the tooltip sits beside the pointer, as Grafana and Datadog place theirs, so the
    // lines under the pointer stay visible. Method: move the pointer down within one second and
    // measure the tooltip against the pointer at both heights.
    let mut harness = InputHarness::setup_power_gap(cx);
    let upper = harness
        .driver
        .second_position("live-gpu-power-plot", 898.5 / 900.0);
    let lower = gpui::point(upper.x, upper.y + gpui::px(30.0));

    harness.driver.hover_position(upper);
    let upper_tooltip = harness.driver.tooltip_bounds();
    harness.driver.hover_position(lower);
    let lower_tooltip = harness.driver.tooltip_bounds();

    assert_eq!(
        lower_tooltip.top() - upper_tooltip.top(),
        gpui::px(30.0),
        "{upper:?} {upper_tooltip:?} {lower:?} {lower_tooltip:?}"
    );
    assert!(
        !upper_tooltip.contains(&upper),
        "{upper_tooltip:?} {upper:?}"
    );
    assert!(
        !lower_tooltip.contains(&lower),
        "{lower_tooltip:?} {lower:?}"
    );
    harness.teardown();
}

impl InputDriver {
    fn tooltip_bounds(&mut self) -> gpui::Bounds<gpui::Pixels> {
        self.context
            .debug_bounds("chart-tooltip:live-gpu-power")
            .unwrap()
    }

    fn chart_control(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).unwrap();
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }
}

#[gpui::test]
fn comparing_backwards_orders_the_readings_and_preserves_the_pin(cx: &mut TestAppContext) {
    // Pin 8 W, then click the earlier 90 W reading. Closing must restore the 8 W pin.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    let latest = driver.second_position("live-energy-plot", 899.5 / 900.0);
    driver.context.simulate_click(latest, Modifiers::none());
    driver.context.run_until_parked();
    driver.chart_control("What changed?");
    let earlier = driver.previous_second_position();
    driver.context.simulate_click(earlier, Modifiers::none());
    driver.context.run_until_parked();
    assert!(driver.reading_is_visible("change:90 W:8 W"));
    driver.chart_control("Events");
    assert!(driver.reading_is_visible("changes-events"));
    driver.chart_control("Back to chart");
    assert_eq!(
        driver
            .view
            .read_with(&driver.context, |page, _| page.pinned_second()),
        Some(OPENED_SECOND - 1)
    );
    harness.teardown();
}

#[gpui::test]
fn a_repeated_point_can_be_repicked_or_cancelled(cx: &mut TestAppContext) {
    // Select the same second twice, then return to the original chart with Escape.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    let earlier = driver.previous_second_position();
    driver.context.simulate_click(earlier, Modifiers::none());
    driver.context.run_until_parked();
    driver.chart_control("What changed?");
    let repeated = driver.previous_second_position();
    driver.context.simulate_click(repeated, Modifiers::none());
    driver.context.run_until_parked();
    driver.chart_control("Pick again");
    driver.press("escape");
    assert!(driver.reading_is_visible("What changed?"));
    assert_eq!(driver.pinned_second(), Some(OPENED_SECOND - 2));
    harness.teardown();
}
