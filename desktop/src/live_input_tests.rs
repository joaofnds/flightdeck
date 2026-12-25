use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use gpui::{
    Context, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowOptions,
};
use num_traits::ToPrimitive;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{Second, Tick};

use super::LiveDashboard;
use crate::live_projection::files_projection::tests::{
    append_every_reading, appender_start, files_value, recording_path,
};
use crate::time_range::Range;

impl LiveDashboard {
    /// Shows `range` as the control that sets it does.
    pub(crate) fn set_range(&mut self, range: Range, cx: &mut Context<Self>) {
        self.range_changed_by(cx, |page, cx| page.range_apply(range, cx));
    }
}

/// The wall second at which the windows the harness opens over the files read their clock.
const OPENED_SECOND: u64 = 1_796_119_200;

/// The nanoseconds in a second.
const SECOND_NS: u64 = 1_000_000_000;

/// Appends a tick of run `run` at each wall second from `first`, each holding the whole-Mac
/// readings its entry of `seconds` names, each with its instance and value, so a reading an entry
/// leaves out is one the Mac did not read that second.
fn append_readings(
    recording: &Recording,
    run: [u8; 16],
    first: u64,
    seconds: &[&[(&str, u32, f64)]],
) {
    append_readings_in(appender_start(recording, run), first, seconds);
}

fn append_readings_in(
    mut appender: recording_files::lifecycle::Appender,
    first: u64,
    seconds: &[&[(&str, u32, f64)]],
) {
    let mut second = Second::new();

    for (tick, readings) in (0..).zip(seconds) {
        second.clear();
        second.tick = Tick {
            tick,
            wall_ns: (first + tick) * SECOND_NS,
            continuous_ns: (tick + 1) * SECOND_NS,
            awake_ns: (tick + 1) * SECOND_NS,
            elapsed_ns: (tick > 0).then_some(SECOND_NS),
            sources: 0,
        };
        let values = readings.iter();
        second
            .machine
            .extend(values.map(|&(name, instance, value)| files_value(name, instance, value)));
        second.machine.sort_by_key(|value| value.series);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Opens the time menu when `selector` names a control inside it, and returns the control's
/// bounds, so tests reach those controls the way a person does.
pub(crate) fn menu_control_bounds(
    context: &mut VisualTestContext,
    selector: &'static str,
) -> gpui::Bounds<gpui::Pixels> {
    if context.debug_bounds(selector).is_none() {
        let picker = context.debug_bounds("time-range").unwrap();
        context.simulate_click(picker.center(), Modifiers::none());
        context.run_until_parked();
    }
    context.debug_bounds(selector).expect(selector)
}

#[path = "live_chart_inspector_input_tests.rs"]
mod chart_inspector;
#[path = "live_hold_input_tests.rs"]
mod hold;
#[path = "live_hover_input_tests.rs"]
mod hover;
#[path = "live_loading_input_tests.rs"]
mod loading;
#[path = "live_plot_input_tests.rs"]
mod plot;
#[path = "live_process_history_input_tests.rs"]
mod process_history;
#[cfg(feature = "automation")]
#[path = "live_process_search_tests.rs"]
mod process_search;
#[path = "live_range_input_tests.rs"]
mod range;
#[path = "live_resource_input_tests.rs"]
mod resource;
#[path = "live_scroll_input_tests.rs"]
mod scroll;
#[path = "live_settings_input_tests.rs"]
mod settings;
#[path = "live_settings_retention_tests.rs"]
mod settings_retention;
#[path = "live_source_mode_input_tests.rs"]
pub(crate) mod source_mode;

/// Three seconds of the Heat and power dashboard ending the second before the window opens: the
/// Mac's power reads 10, 90 and 8 W, and its processor's temperature 20, 60 and 40 °C.
const POWER_SECONDS: [&[(&str, u32, f64)]; 3] = [
    &[("power_watts", 0, 10.0), ("cpu_celsius", 0, 20.0)],
    &[("power_watts", 0, 90.0), ("cpu_celsius", 0, 60.0)],
    &[("power_watts", 0, 8.0), ("cpu_celsius", 0, 40.0)],
];

#[gpui::test]
fn hovering_history_keeps_the_cursor_within_the_plot(cx: &mut TestAppContext) {
    // Goal: a hover paints the inspection cursor inside the plot, at the hovered second.
    // Method: hover the second before the newest on the power graph and find the cursor
    // among the painted quads.
    let mut harness = InputHarness::open_power(cx);

    harness.driver.hover_previous_second();

    harness.driver.assert_power_cursor_tracks_plot();
    harness.teardown();
}

#[gpui::test]
fn inspection_cursor_is_hidden_before_any_plot_hover(cx: &mut TestAppContext) {
    // Goal: a page that shows its newest second paints no inspection cursor until a hover.
    // Method: open Heat and power and look for the cursor before any input.
    let mut harness = InputHarness::open_power(cx);

    assert!(!harness.driver.power_cursor_is_visible());
    harness.teardown();
}

#[gpui::test]
fn resizing_the_window_retains_the_reading_beneath_a_stationary_pointer(cx: &mut TestAppContext) {
    // Goal: a resize that leaves the plot under a still pointer keeps showing the second under
    // it. Method: hover the second before the newest, whose the power graph is 90 W, make the
    // window taller without moving the pointer, then read the cursor and the readings.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.resize_window(1536.0, 2400.0);
    harness.driver.hover_previous_second();
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(gpui::px(1536.0), gpui::px(2500.0)), pointer);

    assert!(
        harness
            .driver
            .plot_bounds("board-power-plot")
            .contains(&pointer)
    );
    assert_eq!(harness.driver.pointer_position(), pointer);
    assert!(harness.driver.cursor_is_visible("board-power-plot"));
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("board-reading:board-power:8.0 W")
    );
    harness.teardown();
}

#[gpui::test]
fn widening_the_window_recomputes_the_timestamp_beneath_a_stationary_pointer(
    cx: &mut TestAppContext,
) {
    // Goal: a resize that moves the plot under a still pointer shows the second now under it.
    // Method: hover the second before the newest, widen the window without moving the pointer,
    // so the wider plot puts a second the recording missed under it, then read the second the
    // chart shows and its readings.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.resize_window(1536.0, 2400.0);
    harness.driver.hover_previous_second();
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(gpui::px(1736.0), gpui::px(2400.0)), pointer);

    let plot = harness.driver.plot_bounds("board-power-plot");
    let offset = ((pointer.x - plot.left()) / plot.size.width * 900.0).floor();
    let under = OPENED_SECOND - 900 + offset.to_u64().unwrap();
    assert!(plot.contains(&pointer));
    assert!(under < OPENED_SECOND - 3);
    assert_eq!(harness.driver.shown_second(), Some(under));
    assert!(harness.driver.cursor_is_visible("board-power-plot"));
    assert!(
        !harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    harness.teardown();
}

#[gpui::test]
fn shrinking_the_viewport_beyond_the_pointer_ends_the_hover(cx: &mut TestAppContext) {
    // Goal: a resize that leaves a still pointer outside the window's view ends its hover.
    // Method: hover the graph of the fans, shorten the window until the pointer lies below
    // it, then look for the cursor.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.resize_window(1536.0, 2400.0);
    harness.driver.hover_previous_second_on("board-fans-plot");
    assert!(harness.driver.cursor_is_visible("board-fans-plot"));
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(gpui::px(1536.0), gpui::px(300.0)), pointer);

    assert!(pointer.y > gpui::px(300.0));
    assert_eq!(harness.driver.pointer_position(), pointer);
    assert!(!harness.driver.cursor_is_visible("board-fans-plot"));
    harness.teardown();
}

#[gpui::test]
fn chart_accessibility_metadata_matches_the_hovered_reading_and_gap(cx: &mut TestAppContext) {
    // Goal: the chart's reading for assistive technology names the hovered second and its
    // reading, No reading at a second the recording missed, and the newest second once the
    // pointer leaves. Method: hover the second before the newest, then a second before the
    // recording's first, then leave for the bar, reading the chart after each.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.hover_previous_second_on("board-power-plot");
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );

    let (second, reading) = harness.driver.chart_accessibility_reading("board-power");
    assert_eq!(second, Some(OPENED_SECOND - 2));
    assert!(reading.contains(&format!("Unix second {}", OPENED_SECOND - 2)));
    assert!(reading.contains("90 W;"));

    let gap = harness
        .driver
        .second_position("board-power-plot", 895.5 / 900.0);
    harness.driver.hover_position(gap);
    let (second, reading) = harness.driver.chart_accessibility_reading("board-power");
    assert_eq!(second, Some(OPENED_SECOND - 5));
    assert!(reading.contains("No reading"));
    harness.driver.leave_plot("board-power-plot", PlotExit::Bar);
    let (second, reading) = harness.driver.chart_accessibility_reading("board-power");
    assert_eq!(second, Some(OPENED_SECOND - 1));
    assert!(reading.contains("8.0 W;"));
    harness.teardown();
}

#[gpui::test]
fn moving_directly_from_the_first_plot_keeps_both_cursors_synchronized(cx: &mut TestAppContext) {
    // Goal: one move from a plot onto its neighbour shows the second under the pointer on both
    // charts. Method: hover the newest second on the power graph, then the second before it on GPU
    // power in one move, and read the readings and both cursors.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.hover_selected_second_on("board-power-plot");
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:8.0 W")
    );

    harness
        .driver
        .hover_previous_second_on("board-temperature-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );
    harness.driver.assert_cursors_track_pointer();
    harness.teardown();
}

#[gpui::test]
fn moving_directly_from_the_second_plot_keeps_both_cursors_synchronized(cx: &mut TestAppContext) {
    // Goal: the same as the move from the first plot, the other way, since GPUI calls the two
    // plots' listeners in the other order. Method: hover the newest second on the temperature
    // graph, then the second before it on the power graph in one move, and read the readings and
    // both cursors.
    let mut harness = InputHarness::open_power(cx);
    harness
        .driver
        .hover_selected_second_on("board-temperature-plot");
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:8.0 W")
    );

    harness.driver.hover_previous_second_on("board-power-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );
    harness.driver.assert_cursors_track_pointer();
    harness.teardown();
}

#[gpui::test]
fn scrolling_a_plot_away_from_a_stationary_pointer_hides_both_cursors(cx: &mut TestAppContext) {
    // Goal: a wheel that moves the plot from under a still pointer ends the hover, though the
    // pointer stays over the chart around the plot. Method: hover the top row of the power graph's
    // plot, scroll it two points down, then read where the plot lies and look for both cursors.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.make_scrollable(850.0);
    let page = harness.driver.plot_bounds("board-power-plot").center();
    harness.driver.scroll_at(page, -10.0);
    let plot = harness.driver.plot_bounds("board-power-plot");
    let pointer = gpui::point(plot.center().x, plot.top() + gpui::px(1.0));
    harness.driver.hover_position(pointer);
    harness.driver.assert_cursors_visible();

    harness.driver.scroll_at(pointer, 2.0);

    let moved = harness.driver.plot_bounds("board-power-plot");
    assert_eq!(moved.top(), plot.top() + gpui::px(2.0));
    assert!(!moved.contains(&pointer));
    assert!(
        harness
            .driver
            .chart_bounds("board-power-plot")
            .contains(&pointer)
    );
    assert_eq!(harness.driver.pointer_position(), pointer);
    harness.driver.assert_cursors_hidden();
    harness.teardown();
}

macro_rules! plot_exit_cases {
    ($($name:ident, $exit:ident;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the pointer leaving the power graph's plot by any way out of it ends the hover
            // on both charts, though some ways stay inside the chart around the plot.
            // Method: hover the second before the newest, see both cursors, leave the plot that
            // way, then look for both cursors.
            let mut harness = InputHarness::open_power(cx);
            harness.driver.hover_previous_second();
            harness.driver.assert_cursors_visible();

            harness.driver.leave_plot("board-power-plot", PlotExit::$exit);

            harness.driver.assert_cursors_hidden();
            harness.teardown();
        }
    )*};
}

plot_exit_cases! {
    moving_above_the_plot_hides_both_inspection_cursors, Top;
    moving_below_the_plot_hides_both_inspection_cursors, Bottom;
    moving_left_of_the_plot_hides_both_inspection_cursors, Left;
    moving_right_of_the_plot_hides_both_inspection_cursors, Right;
    moving_onto_timestamps_hides_both_inspection_cursors, Timestamp;
    moving_onto_the_title_hides_both_inspection_cursors, Title;
    moving_onto_the_bar_hides_both_inspection_cursors, Bar;
}

#[gpui::test]
fn leaving_the_second_plot_restores_the_newest_readings_and_hides_both_cursors(
    cx: &mut TestAppContext,
) {
    // Goal: leaving the plot a move reached ends the hover on both charts and shows the newest
    // second's readings again. Method: hover the newest second on the power graph, then the second
    // before it on the temperature graph, leave the temperature graph's plot downwards, and read
    // the cursors and the readings.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.hover_selected_second_on("board-power-plot");
    harness
        .driver
        .hover_previous_second_on("board-temperature-plot");
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );

    harness
        .driver
        .leave_plot("board-temperature-plot", PlotExit::Bottom);

    harness.driver.assert_cursors_hidden();
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:8.0 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:40°")
    );
    harness.teardown();
}

#[gpui::test]
fn scrolling_the_plot_back_under_the_pointer_restores_synchronized_hover(cx: &mut TestAppContext) {
    // Goal: a wheel that brings the plot back under a still pointer starts its hover again with
    // no other pointer event. Method: hover the bottom row of the power graph's plot at the second
    // before the newest, scroll the plot away and back, and read the cursors and the readings.
    let mut harness = InputHarness::open_power(cx);
    // The Heat and power dashboard is taller than a 1400-point window, which still shows its
    // temperature chart under the room its App chart holds for ten Apps.
    harness.driver.make_scrollable(1400.0);
    let plot = harness.driver.plot_bounds("board-power-plot");
    let previous = harness.driver.previous_second_position();
    let pointer = gpui::point(previous.x, plot.bottom() - gpui::px(1.0));
    harness.driver.hover_position(pointer);
    harness.driver.scroll_at(pointer, -2.0);
    harness.driver.assert_cursors_hidden();
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:8.0 W")
    );

    harness.driver.scroll_at(pointer, 2.0);

    assert_eq!(harness.driver.pointer_position(), pointer);
    assert_eq!(harness.driver.plot_bounds("board-power-plot"), plot);
    harness.driver.assert_cursors_visible();
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:90 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );
    harness.teardown();
}

#[gpui::test]
fn clicking_a_chart_holds_the_reading_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: a click holds the reading the pointer shows, which is the later run's where two runs
    // read the clicked second, and the page goes on showing it once the pointer leaves. Method:
    // append a second run that read the second before the newest at 95 W, click that second on
    // the power graph, leave for the bar, then read the held second and the readings.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_readings(&opened, [1; 16], OPENED_SECOND - 3, &POWER_SECONDS);
    append_readings(
        &opened,
        [2; 16],
        OPENED_SECOND - 2,
        &[&[("power_watts", 0, 95.0), ("cpu_celsius", 0, 65.0)]],
    );
    let mut harness = InputHarness::open_over(cx, "power-dashboard", recording);
    harness.driver.hover_previous_second();
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:95 W")
    );

    harness.driver.pin_previous_second();
    harness.driver.leave_plot("board-power-plot", PlotExit::Bar);

    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 2));
    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-power:95 W")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:65°")
    );
    harness.teardown();
}

#[gpui::test]
fn hovering_while_a_second_is_pinned_shows_the_hovered_reading(cx: &mut TestAppContext) {
    // Goal: a hover shows its second across the page while a second is held, as it does live.
    // Method: hold the second before the newest, whose processor reads 60 °C, hover the newest,
    // whose processor reads 40 °C, on another chart, and read which readings the page shows.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.pin_previous_second();

    harness
        .driver
        .hover_selected_second_on("board-temperature-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:40°")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );
    harness.teardown();
}

#[gpui::test]
fn a_pinned_second_keeps_its_band_on_every_chart(cx: &mut TestAppContext) {
    // Goal: every chart keeps the band a click draws over the held second, through a hover of
    // another. Method: hold the second before the newest, hover the newest, and find each
    // chart's band across the 899th of the 900 seconds the plot spans.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.pin_previous_second();

    harness
        .driver
        .hover_selected_second_on("board-temperature-plot");
    harness.driver.render_pending();

    harness
        .driver
        .assert_band_covers_previous_second("chart-band:board-power", "board-power-plot");
    harness.driver.assert_band_covers_previous_second(
        "chart-band:board-temperature",
        "board-temperature-plot",
    );
    harness.teardown();
}

#[gpui::test]
fn a_pinned_second_draws_its_cursor_on_every_chart(cx: &mut TestAppContext) {
    // Goal: every chart marks the held second, with no pointer over any of them.
    // Method: hold the second before the newest, move the pointer onto the bar, and find
    // the cursor each chart paints.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.pin_previous_second();

    harness.driver.leave_plot("board-power-plot", PlotExit::Bar);
    harness.driver.render_pending();

    harness.driver.assert_cursors_track_previous_second();
    harness.teardown();
}

#[gpui::test]
fn going_to_the_latest_reading_ends_the_pin(cx: &mut TestAppContext) {
    // Goal: the latest reading lets go of a held second, and a hover then shows the hovered
    // second across the page again. Method: hold the second before the newest, go to the latest
    // reading, hover that second, and read the held second and the readings.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.pin_previous_second();
    harness.driver.pause();
    harness.driver.leave_plot("board-power-plot", PlotExit::Bar);

    harness.driver.hover_previous_second();

    assert_eq!(harness.driver.pinned_second(), None);
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:40°")
    );
    harness.teardown();
}

#[gpui::test]
fn resetting_the_range_ends_the_pin(cx: &mut TestAppContext) {
    // Goal: the range's reset lets go of a held second, and a hover then shows the hovered
    // second again. Method: hold the second before the newest, reset the range, hover that
    // second, and read the held second and the readings.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.pin_previous_second();
    harness.driver.follow_latest();
    harness.driver.leave_plot("board-power-plot", PlotExit::Bar);

    harness.driver.hover_previous_second();

    assert_eq!(harness.driver.pinned_second(), None);
    assert!(
        harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:60°")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("board-key-reading:board-temperature:Processor:40°")
    );
    harness.teardown();
}

#[gpui::test]
fn a_drag_that_zooms_pins_nothing(cx: &mut TestAppContext) {
    // Goal: only a click holds a second, so a drag that zooms holds none.
    // Method: drag across half of the power graph's plot and read the held second.
    let mut harness = InputHarness::open_power(cx);

    harness.driver.shift_drag("board-power-plot", 0.25, 0.75);

    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_drag_too_short_to_zoom_pins_nothing(cx: &mut TestAppContext) {
    // Goal: a drag across a chart zoomed to five seconds is no click, though it spans too few
    // seconds to zoom further. Method: show the five seconds that end at the newest, drag across
    // the middle two fifths of the power graph's plot, and read the window and the held second.
    let mut harness = InputHarness::open_power(cx);
    harness.driver.show_range(Range::Between {
        first: OPENED_SECOND - 5,
        last: OPENED_SECOND - 1,
    });
    let view = harness.driver.view_window();

    harness.driver.shift_drag("board-power-plot", 0.3, 0.7);

    assert_eq!(harness.driver.view_window(), view);
    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn an_arrow_step_holds_the_adjacent_second(cx: &mut TestAppContext) {
    // Goal: an arrow step on a focused chart holds the second before the one the page shows, as a
    // press on a chart there does, so the page never stands still while it says it is live.
    // Method: step left on Heat and power from the newest second, then read the second the chart
    // shows, the held second and the charts' focus.
    let mut harness = InputHarness::setup_route(cx, "power-dashboard");
    harness.driver.focus_chart();

    harness.driver.press("left");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));
    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 2));
    assert!(harness.driver.inspection_has_focus());
    harness.teardown();
}

#[gpui::test]
fn steps_from_a_held_second_take_the_hold_along(cx: &mut TestAppContext) {
    // Goal: steps on a page that holds a second move the hold from it, not from the newest one,
    // so the line stands at the second the page reads.
    // Method: click the second before the newest on Heat and power's chart, step left twice, then
    // read the second the chart shows and the held second.
    let mut harness = InputHarness::setup_route(cx, "power-dashboard");
    harness.driver.pin_previous_second();
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.press("left");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 4));
    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 4));
    harness.teardown();
}

#[gpui::test]
fn steps_past_the_edge_bring_the_charts_along_up_to_the_newest_second(cx: &mut TestAppContext) {
    // Goal: a step never shows a second the charts do not, and one past their right edge, which
    // trails the clock, moves them no further than that second. Method: step left from the newest
    // second Heat and power's charts show, then right more often than they trail by seconds, and
    // compare the second each step shows with the one at the charts' right edge.
    let mut harness = InputHarness::setup_gliding(cx, "power-dashboard");
    let newest = harness.driver.chart_second(1.0);
    assert!(newest < OPENED_SECOND - 1);
    harness.driver.focus_chart();
    harness.driver.press("left");

    for second in newest..OPENED_SECOND {
        harness.driver.press("right");
        assert_eq!(harness.driver.shown_second(), Some(second));
        assert_eq!(harness.driver.chart_second(1.0), second);
    }
    harness.driver.press("right");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}

#[gpui::test]
fn a_second_arrow_step_moves_from_the_second_the_first_showed(cx: &mut TestAppContext) {
    // Goal: arrow steps walk from the second shown, not from the newest second. Method: step
    // left twice and right once, which reaches the second before the newest from the second
    // shown and would reach the second after the newest from the newest.
    let mut harness = InputHarness::setup_route(cx, "power-dashboard");
    harness.driver.focus_chart();
    harness.driver.press("left");
    harness.driver.press("left");

    harness.driver.press("right");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));
    harness.teardown();
}

#[gpui::test]
fn moving_focus_off_the_charts_keeps_the_second_an_arrow_step_held(cx: &mut TestAppContext) {
    // Goal: a second stepped to stays while the user goes on to another control, as one pressed
    // on a chart does.
    // Method: step left from the newest second, move focus to the next control with Tab, then
    // read the second the chart shows.
    let mut harness = InputHarness::setup_route(cx, "power-dashboard");
    harness.driver.activate_window();
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.dispatch_tab();

    assert!(!harness.driver.inspection_has_focus());
    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));
    harness.teardown();
}

#[gpui::test]
fn escape_returns_an_arrow_step_to_the_newest_second(cx: &mut TestAppContext) {
    // Goal: Escape lets go of the stepped second and shows the newest second again.
    // Method: step left from the newest second, press Escape, then read the second the chart
    // shows and the held second.
    let mut harness = InputHarness::setup_route(cx, "power-dashboard");
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.press("escape");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 1));
    assert_eq!(harness.driver.pinned_second(), None);
    assert_eq!(harness.driver.requested_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_space_pauses_the_page_and_lets_it_go_on(cx: &mut TestAppContext) {
    // Goal: Space pauses and resumes as it does wherever something plays, and presses a control
    // that has the focus instead.
    // Method: press Space as the window opens and again with a chart in focus, then with the focus
    // on the tab of the first page, and read whether the page holds a second after each.
    let mut harness = InputHarness::setup_route(cx, "power-dashboard");
    harness.driver.activate_window();

    harness.driver.press("space");
    let paused = harness.driver.requested_second();
    harness.driver.focus_chart();
    harness.driver.press("space");
    let resumed = harness.driver.requested_second();
    harness.driver.context.update(gpui::Window::blur);
    harness.driver.dispatch_tab();
    harness.driver.press("space");

    assert_eq!(paused, Some(OPENED_SECOND - 1));
    assert_eq!(resumed, None);
    assert_eq!(harness.driver.requested_second(), None);
    harness.teardown();
}

#[gpui::test]
fn installed_open_action_requests_one_recording_directory(cx: &mut TestAppContext) {
    // Goal: the Open Recording menu action asks for one directory, and a cancel leaves the
    // window on the recording it shows. Method: dispatch the installed action, cancel the
    // prompt, then read the recording the window draws from.
    let mut harness = InputHarness::open_power(cx);
    let shown = harness.driver.shown_recording();

    harness.driver.open_from_menu();

    assert!(harness.driver.picker_is_open());
    harness.driver.cancel_directory_picker();
    assert_eq!(harness.driver.shown_recording(), shown);
    harness.teardown();
}

#[gpui::test]
fn installed_command_o_requests_one_recording_directory(cx: &mut TestAppContext) {
    // Goal: Command-O reaches the same action through the installed key binding. Method: press
    // Command-O, cancel the prompt, then read the recording the window draws from.
    let mut harness = InputHarness::open_power(cx);
    let shown = harness.driver.shown_recording();

    harness.driver.press("cmd-o");

    assert!(harness.driver.picker_is_open());
    harness.driver.cancel_directory_picker();
    assert_eq!(harness.driver.shown_recording(), shown);
    harness.teardown();
}

#[gpui::test]
fn tab_with_nothing_focused_focuses_a_control(cx: &mut TestAppContext) {
    // Goal: the first Tab of a window that has focused nothing yet reaches a control, as it
    // does for a keyboard user and for the control socket, which sends the same keystroke.
    // Method: open the dashboard, send Tab through the window and ask whether it focuses
    // anything.
    let mut harness = InputHarness::open_power(cx);
    assert!(!harness.driver.a_control_has_focus());

    harness.driver.dispatch_tab();

    assert!(harness.driver.a_control_has_focus());
    harness.teardown();
}

struct InputHarness {
    driver: InputDriver,
}

impl InputHarness {
    /// Opens the window on Heat and power over run 1's `POWER_SECONDS`.
    fn open_power(cx: &mut TestAppContext) -> Self {
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 3,
            &POWER_SECONDS,
        );

        Self::open_over(cx, "power-dashboard", recording)
    }

    fn setup(cx: &mut TestAppContext) -> Self {
        Self::setup_route(cx, "power-dashboard")
    }

    /// Opens the window on page `route` over a recording of three seconds of every reading that
    /// ends the second before the window's clock.
    fn setup_route(cx: &mut TestAppContext, route: &str) -> Self {
        let recording = Self::recording();
        append_every_reading(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 3,
        );

        Self::open_over(cx, route, recording)
    }

    /// The path of a recording no other input test opens.
    fn recording() -> PathBuf {
        static RECORDINGS: AtomicU32 = AtomicU32::new(0);
        recording_path(&format!(
            "input-{}",
            RECORDINGS.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// Opens the window on page `route` as a launch given `--files` opens it over `recording`.
    /// Its clock stays at `OPENED_SECOND` until the test moves it, so no second passing while
    /// the test runs moves its range. Charts that glide trail the clock by the seconds their
    /// points need, so those of this window stand, as they do for a user who asks for less motion.
    fn open_over(cx: &mut TestAppContext, route: &str, recording: PathBuf) -> Self {
        cx.update(|cx| cx.set_reduce_motion(true));
        let clock_second = Rc::new(Cell::new(OPENED_SECOND));
        let second = Rc::clone(&clock_second);
        let clock = move || UNIX_EPOCH + Duration::from_secs(second.get());
        Self::open_by(cx, (route, recording), (clock_second, Box::new(clock)))
    }

    /// Opens a window as `setup_route` does, whose charts glide with a clock that goes on as the
    /// test's executor does.
    fn setup_gliding(cx: &mut TestAppContext, route: &str) -> Self {
        let recording = Self::recording();
        append_every_reading(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 3,
        );

        let clock_second = Rc::new(Cell::new(OPENED_SECOND));
        let second = Rc::clone(&clock_second);
        let executor = cx.executor();
        let began = executor.now();
        let clock =
            move || UNIX_EPOCH + Duration::from_secs(second.get()) + (executor.now() - began);
        Self::open_by(cx, (route, recording), (clock_second, Box::new(clock)))
    }

    fn open_by(
        cx: &mut TestAppContext,
        (route, recording): (&str, PathBuf),
        (clock_second, clock): (Rc<Cell<u64>>, crate::live_dashboard::Clock),
    ) -> Self {
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                let route = route.into();
                crate::native_workflows::create_dashboard_from_files(
                    route, None, recording, clock, cx,
                )
            })
            .unwrap()
        });
        let view = window.root(cx).unwrap();
        let mut context = VisualTestContext::from_window(window.into(), cx);
        view.update(&mut context, |page, cx| {
            page.tick(cx);
        });
        context.run_until_parked();
        view.update(&mut context, |_, cx| cx.notify());
        context.run_until_parked();
        Self {
            driver: InputDriver {
                view,
                context,
                clock_second,
            },
        }
    }

    fn teardown(self) {
        drop(self);
    }
}

impl Drop for InputHarness {
    fn drop(&mut self) {
        close_dashboard_window(&mut self.driver.context, &self.driver.view);
    }
}

pub(crate) fn close_dashboard_window(context: &mut VisualTestContext, _: &Entity<LiveDashboard>) {
    // A test that failed inside an update leaves its window taken, so updating it here would
    // panic again during the unwind, which aborts every test still to run.
    if std::thread::panicking() {
        return;
    }
    context.update(|window, _| window.remove_window());
    context.run_until_parked();
}

struct InputDriver {
    view: Entity<LiveDashboard>,
    context: VisualTestContext,
    /// The wall second the window's clock gives, which only the test moves.
    clock_second: Rc<Cell<u64>>,
}

#[derive(Clone, Copy)]
enum PlotExit {
    Top,
    Bottom,
    Left,
    Right,
    Timestamp,
    Title,
    Bar,
}

impl InputDriver {
    /// Moves the window's clock `seconds` on and reads the files again, as the watch's wake
    /// does once the collector writes a second.
    fn pass_seconds(&mut self, seconds: u64) {
        self.clock_second.set(self.clock_second.get() + seconds);
        self.view
            .update(&mut self.context, LiveDashboard::files_chart_read);
        self.context.run_until_parked();
    }

    /// Appends three seconds of every reading from the window's clock through a later run, as
    /// a restarted collector writes them, and lets the clock pass them.
    fn collect_three_later_seconds(&mut self) {
        append_every_reading(
            &Recording::open(&self.shown_recording()).unwrap(),
            [2; 16],
            self.clock_second.get(),
        );

        self.pass_seconds(3);
    }

    /// Appends `seconds` from the window's clock through a later run, as `append_readings`
    /// appends them, and lets the clock pass them.
    fn collect_later_readings(&mut self, seconds: &[&[(&str, u32, f64)]]) {
        append_readings(
            &Recording::open(&self.shown_recording()).unwrap(),
            [2; 16],
            self.clock_second.get(),
            seconds,
        );

        self.pass_seconds(u64::try_from(seconds.len()).unwrap());
    }

    /// Has the collector write the second that begins now, and passes it tenth by tenth, each of
    /// which `look` sees.
    fn glide_a_second(&mut self, mut look: impl FnMut(&mut Self)) {
        let now = self
            .view
            .read_with(&self.context, |page, _| page.files_clock());
        let second = now.unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let recording = Recording::open(&self.shown_recording()).unwrap();
        let run = u8::try_from(second - OPENED_SECOND).unwrap() + 2;
        append_readings(
            &recording,
            [run; 16],
            second,
            &[&[("soc_celsius", 0, 70.0)]],
        );
        self.view
            .update(&mut self.context, LiveDashboard::files_chart_read);
        for _ in 0..10 {
            self.context
                .executor()
                .advance_clock(Duration::from_millis(100));
            self.context.run_until_parked();
            look(self);
        }
    }

    /// The recording the window's files draw from.
    fn shown_recording(&self) -> PathBuf {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.files_shown_recording().unwrap().to_owned()
        })
    }

    fn resize_with_retained_pointer(
        &mut self,
        size: gpui::Size<gpui::Pixels>,
        pointer: gpui::Point<gpui::Pixels>,
    ) {
        self.context.update(|window, cx| {
            window.resize(size);
            window.bounds_changed(cx);
            Self::retain_pointer(window, pointer, cx);
        });
        self.context.run_until_parked();
    }

    /// Reopens the page from the state the app keeps on close, with the pointer at its
    /// reported position before GPUI lays out the new page.
    fn close_and_open_window(&mut self, pointer: Option<gpui::Point<gpui::Pixels>>) {
        self.context.update(|window, cx| {
            self.view.update(cx, |dashboard, cx| {
                let state = dashboard.window_state();
                let native = std::mem::take(&mut dashboard.native);
                *dashboard = LiveDashboard::restore(state);
                dashboard.native = native;
                cx.notify();
            });
            if let Some(position) = pointer {
                Self::retain_pointer(window, position, cx);
            }
        });
        self.context.run_until_parked();
    }

    /// The test window resets the pointer on resize. Supply its position before the
    /// next layout without sending a mouse move.
    fn retain_pointer(
        window: &mut gpui::Window,
        pointer: gpui::Point<gpui::Pixels>,
        cx: &mut gpui::App,
    ) {
        window.dispatch_event(
            gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                position: pointer,
                delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(0.0))),
                modifiers: Modifiers::none(),
                touch_phase: gpui::TouchPhase::Moved,
            }),
            cx,
        );
    }

    /// Pauses a page that follows the recording, or returns a paused one to the latest reading.
    fn pause(&mut self) {
        self.view.update(&mut self.context, LiveDashboard::pause);
        self.context.run_until_parked();
    }

    fn focus_chart(&mut self) {
        // Right mouse focus leaves the accepted second intact; left clicks request a selection.
        let bounds = self.context.debug_bounds("board-power-plot").unwrap();
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context
            .simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
    }

    fn resize_window(&mut self, width: f32, height: f32) {
        self.context
            .simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
        self.context.run_until_parked();
    }

    /// Delivers the next frame, which a test window has no loop to reach, and what it scrolled.
    fn draw_next_frame(&mut self) {
        self.context.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.refresh();
        });
        self.context.run_until_parked();
    }

    fn press(&mut self, keys: &str) {
        self.context.simulate_keystrokes(keys);
    }

    fn dispatch_tab(&mut self) {
        let tab = gpui::Keystroke::parse("tab").unwrap();
        self.context.update(|window, cx| {
            window.dispatch_keystroke(tab, cx);
        });
        self.context.run_until_parked();
    }

    fn a_control_has_focus(&mut self) -> bool {
        let root = self
            .view
            .read_with(&self.context, |dashboard, _| dashboard.root_focus.clone());

        self.context.update(|window, cx| {
            let focused = window.focused(cx);
            focused.is_some() && focused != root
        })
    }

    fn previous_second_position(&mut self) -> gpui::Point<gpui::Pixels> {
        self.second_position("board-power-plot", 898.5 / 900.0)
    }

    fn second_position(
        &mut self,
        selector: &'static str,
        fraction: f32,
    ) -> gpui::Point<gpui::Pixels> {
        let plot = self.plot_bounds(selector);
        gpui::point(plot.left() + plot.size.width * fraction, plot.center().y)
    }

    fn hover_selected_second_on(&mut self, selector: &'static str) {
        let position = self.second_position(selector, 899.5 / 900.0);
        self.hover_position(position);
    }

    fn hover_previous_second_on(&mut self, selector: &'static str) {
        let position = self.second_position(selector, 898.5 / 900.0);
        self.hover_position(position);
    }

    fn hover_previous_second(&mut self) {
        let position = self.previous_second_position();
        self.hover_position(position);
    }

    fn hover_position(&mut self, position: gpui::Point<gpui::Pixels>) {
        self.context
            .simulate_mouse_move(position, None, Modifiers::none());
    }

    fn leave_plot(&mut self, selector: &'static str, exit: PlotExit) {
        let bounds = self.chart_bounds(selector);
        let plot = crate::charts::plot_bounds(bounds);
        let position = match exit {
            PlotExit::Top => gpui::point(plot.center().x, plot.top() - gpui::px(1.0)),
            PlotExit::Bottom => gpui::point(plot.center().x, plot.bottom() + gpui::px(1.0)),
            PlotExit::Left => gpui::point(plot.left() - gpui::px(1.0), plot.center().y),
            PlotExit::Right => gpui::point(plot.right() + gpui::px(1.0), plot.center().y),
            PlotExit::Timestamp => gpui::point(plot.center().x, bounds.bottom() + gpui::px(10.0)),
            PlotExit::Title => gpui::point(plot.center().x, bounds.top() - gpui::px(20.0)),
            PlotExit::Bar => gpui::point(plot.center().x, gpui::px(20.0)),
        };
        self.hover_position(position);
    }

    fn power_cursor_is_visible(&mut self) -> bool {
        self.cursor_is_visible("board-power-plot")
    }

    fn chart_bounds(&mut self, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
        self.context.debug_bounds(selector).unwrap()
    }

    fn plot_bounds(&mut self, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
        crate::charts::plot_bounds(self.chart_bounds(selector))
    }

    fn make_scrollable(&mut self, height: f32) {
        self.context
            .simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(height)));
        self.context.run_until_parked();
    }

    fn scroll_at(&mut self, position: gpui::Point<gpui::Pixels>, delta_y: f32) {
        self.context.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(delta_y))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
    }

    fn pointer_position(&mut self) -> gpui::Point<gpui::Pixels> {
        self.context.update(|window, _| window.mouse_position())
    }

    fn cursor_is_visible(&mut self, selector: &'static str) -> bool {
        let Some(bounds) = self.context.debug_bounds(selector) else {
            return false;
        };

        let plot = crate::charts::plot_bounds(bounds);
        self.context.update(|window, _| {
            let expected =
                gpui::Bounds::new(plot.origin, gpui::size(gpui::px(1.0), plot.size.height))
                    .scale(window.scale_factor());
            let right = plot.right().scale(window.scale_factor());
            let cursor = gpui::Background::from(crate::charts::cursor_color());
            window.painted_quads().into_iter().any(|quad| {
                // Time gridlines share the cursor's shape, so only its colour tells them apart.
                if quad.background != cursor {
                    return false;
                }
                if quad.bounds.size != expected.size {
                    return false;
                }
                if (quad.bounds.top() - expected.top()).as_f32().abs() > 1.0 {
                    return false;
                }
                (expected.left() - expected.size.width..=right).contains(&quad.bounds.left())
            })
        })
    }

    fn assert_power_cursor_tracks_plot(&mut self) {
        self.assert_cursor_tracks_fraction("board-power-plot", 898.5 / 900.0);
    }

    /// Asserts that both charts draw the cursor where the pointer lies across the one it hovers,
    /// in the middle of the second before the newest.
    fn assert_cursors_track_pointer(&mut self) {
        self.assert_cursor_tracks_fraction("board-power-plot", 898.5 / 900.0);
        self.assert_cursor_tracks_fraction("board-temperature-plot", 898.5 / 900.0);
    }

    fn assert_cursors_track_previous_second(&mut self) {
        self.assert_cursor_tracks_previous_second("board-power-plot");
        self.assert_cursor_tracks_previous_second("board-temperature-plot");
    }

    fn assert_cursors_visible(&mut self) {
        assert!(self.cursor_is_visible("board-power-plot"));
        assert!(self.cursor_is_visible("board-temperature-plot"));
    }

    fn assert_cursors_hidden(&mut self) {
        assert!(!self.cursor_is_visible("board-power-plot"));
        assert!(!self.cursor_is_visible("board-temperature-plot"));
    }

    fn assert_cursor_tracks_previous_second(&mut self, selector: &'static str) {
        self.assert_cursor_tracks_fraction(selector, 898.0 / 900.0);
    }

    /// Asserts that the chart drawing `plot` draws the band `band` from the 999th of the plot's
    /// 900 seconds, and over no more than one second. A second is under a pixel wide there, so
    /// the band of one second is its two 1 px borders.
    fn assert_band_covers_previous_second(&mut self, band: &'static str, plot: &'static str) {
        let plot = self.plot_bounds(plot);
        let band = self.context.debug_bounds(band).unwrap();
        let left = plot.left() + plot.size.width * (898.0 / 900.0);

        assert!((band.left() - left).abs() < gpui::px(0.5));
        assert!(band.size.width <= gpui::px(2.0));
    }

    fn assert_cursor_tracks_fraction(&mut self, selector: &'static str, fraction: f32) {
        let plot = self.plot_bounds(selector);
        let x = plot.left() + plot.size.width * fraction;

        let (expected, cursor) = self.context.update(|window, _| {
            let expected = gpui::Bounds::new(
                gpui::point(x, plot.top()),
                gpui::size(gpui::px(1.0), plot.size.height),
            )
            .scale(window.scale_factor());
            let cursor = window
                .painted_quads()
                .into_iter()
                .find(|quad| {
                    if quad.bounds.size != expected.size {
                        return false;
                    }

                    if (quad.bounds.top() - expected.top()).as_f32().abs() > 1.0 {
                        return false;
                    }

                    (quad.bounds.left() - expected.left()).as_f32().abs() <= 1.0
                })
                .map(|quad| quad.bounds);

            (expected, cursor)
        });
        let cursor = cursor.expect("The hovered history must paint its inspection cursor");

        assert!(
            (cursor.top() - expected.top()).as_f32().abs() <= 1.0,
            "Cursor {cursor:?} must start at the plot {expected:?}"
        );
        assert!(
            (cursor.bottom() - expected.bottom()).as_f32().abs() <= 1.0,
            "Cursor must end at the plot, above its timestamp and legend"
        );
    }

    /// Hovers 999 on the power graph and clicks it, as a person pins a second.
    fn pin_previous_second(&mut self) {
        self.hover_previous_second();
        let position = self.previous_second_position();
        self.context.simulate_click(position, Modifiers::none());
    }

    fn pinned_second(&self) -> Option<u64> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.pinned_second())
    }

    fn reading_is_visible(&mut self, reading: &'static str) -> bool {
        self.context.debug_bounds(reading).is_some()
    }

    fn chart_accessibility_reading(&self, panel_id: &str) -> (Option<u64>, String) {
        self.view.read_with(&self.context, |dashboard, _| {
            let panel = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == panel_id)
                .unwrap();
            dashboard.chart_accessibility_reading(panel)
        })
    }

    /// Makes the window the active one, since GPUI tells a view its focus moved only in an
    /// active window.
    fn activate_window(&mut self) {
        self.context.update(|window, _| window.activate_window());
        self.context.run_until_parked();
    }

    /// The second the power graph reads out, which is the second the page shows.
    fn shown_second(&self) -> Option<u64> {
        self.chart_accessibility_reading("board-power").0
    }

    /// Clicks the middle of the element `selector` names, as a person clicks a control.
    pub(super) fn click(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).expect(selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    /// The second the page shows, whose readings its readouts give.
    pub(super) fn page_shown_second(&self) -> Option<u64> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.shown_second())
    }

    /// The second at `fraction` of the way across the charts.
    fn chart_second(&self, fraction: f32) -> u64 {
        self.view.read_with(&self.context, |dashboard, cx| {
            let now = cx.background_executor().now();
            let axis = dashboard.plots.axis("board-cpu", now);
            axis.unwrap().second_at(fraction).unwrap()
        })
    }

    /// Goes back to following the newest second, as the range's reset does.
    fn follow_latest(&mut self) {
        self.view
            .update(&mut self.context, |page, cx| page.follow_seconds(900, cx));
    }

    fn render_pending(&mut self) {
        self.context.refresh().unwrap();
        self.context.run_until_parked();
    }

    fn open_from_menu(&mut self) {
        self.context
            .dispatch_action(crate::native_workflows::OpenRecording);
    }

    fn picker_is_open(&self) -> bool {
        self.context.did_prompt_for_paths()
    }

    fn cancel_directory_picker(&mut self) {
        self.context.simulate_path_prompt_response(|options| {
            assert!(options.directories);
            assert!(!options.files);
            assert!(!options.multiple);
            None
        });
        self.view
            .update(&mut self.context, LiveDashboard::native_tick);
        assert!(!self.context.did_prompt_for_paths());
    }

    fn select_second(&mut self, second: u64) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.inspect(second, cx);
        });
    }

    fn requested_second(&self) -> Option<u64> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.request.second)
    }

    fn inspection_has_focus(&mut self) -> bool {
        self.context.update(|window, cx| {
            self.view
                .read(cx)
                .inspection_focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
        })
    }
}
