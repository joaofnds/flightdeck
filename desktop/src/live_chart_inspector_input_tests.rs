use gpui::{Modifiers, TestAppContext};
use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit, append_readings};
use crate::time_range::Range;

impl InputHarness {
    /// Opens Heat and power over three seconds ending the second before the window's clock: the
    /// first, in which the Mac read no power, then 90 W with its processor at 60 °C, and then 8 W
    /// with it at 40 °C.
    fn setup_power_gap(cx: &mut TestAppContext) -> Self {
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 3,
            &[
                &[],
                &[("power_watts", 0, 90.0), ("cpu_celsius", 0, 60.0)],
                &[("power_watts", 0, 8.0), ("cpu_celsius", 0, 40.0)],
            ],
        );

        Self::open_over(cx, "power-dashboard", recording)
    }
}

#[gpui::test]
fn a_tooltip_over_a_point_of_several_seconds_names_the_first_that_read_the_highest(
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
    let mut harness = InputHarness::open_over(cx, "power-dashboard", recording);
    let driver = &mut harness.driver;
    driver.hover_second_on("board-power-plot", first + 2);

    let selector = SELECTOR.get_or_init(|| {
        let time = crate::chart_axes::clock(first, true);
        format!("chart-tooltip-highest:board-power:Whole Mac reached 8.0 at {time}")
    });
    assert!(driver.reading_is_visible("chart-tooltip-row:board-power:Whole Mac:8.0"));
    assert!(
        driver.context.debug_bounds(selector).is_some(),
        "{selector}"
    );
    driver.leave_plot("board-power-plot", PlotExit::Top);
    assert!(driver.context.debug_bounds(selector).is_none());
    harness.teardown();
}

#[gpui::test]
fn a_tooltip_over_a_long_range_still_names_the_highest_reading(cx: &mut TestAppContext) {
    // Goal: a peak shorter than a point stays findable over any range, though the line draws a
    // mean.
    // Method: record a minute of 8 W with one second of 20 W, show an hour, whose charts read
    // spans of seconds, and hover beside that second.
    static SELECTOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let first = OPENED_SECOND - 60;
    let recording = InputHarness::recording();
    let mut watts = [[("power_watts", 0, 8.0)]; 60];
    watts[33] = [("power_watts", 0, 20.0)];
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        first,
        &watts.each_ref().map(<[_; 1]>::as_slice),
    );
    let mut harness = InputHarness::open_over(cx, "power-dashboard", recording);
    let driver = &mut harness.driver;
    driver.show_range(Range::Last(3_600));
    driver.hover_second_on("board-power-plot", first + 31);

    let selector = SELECTOR.get_or_init(|| {
        let time = crate::chart_axes::clock(first + 33, true);
        format!("chart-tooltip-highest:board-power:Whole Mac reached 20.0 at {time}")
    });
    assert!(
        driver.context.debug_bounds(selector).is_some(),
        "{selector}"
    );
    harness.teardown();
}

#[gpui::test]
fn chart_data_opens_the_visible_series_statistics_and_closes(cx: &mut TestAppContext) {
    // Open the production Data control and read the composed sample statistics, then dismiss it.
    let mut harness = InputHarness::setup_power_gap(cx);

    harness.driver.click("board-title:board-power");

    let cells = [
        "chart-data:Whole Mac:Average:49.0",
        "chart-data:Whole Mac:Highest:90.0",
        "chart-data:Whole Mac:Readings:2 of 3",
    ]
    .map(|cell| harness.driver.reading_is_visible(cell));
    assert_eq!(cells, [true; 3]);
    harness.driver.click("chart-data-close");
    assert!(!harness.driver.reading_is_visible("chart-data-close"));
    harness.teardown();
}

#[gpui::test]
fn chart_data_that_goes_on_below_its_window_fades_there(cx: &mut TestAppContext) {
    // Goal: a row cut by the end of the dialog reads as one to scroll to. Method: open the data in a
    // window tall enough for it, and in one that is not.
    let mut harness = InputHarness::setup_power_gap(cx);
    let mut fades = Vec::new();
    for height in [900.0, 160.0] {
        harness
            .driver
            .context
            .simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(height)));
        harness.driver.click("board-title:board-power");
        fades.push(harness.driver.reading_is_visible("rows-fade"));
        harness.driver.click("chart-data-close");
    }

    assert_eq!(fades, [false, true]);
    assert!(!harness.driver.reading_is_visible("rows-fade"));
    harness.teardown();
}

#[gpui::test]
fn the_keyboard_opens_the_data_table_from_a_graph_s_title(cx: &mut TestAppContext) {
    // Goal: the table is within reach without a pointer.
    // Method: tab past the bar's thirteen stops to the first graph's title and press Enter.
    let mut harness = InputHarness::setup_power_gap(cx);
    let keys = "tab ".repeat(14) + "enter";

    harness.driver.context.simulate_keystrokes(&keys);
    harness.driver.context.run_until_parked();

    assert!(harness.driver.reading_is_visible("chart-data-close"));
    harness.teardown();
}

#[gpui::test]
fn separate_plots_share_inspection_and_remove_the_tooltip_on_exit(cx: &mut TestAppContext) {
    // A hover of the temperature reads the power at the same second, then clears on exit.
    let mut harness = InputHarness::setup_power_gap(cx);

    harness
        .driver
        .hover_previous_second_on("board-temperature-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip:board-temperature")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:board-temperature:Processor:60 °C")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    assert!(harness.driver.cursor_is_visible("board-power-plot"));
    harness.driver.hover_selected_second_on("board-power-plot");
    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:board-power:Whole Mac:8.0")
    );
    harness.driver.leave_plot("board-power-plot", PlotExit::Bar);
    assert!(
        !harness
            .driver
            .reading_is_visible("chart-tooltip:board-power")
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
        .second_position("board-temperature-plot", 898.5 / 900.0);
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
            .debug_bounds("chart-tooltip:board-temperature")
            .unwrap()
    }
}

#[gpui::test]
fn a_drag_keeps_the_second_it_began_at_while_the_charts_follow_the_newest(cx: &mut TestAppContext) {
    // Goal: seconds that arrive during a drag move the charts and not the second the drag began at.
    // Method: press a quarter across the processor chart, collect three later seconds, drag to
    // three quarters and let go, then read the seconds the charts show.
    let mut harness = InputHarness::setup_route(cx, "everything");
    let driver = &mut harness.driver;
    let pressed = driver.chart_second(0.25);
    let start = driver.second_position("board-cpu-plot", 0.25);
    let end = driver.second_position("board-cpu-plot", 0.75);
    let button = gpui::MouseButton::Left;

    driver
        .context
        .simulate_mouse_down(start, button, Modifiers::none());
    driver.context.run_until_parked();
    driver.collect_three_later_seconds();
    let released = driver.chart_second(0.75);
    driver
        .context
        .simulate_mouse_move(end, Some(button), Modifiers::none());
    driver
        .context
        .simulate_mouse_up(end, button, Modifiers::none());
    driver.context.run_until_parked();

    let shown = driver.view_window().unwrap();
    assert_eq!(shown.first, pressed);
    assert_eq!(shown.first + shown.span - 1, released);
    harness.teardown();
}

#[gpui::test]
fn dragging_back_to_the_start_leaves_no_comparison_or_pin(cx: &mut TestAppContext) {
    // Collapsing the band cancels the gesture, even if the release lands on the press.
    let mut harness = InputHarness::setup_power_gap(cx);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::seconds(5));
    let start = driver.second_position("board-power-plot", 0.99);
    let other = driver.second_position("board-power-plot", 0.8);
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
