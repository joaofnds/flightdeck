//! A hover's readings over the recorded seconds, and how long the app takes to show them.

use gpui::{Modifiers, TestAppContext};
use recording_files::lifecycle::Recording;

use super::{
    InputDriver, InputHarness, LiveDashboard, OPENED_SECOND, append_every_reading, append_readings,
};
use crate::live_hover::timings::tests::TimedHover;

/// The bytes in a gibibyte.
const GIB: f64 = 1_073_741_824.0;

/// The Memory page's readings of a second: App memory 4 GiB, wired 2, compressed 3, cached 17
/// and free 4 GiB, at critical pressure.
const CRITICAL: [(&str, u32, f64); 7] = [
    ("memory_anonymous_bytes", 0, 5.0 * GIB),
    ("memory_purgeable_bytes", 0, GIB),
    ("memory_wired_bytes", 0, 2.0 * GIB),
    ("memory_compressed_bytes", 0, 3.0 * GIB),
    ("memory_file_backed_bytes", 0, 16.0 * GIB),
    ("memory_free_bytes", 0, 4.0 * GIB),
    ("memory_pressure", 0, 2.0),
];

/// The Memory page's readings of a second: App memory 8 GiB, wired 6, compressed 1, cached 11
/// and free 24 GiB, at normal pressure.
const NORMAL: [(&str, u32, f64); 7] = [
    ("memory_anonymous_bytes", 0, 9.0 * GIB),
    ("memory_purgeable_bytes", 0, GIB),
    ("memory_wired_bytes", 0, 6.0 * GIB),
    ("memory_compressed_bytes", 0, GIB),
    ("memory_file_backed_bytes", 0, 10.0 * GIB),
    ("memory_free_bytes", 0, 24.0 * GIB),
    ("memory_pressure", 0, 0.0),
];

#[gpui::test]
fn reduced_motion_updates_a_stationary_hover_without_a_slide(cx: &mut TestAppContext) {
    // Use the same motion preference as the fans. One tick moves the
    // timeline immediately, so the preview must also advance immediately.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let driver = &mut harness.driver;
    driver.view.update(&mut driver.context, |page, _| {
        page.hardware_state = std::rc::Rc::new(crate::hardware_motion::HardwareState::new(|| true));
    });
    driver.hover_previous_second_on("live-cpu-plot");

    driver.collect_later_readings(&[&[("soc_celsius", 0, 70.0)]]);

    assert_eq!(driver.page_shown_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}

#[gpui::test]
fn a_sliding_memory_line_marks_the_same_second_on_the_pressure_band(cx: &mut TestAppContext) {
    // The line is still moving while the band has taken the whole step.
    // The dashed cursor must mark critical pressure, one cell before normal.
    let mut harness = open_memory_over(cx, &[&CRITICAL, &NORMAL]);
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::minutes(1));
    let position = driver.second_position("live-memory-plot", 58.75 / 60.0);
    driver.hover_position(position);

    driver.collect_later_readings(&[&NORMAL]);

    assert!(driver.reading_is_visible("chart-caption:live-memory-pressure:Critical"));
    let band = driver.plot_bounds("live-memory-pressure-plot");
    driver.context.update(|window, _| {
        let scale = window.scale_factor();
        let bounds = band.scale(scale);
        let cursor = gpui::Background::from(crate::charts::alpha(crate::charts::TEXT, 0.7));
        let dash = window
            .painted_quads()
            .into_iter()
            .find(|quad| quad.background == cursor && quad.bounds.intersects(&bounds))
            .expect("A dashed cursor on the pressure band");
        let fraction = (dash.bounds.left() - bounds.left()).as_f32() / bounds.size.width.as_f32();
        assert!((57.0..58.0).contains(&(fraction * 60.0)), "{fraction}");
    });
    harness.teardown();
}

#[gpui::test]
fn entering_the_departing_edge_shows_the_oldest_available_second(cx: &mut TestAppContext) {
    // The last part of the outgoing second is still visible to the left
    // of the new axis. Move onto it immediately after the tick.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::minutes(1));
    driver.collect_later_readings(&[&[("soc_celsius", 0, 70.0)]]);
    let position = driver.second_position("live-cpu-plot", 0.25 / 60.0);

    driver.hover_position(position);

    assert_eq!(driver.page_shown_second(), Some(OPENED_SECOND - 59));
    assert!(driver.reading_is_visible("chart-tooltip:live-cpu"));
    harness.teardown();
}

#[gpui::test]
fn the_live_crosshair_stays_at_the_pointer_during_a_slide(cx: &mut TestAppContext) {
    // At one minute the width of a second exceeds the width of a cursor.
    // Check both the source and a sibling as the next second moves through.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::minutes(1));
    let fraction = 58.75 / 60.0;
    let position = driver.second_position("live-cpu-plot", fraction);
    driver.hover_position(position);
    driver.collect_later_readings(&[&[("soc_celsius", 0, 70.0)]]);

    for _ in 0..3 {
        driver
            .context
            .executor()
            .advance_clock(std::time::Duration::from_millis(200));
        driver.context.run_until_parked();
        driver.assert_cursor_tracks_fraction("live-cpu-plot", fraction);
        driver.assert_cursor_tracks_fraction("live-gpu-activity-plot", fraction);
    }
    harness.teardown();
}

#[gpui::test]
fn a_live_line_slides_under_a_stationary_pointer(cx: &mut TestAppContext) {
    // Hover halfway across a second. Its reading stays put until the next
    // second slides under the pointer, without another mouse move.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let driver = &mut harness.driver;
    driver.hover_previous_second_on("live-cpu-plot");
    driver.collect_later_readings(&[&[("soc_celsius", 0, 70.0)]]);

    #[cfg(feature = "automation")]
    driver.view.read_with(&driver.context, |page, cx| {
        assert!(page.plots.sliding_seconds(cx).contains_key("live-cpu"));
    });
    assert_eq!(driver.page_shown_second(), Some(OPENED_SECOND - 2));
    driver
        .context
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    driver.context.run_until_parked();

    assert_eq!(driver.page_shown_second(), Some(OPENED_SECOND - 1));
    assert!(driver.reading_is_visible("chart-tooltip:live-cpu"));
    harness.teardown();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_board_holds_still_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: a pointer left on a board costs one drawing a second. No layer can carry a chart
    // under the pointer's line, so the window would draw every step of fifteen charts itself.
    // Method: bring a second, which slides the charts in, then rest the pointer on one of them
    // and bring another.
    let mut harness = InputHarness::setup_route(cx, "everything");
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::minutes(1));
    let sliding = |driver: &InputDriver| {
        driver.view.read_with(&driver.context, |page, cx| {
            page.plots.sliding_seconds(cx).len()
        })
    };
    driver.collect_later_readings(&[&[("soc_celsius", 0, 70.0)]]);
    assert!(sliding(driver) > 0);

    let position = driver.second_position("board-cpu-plot", 0.5);
    driver.hover_position(position);
    assert_eq!(sliding(driver), 0);
    let recording = Recording::open(&driver.shown_recording()).unwrap();
    let next = driver.clock_second.get();
    append_readings(&recording, [3; 16], next, &[&[("soc_celsius", 0, 71.0)]]);
    driver.pass_seconds(1);

    assert_eq!(sliding(driver), 0);
    assert!(driver.reading_is_visible("chart-tooltip:board-cpu"));
    harness.teardown();
}

#[gpui::test]
fn an_opened_recording_still_written_moves_under_a_still_pointer(cx: &mut TestAppContext) {
    // Goal: the reading follows the line the pointer crosses in every recording whose charts
    // move, and not in that of the live Mac alone. Method: open another recording, rest the
    // pointer on a board's chart, and write seconds to that recording.
    let mut harness = InputHarness::setup_route(cx, "everything");
    let driver = &mut harness.driver;
    driver.show_range(crate::time_range::Range::minutes(1));
    let opened = InputHarness::recording();
    append_every_reading(
        &Recording::open(&opened).unwrap(),
        [4; 16],
        OPENED_SECOND - 3,
    );
    driver.view.update(&mut driver.context, |page, cx| {
        page.begin_recording(opened, cx).detach();
    });
    driver.context.run_until_parked();
    let position = driver.second_position("board-cpu-plot", 58.5 / 60.0);
    driver.hover_position(position);
    let before = driver.page_shown_second().unwrap();

    driver.collect_later_readings(&[&[("soc_celsius", 0, 70.0)], &[("soc_celsius", 0, 70.0)]]);

    assert_eq!(driver.page_shown_second(), Some(before + 2));
    assert!(driver.reading_is_visible("chart-tooltip:board-cpu"));
    harness.teardown();
}

#[gpui::test]
fn a_move_before_repaint_updates_the_overview_tooltip(cx: &mut TestAppContext) {
    // The move hits the displayed axis. After repaint, the tooltip must follow
    // the same pointer on the axis that advanced three seconds.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_window(1320.0, 3000.0);
    harness.driver.hover_previous_second_on("live-cpu-plot");
    let position = harness
        .driver
        .second_position("live-cpu-plot", 899.5 / 900.0);
    append_every_reading(
        &Recording::open(&harness.driver.shown_recording()).unwrap(),
        [2; 16],
        OPENED_SECOND,
    );
    harness.driver.clock_second.set(OPENED_SECOND + 3);

    harness
        .driver
        .move_before_repaint(position, LiveDashboard::files_chart_wake);

    assert!(harness.driver.reading_is_visible("chart-tooltip:live-cpu"));
    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND + 2));
    assert_eq!(
        harness.driver.hovers(),
        [
            TimedHover::complete("overview", OPENED_SECOND - 2),
            TimedHover::complete("overview", OPENED_SECOND - 1),
            TimedHover::complete("overview", OPENED_SECOND + 2),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn a_move_before_repaint_keeps_the_tooltip_when_the_oldest_second_rolls_off(
    cx: &mut TestAppContext,
) {
    // At the left edge the former second has left the plot. Move there as the axis
    // advances and look for the tooltip at the first second still on the plot.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.hover_previous_second_on("live-cpu-plot");
    let position = harness.driver.second_position("live-cpu-plot", 0.5 / 900.0);
    append_every_reading(
        &Recording::open(&harness.driver.shown_recording()).unwrap(),
        [2; 16],
        OPENED_SECOND,
    );
    harness.driver.clock_second.set(OPENED_SECOND + 3);

    harness
        .driver
        .move_before_repaint(position, LiveDashboard::files_chart_wake);

    assert!(harness.driver.reading_is_visible("chart-tooltip:live-cpu"));
    assert_eq!(
        harness.driver.page_shown_second(),
        Some(OPENED_SECOND + 3 - 900)
    );
    harness.teardown();
}

#[gpui::test]
fn a_move_before_repaint_cannot_cross_to_another_page_s_cpu_plot(cx: &mut TestAppContext) {
    // Both pages name their chart live-cpu. Deliver the Overview move after navigation
    // and check the CPU page never took it as a preview.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let position = harness
        .driver
        .second_position("live-cpu-plot", 898.5 / 900.0);

    harness.driver.move_before_repaint(position, |page, cx| {
        page.navigate("cpu", cx);
        page.files_chart_wake(cx);
    });

    assert!(harness.driver.hovers().is_empty());
    harness.teardown();
}

#[gpui::test]
fn a_memory_hover_reads_every_quantity_of_the_hovered_second(cx: &mut TestAppContext) {
    // Goal: a hover on the Memory page shows every captured memory quantity of the hovered
    // second in place of the newest second's. Method: open the Memory page over a second at
    // critical pressure and a newer one at normal pressure, hover the older, and read the
    // quantities.
    let mut harness = open_memory_over(cx, &[&CRITICAL, &NORMAL]);
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-free:24.0 GiB")
    );

    harness.driver.hover_previous_second_on("live-memory-plot");

    let quantities = [
        "overview-context:memory-app:4.0 GiB",
        "overview-context:memory-wired:2.0 GiB",
        "overview-context:memory-compressed:3.0 GiB",
        "overview-context:memory-cached:17.0 GiB",
        "overview-context:memory-free:4.0 GiB",
        "overview-context:memory-pressure:Critical",
    ]
    .map(|quantity| harness.driver.reading_is_visible(quantity));
    assert_eq!(quantities, [true; 6]);
    assert!(
        !harness
            .driver
            .reading_is_visible("overview-context:memory-free:24.0 GiB")
    );
    harness.teardown();
}

#[gpui::test]
fn a_quantity_the_hovered_second_lacks_reads_unavailable(cx: &mut TestAppContext) {
    // Goal: a quantity the hovered second did not read shows Unavailable, not the newest
    // second's, beside those it read. Method: open the Memory page over a second without its
    // free memory and a newer one with it, hover the older, and read free and wired memory.
    let without_free = &CRITICAL[..5];
    let pressure = &CRITICAL[6..];
    let older: Vec<_> = without_free.iter().chain(pressure).copied().collect();
    let mut harness = open_memory_over(cx, &[&older, &NORMAL]);

    harness.driver.hover_previous_second_on("live-memory-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-free:Unavailable")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-wired:2.0 GiB")
    );
    harness.teardown();
}

#[gpui::test]
fn a_missed_second_reads_no_memory_quantity(cx: &mut TestAppContext) {
    // Goal: a hover on a second the recording missed shows no quantity of a second beside it.
    // Method: open the Memory page over two seconds, hover the second before the older of them,
    // and read free memory and the pressure.
    let mut harness = open_memory_over(cx, &[&CRITICAL, &NORMAL]);

    let missed = harness
        .driver
        .second_position("live-memory-plot", 897.5 / 900.0);
    harness.driver.hover_position(missed);

    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-free:Unavailable")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-pressure:Unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn the_memory_pressure_chart_reads_the_later_run_and_unavailable_at_a_gap(cx: &mut TestAppContext) {
    // Goal: where two runs read one second, the pressure chart's caption and its reading for
    // assistive technology both give the later run's level, and a second the recording missed
    // reads Unavailable. Method: append run 1's normal pressure at the two seconds before the
    // window opens and run 2's critical pressure at the newer of them, open the Memory page,
    // read the chart, then hover the second before the older and read it again.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_readings(&opened, [1; 16], OPENED_SECOND - 2, &[&NORMAL, &NORMAL]);
    append_readings(&opened, [2; 16], OPENED_SECOND - 1, &[&CRITICAL]);
    let mut harness = open_memory(cx, recording);

    assert!(
        harness
            .driver
            .reading_is_visible("chart-caption:live-memory-pressure:Critical")
    );
    let (second, reading) = harness
        .driver
        .chart_accessibility_reading("live-memory-pressure");
    assert_eq!(second, Some(OPENED_SECOND - 1));
    assert!(reading.ends_with("Critical"), "{reading}");

    let missed = harness
        .driver
        .second_position("live-memory-plot", 897.5 / 900.0);
    harness.driver.hover_position(missed);
    let (second, reading) = harness
        .driver
        .chart_accessibility_reading("live-memory-pressure");
    assert_eq!(second, Some(OPENED_SECOND - 3));
    assert!(reading.ends_with("Unavailable"), "{reading}");
    harness.teardown();
}

#[gpui::test]
fn leaving_the_window_ends_the_hover_after_the_next_frame(cx: &mut TestAppContext) {
    // Goal: a pointer that leaves the window stops inspecting, though GPUI keeps its last
    // position. Method: hover the second before the newest, let the pointer leave the window,
    // draw a frame, and read the second the chart shows.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness.driver.hover_previous_second();
    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 2));

    harness.driver.leave_window("live-energy-plot");

    assert_eq!(harness.driver.shown_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_a_missed_second_is_timed_complete(cx: &mut TestAppContext) {
    // Goal: a hover on a second the recording missed is timed as complete once the page shows
    // the gap, though no reading arrives. Method: hover the fourth second before the window
    // opened, which the recording missed, and read the hover timings.
    let mut harness = InputHarness::setup_route(cx, "energy");
    let missed = harness
        .driver
        .second_position("live-energy-plot", 895.5 / 900.0);

    harness.driver.hover_position(missed);
    harness.driver.draw_next_frame();

    assert_eq!(
        harness.driver.hovers(),
        [TimedHover::complete("energy", OPENED_SECOND - 5)]
    );
    harness.teardown();
}

#[gpui::test]
fn a_hover_replaced_before_its_readings_is_reported_unfinished(cx: &mut TestAppContext) {
    // Goal: a hover the next move replaces before the files read its second stays in the report
    // as unfinished, where dropping it would hide a slow page. Method: move the pointer onto the
    // second before the newest and then onto the newest in one batch of input, as macOS can
    // deliver two moves before a frame, draw a frame and read the timings.
    let mut harness = InputHarness::setup_route(cx, "energy");
    let previous = harness.driver.previous_second_position();
    let newest = harness
        .driver
        .second_position("live-energy-plot", 899.5 / 900.0);

    harness.driver.move_in_one_batch(&[previous, newest]);

    assert_eq!(
        harness.driver.hovers(),
        [
            TimedHover::unfinished("energy", OPENED_SECOND - 2),
            TimedHover::complete("energy", OPENED_SECOND - 1),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn a_hover_the_pointer_leaves_before_its_readings_is_reported_unfinished(cx: &mut TestAppContext) {
    // Goal: a hover the pointer ends before the files read its second is reported as such.
    // Method: move the pointer onto the second before the newest and then onto the sidebar in
    // one batch of input, draw a frame and read the timings.
    let mut harness = InputHarness::setup_route(cx, "energy");
    let previous = harness.driver.previous_second_position();
    let sidebar = gpui::point(gpui::px(20.0), previous.y);

    harness.driver.move_in_one_batch(&[previous, sidebar]);

    assert_eq!(
        harness.driver.hovers(),
        [TimedHover::unfinished("energy", OPENED_SECOND - 2)]
    );
    harness.teardown();
}

/// Opens the Memory page over run 1's ticks of `seconds`, one a second ending the second before
/// the window opens.
fn open_memory_over(cx: &mut TestAppContext, seconds: &[&[(&str, u32, f64)]]) -> InputHarness {
    let recording = InputHarness::recording();
    let first = OPENED_SECOND - u64::try_from(seconds.len()).unwrap();
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        first,
        seconds,
    );

    open_memory(cx, recording)
}

/// Opens the Memory page over `recording`, tall enough to show its captured quantities.
fn open_memory(cx: &mut TestAppContext, recording: std::path::PathBuf) -> InputHarness {
    let mut harness = InputHarness::open_over(cx, "memory", recording);
    harness.driver.resize_window(1320.0, 3000.0);
    harness
}

impl InputDriver {
    /// Lets the pointer leave the window from the plot `selector`, as macOS reports it, and
    /// draws the next frame.
    fn leave_window(&mut self, selector: &'static str) {
        let bounds = self.chart_bounds(selector);
        self.context.simulate_event(gpui::MouseExitEvent {
            position: bounds.center(),
            pressed_button: None,
            modifiers: Modifiers::none(),
        });
        self.context.update(|window, _| window.refresh());
        self.context.run_until_parked();
    }

    pub(super) fn move_before_repaint(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        change: impl FnOnce(&mut LiveDashboard, &mut gpui::Context<LiveDashboard>),
    ) {
        self.context.update(|window, cx| {
            self.view.update(cx, change);
            dispatch_move(window, cx, position);
        });
        self.draw_next_frame();
    }

    /// Moves the pointer through `positions` in one batch of input, with no frame between the
    /// moves, then draws the next frame.
    fn move_in_one_batch(&mut self, positions: &[gpui::Point<gpui::Pixels>]) {
        self.context.update(|window, cx| {
            for &position in positions {
                dispatch_move(window, cx, position);
            }
        });
        self.draw_next_frame();
    }

    /// The hovers the control socket reports, oldest first.
    pub(super) fn hovers(&self) -> Vec<TimedHover> {
        self.view.read_with(&self.context, |dashboard, _| {
            TimedHover::latest(&dashboard.hover_timings)
        })
    }
}

pub(super) fn dispatch_move(
    window: &mut gpui::Window,
    cx: &mut gpui::App,
    position: gpui::Point<gpui::Pixels>,
) {
    window.dispatch_event(
        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Modifiers::none(),
        }),
        cx,
    );
}
