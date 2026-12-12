use std::sync::Arc;

use gpui::{Modifiers, MouseButton, TestAppContext};
use viewer::store::View;

use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness, OPENED_SECOND};
use crate::chart_axes::TimeWindow;
use crate::live_app_attribution_history::Metric;
use crate::live_projection::files_projection::tests::append_every_reading;
use crate::live_store_fixtures::reading_at;
use crate::live_store_page_fixtures::readings;
use crate::time_range::Range;

const PLOT: &str = "live-cpu-plot";

impl InputDriver {
    fn drag_plot(&mut self, from: f32, to: f32) {
        self.drag_across(PLOT, from, to);
    }

    /// Drags across the plot `selector` from the fraction `from` of its width to `to`.
    pub(super) fn drag_across(&mut self, selector: &'static str, from: f32, to: f32) {
        let start = self.second_position(selector, from);
        let end = self.second_position(selector, to);
        self.context
            .simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        self.context
            .simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        self.context
            .simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        self.context.run_until_parked();
    }

    fn drag_is_over(&self) -> bool {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.drag.is_none())
    }

    pub(super) fn show_range(&mut self, range: Range) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.set_range(range, cx);
        });
        self.context.run_until_parked();
    }

    /// Shows Overview drawn from the store's `view` over the worker's readings of 9,999 and
    /// 10,000, following the newest second.
    pub(super) fn show_store_view(&mut self, view: View) {
        let read = [reading_at(9_999, 0), reading_at(10_000, 0)];
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.accept(readings(&read));
            assert!(dashboard.error.is_none(), "{:?}", dashboard.error);
            assert!(dashboard.take_view(Arc::new(view)));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// The names of the lines Overview's CPU chart by App draws, in order, or none where it
    /// draws no such chart.
    pub(super) fn cpu_by_app_lines(&self) -> Option<Vec<String>> {
        self.view.read_with(&self.context, |dashboard, _| {
            let chart = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == Metric::Cpu.panel_id())?;
            Some(chart.lines.iter().map(|line| line.name.clone()).collect())
        })
    }

    pub(super) fn view_window(&self) -> Option<TimeWindow> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.view_window())
    }

    /// The seconds Overview's CPU chart spans, and how many of its points hold a reading.
    fn cpu_chart(&self) -> (Option<TimeWindow>, usize) {
        self.view.read_with(&self.context, |dashboard, _| {
            let cpu = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == "live-cpu")
                .expect("Overview's CPU chart");
            let read = cpu.lines[0].values.iter().flatten().count();
            (cpu.window, read)
        })
    }

    pub(super) fn click_control(&mut self, selector: &'static str) {
        let bounds = super::menu_control_bounds(&mut self.context, selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }
}

#[gpui::test]
fn dragging_across_a_chart_zooms_the_charts_to_that_stretch(cx: &mut TestAppContext) {
    // Goal: a drag selects a stretch of time and the charts show only that stretch, with every
    // reading in it drawn.
    // Method: record a run of three seconds inside the stretch a drag from a quarter to three
    // quarters of the plot covers, whose last two read a CPU rate, and a run of three seconds
    // after it, drag across the plot, then read the view, the chart's own window, how many of
    // its points hold a reading and whether the drag ended.
    let recording = InputHarness::recording();
    let opened = Recording::open(&recording).unwrap();
    append_every_reading(&opened, [1; 16], OPENED_SECOND - 500);
    append_every_reading(&opened, [2; 16], OPENED_SECOND - 3);
    let mut harness = InputHarness::open_over(cx, "overview", recording);

    harness.driver.drag_plot(0.25, 0.75);

    let stretch = TimeWindow {
        first: OPENED_SECOND - 675,
        span: 451,
    };
    assert_eq!(harness.driver.view_window(), Some(stretch));
    assert_eq!(harness.driver.cpu_chart(), (Some(stretch), 2));
    assert!(harness.driver.drag_is_over());
    harness.teardown();
}

#[gpui::test]
fn dragging_right_to_left_selects_the_same_stretch(cx: &mut TestAppContext) {
    // Goal: the direction of a drag does not change what it selects.
    // Method: drag from three quarters to a quarter of the plot and read the view.
    let mut harness = InputHarness::setup_route(cx, "overview");

    harness.driver.drag_plot(0.75, 0.25);

    assert_eq!(
        harness.driver.view_window(),
        Some(TimeWindow {
            first: OPENED_SECOND - 675,
            span: 451
        })
    );
    harness.teardown();
}

#[gpui::test]
fn a_click_or_a_tiny_drag_leaves_the_range_alone(cx: &mut TestAppContext) {
    // Goal: only a deliberate drag changes the range, so a stray click never zooms.
    // Method: press and release on one point, then drag across a few seconds, and read the view.
    let mut harness = InputHarness::setup_route(cx, "overview");
    let full = harness.driver.view_window();

    harness.driver.drag_plot(0.5, 0.5);
    harness.driver.drag_plot(0.5, 0.503);

    assert_eq!(harness.driver.view_window(), full);
    harness.teardown();
}

#[gpui::test]
fn the_reset_button_returns_to_the_latest_fifteen_minutes(cx: &mut TestAppContext) {
    // Goal: one press undoes a zoom and goes back to following the newest second.
    // Method: zoom with a drag, press the reset button, let three more seconds be recorded,
    // and read the view and the second the page shows.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.drag_plot(0.25, 0.75);

    harness.driver.click_control("time-reset");
    harness.driver.collect_three_later_seconds();

    assert_eq!(
        harness.driver.view_window(),
        Some(TimeWindow {
            first: OPENED_SECOND - 897,
            span: 900
        })
    );
    let shown = harness.driver.chart_accessibility_reading("live-cpu").0;
    assert_eq!(shown, Some(OPENED_SECOND + 2));
    harness.teardown();
}

#[gpui::test]
fn choosing_a_shorter_range_shows_the_last_minutes(cx: &mut TestAppContext) {
    // Goal: the range menu offers the last few minutes, ending at the newest second.
    // Method: open the menu, choose the last five minutes, and read the view.
    let mut harness = InputHarness::setup_route(cx, "overview");

    harness.driver.click_control("time-range-5m");

    assert_eq!(
        harness.driver.view_window(),
        Some(TimeWindow {
            first: OPENED_SECOND - 300,
            span: 300
        })
    );
    harness.teardown();
}

#[gpui::test]
fn choosing_thirty_minutes_or_an_hour_shows_that_stretch(cx: &mut TestAppContext) {
    // Goal: the longer ranges of the menu can be chosen.
    // Method: choose 30 minutes and then 60 minutes, and read the view after each.
    let mut harness = InputHarness::setup_route(cx, "overview");

    let mut windows = Vec::new();
    for selector in ["time-range-30m", "time-range-60m"] {
        harness.driver.click_control(selector);
        windows.push(harness.driver.view_window());
    }

    assert_eq!(
        windows,
        [
            Some(TimeWindow {
                first: OPENED_SECOND - 1_800,
                span: 1_800
            }),
            Some(TimeWindow {
                first: OPENED_SECOND - 3_600,
                span: 3_600
            }),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn a_range_past_the_hour_a_page_reaches_ticks_the_hour(cx: &mut TestAppContext) {
    // Goal: the menu ticks the choice of the seconds the charts show, so a range a minute past
    // the hour a page reaches back, as a range kept or named at launch can be, ticks the hour.
    // Method: show the last 61 minutes, open the menu, and find the tick among the choices.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.show_range(Range::Last(3660));

    let context = &mut harness.driver.context;
    let hour = super::menu_control_bounds(context, "time-range-60m");

    let tick = context.debug_bounds("time-range-ticked");
    assert!(tick.is_some_and(|tick| hour.contains(&tick.center())));
    harness.teardown();
}

#[gpui::test]
fn the_custom_stepper_goes_beyond_fifteen_minutes(cx: &mut TestAppContext) {
    // Goal: the stepper adds a minute to the default fifteen. Method: press plus once.
    let mut harness = InputHarness::setup_route(cx, "overview");

    harness.driver.click_control("time-custom-more");

    assert_eq!(
        harness.driver.view_window(),
        Some(TimeWindow {
            first: OPENED_SECOND - 960,
            span: 960
        })
    );
    harness.teardown();
}

#[gpui::test]
fn dragging_across_a_range_longer_than_fifteen_minutes_selects_inside_it(cx: &mut TestAppContext) {
    // Goal: drag-to-zoom works on the longer windows. Method: widen the range to 16 minutes,
    // drag from a quarter to three quarters of the plot, and read the stretch it holds.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.click_control("time-custom-more");

    harness.driver.drag_plot(0.25, 0.75);

    assert_eq!(
        harness.driver.view_window(),
        Some(TimeWindow {
            first: OPENED_SECOND - 720,
            span: 481
        })
    );
    harness.teardown();
}

/// The lines of Overview's CPU chart by App where it draws `apps` on lines of their own: the
/// rest of the Apps together, each of `apps`, and all the CPU time.
pub(super) fn cpu_by_app_lines_drawing(apps: &[&str]) -> Vec<String> {
    let mut lines = vec!["Other".to_string()];
    lines.extend(apps.iter().map(ToString::to_string));
    lines.push("All CPU".into());

    lines
}
