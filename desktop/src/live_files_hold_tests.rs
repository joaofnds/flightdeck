use gpui::{Entity, TestAppContext, VisualTestContext};

use recording_files::lifecycle::Recording;

use super::tests::{append_readouts, now_second, recording_of_every_reading, window_from_files_on};
use super::worker_tests::reads_a_page;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::recording_path;

#[gpui::test]
fn a_second_held_on_a_page_the_files_draw_asks_its_reader_nothing(cx: &mut TestAppContext) {
    // Goal: a second held on a page the files draw is read from the files, so the page asks its
    // reader for nothing, which would read the held second from the ring (TASK-224 AC #7;
    // TASK-224.7 scenario 1).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and look in the live reader's mailbox for a
    // page to read.
    let recording = recording_of_every_reading("files-hold-unasked");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    assert!(!reads_a_page(&page, &context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_s_readouts_read_that_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: the readouts of a page the files draw show the held second's readings rather than
    // the newest second's (TASK-224 AC #7; TASK-224.7 scenario 2).
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open the CPU page over the files, hold the oldest second, and read the temperature its
    // readouts give.
    let recording = recording_path("files-hold-readouts");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, Some(50.0));
    close_dashboard_window(&mut context, &page);
}

/// Holds `second` on `page`, as a click on a chart does.
fn hold(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    page.update(context, |page, cx| page.pin_second(second, cx));
    context.run_until_parked();
}

/// The newest second the files drew on `page`.
fn newest_second(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| page.files_anchor().unwrap().context_last)
}
