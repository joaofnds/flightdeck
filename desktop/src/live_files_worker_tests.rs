use gpui::{Entity, TestAppContext, VisualTestContext};

use super::tests::{now_second, recording_of_every_reading, window_from_files_on};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboard::input_tests::source_mode::LiveRecording;

macro_rules! unasked_page_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: in a test build given `--files`, a page the files draw asks its reader for
            // nothing while it follows the newest second, so it reads no LiveSession, which the
            // reader reads only for a command (TASK-224 AC #2; TASK-224.6 scenario 21).
            // Method: append three seconds of every reading ending a second ago, open the page
            // over the files in a window, which ticks it, and look in its live reader's mailbox
            // for a page to read.
            let recording = recording_of_every_reading(concat!("files-unasked-", $route));

            let (page, mut context) = window_from_files_on(cx, $route, recording, now_second());

            assert!(!reads_a_page(&page, &context));
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

unasked_page_cases! {
    an_overview_drawn_from_the_files_asks_its_reader_nothing, "overview";
    a_cpu_page_drawn_from_the_files_asks_its_reader_nothing, "cpu";
    a_memory_page_drawn_from_the_files_asks_its_reader_nothing, "memory";
    a_gpu_page_drawn_from_the_files_asks_its_reader_nothing, "gpu";
    a_storage_page_drawn_from_the_files_asks_its_reader_nothing, "storage";
    an_energy_page_drawn_from_the_files_asks_its_reader_nothing, "energy";
    a_network_page_drawn_from_the_files_asks_its_reader_nothing, "network";
    a_battery_page_drawn_from_the_files_asks_its_reader_nothing, "battery";
    an_apps_page_drawn_from_the_files_asks_its_reader_nothing, "apps";
    a_computer_page_drawn_from_the_files_asks_its_reader_nothing, "computer";
}

#[gpui::test]
fn another_page_the_files_draw_asks_the_reader_nothing(cx: &mut TestAppContext) {
    // Goal: a page the files draw, opened from another they draw, asks its reader for nothing,
    // as an App picked or a hold let go asks through the same request (TASK-224.6 scenario 22).
    // Method: open the CPU page over the files of three seconds of every reading, open the
    // Memory page from it, and look in the live reader's mailbox for a page to read.
    let recording = recording_of_every_reading("files-unasked-another-page");
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());

    navigate(&page, &mut context, "memory");

    assert!(!reads_a_page(&page, &context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_rests_the_reader_of_the_page_it_left(cx: &mut TestAppContext) {
    // Goal: opening a page the files draw from one its reader reads rests the reader, which
    // otherwise goes on reading the page left (TASK-224.6 scenario 23).
    // Method: open the Self page, which the files do not draw, over the files of three seconds
    // of every reading, open the CPU page from it, and look in the live reader's mailbox for a
    // page to read before and after.
    let recording = recording_of_every_reading("files-rests-the-page-left");
    let (page, mut context) = window_from_files_on(cx, "self", recording, now_second());
    let before = reads_a_page(&page, &context);

    navigate(&page, &mut context, "cpu");

    assert_eq!((before, reads_a_page(&page, &context)), (true, false));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_do_not_draw_asks_the_reader_for_its_readings(cx: &mut TestAppContext) {
    // Goal: a page the files do not draw, opened from one they draw, asks its reader for its
    // readings, though the reader rested (TASK-224.6 scenario 24).
    // Method: open the CPU page over the files of three seconds of every reading, open the
    // Self page from it, and look in the live reader's mailbox for a page to read.
    let recording = recording_of_every_reading("files-asks-for-self");
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());

    navigate(&page, &mut context, "self");

    assert!(reads_a_page(&page, &context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_rests_a_reader_asked_since_it_rested(cx: &mut TestAppContext) {
    // Goal: a page the files draw rests a reader that rested once and has since been asked for a
    // page the files do not draw, before the reader answers (TASK-224.6 scenario 25).
    // Method: open the CPU page over the files of three seconds of every reading, which rests
    // its reader, open the Self page from it and the Memory page before any reply, and look in
    // the live reader's mailbox for a page to read.
    let recording = recording_of_every_reading("files-rests-a-reader-asked-since");
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    navigate(&page, &mut context, "self");

    navigate(&page, &mut context, "memory");

    assert!(!reads_a_page(&page, &context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_lets_the_store_take_in_nothing(cx: &mut TestAppContext) {
    // Goal: a window whose page the files draw keeps the Store from taking in the live Mac's
    // readings, which the files bring (TASK-224 AC #2; TASK-224.6 scenario 27).
    // Method: install a Store over a live recording, open the Self page, which the files do not
    // draw, over the files of three seconds of every reading, then open the CPU page from it and
    // tick it, asking whether the Store runs before and after.
    install_a_store(cx);
    let recording = recording_of_every_reading("files-store-inactive");
    let (page, mut context) = window_from_files_on(cx, "self", recording, now_second());
    let before = context.read(crate::live_dashboard::store_active);

    navigate(&page, &mut context, "cpu");
    page.update(&mut context, LiveDashboard::tick);

    let after = context.read(crate::live_dashboard::store_active);
    assert_eq!((before, after), (true, false));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_computer_page_the_files_draw_lets_the_store_take_in_nothing(cx: &mut TestAppContext) {
    // Goal: the files bring the Computer page's facts, so a window that shows it keeps the Store
    // from taking in the live Mac's readings, as the pages of charts do (TASK-224.8 observation 1).
    // Method: install a Store over a live recording, open the Self page, which the files do not
    // draw, over the files of three seconds of every reading, then open the Computer page from it
    // and tick it, asking whether the Store runs before and after.
    install_a_store(cx);
    let recording = recording_of_every_reading("files-store-inactive-computer");
    let (page, mut context) = window_from_files_on(cx, "self", recording, now_second());
    let before = context.read(crate::live_dashboard::store_active);

    navigate(&page, &mut context, "computer");
    page.update(&mut context, LiveDashboard::tick);

    let after = context.read(crate::live_dashboard::store_active);
    assert_eq!((before, after), (true, false));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_do_not_draw_runs_the_store(cx: &mut TestAppContext) {
    // Goal: a page the files do not draw, opened from one they draw, runs the Store again, which
    // brings the page's readings (TASK-224.6 scenario 28).
    // Method: install a Store over a live recording, open the CPU page over the files of three
    // seconds of every reading, then open the Self page from it and tick it, and ask whether the
    // Store runs.
    install_a_store(cx);
    let recording = recording_of_every_reading("files-store-active-again");
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());

    navigate(&page, &mut context, "self");
    page.update(&mut context, LiveDashboard::tick);

    assert!(context.read(crate::live_dashboard::store_active));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_shown_again_lets_the_store_take_in_nothing(cx: &mut TestAppContext) {
    // Goal: a window whose page the files draw keeps the Store from taking in the live Mac's
    // readings from the moment macOS shows it again, not only from its next tick (TASK-224.6
    // scenario 29).
    // Method: install a Store over a live recording, open the CPU page over the files of three
    // seconds of every reading, report the window hidden and then shown as macOS does, and ask
    // whether the Store runs, with no tick between.
    install_a_store(cx);
    let recording = recording_of_every_reading("files-store-shown-again");
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());

    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
    });
    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(true, cx);
    });

    assert!(!context.read(crate::live_dashboard::store_active));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_lets_the_store_take_in_nothing_once_observed(cx: &mut TestAppContext) {
    // Goal: a window whose page the files draw keeps the Store from taking in the live Mac's
    // readings from the moment its dashboard starts observing whether macOS shows the window,
    // as the app does at launch, not only from its next tick (TASK-224.6 scenario 30).
    // Method: install a Store over a live recording, open the CPU page over the files of three
    // seconds of every reading in a window macOS shows, then have the dashboard observe the
    // window, and ask whether the Store runs, with no tick between.
    install_a_store(cx);
    let recording = recording_of_every_reading("files-store-observed");
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    context.update(|_, cx| crate::live_dashboard::set_store_active(true, cx));

    context.update(|window, cx| crate::live_dashboard::observe_visibility(&page, window, cx));

    assert!(!context.read(crate::live_dashboard::store_active));
    close_dashboard_window(&mut context, &page);
}

/// Installs a Store over a live recording, as the app does before it opens a window.
fn install_a_store(cx: &mut TestAppContext) {
    let mut live = LiveRecording::new();
    live.publish();
    let store = live.start_store();
    cx.update(|cx| crate::live_dashboard::install_store(store, cx));
}

/// Opens page `route` in the window of `page`, as the sidebar does.
pub(super) fn navigate(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, route: &str) {
    page.update(context, |page, cx| page.navigate(route, cx));
    context.run_until_parked();
}

/// Whether the live reader of `page`'s window would read a page at its next step.
pub(super) fn reads_a_page(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> bool {
    page.read_with(context, |page, _| page.worker.reads_a_page().unwrap())
}
