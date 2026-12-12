//! Holding a second of the live Mac with a click, which keeps every chart as it was drawn at
//! the click and shows the held second's readings until the user lets go.

use std::sync::Arc;

use collector::recording::identity_text;
use gpui::{Modifiers, MouseButton, TestAppContext, px};

use super::range::cpu_by_app_lines_drawing;
use super::{InputDriver, InputHarness, PlotExit};
use crate::chart_axes::TimeWindow;
use crate::live_hover::{Preview, Target};
use crate::live_source::{Snapshot, Update};
use crate::live_store_app_fixtures::{HOUR_NEWEST, apps_at, hour};
use crate::live_store_fixtures::{reading_at, view};
use crate::live_store_page_fixtures::{readings, summary_selection, texts};
use crate::live_views::summary;
use crate::time_range::Range;

/// The second the tests hold, 800 seconds before the newest, inside the newest fifteen minutes
/// but outside the newest seven and a half, so a window centred on it would move.
const HELD: u64 = HOUR_NEWEST - 800;
const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;
/// The first second of the stretch of the older tail that `recording_peaking_in_its_older_tail`
/// peaks in, and the reading the chart draws for that stretch.
const OLDER_STRETCH: u64 = HOUR_NEWEST - 2_000;
/// The second of the peak in that stretch, which the chart draws no point of.
const OLDER_PEAK: u64 = OLDER_STRETCH + 8;
/// The window of the newest fifteen minutes the page draws before the click.
const DRAWN: TimeWindow = TimeWindow {
    first: HOUR_NEWEST - 899,
    span: 900,
};

/// The worker's reply following the newest second of a recording whose older tail reads 10% CPU,
/// with a stretch at `OLDER_STRETCH` that reaches 95% at `OLDER_PEAK`. The reply's own readings
/// read 33%, which no read of the peak may show.
fn recording_peaking_in_its_older_tail() -> Box<Snapshot> {
    let run = identity_text(collector::ring::Identity([1, 2])).to_string();
    let boot = identity_text(collector::ring::Identity([3, 4])).to_string();
    // The older tail stops before the first full-detail second, as the session writes it.
    let mut older: Vec<serde_json::Value> = (OLDER_STRETCH - 1_500
        ..viewer::tail_limit_second(HOUR_NEWEST))
        .step_by(10)
        .map(|second| {
            serde_json::json!({"run": run, "boot": boot, "segment": 0, "publication": second,
                "wall_ns": second * NANOSECONDS_PER_SECOND, "cpu_percent": 10.0})
        })
        .collect();
    older[150]["reach"] = serde_json::json!({
        "leaves": {"cpu_percent": [10.0, 95.0, 1]},
        "places": [
            [run, boot, OLDER_STRETCH, OLDER_STRETCH * NANOSECONDS_PER_SECOND],
            [run, boot, OLDER_PEAK, OLDER_PEAK * NANOSECONDS_PER_SECOND],
        ],
    });
    let mut reply = readings(&[reading_at(HOUR_NEWEST - 1, 0), reading_at(HOUR_NEWEST, 0)]);
    let selection = reply.selection.legacy_mut().unwrap();
    selection["earlier_stride_seconds"] = serde_json::json!(10);
    selection["earlier_trends"] = serde_json::json!(older);
    selection["summary"] = selection["selected"].clone();
    selection["summary"]["cpu_percent"] = serde_json::json!(33.0);
    selection.trends_edit(|points| {
        for trend in points.as_array_mut().unwrap() {
            trend["cpu_percent"] = serde_json::json!(33.0);
        }
    });

    reply
}

#[gpui::test]
fn leaving_the_chart_after_a_click_shows_the_held_second(cx: &mut TestAppContext) {
    // Goal: the page shows the held second once the pointer leaves the chart, with the value
    // the chart read under the pointer, rather than the newest second it showed before the
    // click. Method: click 800 seconds before the newest on the CPU page's chart by App, whose
    // value there differs from its newest, move the pointer off it, then the second the CPU
    // chart reads and what the chart by App reads.
    let mut harness = InputHarness::open_route(cx, "cpu");
    harness.driver.show_hour_at_fifteen_minutes();
    let newest = harness.driver.cpu_apps_value();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    let hovered = harness.driver.cpu_apps_value();
    assert_ne!(hovered, newest);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);

    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Top);
    harness.driver.context.run_until_parked();

    assert_eq!(harness.driver.cpu_shown_second(), Some(HELD));
    assert_eq!(harness.driver.cpu_apps_value(), hovered);
    harness.teardown();
}

#[gpui::test]
fn the_end_of_a_hover_while_a_second_is_held_shows_the_held_second_without_reading(
    cx: &mut TestAppContext,
) {
    // Goal: a hover of another second while the page holds one shows the held second again
    // when it ends, and asks the reader for nothing to show it. Method: click 800 seconds before
    // the newest on the CPU page's chart by App and answer the read of it, hover 700 seconds
    // before the newest and let it read its second, leave the chart, then the second the CPU
    // chart reads and the commands the reader was sent.
    let mut harness = InputHarness::open_route(cx, "cpu");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);
    harness.driver.answer_held_read();
    harness
        .driver
        .hover_second_on("live-cpu-apps-plot", HELD + 100);
    harness.driver.tick_hover();
    assert_eq!(harness.driver.hover_reads(), 1);
    let commands = harness.driver.reader_commands();

    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Top);
    harness.driver.context.run_until_parked();

    assert_eq!(harness.driver.cpu_shown_second(), Some(HELD));
    assert_eq!(harness.driver.reader_commands(), commands);
    harness.teardown();
}

#[gpui::test]
fn leaving_overviews_chart_after_a_click_shows_the_held_second_on_the_readouts(
    cx: &mut TestAppContext,
) {
    // Goal: Overview's readouts, which the store's View draws, show the held second once the
    // pointer leaves the chart, rather than the View's newest second. Method: click 800 seconds
    // before the newest on Overview's CPU chart by App, move the pointer off it, then the text of
    // each summary readout against those of the held second's readings, the second the top Apps
    // read, and the second the CPU chart reads.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);

    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Top);
    harness.driver.context.run_until_parked();

    let expected = summary::cards(
        "overview",
        &crate::live_store_fixtures::selection_of_json(&summary_selection(&reading_at(HELD, 0))),
    );
    assert_eq!(harness.driver.readout_texts(), texts(&expected));
    assert_eq!(harness.driver.ranked_second(), HELD);
    assert_eq!(harness.driver.cpu_shown_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_click_on_a_state_cell_holds_the_reading_that_reached_its_state(cx: &mut TestAppContext) {
    // Goal: a stretch's cells show the worst state of its ten seconds, so a click holds the reading
    // that read it and the page does not read Normal under a Critical cell.
    // Method: the Memory page over the last hour, a stretch that read Critical at its peak, and a
    // click on one of its cells.
    let mut harness = InputHarness::open_recorded_route(cx, "memory");
    let mut reply = recording_peaking_in_its_older_tail();
    let older = &mut reply.selection.legacy_mut().unwrap()["earlier_trends"][150];
    older["pressure"] = serde_json::json!(0);
    older["reach"]["leaves"] = serde_json::json!({"pressure": [0.0, 2.0, 1]});
    harness.driver.show_reply_at_the_hour(reply);
    let position = harness
        .driver
        .held_second_position("live-memory-pressure-plot", OLDER_STRETCH + 4);
    harness.driver.hover_position(position);
    harness.driver.context.run_until_parked();

    harness
        .driver
        .context
        .simulate_click(position, Modifiers::none());
    harness.driver.context.run_until_parked();

    let identity = harness.driver.requested_identity().unwrap();
    assert_eq!(harness.driver.reader_asked_second(), Some(OLDER_PEAK));
    assert_eq!(identity["publication"], serde_json::json!(OLDER_PEAK));
    harness.teardown();
}

#[gpui::test]
fn a_hover_where_a_peak_was_read_shows_the_second_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: nothing on a plot stands for a peak, so no unseen target takes a hover from the second
    // under the pointer.
    // Method: the CPU page over the last hour, a hover eight points before a stretch's peak, then
    // the second the chart reads out, the reading of the older tail's ten seconds that holds the
    // second under the pointer.
    let mut harness = InputHarness::open_recorded_route(cx, "cpu");
    harness
        .driver
        .show_reply_at_the_hour(recording_peaking_in_its_older_tail());
    let position = harness
        .driver
        .position_beside_second("live-cpu-plot", OLDER_PEAK);
    let under_the_pointer = harness.driver.second_at_plot_x("live-cpu-plot", position.x);
    assert_ne!(under_the_pointer, Some(OLDER_PEAK));

    harness.driver.hover_position(position);
    harness.driver.context.run_until_parked();

    let (shown, _) = harness.driver.chart_accessibility_reading("live-cpu");
    assert_eq!(
        shown,
        under_the_pointer.map(|second| second - second % viewer::EARLIER_STRIDE_SECONDS)
    );
    harness.teardown();
}

#[gpui::test]
fn a_step_past_the_first_second_of_a_held_window_on_overview_stays_at_that_second(
    cx: &mut TestAppContext,
) {
    // Goal: a keyboard step while a second is held stops at the first second of the window the
    // charts were drawn in, since the page holds no readings of the seconds before it that the
    // charts show. Method: click the second after the first of Overview's window on its CPU
    // chart by App, step a second left on that chart and then another, then the second the
    // page's readings show and the page's window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness
        .driver
        .hover_second_on("live-cpu-apps-plot", DRAWN.first + 1);
    harness
        .driver
        .click_second_on("live-cpu-apps-plot", DRAWN.first + 1);
    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Top);
    harness.driver.step_left_on_cpu_apps();

    harness.driver.press("left");

    assert_eq!(harness.driver.shown_reading_second(), Some(DRAWN.first));
    assert_eq!(harness.driver.view_window(), Some(DRAWN));
    harness.teardown();
}

#[gpui::test]
fn a_click_inside_a_window_laid_around_the_held_second_keeps_that_window(cx: &mut TestAppContext) {
    // Goal: a click while a second is held keeps the window the charts show, also where a range
    // picked while held laid the window around the held second, since the window ending where
    // the charts were drawn left it out. Method: Overview over the View of the hour at the last
    // 60 minutes, a click 1,800 seconds before the newest on its CPU chart, the last 5 minutes,
    // a click 100 seconds later inside the window that range shows, then the page's window.
    let held = HOUR_NEWEST - 1_800;
    let clicked = held + 100;
    let laid = TimeWindow {
        first: held - 149,
        span: 300,
    };
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.show_range(Range::Last(3_600));
    harness.driver.hover_second_on("live-cpu-plot", held);
    harness.driver.click_second_on("live-cpu-plot", held);
    harness.driver.show_range(Range::Last(300));
    assert_eq!(harness.driver.view_window(), Some(laid));
    harness.driver.hover_second_on("live-cpu-plot", clicked);

    harness.driver.click_second_on("live-cpu-plot", clicked);

    assert_eq!(harness.driver.view_window(), Some(laid));
    harness.teardown();
}

#[gpui::test]
fn a_range_picked_after_a_second_click_is_laid_against_the_second_held_last(
    cx: &mut TestAppContext,
) {
    // Goal: a range picked while a second is held shows the second held last, rather than the
    // second the window was laid against before it. Method: Overview over the View of the hour
    // at the last 60 minutes, a click 1,800 seconds before the newest on its CPU chart, a click
    // 100 seconds before the newest, the last 5 minutes, then the page's window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.show_range(Range::Last(3_600));
    harness
        .driver
        .hover_second_on("live-cpu-plot", HOUR_NEWEST - 1_800);
    harness
        .driver
        .click_second_on("live-cpu-plot", HOUR_NEWEST - 1_800);
    harness
        .driver
        .hover_second_on("live-cpu-plot", HOUR_NEWEST - 100);
    harness
        .driver
        .click_second_on("live-cpu-plot", HOUR_NEWEST - 100);

    harness.driver.show_range(Range::Last(300));

    let newest = TimeWindow {
        first: HOUR_NEWEST - 299,
        span: 300,
    };
    assert_eq!(harness.driver.view_window(), Some(newest));
    harness.teardown();
}

#[gpui::test]
fn the_custom_stepper_while_a_second_is_held_steps_from_the_minutes_the_charts_show(
    cx: &mut TestAppContext,
) {
    // Goal: the range menu's Custom minutes step from the window the charts show while a second
    // is held, which a window laid around the held second would cut at the loaded hour's oldest
    // second. Method: Overview over the View of the hour at the last 60 minutes, a click 3,500
    // seconds before the newest on its CPU chart, Custom's minus, then the page's window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.show_range(Range::Last(3_600));
    harness
        .driver
        .hover_second_on("live-cpu-plot", HOUR_NEWEST - 3_500);
    harness
        .driver
        .click_second_on("live-cpu-plot", HOUR_NEWEST - 3_500);

    harness.driver.click_control("time-custom-less");

    let fifty_nine_minutes = TimeWindow {
        first: HOUR_NEWEST - 3_539,
        span: 3_540,
    };
    assert_eq!(harness.driver.view_window(), Some(fifty_nine_minutes));
    harness.teardown();
}

#[gpui::test]
fn a_rank_link_while_a_second_is_held_holds_the_second_it_names(cx: &mut TestAppContext) {
    // Goal: a rank link of a second the page shows over a held one opens the App's page holding
    // the second the link names, in the window the charts were drawn in, rather than marking
    // that second over the held second's readings. Method: click 800 seconds before the newest
    // on the CPU page's chart by App, step a second left on that chart, whose top Apps the
    // store's View holds, click the App the CPU ranking leads with, then the second the page's
    // readings show and the page's window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);
    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Top);
    harness.driver.step_left_on_cpu_apps();

    harness.driver.click_ranked_app("ranking:CPU:A:59.0%");

    assert_eq!(harness.driver.shown_reading_second(), Some(HELD - 1));
    assert_eq!(harness.driver.requested_second(), Some(HELD - 1));
    assert_eq!(harness.driver.view_window(), Some(DRAWN));
    harness.teardown();
}

#[gpui::test]
fn an_executable_pick_while_a_second_is_held_holds_the_second_shown_and_keeps_the_charts(
    cx: &mut TestAppContext,
) {
    // Goal: an executable picked while the page shows a second over a held one holds the shown
    // second in the held one's place and keeps the page's readings and charts, rather than
    // clearing the page to read it again. Method: click 800 seconds before the newest on
    // Overview's CPU chart by App, step a second left on that chart and note its value there,
    // pick an executable as the executables table does, then the second the page's readings
    // show, the value the chart reads and the page's window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);
    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Top);
    harness.driver.step_left_on_cpu_apps();
    let stepped = harness.driver.cpu_apps_value();

    harness.driver.pick_executable("hex:61");

    assert_eq!(harness.driver.shown_reading_second(), Some(HELD - 1));
    assert_eq!(harness.driver.cpu_apps_value(), stepped);
    assert_eq!(harness.driver.view_window(), Some(DRAWN));
    harness.teardown();
}

#[gpui::test]
fn hiding_and_showing_the_window_over_a_complete_hold_keeps_the_held_page_and_reads_nothing(
    cx: &mut TestAppContext,
) {
    // Goal: a window macOS hides and shows again while a second is held, whose reading the
    // store's View completes, keeps the held second over the charts and readings drawn at the
    // click and sends the reader nothing, since the page shows all it holds. Method: Overview
    // over the View of the hour at the newest fifteen minutes, the reader rested, a hover and a
    // click 800 seconds before the newest on the CPU chart by App, the page's steps for a window
    // macOS hid and showed again, then the second the reader was asked for since it rested, the
    // page's window, and the text of each summary readout against those of the held second's
    // readings.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.rest_reader();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);

    harness.driver.hide_window();
    harness.driver.show_window();

    assert_eq!(harness.driver.reader_asked_second(), None);
    assert_eq!(harness.driver.view_window(), Some(DRAWN));
    let expected = summary::cards(
        "overview",
        &crate::live_store_fixtures::selection_of_json(&summary_selection(&reading_at(HELD, 0))),
    );
    assert_eq!(harness.driver.readout_texts(), texts(&expected));
    assert_eq!(
        harness.driver.cpu_by_app_lines(),
        Some(cpu_by_app_lines_drawing(&["A", "B", "C"]))
    );
    harness.teardown();
}

#[gpui::test]
fn closing_and_opening_the_window_over_a_complete_hold_keeps_the_held_page_and_reads_nothing(
    cx: &mut TestAppContext,
) {
    // Goal: a window closed and opened again while a second is held, whose reading the store's
    // View completes, keeps the held second over the charts and readings drawn at the click and
    // sends the reader nothing, as a window macOS hid and showed again does. Method: Overview
    // over the View of the hour at the newest fifteen minutes, the reader rested, a hover and a
    // click 800 seconds before the newest on the CPU chart by App, the window closed and opened
    // from what the app keeps of it, then the second the reader was asked for since it rested,
    // the page's window, the text of each summary readout against those of the held second's
    // readings, and the lines the CPU chart by App draws.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_hour_at_fifteen_minutes();
    harness.driver.rest_reader();
    harness.driver.hover_second_on("live-cpu-apps-plot", HELD);
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);

    harness.driver.close_and_open_window();

    assert_eq!(harness.driver.reader_asked_second(), None);
    assert_eq!(harness.driver.view_window(), Some(DRAWN));
    let expected = summary::cards(
        "overview",
        &crate::live_store_fixtures::selection_of_json(&summary_selection(&reading_at(HELD, 0))),
    );
    assert_eq!(harness.driver.readout_texts(), texts(&expected));
    assert_eq!(
        harness.driver.cpu_by_app_lines(),
        Some(cpu_by_app_lines_drawing(&["A", "B", "C"]))
    );
    harness.teardown();
}

/// The View of the hour, at whose second `peak` the CPU reads 95% where it reads 10% elsewhere.
fn hour_peaking_at(peak: u64) -> viewer::store::View {
    let (mut view, _) = hour();
    for second in &mut view.seconds {
        let wall_second = second.wall_ns / 1_000_000_000;
        let cpu = if wall_second == peak { 95.0 } else { 10.0 };
        *second = Arc::new(viewer::store::MachineSecond {
            cpu_percent: Some(cpu),
            ..viewer::store::MachineSecond::clone(second)
        });
    }
    view
}

/// The first second a store holds whole, 1,080 seconds before the hour's newest. Before it a store
/// keeps what each ten seconds reduced to.
const STORE_WHOLE_FIRST: u64 = HOUR_NEWEST - 1_080;

/// The View of a store that holds whole every second from `whole_first`, a multiple of ten, and the
/// two stretches before it, with `read` writing 95 into the reading of the second `peak` and 10
/// into each other's.
fn store_reading_at(
    whole_first: u64,
    peak: u64,
    read: fn(&mut viewer::store::MachineSecond, f32),
) -> viewer::store::View {
    let second_at = |second: u64| {
        let mut reading = reading_at(second, 0);
        read(&mut reading, if second == peak { 95.0 } else { 10.0 });
        reading
    };
    let older: Vec<_> = (whole_first - 20..whole_first).map(second_at).collect();
    let whole: Vec<_> = (whole_first..=HOUR_NEWEST).map(second_at).collect();
    let mut view = view(1, &[older[0].clone(), older[10].clone()], &whole);
    view.stretches = older
        .chunks(10)
        .chain(whole[..whole.len() - 1].chunks(10))
        .zip(whole_first / 10 - 2..)
        .map(|(seconds, stretch)| store_reading_at_stretch(stretch, seconds))
        .collect();

    view
}

/// What a store keeps of the ten `seconds` of `stretch`.
fn store_reading_at_stretch(
    stretch: u64,
    seconds: &[viewer::store::MachineSecond],
) -> Arc<viewer::store::AppsStretch> {
    let run = collector::ring::RunIdentity {
        recording: collector::ring::Identity([1, 1]),
        run: collector::ring::Identity([1, 2]),
        boot: collector::ring::Identity([3, 4]),
    };
    let apps = [Arc::new(viewer::store::AppsSecond::default())];
    let mut held = viewer::store::AppsStretch::of_seconds(stretch, &apps);
    let mut machine = viewer::store::MachineStretch::default();
    for second in seconds {
        machine.add(&run, second);
    }
    *held.machine = machine;

    Arc::new(held)
}

/// Writes `value` into the CPU reading of `second`.
fn read_cpu(second: &mut viewer::store::MachineSecond, value: f32) {
    second.cpu_percent = Some(f64::from(value));
}

/// `hour_peaking_at(peak)`, where the CPU also reads 60% at the second `spike`.
fn hour_with_a_lower_spike_at(peak: u64, spike: u64) -> viewer::store::View {
    let mut view = hour_peaking_at(peak);
    let index = view
        .seconds
        .iter()
        .position(|second| second.wall_ns / 1_000_000_000 == spike)
        .unwrap();
    view.seconds[index] = Arc::new(viewer::store::MachineSecond {
        cpu_percent: Some(60.0),
        ..viewer::store::MachineSecond::clone(&view.seconds[index])
    });
    view
}

/// The View of the hour, where `A` reads past every other App's reading at the second `peak`.
fn hour_whose_app_peaks_at(peak: u64) -> viewer::store::View {
    let (mut view, _) = hour();
    let index = view
        .seconds
        .iter()
        .position(|second| second.wall_ns / 1_000_000_000 == peak)
        .unwrap();
    view.apps.replace(
        index,
        Arc::new(apps_at(
            &view.seconds[index],
            &[("A", 900_000_000), ("B", 250_000_000), ("C", 125_000_000)],
        )),
    );
    view
}

/// The View of the hour, whose App memory reads a further eight gibibytes at the second `peak`
/// alone, past what the climb of its other seconds reaches.
fn hour_with_a_memory_peak_at(peak: u64) -> viewer::store::View {
    let (mut view, _) = hour();
    let index = view
        .seconds
        .iter()
        .position(|second| second.wall_ns / 1_000_000_000 == peak)
        .unwrap();
    let mut second = viewer::store::MachineSecond::clone(&view.seconds[index]);
    let memory = second.memory.as_mut().unwrap();
    memory.app_bytes = memory.app_bytes.map(|bytes| bytes + (1 << 33));
    view.seconds[index] = Arc::new(second);
    view
}

/// `view` with another run having read the wall second `peak` after the reading of it the View
/// holds, a second of 10% whose tick is `publication`, and every second after it.
fn hour_with_a_second_reading_of(
    mut view: viewer::store::View,
    peak: u64,
    publication: u64,
) -> viewer::store::View {
    let index = view
        .seconds
        .iter()
        .position(|second| second.wall_ns / 1_000_000_000 == peak)
        .unwrap();
    let read_again = viewer::store::MachineSecond {
        cpu_percent: Some(10.0),
        ..viewer::store::MachineSecond::clone(&view.seconds[index])
    };
    view.seconds.insert(index + 1, Arc::new(read_again));
    let mut apps: Vec<_> = view.apps.stored_seconds().cloned().collect();
    apps.insert(index + 1, Arc::clone(&apps[index]));
    view.apps = apps.into_iter().collect();
    for (read, at) in (publication..).zip(index + 1..view.seconds.len()) {
        let second = viewer::store::MachineSecond {
            run: [7, 8],
            publication: read,
            segment: view.seconds[at].segment + 1,
            ..viewer::store::MachineSecond::clone(&view.seconds[at])
        };
        let mut apps = apps_at(&second, &[]);
        let observation = apps.observation.as_mut().unwrap();
        observation.stamp.run = [7, 8];
        observation.stamp.publication = read;
        view.seconds[at] = Arc::new(second);
        view.apps.replace(at, Arc::new(apps));
    }
    view
}

/// An hour whose CPU peaks at `peak`, with `Brief`, which ran at `peak` alone and led that second
/// with 300 ms, and eight Apps that each spent 100 ms of that second and 500 ms of every other. A
/// chart by App compares means over the seconds that measured an App, so those eight fill its
/// lines, and a short-lived App that led its second by more than they read would have one.
fn hour_with_a_brief_app_at(peak: u64) -> viewer::store::View {
    const STEADY: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "H"];

    let mut view = hour_peaking_at(peak);
    let apps_of = |second: &viewer::store::MachineSecond| {
        let at_peak = second.wall_ns / 1_000_000_000 == peak;
        let steady = if at_peak { 100_000_000 } else { 500_000_000 };
        let mut apps: Vec<(&str, u64)> = STEADY.iter().map(|name| (*name, steady)).collect();
        if at_peak {
            apps.push(("Brief", 300_000_000));
        }
        apps.sort_unstable();
        Arc::new(apps_at(second, &apps))
    };
    view.apps = view.seconds.iter().map(|second| apps_of(second)).collect();
    let rebuilt: Vec<_> = view
        .stretches
        .iter()
        .map(|held| {
            let seconds: Vec<_> = view
                .seconds
                .iter()
                .zip(view.apps.stored_seconds())
                .filter(|(second, _)| second.wall_ns / 10_000_000_000 == held.stretch)
                .map(|(_, apps)| Arc::clone(apps))
                .collect();
            if seconds.is_empty() {
                return Arc::clone(held);
            }
            let mut stretch = viewer::store::AppsStretch::of_seconds(held.stretch, &seconds);
            *stretch.machine = *held.machine;
            Arc::new(stretch)
        })
        .collect();
    view.stretches = rebuilt;
    view
}

#[gpui::test]
fn holding_a_maximum_ranks_the_short_lived_app_no_chart_draws(cx: &mut TestAppContext) {
    // Goal: an App that ran for the one second of a peak is found from the peak, though its mean
    // over the range puts it on no line of a chart by App.
    // Method: Overview of an hour whose CPU peaks at one second, whose Apps that second are led
    // by one no other second holds. Read the chart by App, hold the maximum, read the top Apps.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_brief_app_at(HELD));
    let drawn = harness.driver.chart_line_names("live-cpu-apps");
    assert!(drawn.iter().any(|name| name == "A"), "{drawn:?}");
    assert!(!drawn.iter().any(|name| name == "Brief"), "{drawn:?}");

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.ranked_second(), HELD);
    assert_eq!(harness.driver.leading_cpu_app(), "Brief");
    harness.teardown();
}

#[gpui::test]
fn a_maximum_can_be_held_during_a_hold_and_after_letting_go(cx: &mut TestAppContext) {
    // Goal: holding another second and letting go leave a line's maximum as it was, so a peak seen
    // before a hold can still be held during it and after it.
    // Method: Overview of an hour whose CPU peaks at one second. Hold another second, hold the
    // maximum, let go, and hold it again, reading what the page asks the reader for.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));

    harness.driver.click_second_on("live-cpu-plot", HELD + 200);
    assert_eq!(harness.driver.requested_second(), Some(HELD + 200));
    harness.driver.hold_cpu_maximum();
    assert_eq!(harness.driver.requested_second(), Some(HELD));

    harness.driver.follow_latest();
    harness.driver.context.run_until_parked();
    assert_ne!(harness.driver.requested_second(), Some(HELD));
    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.requested_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_maximum_held_above_a_chart_stays_shown_while_the_pointer_rests(cx: &mut TestAppContext) {
    // Goal: holding a maximum closes the dialog above the charts, which puts a plot under a
    // pointer that has not moved. The first frame reports that as a hover, and it must not take
    // the page from the second the user just picked.
    // Method: Overview of an hour, a window short enough that the maximum's control lies above
    // the GPU plot, the maximum held with the pointer left on it, then the second a chart reads
    // out.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    harness.driver.place_cpu_maximum_above_the_gpu_plot();

    harness.driver.hold_cpu_maximum();

    let (shown, _) = harness.driver.chart_accessibility_reading("live-cpu");
    assert_eq!(shown, Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_move_after_holding_a_maximum_hovers_the_plot_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: the hover a held maximum set aside belongs to a pointer that has not moved, so the
    // next move over that plot reads as an ordinary hover.
    // Method: the same hold with the pointer left above the GPU plot, one point's move along the
    // plot, then the second a chart reads out and the second under the pointer.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    let control = harness.driver.place_cpu_maximum_above_the_gpu_plot();
    harness.driver.hold_cpu_maximum();
    let moved = gpui::point(control.x + gpui::px(1.0), control.y);
    let under_the_pointer = harness
        .driver
        .second_at_plot_x("live-gpu-activity-plot", moved.x);
    assert_ne!(under_the_pointer, Some(HELD));

    harness.driver.hover_position(moved);
    harness.driver.context.run_until_parked();

    let (shown, _) = harness.driver.chart_accessibility_reading("live-cpu");
    assert_eq!(shown, under_the_pointer);
    harness.teardown();
}

#[gpui::test]
fn the_keyboard_holds_a_maximum_from_the_data_table(cx: &mut TestAppContext) {
    // Goal: the Data table is the one route to a line's maximum, so it works from the keyboard.
    // Method: Overview of an hour whose CPU peaks at one second, the Data table opened, a tab from
    // its close control to the first maximum, a return there, then what the page asks for.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    harness.driver.click_control("chart-data:live-cpu");

    harness.driver.press("tab");
    harness.driver.press("enter");

    assert_eq!(harness.driver.requested_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_move_after_holding_a_maximum_lets_a_plot_scrolled_under_the_pointer_hover(
    cx: &mut TestAppContext,
) {
    // Goal: the pointer's next move ends what a held maximum set aside, so a plot that scrolls
    // under it afterwards reads as it ordinarily does.
    // Method: the hold, a move to the GPU plot's bottom edge, a scroll that takes the plot off the
    // pointer and one that brings it back, then the second a chart reads out and the second under
    // the pointer.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    harness.driver.place_cpu_maximum_above_the_gpu_plot();
    harness.driver.hold_cpu_maximum();
    let plot = harness.driver.plot_bounds("live-gpu-activity-plot");
    let pointer = gpui::point(plot.center().x, plot.bottom() - gpui::px(1.0));
    harness.driver.hover_position(pointer);
    harness.driver.scroll_at(pointer, -2.0);

    harness.driver.scroll_at(pointer, 2.0);

    let (shown, _) = harness.driver.chart_accessibility_reading("live-cpu");
    let under_the_pointer = harness
        .driver
        .second_at_plot_x("live-gpu-activity-plot", pointer.x);
    assert_ne!(under_the_pointer, Some(HELD));
    assert_eq!(shown, under_the_pointer);
    harness.teardown();
}

#[gpui::test]
fn a_narrowed_range_gives_the_highest_reading_inside_it(cx: &mut TestAppContext) {
    // Goal: narrowing the range is how a second spike is found, so the table keeps to the window
    // the charts show and a higher reading past that window is no maximum of it.
    // Method: an hour peaking at one second with a lower spike before it, a range that holds the
    // lower spike alone, and the maximum held.
    let spike = HELD - 150;
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_lower_spike_at(HELD, spike));
    harness.driver.show_range(Range::Between {
        first: HELD - 200,
        last: HELD - 100,
    });

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.requested_second(), Some(spike));
    harness.teardown();
}

#[gpui::test]
fn a_wider_window_keeps_a_lines_maximum(cx: &mut TestAppContext) {
    // Goal: a chart's width changes nothing a table holds.
    // Method: a peak a store reduced, a window wider than the default, and the maximum held.
    let peak = HOUR_NEWEST - 1_081;
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(store_reading_at(STORE_WHOLE_FIRST, peak, read_cpu));
    harness.driver.show_range(Range::Last(3_600));
    harness.driver.resize_window(2_400.0, 1_000.0);

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.requested_second(), Some(peak));
    harness.teardown();
}

#[gpui::test]
fn a_narrower_window_keeps_a_lines_maximum(cx: &mut TestAppContext) {
    // Goal: a chart's width changes nothing a table holds.
    // Method: a peak a store reduced, a window narrower than the default, and the maximum held.
    let peak = HOUR_NEWEST - 1_081;
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(store_reading_at(STORE_WHOLE_FIRST, peak, read_cpu));
    harness.driver.show_range(Range::Last(3_600));
    harness.driver.resize_window(900.0, 1_000.0);

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.requested_second(), Some(peak));
    harness.teardown();
}

#[gpui::test]
fn holding_a_flat_lines_maximum_keeps_the_window_the_charts_show(cx: &mut TestAppContext) {
    // Goal: a hold keeps the window its charts were drawn in, and a plot paints a reading a hair
    // before that window, so the earliest reading of a flat line must not be one that moves them.
    // Method: Overview's newest fifteen minutes of a flat CPU, the maximum held, then the window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HOUR_NEWEST + 1));
    let drawn = harness.driver.view_window();

    harness.driver.hold_cpu_maximum();

    assert_eq!(harness.driver.view_window(), drawn);
    harness.teardown();
}

#[gpui::test]
fn holding_a_maximum_during_a_hold_keeps_to_the_held_window(cx: &mut TestAppContext) {
    // Goal: a hold parks a store View ahead of the hold's last second for as long as it lasts, so
    // a maximum read after that second is none of the held window's.
    // Method: as above with a second held first, then A's maximum held, and the second asked for.
    let mut harness = InputHarness::open_route(cx, "cpu");
    harness
        .driver
        .show_view_ahead_of_the_readings(hour_whose_app_peaks_at(HOUR_NEWEST));
    harness.driver.click_second_on("live-cpu-apps-plot", HELD);
    harness.driver.park_the_store_view();
    let window = harness.driver.view_window().unwrap();

    harness.driver.hold_maximum_of_app_a();

    let asked = harness.driver.requested_second().unwrap();
    assert!(asked < window.first + window.span);
    harness.teardown();
}

#[gpui::test]
fn holding_an_apps_maximum_holds_its_run_where_another_read_the_same_second(
    cx: &mut TestAppContext,
) {
    // Goal: a chart by App names the reading of each point, so its maximum holds that reading where
    // two runs read its wall second, and the page shows the chart's readings of it at once.
    // Method: A's peak at a wall second another run read after it, A's maximum held, then the run
    // and publication the page asks for and what the chart by App reads out.
    let view = hour_with_a_second_reading_of(hour_whose_app_peaks_at(HELD), HELD, 900_000);
    let mut harness = InputHarness::open_route(cx, "overview");
    harness.driver.show_view_at_fifteen_minutes(view);

    harness.driver.hold_maximum_of_app_a();

    let identity = harness.driver.requested_identity().unwrap();
    assert_eq!(identity["publication"], HELD);
    assert_eq!(
        identity["run"],
        identity_text(collector::ring::Identity([1, 2])).to_string()
    );
    let (shown, reading) = harness.driver.chart_accessibility_reading("live-cpu-apps");
    assert_eq!(shown, Some(HELD));
    assert!(!reading.contains("Unavailable"), "{reading}");
    harness.teardown();
}

#[gpui::test]
fn holding_a_stacks_total_holds_the_reading_it_names(cx: &mut TestAppContext) {
    // Goal: a stack's Total is the one place that says how far the whole stack reached, so its
    // control holds that reading.
    // Method: Overview over an hour whose memory peaks at one second, then the Total row's control
    // of the Memory chart picked, and what the page asks for.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");

    harness
        .driver
        .click_control("chart-maximum:live-memory:Total");

    assert_eq!(harness.driver.requested_second(), Some(HELD));
    assert_eq!(
        harness.driver.requested_identity().unwrap()["publication"],
        HELD
    );
    harness.teardown();
}

#[gpui::test]
fn a_stack_with_a_line_hidden_has_no_total(cx: &mut TestAppContext) {
    // Goal: with a layer hidden the chart no longer stacks what the total adds up, so the table
    // gives no total the chart does not draw.
    // Method: Overview's Memory chart with one layer hidden, then its table.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.hide_line("live-memory\tCompressed");

    harness.driver.click_control("chart-data:live-memory");

    let total = harness
        .driver
        .context
        .debug_bounds("chart-maximum:live-memory:Total");
    assert_eq!(total, None);
    harness.teardown();
}

#[gpui::test]
fn a_hidden_guide_line_keeps_its_stacks_total(cx: &mut TestAppContext) {
    // Goal: Installed only marks a height on the Memory chart, so hiding it leaves the stack whole
    // and its total standing.
    // Method: the Memory chart with that line hidden, then its table.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.hide_line("live-memory\tInstalled");

    harness.driver.click_control("chart-data:live-memory");

    let total = harness
        .driver
        .context
        .debug_bounds("chart-maximum:live-memory:Total");
    assert!(total.is_some());
    harness.teardown();
}

#[gpui::test]
fn a_new_view_under_an_open_table_moves_a_lines_maximum(cx: &mut TestAppContext) {
    // Goal: the table stays true as the readings under it change, so a pick holds what its row says
    // now rather than what it said when the dialog opened.
    // Method: the CPU table open, a next View whose peak is elsewhere, and the maximum held.
    let later = HELD + 100;
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    harness.driver.click_control("chart-data:live-cpu");
    let mut next = hour_peaking_at(later);
    next.version = 2;
    harness.driver.show_next_view(next);

    harness
        .driver
        .click_control("chart-maximum:live-cpu:All cores");

    assert_eq!(harness.driver.requested_second(), Some(later));
    harness.teardown();
}

#[gpui::test]
fn a_new_view_under_an_open_table_moves_its_stacks_total(cx: &mut TestAppContext) {
    // Goal: the table's Total stays true as the readings under it change.
    // Method: the Memory table open, a next View whose peak is elsewhere, and the Total held.
    let later = HELD + 100;
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");
    let mut next = hour_with_a_memory_peak_at(later);
    next.version = 2;
    harness.driver.show_next_view(next);

    harness
        .driver
        .click_control("chart-maximum:live-memory:Total");

    assert_eq!(harness.driver.requested_second(), Some(later));
    harness.teardown();
}

#[gpui::test]
fn a_maximum_the_window_has_left_holds_nothing(cx: &mut TestAppContext) {
    // Goal: a pick acts on the table as last drawn, and a window can have moved off that reading
    // since, where a hold past the window's last second stops the app.
    // Method: a pick of a reading past the window, then whether the dialog closed and what the
    // page asks for.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    harness.driver.click_control("chart-data:live-cpu");
    let past_the_window = crate::data::MachinePlace {
        wall_ns: (HOUR_NEWEST + 1) * 1_000_000_000,
        ..crate::data::MachinePlace::default()
    };

    harness.driver.pick_maximum_at(past_the_window);

    assert_eq!(
        harness.driver.context.debug_bounds("chart-data-close"),
        None
    );
    assert_eq!(harness.driver.requested_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_maximums_control_stands_under_its_heading(cx: &mut TestAppContext) {
    // Goal: the row's control says when the maximum was read, so it sits in that column and leaves
    // the amount its own.
    // Method: Overview's CPU table, then where the control lies against its column's heading.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));

    harness.driver.click_control("chart-data:live-cpu");

    let heading = harness
        .driver
        .context
        .debug_bounds("Maximum read at")
        .unwrap();
    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:live-cpu:All cores")
        .unwrap();
    assert!(control.left() >= heading.left());
    assert!(control.right() <= heading.right());
    harness.teardown();
}

#[gpui::test]
fn the_space_key_holds_a_maximum_from_the_data_table(cx: &mut TestAppContext) {
    // Goal: a button takes space as well as return.
    // Method: the table of a CPU that peaks at one second, a tab to the first maximum, then space.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_peaking_at(HELD));
    harness.driver.click_control("chart-data:live-cpu");

    harness.driver.press("tab");
    harness.driver.press("space");

    assert_eq!(harness.driver.requested_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_shift_tab_from_the_close_control_reaches_the_last_maximum(cx: &mut TestAppContext) {
    // Goal: the dialog keeps the focus inside it in both directions, so backward from its first
    // control is its last, the stack's total.
    // Method: the Memory table of an hour whose memory peaks at one second, a shift tab, a return,
    // then what the page asks for. Only the total and App memory peak there.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");

    harness.driver.press("shift-tab");
    harness.driver.press("enter");

    assert_eq!(harness.driver.requested_second(), Some(HELD));
    harness.teardown();
}

#[gpui::test]
fn a_tab_past_the_last_maximum_returns_to_the_close_control(cx: &mut TestAppContext) {
    // Goal: the dialog keeps the focus inside it in both directions.
    // Method: the Memory table, a shift tab to its last control, a tab back past it, a return,
    // and whether the dialog closed holding nothing.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");

    harness.driver.press("shift-tab");
    harness.driver.press("tab");
    harness.driver.press("enter");

    assert_eq!(
        harness.driver.context.debug_bounds("chart-data-close"),
        None
    );
    assert_eq!(harness.driver.requested_second(), None);
    harness.teardown();
}

#[gpui::test]
fn a_shift_tab_brings_a_maximum_below_the_dialogs_fold_into_view(cx: &mut TestAppContext) {
    // Goal: the focus stays on screen where the table is taller than the window.
    // Method: the Memory table in a short window, a shift tab to its last control, then where
    // that control lies against the window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");
    harness.driver.resize_window(1000.0, 300.0);

    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:live-memory:Total")
        .unwrap();
    assert!(control.top() >= px(0.0));
    assert!(control.bottom() <= px(300.0));
    harness.teardown();
}

#[gpui::test]
fn a_shift_tab_brings_a_maximum_past_the_dialogs_side_into_view(cx: &mut TestAppContext) {
    // Goal: the focus stays on screen where the table is wider than the window.
    // Method: the Memory table in a narrow window, a shift tab to its last control, then where
    // that control lies against the window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");
    harness.driver.resize_window(400.0, 1300.0);

    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:live-memory:Total")
        .unwrap();
    assert!(control.left() >= px(0.0));
    assert!(control.right() <= px(400.0));
    harness.teardown();
}

#[gpui::test]
fn a_wheel_scrolls_a_table_wider_than_the_window_sideways(cx: &mut TestAppContext) {
    // Goal: a pointer reaches the columns past the window's side with the wheel, as the keyboard
    // does with Tab.
    // Method: the Memory table in a narrow window, the wheel turned sideways over it, then where
    // a control lies before and after.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");
    harness.driver.resize_window(400.0, 1300.0);
    let name = "chart-maximum:live-memory:Total";
    let before = harness.driver.context.debug_bounds(name).unwrap();

    harness
        .driver
        .context
        .simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(px(200.0), before.center().y),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-100.0), px(0.0))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
    harness.driver.draw_next_frame();

    let after = harness.driver.context.debug_bounds(name).unwrap();
    assert_eq!(after.left(), before.left() - px(100.0));
    harness.teardown();
}

#[gpui::test]
fn a_tab_back_to_the_close_control_brings_it_into_view(cx: &mut TestAppContext) {
    // Goal: the way out of the dialog stays on screen after the table scrolled.
    // Method: the Memory table in a short window, a shift tab to its last control, a tab past it
    // to Close, then where Close lies against the window.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");
    harness.driver.resize_window(1000.0, 300.0);
    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    harness.driver.press("tab");
    harness.driver.draw_next_frame();

    let close = harness
        .driver
        .context
        .debug_bounds("chart-data-close")
        .unwrap();
    assert!(close.top() >= px(0.0));
    assert!(close.bottom() <= px(300.0));
    harness.teardown();
}

#[gpui::test]
fn a_tab_moves_nothing_in_a_dialog_that_fits(cx: &mut TestAppContext) {
    // Goal: a table the window holds whole stays where the reader found it.
    // Method: the Memory table in a tall window, then where Close lies before and after a shift
    // tab to the table's last control.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.click_control("chart-data:live-memory");
    let before = harness.driver.context.debug_bounds("chart-data-close");

    harness.driver.press("shift-tab");
    harness.driver.draw_next_frame();

    assert_eq!(
        harness.driver.context.debug_bounds("chart-data-close"),
        before
    );
    harness.teardown();
}

#[gpui::test]
fn a_tab_passes_over_the_row_of_a_hidden_line(cx: &mut TestAppContext) {
    // Goal: a hidden line has no row, so the keyboard has no stop there to lose the focus on.
    // Method: the Memory table with App memory, its first line, hidden, a tab, a return, then
    // whether the page asked for a second other than the one App memory peaks at.
    let mut harness = InputHarness::open_route(cx, "overview");
    harness
        .driver
        .show_view_at_fifteen_minutes(hour_with_a_memory_peak_at(HELD));
    harness.driver.hide_line("live-memory\tApp memory");
    harness.driver.click_control("chart-data:live-memory");

    harness.driver.press("tab");
    harness.driver.press("enter");

    let asked = harness.driver.requested_second();
    assert!(asked.is_some());
    assert_ne!(asked, Some(HELD));
    harness.teardown();
}

impl InputDriver {
    /// Shows the page over the View of the hour and the worker's reply to its request, the
    /// readings of the hour's newest two seconds, following the newest second at the newest
    /// fifteen minutes.
    fn show_hour_at_fifteen_minutes(&mut self) {
        self.show_hour_at_fifteen_minutes_up_to(HOUR_NEWEST);
    }

    /// Shows the page over the View of the hour and the worker's reply to its request, the
    /// readings of the two seconds up to `newest`, following that second at the newest fifteen
    /// minutes.
    fn show_hour_at_fifteen_minutes_up_to(&mut self, newest: u64) {
        let reply = readings(&[reading_at(newest - 1, 0), reading_at(newest, 0)]);
        self.show_hour_at_fifteen_minutes_answered(reply);
    }

    /// Shows the page over the View of the hour and `reply`, the worker's reply to its request,
    /// following the newest second of `reply` at the newest fifteen minutes.
    fn show_hour_at_fifteen_minutes_answered(&mut self, reply: Box<Snapshot>) {
        let (view, _) = hour();
        self.show_reply_at_fifteen_minutes(reply);
        self.view.update(&mut self.context, |dashboard, cx| {
            assert!(dashboard.take_view(Arc::new(view)));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Shows the page over `view` and the worker's reply to its request, the readings of the
    /// hour's newest two seconds, following the newest second at the newest fifteen minutes.
    fn show_view_at_fifteen_minutes(&mut self, view: viewer::store::View) {
        let reply = readings(&[reading_at(HOUR_NEWEST - 1, 0), reading_at(HOUR_NEWEST, 0)]);
        self.show_reply_at_fifteen_minutes(reply);
        self.view.update(&mut self.context, |dashboard, cx| {
            assert!(dashboard.take_view(Arc::new(view)));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Shows the page over `view` and the worker's reply to its request, the readings of the two
    /// seconds five seconds before the hour's newest, following the newest of them.
    fn show_view_ahead_of_the_readings(&mut self, view: viewer::store::View) {
        let newest = HOUR_NEWEST - 5;
        let reply = readings(&[reading_at(newest - 1, 0), reading_at(newest, 0)]);
        self.show_reply_at_fifteen_minutes(reply);
        self.view.update(&mut self.context, |dashboard, cx| {
            assert!(dashboard.take_view(Arc::new(view)));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Gives the page `view`, the store's next.
    fn show_next_view(&mut self, view: viewer::store::View) {
        self.view.update(&mut self.context, |dashboard, cx| {
            assert!(dashboard.take_view(Arc::new(view)));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Gives the page the store's next ticks, which leave its View parked ahead of a hold.
    fn park_the_store_view(&mut self) {
        for _ in 0..3 {
            self.tick_presence();
            self.context.run_until_parked();
        }
    }

    /// Opens the Data table of the CPU chart by App and holds the highest reading of `A`.
    fn hold_maximum_of_app_a(&mut self) {
        self.click_control("chart-data:live-cpu-apps");
        self.click_control("chart-maximum:live-cpu-apps:A");
    }

    /// Picks the maximum the table names at `place`, as its control does.
    fn pick_maximum_at(&mut self, place: crate::data::MachinePlace) {
        self.view
            .update_in(&mut self.context, |dashboard, window, cx| {
                dashboard.chart_inspector_hold(crate::data::Peak::Place(place), window, cx);
            });
        self.context.run_until_parked();
    }

    /// Hides the chart's line whose legend key is `key`.
    fn hide_line(&mut self, key: &str) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.hidden.push(key.into());
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Opens the Data table of the CPU chart and holds the highest reading of its line of all
    /// cores.
    fn hold_cpu_maximum(&mut self) {
        self.click_control("chart-data:live-cpu");
        self.click_control("chart-maximum:live-cpu:All cores");
    }

    /// Sizes the window so the dialog over Overview's charts sets the control of the CPU chart's
    /// highest reading above the GPU plot, and answers where that control's middle lies.
    fn place_cpu_maximum_above_the_gpu_plot(&mut self) -> gpui::Point<gpui::Pixels> {
        self.context
            .simulate_resize(gpui::size(gpui::px(1600.0), gpui::px(800.0)));
        self.context.run_until_parked();
        self.click_control("chart-data:live-cpu");
        let control =
            super::menu_control_bounds(&mut self.context, "chart-maximum:live-cpu:All cores")
                .center();
        assert!(
            self.plot_bounds("live-gpu-activity-plot")
                .contains(&control)
        );
        self.click_control("chart-data-close");

        control
    }

    /// A place eight points before `second` on the chart whose plot is `plot`.
    fn position_beside_second(
        &mut self,
        plot: &'static str,
        second: u64,
    ) -> gpui::Point<gpui::Pixels> {
        let at = self.held_second_position(plot, second);

        gpui::point(at.x - gpui::px(8.0), at.y)
    }

    /// The second a plain hover at `x` across the chart whose plot is `plot` shows.
    fn second_at_plot_x(&mut self, plot: &'static str, x: gpui::Pixels) -> Option<u64> {
        let bounds = self.plot_bounds(plot);
        let fraction = f32::from(x - bounds.left()) / f32::from(bounds.size.width);

        self.view_window()?.second_at(fraction)
    }

    /// The identity of the observation the page's request names.
    fn requested_identity(&self) -> Option<serde_json::Value> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.request.identity.clone()
        })
    }

    /// Shows the page over `reply`, the worker's reply to its request, following the newest
    /// second of `reply` at the newest fifteen minutes.
    fn show_reply_at_fifteen_minutes(&mut self, reply: Box<Snapshot>) {
        self.show_range(Range::History);
        self.show_reply(reply);
    }

    /// Shows the page over `reply`, following its newest second over the last hour.
    fn show_reply_at_the_hour(&mut self, reply: Box<Snapshot>) {
        self.show_range(Range::Last(3_600));
        self.show_reply(reply);
    }

    /// Hands the page `reply`, the worker's reply to its request, in a window that fits its charts.
    fn show_reply(&mut self, mut reply: Box<Snapshot>) {
        self.view.update(&mut self.context, |dashboard, cx| {
            reply.generation = dashboard.generation;
            assert!(dashboard.take_update(Update::Ready(reply)));
            assert!(dashboard.error.is_none(), "{:?}", dashboard.error);
            cx.notify();
        });
        self.context
            .simulate_resize(gpui::size(gpui::px(1536.0), gpui::px(2600.0)));
        self.context.run_until_parked();
    }

    /// Runs the page's step that keeps the View only while the page follows the live Mac or
    /// holds a second.
    fn tick_presence(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.tick_presence(cx);
        });
        self.context.run_until_parked();
    }

    /// Reports the window hidden as macOS does, then runs the page's step for it, which rests
    /// the reader.
    fn hide_window(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.observe_visibility_callback(false, cx);
            dashboard.tick_presence(cx);
        });
        self.context.run_until_parked();
    }

    /// Reports the window shown again as macOS does, then runs the page's step for it.
    fn show_window(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.observe_visibility_callback(true, cx);
            dashboard.tick_presence(cx);
        });
        self.context.run_until_parked();
    }

    /// Closes the window and opens it again from what the app keeps of a closed window, its
    /// state and its resting reader.
    fn close_and_open_window(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            // The app hands the reader over before it records the window's state.
            let worker = dashboard.worker.hand_over().unwrap().unwrap();
            let state = dashboard.window_state();
            let native = std::mem::take(&mut dashboard.native);
            *dashboard = crate::live_dashboard::LiveDashboard::restore(worker, state, cx);
            dashboard.native = native;
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Runs the page's step that rests the reader while it draws a page from the store's View,
    /// and answers whether the reader rests.
    fn offer_rest(&mut self) -> bool {
        self.view.update(&mut self.context, |dashboard, _| {
            dashboard.tick_rest();
            dashboard.reader_rested()
        })
    }

    /// Rests the reader, as the page does while it draws a page from the store's View.
    fn rest_reader(&mut self) {
        assert!(self.offer_rest());
    }

    /// Rests the pointer on `second` of the chart whose plot is `plot`.
    fn hover_second_on(&mut self, plot: &'static str, second: u64) {
        let position = self.held_second_position(plot, second);
        self.hover_position(position);
        self.context.run_until_parked();
    }

    /// Clicks `second` of the chart whose plot is `plot`, where the pointer rests, as a person
    /// holds a second.
    fn click_second_on(&mut self, plot: &'static str, second: u64) {
        let position = self.held_second_position(plot, second);
        self.context.simulate_click(position, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Where `second` lies on the chart whose plot is `plot`, in the window the page shows.
    fn held_second_position(
        &mut self,
        plot: &'static str,
        second: u64,
    ) -> gpui::Point<gpui::Pixels> {
        let window = self.view_window().unwrap();

        self.second_position(plot, window.fraction_of(second).unwrap())
    }

    /// Hands the page the reader's answer to its last command, the read of a second, with that
    /// second's readings as the page's readings hold them.
    fn answer_held_read(&mut self) {
        let generation = self.reader_commands();
        self.view.update(&mut self.context, |dashboard, cx| {
            let request = dashboard.worker.sent_request().unwrap();
            let target = Target::of_shown(request.second.unwrap(), request.identity.clone());
            let snapshot = dashboard.snapshot.as_deref().unwrap();
            let mut reply = Preview::resident(snapshot, &request, target).reading;
            reply.generation = generation;
            assert!(dashboard.take_update(Update::Ready(reply)));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// Focuses the CPU page's chart by App with a right press, which selects no second, and
    /// steps it a second left.
    fn step_left_on_cpu_apps(&mut self) {
        self.step_on_apps("live-cpu-apps-plot", "left");
    }

    /// Focuses the chart by App `plot` with a right press, which selects no second, and presses
    /// the arrow `key` on it.
    fn step_on_apps(&mut self, plot: &'static str, key: &str) {
        let bounds = self.context.debug_bounds(plot).unwrap();
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context
            .simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
        self.press(key);
        self.context.run_until_parked();
    }

    /// Picks the executable `key` as a click on its row of the executables table does.
    fn pick_executable(&mut self, key: &str) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.select_executable(Some(key.into()));
            dashboard.rebuild();
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// The second the page's readings show.
    fn shown_reading_second(&self) -> Option<u64> {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.reading_target().map(|target| target.second)
        })
    }

    /// The value the CPU page's chart by App reads at the second it shows, without the clock
    /// and the Unix second its reading starts with.
    fn cpu_apps_value(&self) -> String {
        let (_, reading) = self.chart_accessibility_reading("live-cpu-apps");

        reading.splitn(3, "; ").nth(2).unwrap().to_owned()
    }

    /// The name of each line of the chart `panel_id`.
    fn chart_line_names(&self, panel_id: &str) -> Vec<String> {
        self.view.read_with(&self.context, |dashboard, _| {
            let panel = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == panel_id)
                .unwrap();

            panel.lines.iter().map(|line| line.name.clone()).collect()
        })
    }

    /// The name of the App the page's CPU ranking leads with.
    fn leading_cpu_app(&self) -> String {
        self.view.read_with(&self.context, |dashboard, _| {
            let (rankings, _) = dashboard.ranking_reading().unwrap();
            let cpu = rankings
                .metrics
                .iter()
                .find(|ranking| ranking.metric == crate::live_rankings::Metric::Cpu)
                .unwrap();

            cpu.entries[0].app.name.clone()
        })
    }

    /// The second the page's top Apps read.
    fn ranked_second(&self) -> u64 {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.ranking_reading().unwrap().1.second
        })
    }

    /// How many commands the window has sent the reader.
    fn reader_commands(&self) -> u64 {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.worker.commands_sent()
        })
    }

    /// The second the window's last command asked the reader for.
    fn reader_asked_second(&self) -> Option<u64> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.worker.sent_second())
    }
}
