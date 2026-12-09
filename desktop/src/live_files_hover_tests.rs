use std::time::Instant;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use recording_files::lifecycle::Recording;

use super::hold_tests::newest_second;
use super::tests::{
    SECOND_NS, append_readouts, now_second, set_mode, wall_second, window_from_files_after,
    window_from_files_on,
};
use super::worker_tests::reads_a_page;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_hover::Target;
use crate::live_hover::timings::tests::TimedHover;
use crate::live_projection::files_projection::tests::recording_path;

#[gpui::test]
fn a_hovered_second_s_readouts_read_that_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: a hover on a page the files draw shows the hovered second's readings, read from the
    // files (TASK-224.7 scenario 5).
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open the CPU page over the files, rest the pointer on the oldest second of its CPU chart,
    // and read the temperature its readouts give.
    let recording = recording_path("files-hover-readouts");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_asks_the_live_reader_nothing(cx: &mut TestAppContext) {
    // Goal: a hover on a page the files draw reads the hovered second from the files alone, and
    // asks the live reader nothing (TASK-224.7 scenario 5).
    // Method: append three seconds ending a second ago, open the CPU page over the files, rest
    // the pointer on the oldest second of its CPU chart, and read the live reader's mailbox.
    let recording = recording_path("files-hover-asks-no-reader");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    assert!(!reads_a_page(&page, &context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_second_the_page_shows(cx: &mut TestAppContext) {
    // Goal: the second a page the files draw names beside its readouts is the hovered one while
    // the pointer rests on it, so the readouts and their second agree (TASK-224.7 scenario 5).
    // Method: open the CPU page over the files of three seconds, rest the pointer on the oldest
    // second of its CPU chart, and read the second the page shows.
    let recording = recording_path("files-hover-second");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(oldest));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_whose_read_failed_shows_no_reading_of_the_files(cx: &mut TestAppContext) {
    // Goal: where the files' read of a hovered second fails, the page shows nothing of the files
    // rather than the readings of the second they last read under the hovered second, since the
    // failed read left them read in part (TASK-224.7 review).
    // Method: append three seconds ending a second ago at 50, 55 and 61.5 degrees, open the CPU
    // page over the files, which shows the newest, let the page enter the recording's directory
    // but not list it, rest the pointer on the oldest second of its CPU chart, whose read fails,
    // and read the second and the temperature the page shows.
    let recording = recording_path("files-hover-failed");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording.clone(), now_second());
    let oldest = newest_second(&page, &context) - 2;
    set_mode(&recording, 0o300);

    hover(&page, &mut context, oldest);

    set_mode(&recording, 0o700);
    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (None, None));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_whose_files_read_failed_is_timed_as_unfinished(cx: &mut TestAppContext) {
    // Goal: the hover timings the control socket reports count a hover whose files read failed
    // as unfinished, not as a hover whose readings arrived, so a failing read does not pass for
    // a fast one (TASK-224.7 review).
    // Method: append three seconds ending a second ago, open the CPU page over the files, let the
    // page enter the recording's directory but not list it, rest the pointer on the oldest second
    // of its CPU chart, whose read fails, and read the page's hover timings.
    let recording = recording_path("files-hover-failed-timed");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording.clone(), now_second());
    let oldest = newest_second(&page, &context) - 2;
    set_mode(&recording, 0o300);

    hover(&page, &mut context, oldest);

    set_mode(&recording, 0o700);
    let timed = page.read_with(&context, |page, _| TimedHover::latest(&page.hover_timings));
    assert_eq!(timed, [TimedHover::unfinished("cpu", oldest)]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_s_timing_ends_once_the_files_read_its_second(cx: &mut TestAppContext) {
    // Goal: the hover timings the control socket reports time a hover on a page the files draw
    // up to the files' read of the hovered second, which brings its readings, so a measurement
    // of the hover measures that read (TASK-224.7 scenario 5).
    // Method: open the CPU page over the files of three seconds, rest the pointer on the oldest
    // second of its CPU chart, and read the page's hover timings.
    let recording = recording_path("files-hover-timed");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let timed = page.read_with(&context, |page, _| TimedHover::latest(&page.hover_timings));
    assert_eq!(timed, [TimedHover::complete("cpu", oldest)]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_tick_before_the_files_read_a_hovered_second_ends_no_timing(cx: &mut TestAppContext) {
    // Goal: a tick of the page between a hover and the files' read of its second leaves the hover
    // timed, so the timing still ends at that read rather than at the tick (TASK-224.7
    // scenario 5).
    // Method: open the CPU page over the files of three seconds, hover its oldest second and tick
    // the hover before the page draws a frame, which reads the files, and read the hover timings
    // the tick left.
    let recording = recording_path("files-hover-ticked");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    let timed = page.update(&mut context, |page, cx| {
        let target = Target::of_second(oldest);
        page.hover_reading_target("live-cpu".into(), target, Instant::now(), cx);
        page.preview_tick(cx);
        TimedHover::latest(&page.hover_timings)
    });

    assert_eq!(timed, []);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_s_end_shows_the_newest_second_again(cx: &mut TestAppContext) {
    // Goal: once the pointer leaves the chart, a page the files draw shows the newest second's
    // readings again, as before the hover (TASK-224.7 scenario 5).
    // Method: open the CPU page over the files of three seconds whose CPU reads 50, 55 and 61.5
    // degrees, rest the pointer on the oldest second of its CPU chart, move it off the chart, and
    // read the temperature the readouts give.
    let recording = recording_path("files-hover-left");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    hover(&page, &mut context, oldest);

    leave_chart(&mut context);

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, Some(61.5));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_on_a_page_the_files_draw_reads_live_while_they_keep_up(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a chart of a page the files draw, the page says it is live
    // as long as the files' newest second keeps up with the clock, since the charts go on
    // following the newest second under a hover (TASK-224.7 scenario 5).
    // Method: append three seconds ending a second ago, open the CPU page over the files a
    // minute after it last received readings from its reader, which a page the files draw never
    // asks, rest the pointer on the oldest second of its CPU chart, and read its status a second
    // after the newest.
    let recording = recording_path("files-hover-status");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let received_at = wall_second(now_second() - 60);
    let (page, mut context) = window_from_files_after(cx, "cpu", recording, now_second(), |page| {
        page.received_at = received_at;
    });
    let newest = newest_second(&page, &context);
    hover(&page, &mut context, newest - 2);

    let status = page.read_with(&context, |page, _| page.status_at(wall_second(newest + 1)));

    assert_eq!(status, "Live");
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_point_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a second of a chart of a page the files draw, the chart
    // shows that second's point beside its lines, as the readouts show its readings
    // (TASK-224.7 scenario 5).
    // Method: open the CPU page over the files of three seconds, rest the pointer on the oldest
    // second of its CPU chart, and read which point the chart shows and which point is the
    // oldest second's.
    let recording = recording_path("files-hover-point");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let (shown, oldest_point) = page.read_with(&context, |page, _| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu")
            .unwrap();
        (page.chart_look(cpu).index, point_of(cpu, oldest).unwrap())
    });
    assert_eq!(shown, Some(oldest_point));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_where_the_chart_s_cursor_stands(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a second of a chart of a page the files draw, the chart's
    // cursor stands at that second's point (TASK-224.7 scenario 5).
    // Method: open the CPU page over the files of three seconds, rest the pointer on the oldest
    // second of its CPU chart, and read where the cursor stands and where the oldest second's
    // point stands.
    let recording = recording_path("files-hover-cursor");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let (cursor, oldest_position) = page.read_with(&context, |page, _| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu")
            .unwrap();
        let oldest_point = point_of(cpu, oldest).unwrap();
        let positions = cpu.positions.as_ref().unwrap();
        (
            page.chart_look(cpu).cursor,
            positions.get(oldest_point).copied(),
        )
    });
    assert_eq!(cursor, oldest_position);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_heatmap_cell_shows_the_reading_it_draws(cx: &mut TestAppContext) {
    // Goal: a hover on a cell of the CPU page's heatmap, which the files draw, shows the reading
    // the cell draws, as a hover on a chart shows its second (TASK-224.7 scenario 5).
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open the CPU page over the files, rest the pointer on the heatmap's cell of the middle
    // reading, and read the second the page shows and its temperature.
    let recording = recording_path("files-hover-heatmap");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let middle = newest_second(&page, &context) - 1;

    let cell = heatmap_cell_of(&page, &mut context, middle);
    context.simulate_mouse_move(cell, None, Modifiers::none());
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(middle), Some(55.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_key_steps_the_heatmap_from_the_reading_a_hover_of_it_shows(cx: &mut TestAppContext) {
    // Goal: the heatmap of a page the files draw inspects the reading its hover shows, so a key
    // steps from that reading rather than from the newest (TASK-224.7 scenario 5).
    // Method: append four seconds ending a second ago, open the CPU page over the files, rest
    // the pointer on the heatmap's cell of the third reading, step left with the heatmap
    // focused, and read the second the page shows.
    let recording = recording_path("files-hover-heatmap-step");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 4,
        [(50.0, 0); 4],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let third = newest_second(&page, &context) - 1;
    let cell = heatmap_cell_of(&page, &mut context, third);
    context.simulate_mouse_move(cell, None, Modifiers::none());
    context.run_until_parked();

    step_heatmap_left(&page, &mut context);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(third - 1));
    close_dashboard_window(&mut context, &page);
}

/// Presses the left arrow with the CPU page's heatmap focused, as a person steps it.
pub(super) fn step_heatmap_left(page: &Entity<LiveDashboard>, context: &mut VisualTestContext) {
    let focus = page.read_with(context, |page, _| page.cpu_history_focus.clone().unwrap());
    context.update(|window, cx| focus.focus(window, cx));
    context.simulate_keystrokes("left");
    context.run_until_parked();
}

/// Where the CPU page's heatmap draws the reading of wall second `second`, at the middle row of
/// the cell that ends at that second, as a reading's cell runs from the tick before it.
pub(super) fn heatmap_cell_of(
    page: &Entity<LiveDashboard>,
    context: &mut VisualTestContext,
    second: u64,
) -> gpui::Point<gpui::Pixels> {
    context.simulate_resize(gpui::size(gpui::px(1_000.0), gpui::px(3_600.0)));
    context.run_until_parked();
    let cells = context.debug_bounds("cpu-history-cells").unwrap();
    let fraction = page.read_with(context, |page, _| {
        let history = page.shown_cpu_history().unwrap();
        history.fraction(second * SECOND_NS - SECOND_NS / 2)
    });
    let fraction = num_traits::ToPrimitive::to_f32(&fraction).unwrap();

    gpui::point(
        cells.origin.x + cells.size.width * fraction,
        cells.center().y,
    )
}

/// Rests the pointer on `second` of the CPU chart of `page`, as a person hovers it.
pub(super) fn hover(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    let window = page.read_with(context, |page, _| page.view_window().unwrap());
    let plot = crate::charts::plot_bounds(context.debug_bounds("live-cpu-plot").unwrap());
    let fraction = window.fraction_of(second).unwrap();
    let position = gpui::point(plot.left() + plot.size.width * fraction, plot.center().y);

    context.simulate_mouse_move(position, None, Modifiers::none());
    context.run_until_parked();
}

/// Moves the pointer off the CPU chart, to the window's left edge beside it.
pub(super) fn leave_chart(context: &mut VisualTestContext) {
    let bounds = context.debug_bounds("live-cpu-plot").unwrap();

    context.simulate_mouse_move(
        gpui::point(gpui::px(20.0), bounds.center().y),
        None,
        Modifiers::none(),
    );
    context.run_until_parked();
}

/// The point of `panel` whose reading is of wall second `second`.
pub(super) fn point_of(panel: &crate::data::Panel, second: u64) -> Option<usize> {
    let places = panel.places.as_ref()?;
    places.iter().position(|place| place.second() == second)
}
