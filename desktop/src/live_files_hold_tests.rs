use gpui::{Entity, TestAppContext, VisualTestContext};

use super::tests::{now_second, recording_of_every_reading, window_from_files_on};
use super::worker_tests::reads_a_page;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;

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

/// Holds `second` on `page`, as a click on a chart does.
fn hold(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    page.update(context, |page, cx| page.pin_second(second, cx));
    context.run_until_parked();
}

/// The newest second the files drew on `page`.
fn newest_second(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| page.files_anchor().unwrap().context_last)
}
