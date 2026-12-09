use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use recording_files::lifecycle::Recording;

use super::hold_tests::newest_second;
use super::tests::{append_readouts, now_second, window_from_files_on};
use super::worker_tests::reads_a_page;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::recording_path;

#[gpui::test]
fn a_hovered_second_s_readouts_read_that_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: a hover on a page the files draw shows the hovered second's readings, read from the
    // files, and asks the page's reader nothing (TASK-224.7 scenario 5).
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open the CPU page over the files, rest the pointer on the oldest second of its CPU chart,
    // and read the temperature its readouts give and the live reader's mailbox.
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

/// Rests the pointer on `second` of the CPU chart of `page`, as a person hovers it.
fn hover(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    let window = page.read_with(context, |page, _| page.view_window().unwrap());
    let plot = crate::charts::plot_bounds(context.debug_bounds("live-cpu-plot").unwrap());
    let fraction = window.fraction_of(second).unwrap();
    let position = gpui::point(plot.left() + plot.size.width * fraction, plot.center().y);

    context.simulate_mouse_move(position, None, Modifiers::none());
    context.run_until_parked();
}
