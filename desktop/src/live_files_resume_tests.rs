//! The automation build's measurement of a show of a window the files draw, which ends at the
//! first frame that draws the seconds the files hold at the show.

use std::io;

use gpui::{TestAppContext, WindowVisibility};
use recording_files::ReadError;
use recording_files::lifecycle::Recording;

use super::tests::{MORNING, append_at, set_mode, wall_second, window_from_files_on};
use super::{FilesError, NEWEST_TRAIL_SECONDS};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};

#[gpui::test]
fn a_show_of_a_page_the_files_draw_is_measured_to_the_frame_that_draws_the_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: profile-cycle's sample of a window the files draw ends at the first frame that draws
    // the second the files hold newest at the show, so it times what the user waits for
    // (TASK-224 AC #13).
    // Method: draw the Overview of a run of two seconds, report the window hidden, append a
    // third second and move the clock past it, begin the measurement a show begins, draw a frame
    // and have macOS present it, then read the sample.
    let path = recording_path("files-resume-measured");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) =
        window_from_files_on(cx, "overview", path, MORNING + 1 + NEWEST_TRAIL_SECONDS);
    page.update(&mut context, |page, cx| {
        assert!(page.resume_metrics.enable());
        page.observe_visibility_callback(false, cx);
    });
    append_at(&mut appender, MORNING + 2, 2);
    page.update(&mut context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS));
    });

    let before = page.update(&mut context, |page, cx| {
        let before = page.resume_begin_reading();
        cx.notify();
        before
    });
    context.run_until_parked();
    context.update(gpui::Window::simulate_next_frame);

    let sample = page.read_with(&context, |page, _| page.resume_metrics.after(before));
    assert_eq!(
        sample.map(|sample| sample["sample"]["second"].clone()),
        Some((MORNING + 2).into())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_show_of_a_window_hidden_as_it_began_following_macos_draws_the_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: a window macOS already hid as the dashboard began observing it, as a controlled
    // window's is at profile-resume, holds its read of the files as one before a hide, so its
    // show draws the second the files hold newest at the show, not one read while it was hidden
    // (TASK-224 AC #13).
    // Method: draw the Overview of a run of two seconds, have macOS hide the window before the
    // dashboard observes it, observe it and tick the page, append a third second and move the
    // clock past it, begin the measurement a show begins, draw a frame, then read the sample.
    let path = recording_path("files-resume-hidden-at-observe");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) =
        window_from_files_on(cx, "overview", path, MORNING + 1 + NEWEST_TRAIL_SECONDS);
    let window = context.update(|window, _| window.window_handle());
    context.simulate_window_visibility_change(window, WindowVisibility::Hidden);
    context.update(|window, cx| {
        assert!(page.update(cx, |page, _| page.resume_metrics.enable()));
        crate::live_dashboard::observe_visibility(&page, window, cx);
    });
    page.update(&mut context, LiveDashboard::tick);
    append_at(&mut appender, MORNING + 2, 2);
    page.update(&mut context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS));
    });

    let before = page.update(&mut context, |page, cx| {
        let before = page.resume_begin_reading();
        cx.notify();
        before
    });
    context.run_until_parked();
    context.update(gpui::Window::simulate_next_frame);

    let sample = page.read_with(&context, |page, _| page.resume_metrics.after(before));
    assert_eq!(
        sample.map(|sample| sample["sample"]["second"].clone()),
        Some((MORNING + 2).into())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_show_whose_read_of_the_files_failed_names_the_failure(cx: &mut TestAppContext) {
    // Goal: profile-cycle's sample of a show whose read of the files failed says why, so a run
    // counts it as a failed show and not as a frame that drew the newest second (TASK-224 AC #13).
    // Method: draw the Overview of a run of two seconds, report the window hidden, let the page
    // enter the recording's directory but not list it, begin the measurement a show begins, draw
    // a frame and have macOS present it, then read the sample.
    let path = recording_path("files-resume-failed");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(
        cx,
        "overview",
        path.clone(),
        MORNING + 1 + NEWEST_TRAIL_SECONDS,
    );
    page.update(&mut context, |page, cx| {
        assert!(page.resume_metrics.enable());
        page.observe_visibility_callback(false, cx);
    });
    set_mode(&path, 0o300);

    let before = page.update(&mut context, |page, cx| {
        let before = page.resume_begin_reading();
        cx.notify();
        before
    });
    context.run_until_parked();
    context.update(gpui::Window::simulate_next_frame);
    set_mode(&path, 0o700);

    let sample = page.read_with(&context, |page, _| page.resume_metrics.after(before));
    let failure = FilesError::Read(ReadError::Unreadable(io::ErrorKind::PermissionDenied));
    assert_eq!(
        sample.map(|sample| sample["sample"]["files_failure"].clone()),
        Some(failure.to_string().into())
    );
    close_dashboard_window(&mut context, &page);
}
