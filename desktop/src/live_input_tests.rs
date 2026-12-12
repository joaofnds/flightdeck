use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowOptions};
use num_traits::ToPrimitive;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{Second, Tick};
use serde_json::{Value, json};

use super::LiveDashboard;
use crate::live_projection::files_projection::tests::{
    append_every_reading, appender_start, files_value, recording_path,
};
use crate::live_source::{Snapshot, Update, Worker};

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
    let mut appender = appender_start(recording, run);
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

#[path = "live_app_disk_input_tests.rs"]
mod app_disk;
#[path = "live_chart_inspector_input_tests.rs"]
mod chart_inspector;
#[path = "live_computer_input_tests.rs"]
mod computer;
#[path = "live_cpu_layout_input_tests.rs"]
mod cpu_layout;
#[path = "live_disk_input_tests.rs"]
mod disk_attribution;
#[path = "live_hardware_input_tests.rs"]
mod hardware;
#[path = "live_hold_input_tests.rs"]
mod hold;
#[path = "live_hover_input_tests.rs"]
mod hover;
#[path = "live_layout_input_tests.rs"]
mod layout;
#[path = "live_loading_input_tests.rs"]
mod loading;
#[path = "live_plot_input_tests.rs"]
mod plot;
#[path = "live_range_input_tests.rs"]
mod range;
#[path = "live_rankings_input_tests.rs"]
mod rankings;
#[path = "live_resource_input_tests.rs"]
mod resource;
#[path = "live_scroll_input_tests.rs"]
mod scroll;
#[path = "live_section_input_tests.rs"]
mod sections;
#[path = "live_settings_input_tests.rs"]
mod settings;
#[path = "live_settings_retention_tests.rs"]
mod settings_retention;
#[path = "live_source_mode_input_tests.rs"]
pub(crate) mod source_mode;
#[path = "live_store_view_hover_input_tests.rs"]
mod store_view_hover;
#[path = "live_summary_input_tests.rs"]
mod summary;
#[path = "live_unrecorded_input_tests.rs"]
mod unrecorded;

/// Three seconds of the Energy page ending the second before the window opens: System power
/// reads 10, 90 and 8 W, the system-on-chip temperature 20, 60 and 40 °C, and the GPU spends
/// 2 W in each.
const ENERGY_SECONDS: [&[(&str, u32, f64)]; 3] = [
    &[
        ("power_watts", 0, 10.0),
        ("soc_celsius", 0, 20.0),
        ("gpu_energy_nj", 0, 2_000_000_000.0),
    ],
    &[
        ("power_watts", 0, 90.0),
        ("soc_celsius", 0, 60.0),
        ("gpu_energy_nj", 0, 2_000_000_000.0),
    ],
    &[
        ("power_watts", 0, 8.0),
        ("soc_celsius", 0, 40.0),
        ("gpu_energy_nj", 0, 2_000_000_000.0),
    ],
];

#[gpui::test]
fn hovering_history_keeps_the_cursor_within_the_plot(cx: &mut TestAppContext) {
    // Goal: a hover paints the inspection cursor inside the plot, at the hovered second.
    // Method: hover the second before the newest on the System power chart and find the cursor
    // among the painted quads.
    let mut harness = InputHarness::open_energy(cx);

    harness.driver.hover_previous_second();

    harness.driver.assert_energy_cursor_tracks_plot();
    harness.teardown();
}

#[gpui::test]
fn inspection_cursor_is_hidden_before_any_plot_hover(cx: &mut TestAppContext) {
    // Goal: a page that shows its newest second paints no inspection cursor until a hover.
    // Method: open the Energy page and look for the cursor before any input.
    let mut harness = InputHarness::open_energy(cx);

    assert!(!harness.driver.energy_cursor_is_visible());
    harness.teardown();
}

#[gpui::test]
fn resizing_the_window_retains_the_reading_beneath_a_stationary_pointer(cx: &mut TestAppContext) {
    // Goal: a resize that leaves the plot under a still pointer keeps showing the second under
    // it. Method: hover the second before the newest, whose System power is 90 W, make the
    // window taller without moving the pointer, then read the cursor and the readings.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.resize_window(1536.0, 2400.0);
    harness.driver.hover_previous_second();
    assert!(harness.driver.reading_is_visible("90 W"));
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(gpui::px(1536.0), gpui::px(2500.0)), pointer);

    assert!(
        harness
            .driver
            .plot_bounds("live-energy-plot")
            .contains(&pointer)
    );
    assert_eq!(harness.driver.pointer_position(), pointer);
    assert!(harness.driver.cursor_is_visible("live-energy-plot"));
    assert!(harness.driver.reading_is_visible("90 W"));
    assert!(!harness.driver.reading_is_visible("8 W"));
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
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.resize_window(1536.0, 2400.0);
    harness.driver.hover_previous_second();
    assert!(harness.driver.reading_is_visible("90 W"));
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(gpui::px(1736.0), gpui::px(2400.0)), pointer);

    let plot = harness.driver.plot_bounds("live-energy-plot");
    let offset = ((pointer.x - plot.left()) / plot.size.width * 900.0).floor();
    let under = OPENED_SECOND - 900 + offset.to_u64().unwrap();
    assert!(plot.contains(&pointer));
    assert!(under < OPENED_SECOND - 3);
    assert_eq!(harness.driver.shown_second(), Some(under));
    assert!(harness.driver.cursor_is_visible("live-energy-plot"));
    assert!(!harness.driver.reading_is_visible("90 W"));
    harness.teardown();
}

#[gpui::test]
fn shrinking_the_viewport_beyond_the_pointer_ends_the_hover(cx: &mut TestAppContext) {
    // Goal: a resize that leaves a still pointer outside the window's view ends its hover.
    // Method: hover the SoC temperature chart, shorten the window until the pointer lies below
    // it, then look for the cursor.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.resize_window(1536.0, 2400.0);
    harness
        .driver
        .hover_previous_second_on("live-soc-temperature-plot");
    assert!(
        harness
            .driver
            .cursor_is_visible("live-soc-temperature-plot")
    );
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(gpui::px(1536.0), gpui::px(300.0)), pointer);

    assert!(pointer.y > gpui::px(300.0));
    assert_eq!(harness.driver.pointer_position(), pointer);
    assert!(
        !harness
            .driver
            .cursor_is_visible("live-soc-temperature-plot")
    );
    harness.teardown();
}

#[gpui::test]
fn chart_accessibility_metadata_matches_the_hovered_reading_and_gap(cx: &mut TestAppContext) {
    // Goal: the chart's reading for assistive technology names the hovered second and its
    // reading, Unavailable at a second the recording missed, and the newest second once the
    // pointer leaves. Method: hover the second before the newest, then a second before the
    // recording's first, then leave for the sidebar, reading the chart after each.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.hover_previous_second_on("live-energy-plot");
    assert!(harness.driver.reading_is_visible("90 W"));

    let (second, reading) = harness.driver.chart_accessibility_reading("live-energy");
    assert_eq!(second, Some(OPENED_SECOND - 2));
    assert!(reading.contains(&format!("Unix second {}", OPENED_SECOND - 2)));
    assert!(reading.ends_with("90 W"));

    let gap = harness
        .driver
        .second_position("live-energy-plot", 895.5 / 900.0);
    harness.driver.hover_position(gap);
    let (second, reading) = harness.driver.chart_accessibility_reading("live-energy");
    assert_eq!(second, Some(OPENED_SECOND - 5));
    assert!(reading.ends_with("Unavailable"));
    harness
        .driver
        .leave_plot("live-energy-plot", PlotExit::Sidebar);
    let (second, reading) = harness.driver.chart_accessibility_reading("live-energy");
    assert_eq!(second, Some(OPENED_SECOND - 1));
    assert!(reading.ends_with("8 W"));
    harness.teardown();
}

#[gpui::test]
fn moving_directly_from_the_first_plot_keeps_both_cursors_synchronized(cx: &mut TestAppContext) {
    // Goal: one move from a plot onto its neighbour shows the second under the pointer on both
    // charts. Method: hover the newest second on System power, then the second before it on GPU
    // power in one move, and read the readings and both cursors.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.hover_selected_second_on("live-energy-plot");
    assert!(harness.driver.reading_is_visible("8 W"));

    harness
        .driver
        .hover_previous_second_on("live-gpu-power-plot");

    assert!(harness.driver.reading_is_visible("90 W"));
    assert!(harness.driver.reading_is_visible("60 °C"));
    harness.driver.assert_cursors_track_previous_second();
    harness.teardown();
}

#[gpui::test]
fn moving_directly_from_the_second_plot_keeps_both_cursors_synchronized(cx: &mut TestAppContext) {
    // Goal: the same as the move from the first plot, the other way, since GPUI calls the two
    // plots' listeners in the other order. Method: hover the newest second on GPU power, then
    // the second before it on System power in one move, and read the readings and both cursors.
    let mut harness = InputHarness::open_energy(cx);
    harness
        .driver
        .hover_selected_second_on("live-gpu-power-plot");
    assert!(harness.driver.reading_is_visible("8 W"));

    harness.driver.hover_previous_second_on("live-energy-plot");

    assert!(harness.driver.reading_is_visible("90 W"));
    assert!(harness.driver.reading_is_visible("60 °C"));
    harness.driver.assert_cursors_track_previous_second();
    harness.teardown();
}

#[gpui::test]
fn scrolling_a_plot_away_from_a_stationary_pointer_hides_both_cursors(cx: &mut TestAppContext) {
    // Goal: a wheel that moves the plot from under a still pointer ends the hover, though the
    // pointer stays over the chart around the plot. Method: hover the top row of System power's
    // plot, scroll it two points down, then read where the plot lies and look for both cursors.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.make_scrollable(850.0);
    let page = harness.driver.plot_bounds("live-energy-plot").center();
    harness.driver.scroll_at(page, -10.0);
    let plot = harness.driver.plot_bounds("live-energy-plot");
    let pointer = gpui::point(plot.center().x, plot.top() + gpui::px(1.0));
    harness.driver.hover_position(pointer);
    harness.driver.assert_cursors_visible();

    harness.driver.scroll_at(pointer, 2.0);

    let moved = harness.driver.plot_bounds("live-energy-plot");
    assert_eq!(moved.top(), plot.top() + gpui::px(2.0));
    assert!(!moved.contains(&pointer));
    assert!(
        harness
            .driver
            .chart_bounds("live-energy-plot")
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
            // Goal: the pointer leaving System power's plot by any way out of it ends the hover
            // on both charts, though some ways stay inside the chart around the plot.
            // Method: hover the second before the newest, see both cursors, leave the plot that
            // way, then look for both cursors.
            let mut harness = InputHarness::open_energy(cx);
            harness.driver.hover_previous_second();
            harness.driver.assert_cursors_visible();

            harness.driver.leave_plot("live-energy-plot", PlotExit::$exit);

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
    moving_onto_the_legend_hides_both_inspection_cursors, Legend;
    moving_onto_the_sidebar_hides_both_inspection_cursors, Sidebar;
}

#[gpui::test]
fn leaving_the_second_plot_restores_the_newest_readings_and_hides_both_cursors(
    cx: &mut TestAppContext,
) {
    // Goal: leaving the plot a move reached ends the hover on both charts and shows the newest
    // second's readings again. Method: hover the newest second on System power, then the second
    // before it on GPU power, leave GPU power's plot downwards, and read the cursors and the
    // readings.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.hover_selected_second_on("live-energy-plot");
    harness
        .driver
        .hover_previous_second_on("live-gpu-power-plot");
    assert!(harness.driver.reading_is_visible("90 W"));
    assert!(harness.driver.reading_is_visible("60 °C"));

    harness
        .driver
        .leave_plot("live-gpu-power-plot", PlotExit::Bottom);

    harness.driver.assert_cursors_hidden();
    assert!(harness.driver.reading_is_visible("8 W"));
    assert!(harness.driver.reading_is_visible("40 °C"));
    harness.teardown();
}

#[gpui::test]
fn scrolling_the_plot_back_under_the_pointer_restores_synchronized_hover(cx: &mut TestAppContext) {
    // Goal: a wheel that brings the plot back under a still pointer starts its hover again with
    // no other pointer event. Method: hover the bottom row of System power's plot at the second
    // before the newest, scroll the plot away and back, and read the cursors and the readings.
    let mut harness = InputHarness::open_energy(cx);
    // The Energy page is taller than a 1400-point window, which still shows its temperature
    // chart under the room its App chart holds for ten Apps.
    harness.driver.make_scrollable(1400.0);
    let plot = harness.driver.plot_bounds("live-energy-plot");
    let previous = harness.driver.previous_second_position();
    let pointer = gpui::point(previous.x, plot.bottom() - gpui::px(1.0));
    harness.driver.hover_position(pointer);
    harness.driver.scroll_at(pointer, -2.0);
    harness.driver.assert_cursors_hidden();
    assert!(harness.driver.reading_is_visible("8 W"));

    harness.driver.scroll_at(pointer, 2.0);

    assert_eq!(harness.driver.pointer_position(), pointer);
    assert_eq!(harness.driver.plot_bounds("live-energy-plot"), plot);
    harness.driver.assert_cursors_visible();
    assert!(harness.driver.reading_is_visible("90 W"));
    assert!(harness.driver.reading_is_visible("60 °C"));
    harness.teardown();
}

#[gpui::test]
fn clicking_a_chart_holds_the_reading_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: a click holds the reading the pointer shows, which is the later run's where two runs
    // read the clicked second, and the page goes on showing it once the pointer leaves. Method:
    // append a second run that read the second before the newest at 95 W, click that second on
    // System power, leave for the sidebar, then read the held second and the readings.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_readings(&opened, [1; 16], OPENED_SECOND - 3, &ENERGY_SECONDS);
    append_readings(
        &opened,
        [2; 16],
        OPENED_SECOND - 2,
        &[&[("power_watts", 0, 95.0), ("soc_celsius", 0, 65.0)]],
    );
    let mut harness = InputHarness::open_over(cx, "energy", recording);
    harness.driver.hover_previous_second();
    assert!(harness.driver.reading_is_visible("95 W"));

    harness.driver.pin_previous_second();
    harness
        .driver
        .leave_plot("live-energy-plot", PlotExit::Sidebar);

    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 2));
    assert!(harness.driver.reading_is_visible("95 W"));
    assert!(harness.driver.reading_is_visible("65 °C"));
    harness.teardown();
}

#[gpui::test]
fn hovering_while_a_second_is_pinned_shows_the_hovered_reading(cx: &mut TestAppContext) {
    // Goal: a hover shows its second across the page while a second is held, as it does live.
    // Method: hold the second before the newest, whose SoC reads 60 °C, hover the newest, whose
    // SoC reads 40 °C, on another chart, and read which readings the page shows.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.pin_previous_second();

    harness
        .driver
        .hover_selected_second_on("live-gpu-power-plot");

    assert!(harness.driver.reading_is_visible("40 °C"));
    assert!(!harness.driver.reading_is_visible("60 °C"));
    harness.teardown();
}

#[gpui::test]
fn a_pinned_second_keeps_its_band_on_every_chart(cx: &mut TestAppContext) {
    // Goal: every chart keeps the band a click draws over the held second, through a hover of
    // another. Method: hold the second before the newest, hover the newest, and find each
    // chart's band across the 899th of the 900 seconds the plot spans.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.pin_previous_second();

    harness
        .driver
        .hover_selected_second_on("live-gpu-power-plot");
    harness.driver.render_pending();

    harness
        .driver
        .assert_band_covers_previous_second("chart-band:live-energy", "live-energy-plot");
    harness
        .driver
        .assert_band_covers_previous_second("chart-band:live-gpu-power", "live-gpu-power-plot");
    harness.teardown();
}

#[gpui::test]
fn a_pinned_second_draws_its_cursor_on_every_chart(cx: &mut TestAppContext) {
    // Goal: every chart marks the held second, with no pointer over any of them.
    // Method: hold the second before the newest, move the pointer onto the sidebar, and find
    // the cursor each chart paints.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.pin_previous_second();

    harness
        .driver
        .leave_plot("live-energy-plot", PlotExit::Sidebar);
    harness.driver.render_pending();

    harness.driver.assert_cursors_track_previous_second();
    harness.teardown();
}

#[gpui::test]
fn going_to_the_latest_reading_ends_the_pin(cx: &mut TestAppContext) {
    // Goal: the latest reading lets go of a held second, and a hover then shows the hovered
    // second across the page again. Method: hold the second before the newest, go to the latest
    // reading, hover that second, and read the held second and the readings.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.pin_previous_second();
    harness.driver.pause();
    harness
        .driver
        .leave_plot("live-energy-plot", PlotExit::Sidebar);

    harness.driver.hover_previous_second();

    assert_eq!(harness.driver.pinned_second(), None);
    assert!(harness.driver.reading_is_visible("60 °C"));
    assert!(!harness.driver.reading_is_visible("40 °C"));
    harness.teardown();
}

#[gpui::test]
fn resetting_the_range_ends_the_pin(cx: &mut TestAppContext) {
    // Goal: the range's reset lets go of a held second, and a hover then shows the hovered
    // second again. Method: hold the second before the newest, reset the range, hover that
    // second, and read the held second and the readings.
    let mut harness = InputHarness::open_energy(cx);
    harness.driver.pin_previous_second();
    harness.driver.follow_latest();
    harness
        .driver
        .leave_plot("live-energy-plot", PlotExit::Sidebar);

    harness.driver.hover_previous_second();

    assert_eq!(harness.driver.pinned_second(), None);
    assert!(harness.driver.reading_is_visible("60 °C"));
    assert!(!harness.driver.reading_is_visible("40 °C"));
    harness.teardown();
}

#[gpui::test]
fn a_drag_that_zooms_pins_nothing(cx: &mut TestAppContext) {
    // Goal: only a click holds a second, so a drag that zooms holds none.
    // Method: drag across half of System power's plot and read the held second.
    let mut harness = InputHarness::open_energy(cx);

    harness.driver.drag_across("live-energy-plot", 0.25, 0.75);

    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_drag_too_short_to_zoom_pins_nothing(cx: &mut TestAppContext) {
    // Goal: a drag across a chart zoomed to five seconds is no click, though it spans too few
    // seconds to zoom further. Method: show the five seconds that end at the newest, drag across
    // the middle two fifths of System power's plot, and read the window and the held second.
    let mut harness = InputHarness::open_energy(cx);
    harness
        .driver
        .show_range(crate::time_range::Range::Between {
            first: OPENED_SECOND - 5,
            last: OPENED_SECOND - 1,
        });
    let view = harness.driver.view_window();

    harness.driver.drag_across("live-energy-plot", 0.3, 0.7);

    assert_eq!(harness.driver.view_window(), view);
    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn an_arrow_step_shows_the_adjacent_second(cx: &mut TestAppContext) {
    // Goal: an arrow step on a focused chart shows the second before the one the page shows, as
    // a hover of it does, and holds no second. Method: step left on the Energy page from the
    // newest second, then read the second the chart shows, the held second and the charts'
    // focus.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.focus_chart();

    harness.driver.press("left");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));
    assert_eq!(harness.driver.requested_second(), None);
    assert!(harness.driver.inspection_has_focus());
    harness.teardown();
}

#[gpui::test]
fn steps_from_a_held_second_walk_back_from_it_and_keep_the_hold(cx: &mut TestAppContext) {
    // Goal: steps on a page that holds a second move from the held second, not from the newest
    // one, and then from the second each shows, and let go of nothing. Method: click the second
    // before the newest on the Energy page's chart, step left twice, then read the second the
    // chart shows and the held second.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.pin_previous_second();
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.press("left");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 4));
    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 2));
    harness.teardown();
}

#[gpui::test]
fn a_step_stops_at_the_edge_of_the_charts_window(cx: &mut TestAppContext) {
    // Goal: a step never shows a second the charts do not draw, as a hover cannot reach one.
    // Method: step left from the newest second, which the Energy page's charts end at, and
    // right twice, then read the second the chart shows.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.focus_chart();
    harness.driver.press("left");
    harness.driver.press("right");

    harness.driver.press("right");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}

#[gpui::test]
fn a_second_arrow_step_moves_from_the_second_the_first_showed(cx: &mut TestAppContext) {
    // Goal: arrow steps walk from the second shown, not from the newest second. Method: step
    // left twice and right once, which reaches the second before the newest from the second
    // shown and would reach the second after the newest from the newest.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.focus_chart();
    harness.driver.press("left");
    harness.driver.press("left");

    harness.driver.press("right");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));
    harness.teardown();
}

#[gpui::test]
fn enter_holds_the_second_an_arrow_step_showed(cx: &mut TestAppContext) {
    // Goal: Enter holds the stepped second as a click does, so the keyboard reaches a hold too,
    // and the page goes on showing it with the charts' focus kept. Method: step left from the
    // newest second, press Enter, then read the held second, the second the chart shows and
    // the charts' focus.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.press("enter");

    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 2));
    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));
    assert!(harness.driver.inspection_has_focus());
    harness.teardown();
}

#[gpui::test]
fn moving_focus_off_the_charts_returns_an_arrow_step_to_the_newest_second(cx: &mut TestAppContext) {
    // Goal: a step lasts while the charts hold focus, as a keyboard inspection of the CPU
    // history does, so the page does not stay on a second nobody is inspecting.
    // Method: step left from the newest second, move focus to the next control with Tab, then
    // read the second the chart shows.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.activate_window();
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.dispatch_tab();

    assert!(!harness.driver.inspection_has_focus());
    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}

#[gpui::test]
fn escape_returns_an_arrow_step_to_the_newest_second(cx: &mut TestAppContext) {
    // Goal: Escape leaves the stepped second and shows the newest second again, holding none.
    // Method: step left from the newest second, press Escape, then read the second the chart
    // shows and the held second.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.focus_chart();
    harness.driver.press("left");

    harness.driver.press("escape");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 1));
    assert_eq!(harness.driver.pinned_second(), None);
    harness.teardown();
}

#[gpui::test]
fn installed_open_action_requests_one_recording_directory(cx: &mut TestAppContext) {
    // Goal: the Open Recording menu action asks for one directory, and a cancel leaves the
    // window on the recording it shows. Method: dispatch the installed action, cancel the
    // prompt, then read the recording the window draws from.
    let mut harness = InputHarness::open_energy(cx);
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
    let mut harness = InputHarness::open_energy(cx);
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
    let mut harness = InputHarness::open_energy(cx);
    assert!(!harness.driver.a_control_has_focus());

    harness.driver.dispatch_tab();

    assert!(harness.driver.a_control_has_focus());
    harness.teardown();
}

struct InputHarness {
    driver: InputDriver,
}

impl InputHarness {
    /// Opens the window on the Energy page over run 1's `ENERGY_SECONDS`.
    fn open_energy(cx: &mut TestAppContext) -> Self {
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 3,
            &ENERGY_SECONDS,
        );

        Self::open_over(cx, "energy", recording)
    }

    fn setup(cx: &mut TestAppContext) -> Self {
        Self::setup_route(cx, "energy")
    }

    /// Opens the window on `route` through the in-memory store with the accepted reading shown,
    /// for the tests not yet moved to the files.
    fn setup_store_route(cx: &mut TestAppContext, route: &str) -> Self {
        let mut harness = Self::open_route(cx, route);
        harness.driver.seed_accepted_selection();
        harness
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
    /// the test runs moves its range.
    fn open_over(cx: &mut TestAppContext, route: &str, recording: PathBuf) -> Self {
        let clock_second = Rc::new(Cell::new(OPENED_SECOND));
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                let route = route.into();
                let worker = Worker::live_unstarted();
                let second = Rc::clone(&clock_second);
                let clock = Box::new(move || UNIX_EPOCH + Duration::from_secs(second.get()));
                crate::native_workflows::create_dashboard_from_files(
                    worker, route, None, recording, clock, cx,
                )
            })
            .unwrap()
        });
        let view = window.root(cx).unwrap();
        let mut context = VisualTestContext::from_window(window.into(), cx);
        view.update(&mut context, LiveDashboard::tick);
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

    /// Opens the window on `route` with the page's first reading still to come.
    fn open_route(cx: &mut TestAppContext, route: &str) -> Self {
        let root =
            scratch::directory().join(format!("flightdeck-input-contract-{}", std::process::id()));
        Self::open_route_through(cx, route, Worker::start(root).unwrap())
    }

    /// Opens the window on `route`, reading through `worker`.
    fn open_route_through(cx: &mut TestAppContext, route: &str, worker: Worker) -> Self {
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                crate::native_workflows::create_dashboard(worker, route.into(), None, cx)
            })
            .unwrap()
        });
        let view = window.root(cx).unwrap();
        let context = VisualTestContext::from_window(window.into(), cx);
        Self {
            driver: InputDriver {
                view,
                context,
                clock_second: Rc::new(Cell::new(OPENED_SECOND)),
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

pub(crate) fn close_dashboard_window(
    context: &mut VisualTestContext,
    view: &Entity<LiveDashboard>,
) {
    // A test that failed inside an update leaves its window taken, so updating it here would
    // panic again during the unwind, which aborts every test still to run.
    if std::thread::panicking() {
        return;
    }
    context.update(|window, cx| {
        view.update(cx, |dashboard, _| dashboard.worker.stop());
        window.remove_window();
    });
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
    Legend,
    Sidebar,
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
            // TestPlatform reports pointer zero on resize; restore its saved coordinate
            // without a MouseMove, in the same input batch before layout is rendered.
            window.dispatch_event(
                gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                    position: pointer,
                    delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(0.0))),
                    modifiers: Modifiers::none(),
                    touch_phase: gpui::TouchPhase::Moved,
                }),
                cx,
            );
        });
        self.context.run_until_parked();
    }

    fn seed_accepted_selection(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            let snapshot = accepted_snapshot(dashboard.generation);
            dashboard.request.second = Some(1000);
            dashboard.request.identity = Some(snapshot.selection["selected"].clone());
            assert!(dashboard.take_update(Update::Ready(snapshot)));
            assert!(dashboard.error.is_none(), "{:?}", dashboard.error);
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Pauses a page that follows the recording, or returns a paused one to the latest reading.
    fn pause(&mut self) {
        self.view.update(&mut self.context, LiveDashboard::pause);
        self.context.run_until_parked();
    }

    fn focus_chart(&mut self) {
        // Right mouse focus leaves the accepted second intact; left clicks request a selection.
        let bounds = self.context.debug_bounds("live-energy-plot").unwrap();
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
        self.second_position("live-energy-plot", 898.5 / 900.0)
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
            PlotExit::Legend => gpui::point(plot.center().x, bounds.bottom() + gpui::px(40.0)),
            PlotExit::Sidebar => gpui::point(gpui::px(20.0), plot.center().y),
        };
        self.hover_position(position);
    }

    fn energy_cursor_is_visible(&mut self) -> bool {
        self.cursor_is_visible("live-energy-plot")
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

    fn assert_energy_cursor_tracks_plot(&mut self) {
        self.assert_cursor_tracks_previous_second("live-energy-plot");
    }

    fn assert_cursors_track_previous_second(&mut self) {
        self.assert_cursor_tracks_previous_second("live-energy-plot");
        self.assert_cursor_tracks_previous_second("live-gpu-power-plot");
    }

    fn assert_cursors_visible(&mut self) {
        assert!(self.cursor_is_visible("live-energy-plot"));
        assert!(self.cursor_is_visible("live-gpu-power-plot"));
    }

    fn assert_cursors_hidden(&mut self) {
        assert!(!self.cursor_is_visible("live-energy-plot"));
        assert!(!self.cursor_is_visible("live-gpu-power-plot"));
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

    /// Hovers 999 on the energy chart and clicks it, as a person pins a second.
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

    fn requested_publication(&self) -> Option<u64> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.request.identity.as_ref()?["publication"].as_u64()
        })
    }

    /// Makes the window the active one, since GPUI tells a view its focus moved only in an
    /// active window.
    fn activate_window(&mut self) {
        self.context.update(|window, _| window.activate_window());
        self.context.run_until_parked();
    }

    /// The second the energy chart reads out, which is the second the page shows.
    fn shown_second(&self) -> Option<u64> {
        self.chart_accessibility_reading("live-energy").0
    }

    /// Goes back to following the newest second, as the range's reset does.
    fn follow_latest(&mut self) {
        self.view
            .update(&mut self.context, LiveDashboard::reset_range);
    }

    fn page_error(&self) -> Option<String> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.error.clone())
    }

    fn accepted_second(&self) -> Option<u64> {
        self.accepted_selection()?["second"].as_u64()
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

    fn accepted_selection(&self) -> Option<Value> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.selection.json())
        })
    }

    fn readings_are_hidden(&self) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            if dashboard.snapshot.is_some() {
                return false;
            }

            // A page still reading keeps its charts in place, each without a reading.
            dashboard.panels.iter().all(|panel| {
                panel
                    .lines
                    .iter()
                    .all(|line| line.values.iter().all(Option::is_none))
            })
        })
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

fn accepted_snapshot(generation: u64) -> Box<Snapshot> {
    let identity = json!({"run":"00000000000000010000000000000002",
        "boot":"00000000000000030000000000000004", "publication":2});
    let previous = json!({"run":identity["run"],"boot":identity["boot"],
        "publication":1,"wall_ns":999_000_000_000_u64,
        "segment":0,"power_watts":8.0,"gpu_watts":2.0});
    let selected = json!({"run":identity["run"],"boot":identity["boot"],
        "publication":2,"wall_ns":1_000_000_000_000_u64,
        "segment":0,"power_watts":8.0,"gpu_watts":2.0});
    Box::new(Snapshot {
        generation,
        catalog: json!({"first_second":900,"last_second":1100}),
        selection: crate::live_source::Presentation::Legacy(viewer::Selection::from_json(
            json!({"second":1000,"context_last_second":1000,"selected":identity,
            "trends":[previous, selected]}),
        )),
        apps: None,
        detail: None,
        history: None,
        cpu_detail: None,
        cpu_history: None,
        resident_history: None,
        app_attribution_history: None,
        overview_app_histories: None,
        histories_pending: false,
        points_keeping: crate::live_source::PointsKeeping::Kept,
        app_chart_source: crate::live_source::AppChartSource::Reading,
        process_history: None,
        rankings: None,
        app_ranks: None,
        app_parts: None,
        read_ms: 0.0,
    })
}
