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

#[gpui::test]
fn dragging_backwards_shows_the_power_drop_in_place_before_and_after_release(
    cx: &mut TestAppContext,
) {
    // Stretch the two measured seconds apart so the drag crosses the click threshold.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(5));
    let before = driver.view_window();
    let start = driver.second_position("live-energy-plot", 0.99);
    let end = driver.second_position("live-energy-plot", 0.801);

    driver
        .context
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::none());
    driver
        .context
        .simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::none());
    driver.context.run_until_parked();

    assert!(driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    driver
        .context
        .simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::none());
    driver.context.run_until_parked();
    assert!(driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    let band = driver
        .context
        .debug_bounds("chart-band:live-energy")
        .unwrap();
    let plot = driver.plot_bounds("live-energy-plot");
    assert!((band.left() - plot.left() - plot.size.width * 0.8).abs() < gpui::px(0.5));
    assert!((band.right() - plot.right()).abs() < gpui::px(0.5));
    assert_eq!(driver.view_window(), before);
    driver.chart_control("Breakdown");
    assert!(driver.reading_is_visible("change:90 W:8 W"));
    driver.chart_control("Back to chart");
    assert!(driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    driver.press("escape");
    assert!(!driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    harness.teardown();
}

#[gpui::test]
fn comparing_from_a_gap_shows_only_the_measured_end_and_can_resume_live(cx: &mut TestAppContext) {
    // The first second has no power reading. An earlier gap cannot stand in for zero.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(5));

    driver.drag_across("live-energy-plot", 0.201, 0.99);

    assert!(driver.reading_is_visible("interval:Unavailable:8 W:N/A"));
    assert!(!driver.reading_is_visible("Breakdown"));
    assert!(driver.reading_is_visible("Zoom"));
    driver.chart_control("Clear");
    assert_eq!(
        driver
            .view
            .read_with(&driver.context, |page, _| page.request.second),
        None
    );
    harness.teardown();
}

#[gpui::test]
fn a_live_tick_cannot_move_a_drag_under_the_pointer(cx: &mut TestAppContext) {
    // The live chart must keep the original time axis until the selection is dismissed.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let driver = &mut harness.driver;
    let before = driver.view_window();
    let start = driver.second_position("live-cpu-plot", 0.25);
    let end = driver.second_position("live-cpu-plot", 0.75);

    driver
        .context
        .simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::none());
    driver.context.run_until_parked();
    driver.collect_three_later_seconds();
    assert_eq!(driver.view_window(), before);
    driver
        .context
        .simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::none());
    driver.context.run_until_parked();
    driver.pass_seconds(3);

    assert_eq!(driver.view_window(), before);
    driver.press("escape");
    assert_eq!(
        driver
            .view
            .read_with(&driver.context, |page, _| page.request.second),
        None
    );
    harness.teardown();
}

#[gpui::test]
fn comparing_from_measured_zero_keeps_the_rise_and_zooms_only_on_request(cx: &mut TestAppContext) {
    // The first measured wattage is zero, unlike a gap. Zoom includes both endpoints.
    let recording = InputHarness::recording();
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        OPENED_SECOND - 6,
        &[
            &[],
            &[("power_watts", 0, 0.0)],
            &[],
            &[],
            &[],
            &[("power_watts", 0, 0.25)],
        ],
    );
    let mut harness = InputHarness::open_over(cx, "energy", recording);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(10));

    driver.drag_across("live-energy-plot", 0.601, 0.99);

    assert!(driver.reading_is_visible("interval:0 W:250 mW:+250 mW"));
    driver.chart_control("Zoom");
    assert_eq!(driver.view_window().unwrap().span, 5);
    assert!(!driver.reading_is_visible("Breakdown"));
    harness.teardown();
}

#[gpui::test]
fn dragging_the_left_handle_keeps_the_right_reading_fixed(cx: &mut TestAppContext) {
    // Pull the earlier end from a gap to 90 W. The other end must stay on 8 W.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(5));
    driver.drag_across("live-energy-plot", 0.201, 0.99);

    driver.drag_across("live-energy-plot", 0.201, 0.801);

    assert!(driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    harness.teardown();
}

#[gpui::test]
fn shift_arrows_extend_a_comparison_from_the_focused_chart(cx: &mut TestAppContext) {
    // Extend the interval one second at a time, then return from a gap.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.activate_window();
    driver.focus_chart();

    driver.press("shift-left");
    driver.context.run_until_parked();
    assert!(driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    driver.press("shift-left");
    driver.context.run_until_parked();
    assert!(driver.reading_is_visible("interval:Unavailable:8 W:N/A"));
    driver.press("shift-right");
    assert!(driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    driver.press("escape");
    assert!(!driver.reading_is_visible("Breakdown"));
    harness.teardown();
}

#[gpui::test]
fn dragging_back_to_the_start_leaves_no_comparison_or_pin(cx: &mut TestAppContext) {
    // Collapsing the band cancels the gesture, even if the release lands on the press.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(5));
    let start = driver.second_position("live-energy-plot", 0.99);
    let other = driver.second_position("live-energy-plot", 0.8);
    let button = gpui::MouseButton::Left;
    driver
        .context
        .simulate_mouse_down(start, button, Modifiers::none());
    for place in [other, start] {
        driver
            .context
            .simulate_mouse_move(place, Some(button), Modifiers::none());
        driver.context.run_until_parked();
    }

    assert!(!driver.reading_is_visible("interval:90 W:8 W:-82 W"));
    driver
        .context
        .simulate_mouse_up(start, button, Modifiers::none());
    driver.context.run_until_parked();
    assert_eq!(driver.pinned_second(), None);
    assert_eq!(
        driver
            .view
            .read_with(&driver.context, |page, _| page.request.second),
        None
    );
    harness.teardown();
}

#[gpui::test]
fn replacing_a_comparison_discards_the_second_hovered_before_the_drag(cx: &mut TestAppContext) {
    // Switching charts must not pin the stale preview when clicking the new selection.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(5));
    driver.drag_across("live-energy-plot", 0.8, 0.99);
    let earlier = driver.second_position("live-gpu-power-plot", 0.72);
    driver.hover_position(earlier);
    driver.context.run_until_parked();
    driver.drag_across("live-gpu-power-plot", 0.8, 0.99);
    assert!(driver.reading_is_visible("interval:100 W:40 W:-60 W"));

    let last = driver.second_position("live-gpu-power-plot", 0.99);
    driver.context.simulate_click(last, Modifiers::none());
    driver.context.run_until_parked();
    assert_eq!(driver.pinned_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}
