//! The automation build's measurement of a show of a window the files draw, which ends at the
//! first frame that draws the seconds the files hold at the show.

use std::io;

use gpui::{Context, Entity, TestAppContext, WindowVisibility};
use recording_files::ReadError;
use recording_files::lifecycle::Recording;

use super::tests::{
    MORNING, append_at, recording_of_a_morning_run, set_mode, wall_second, window_from_files_on,
};
use super::{FilesError, NEWEST_TRAIL_SECONDS};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};

#[gpui::test]
fn a_show_of_a_page_the_files_draw_is_measured_to_the_frame_that_draws_the_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: profile-cycle's sample of a window the files draw ends at the first frame that draws
    // the second the files hold newest at the show, so it times what the user waits for
    // (TASK-224 AC #13).
    // Method: draw Everything of a run of two seconds, report the window hidden, append a
    // third second and move the clock past it, begin the measurement a show begins, draw a frame
    // and have macOS present it, then read the sample.
    let path = recording_path("files-resume-measured");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(
        cx,
        EVERYTHING_ROUTE,
        path,
        MORNING + 1 + NEWEST_TRAIL_SECONDS,
    );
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

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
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
    // Method: draw Everything of a run of two seconds, have macOS hide the window before the
    // dashboard observes it, observe it and tick the page, append a third second and move the
    // clock past it, begin the measurement a show begins, draw a frame, then read the sample.
    let path = recording_path("files-resume-hidden-at-observe");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(
        cx,
        EVERYTHING_ROUTE,
        path,
        MORNING + 1 + NEWEST_TRAIL_SECONDS,
    );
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

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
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
    // Method: draw Everything of a run of two seconds, report the window hidden, let the page
    // enter the recording's directory but not list it, begin the measurement a show begins, draw
    // a frame and have macOS present it, then read the sample.
    let path = recording_path("files-resume-failed");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(
        cx,
        EVERYTHING_ROUTE,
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

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
    let failure = FilesError::Read(ReadError::Unreadable(io::ErrorKind::PermissionDenied));
    assert_eq!(
        sample.map(|sample| sample["sample"]["files_failure"].clone()),
        Some(failure.to_string().into())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_scroll_on_a_page_the_files_draw_is_measured_to_the_frame_that_draws_the_charts_it_shows(
    cx: &mut TestAppContext,
) {
    // Goal: profile-scroll's sample of a scroll that brings a chart into view ends at the first
    // frame that draws every chart in view from the files, since the page learns which charts are
    // in view only once a frame drew them (TASK-224 AC #13).
    // Method: draw Everything of the files in a window short enough to show only its first
    // charts, begin the measurement a scroll begins and scroll the board down in one
    // update, let the window draw what that asks for, and read how many frames the sample
    // counted. Three pass here, since the frame after the scroll's shows one more row, whose
    // charts the frame after that draws.
    let (page, mut context) = everything_short_from_files(cx, "files-resume-scrolled");

    let before = page.update(&mut context, |page, cx| {
        let before = page.resume_begin_scroll(page.resume_scroll_start().unwrap());
        scroll_down(page, cx);
        before
    });
    context.run_until_parked();

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
    assert_eq!(
        sample.map(|sample| sample["sample"]["frames"].clone()),
        Some(3.into())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_scroll_that_shows_no_chart_unread_is_measured_to_its_first_frame(cx: &mut TestAppContext) {
    // Goal: profile-scroll's sample of a scroll whose charts in view all drew from the files
    // before it ends at the scroll's own frame, rather than wait for a frame nothing asks for.
    // Method: draw Everything of the files in a window short enough to show only its first
    // charts, begin the measurement a scroll begins and scroll the board by a few points, which
    // brings no chart into view, in one update, let the window draw what that asks for, and read
    // how many frames the sample counted.
    let (page, mut context) = everything_short_from_files(cx, "files-resume-scrolled-in-place");

    let before = page.update(&mut context, |page, cx| {
        let before = page.resume_begin_scroll(page.resume_scroll_start().unwrap());
        page.list.scroll_by(gpui::px(4.0));
        cx.notify();
        before
    });
    context.run_until_parked();

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
    assert_eq!(
        sample.map(|sample| sample["sample"]["frames"].clone()),
        Some(1.into())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_moved_to_that_the_files_draw_is_measured_to_the_frame_that_draws_its_charts(
    cx: &mut TestAppContext,
) {
    // Goal: profile-navigate's sample of a page the files draw ends at a frame that drew the charts
    // in view of the page moved to from the files at their plot width (TASK-224 AC #13).
    // Method: draw Everything of the files in a window, begin the measurement a move to a page
    // begins and move to Memory in one update, let the window draw what that asks for, and
    // read which page the sample drew.
    let (page, mut context) = everything_short_from_files(cx, "files-resume-moved");

    let before = page.update(&mut context, |page, cx| {
        let before = page.resume_begin_navigation();
        page.navigate("memory-dashboard", cx);
        before
    });
    context.run_until_parked();

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
    let route = sample.map(|sample| sample["sample"]["route"].clone());
    assert_eq!(route, Some("memory-dashboard".into()));
    close_dashboard_window(&mut context, &page);
}

/// Everything drawn from a morning run's files, with measurements on, in a window short
/// enough to show only its first charts, so its later charts are out of view.
fn everything_short_from_files(
    cx: &mut TestAppContext,
    label: &str,
) -> (Entity<LiveDashboard>, gpui::VisualTestContext) {
    let (recording, newest) = recording_of_a_morning_run(label);
    let (page, mut context) = window_from_files_on(
        cx,
        EVERYTHING_ROUTE,
        recording,
        newest + NEWEST_TRAIL_SECONDS,
    );
    context.simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(500.0)));
    context.run_until_parked();
    page.update(&mut context, |page, cx| {
        assert!(page.resume_metrics.enable());
        cx.notify();
    });
    context.run_until_parked();
    (page, context)
}

/// Scrolls the board far enough to bring graphs into view that the first frame left out, as a
/// scroll wheel does.
fn scroll_down(page: &mut LiveDashboard, cx: &mut Context<LiveDashboard>) {
    page.list.scroll_by(gpui::px(900.0));
    cx.notify();
}

#[gpui::test]
fn a_scroll_whose_read_for_its_frame_changes_nothing_is_measured_to_that_frame(
    cx: &mut TestAppContext,
) {
    // Goal: profile-scroll's sample ends at a frame that drew every chart in view from the files,
    // even where it drew them at a plot width they were not read for, once a read for that width
    // changes nothing on screen, since no later frame is asked for to draw them again
    // (TASK-224 AC #13).
    // Method: draw Everything of the files in a short window, begin the measurement a scroll
    // begins and widen the window by a few points, as the list's second layout after a scroll
    // widens a chart, which changes no span of a run of three seconds, let the window draw what
    // that asks for, and read how many frames the sample counted.
    let (page, mut context) = everything_short_from_files(cx, "files-resume-scrolled-wider");

    let before = page.update(&mut context, |page, _| {
        let before = page.resume_begin_scroll(page.resume_scroll_start().unwrap());
        page.list.scroll_by(gpui::px(1.0));
        before
    });
    context.simulate_resize(gpui::size(gpui::px(1328.0), gpui::px(500.0)));
    context.run_until_parked();

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
    assert_eq!(
        sample.map(|sample| sample["sample"]["frames"].clone()),
        Some(1.into())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_switch_is_measured_to_the_frame_of_the_range_picked(cx: &mut TestAppContext) {
    // Goal: profile-range times what the user waits for after a pick on the range picker, the
    // charts of the range picked, not the frames that draw the range before it meanwhile.
    // Method: draw Memory of a run of three seconds, begin the measurement a range switch
    // begins and pick five minutes, which draws a frame while the files are read for longer than
    // one waits, then let the read end and its frame draw, and read the sample at each.
    let (recording, newest) = recording_of_a_morning_run("files-resume-switch");
    let (page, mut context) = window_from_files_on(
        cx,
        "memory-dashboard",
        recording,
        newest + NEWEST_TRAIL_SECONDS,
    );
    let sample_of = |context: &gpui::VisualTestContext, before| {
        page.read_with(context, |page, _| {
            let sample = page.resume_metrics.after(before).unwrap();
            sample.map(|sample| sample["sample"]["route"].clone())
        })
    };

    context.executor().set_block_on_ticks(0..=0);
    let before = page.update(&mut context, |page, cx| {
        assert!(page.resume_metrics.enable());
        let before = page.resume_begin_switch();
        page.set_range(crate::time_range::Range::minutes(5), cx);
        before
    });
    context.update(gpui::Window::simulate_next_frame);
    assert!(page.read_with(&context, |page, _| page.files_loading()));
    assert_eq!(sample_of(&context, before), None);

    context.run_until_parked();
    context.update(gpui::Window::simulate_next_frame);

    assert_eq!(sample_of(&context, before), Some("memory-dashboard".into()));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hold_on_a_page_the_files_draw_is_measured_to_the_frame_of_the_held_second(
    cx: &mut TestAppContext,
) {
    // Goal: profile-hold's sample ends at the first frame that draws the held second's reading,
    // so it times what the user waits for after a click on a chart.
    // Method: draw Memory of a run of three seconds, begin the measurement a hold begins,
    // hold the oldest second, draw a frame, then read the second the sample names.
    let (recording, newest) = recording_of_a_morning_run("files-resume-hold");
    let (page, mut context) = window_from_files_on(
        cx,
        "memory-dashboard",
        recording,
        newest + NEWEST_TRAIL_SECONDS,
    );

    let before = page.update(&mut context, |page, cx| {
        assert!(page.resume_metrics.enable());
        let before = page.resume_begin_hold();
        page.pin_second(MORNING, cx);
        before
    });
    context.run_until_parked();
    context.update(gpui::Window::simulate_next_frame);

    let sample = page.read_with(&context, |page, _| {
        page.resume_metrics.after(before).unwrap()
    });
    let sample = sample.map(|sample| sample["sample"]["second"].clone());
    assert_eq!(sample, Some(MORNING.into()));
    close_dashboard_window(&mut context, &page);
}
