use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{FOOTPRINT_BYTES, Second, USER_NS};

use super::hold_tests::newest_second;
use super::recordings::{app_process, cpu, recording_of_apps, two_apps};
use super::tests::{
    MORNING, SECOND_NS, append_readouts, append_run_readouts, graph_reading, narrowed_to_spans,
    now_second, set_mode, temperature_shown, wall_second, window_from_files_on,
};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_hover::Target;
use crate::live_hover::timings::tests::TimedHover;
use crate::live_plot::Look;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};
use crate::time_range::Range;

#[gpui::test]
fn scrubbing_watched_seconds_checks_the_last_reading_after_the_pointer_stops(
    cx: &mut TestAppContext,
) {
    // Each move shows the plotted rows immediately. Only the last needs the
    // separate read that checks the preceding CPU interval.
    let path = recording_path("files-hover-watched");
    let (recording, page, mut context) = watched(cx, path);
    let reads = |context: &VisualTestContext| {
        page.read_with(context, |page, _| {
            super::tests::page_files_read(page.files_chart.as_ref().unwrap())
        })
    };
    let before = reads(&context);

    for (offset, temperature) in [(0, 50.0), (1, 55.0), (0, 50.0)] {
        hover(&page, &mut context, MORNING + offset);
        page.read_with(&context, |page, _| {
            assert_eq!(page.shown_second(), Some(MORNING + offset));
            assert_eq!(temperature_shown(page), Some(temperature));
            assert!(page.preview_awaiting_reply());
        });
        context.executor().advance_clock(Duration::from_millis(20));
        context.run_until_parked();
        assert_eq!(reads(&context), before);
    }

    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    page.read_with(&context, |page, _| {
        assert!(!page.preview_awaiting_reply());
        assert_eq!(page.shown_second(), Some(MORNING));
    });
    assert!(reads(&context) > before);

    // An append brings the next second under the pointer, which is a preview of its own.
    hover(&page, &mut context, MORNING + 1);
    append_run_readouts(&recording, [2; 16], MORNING + 3, [(70.0, 0)]);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    assert_eq!(newest_second(&page, &context), MORNING + 3);
    let shown =
        |context: &VisualTestContext| page.read_with(context, |page, _| page.shown_second());
    assert_eq!(shown(&context), Some(MORNING + 2));
    assert!(page.read_with(&context, |page, _| page.preview_awaiting_reply()));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_check_that_finds_the_hovered_reading_as_shown_draws_no_frame(cx: &mut TestAppContext) {
    // Goal: under a pointer at rest a second passes every second, and each drew the window once
    // more for a check that changed nothing on it.
    // Method: hover a second until its check has read what the page shows, hover the next, and
    // count the page's frames while the check of that one reads the files.
    let path = recording_path("files-hover-checked");
    let (_recording, page, mut context) = watched(cx, path);
    let checked = Duration::from_millis(100);
    hover(&page, &mut context, MORNING);
    context.executor().advance_clock(checked);
    context.run_until_parked();
    hover(&page, &mut context, MORNING + 1);
    let drawn = page.read_with(&context, |page, _| {
        assert!(page.preview_awaiting_reply());
        page.renders
    });

    context.executor().advance_clock(checked);
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert!(!page.preview_awaiting_reply());
        assert_eq!(page.renders, drawn);
        assert_eq!(temperature_shown(page), Some(55.0));
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn reduced_motion_checks_the_reading_that_replaces_the_hover_on_append(cx: &mut TestAppContext) {
    // With no slide the next second reaches the pointer at once.
    // Check its plotted value immediately and again after the preview settles.
    let path = recording_path("files-hover-watched-reduced");
    let (recording, page, mut context) = watched(cx, path);
    context.update(|_, cx| cx.set_reduce_motion(true));
    hover(&page, &mut context, MORNING + 1);

    append_run_readouts(&recording, [2; 16], MORNING + 3, [(70.0, 0)]);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING + 2));
        assert_eq!(temperature_shown(page), Some(60.0));
        assert!(page.preview_awaiting_reply());
    });
    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING + 2));
        assert_eq!(temperature_shown(page), Some(60.0));
        assert!(!page.preview_awaiting_reply());
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn arrow_steps_show_and_mark_each_second_at_once(cx: &mut TestAppContext) {
    // Goal: holding an arrow key down shows each second it passes, with the line standing there,
    // without waiting for the files, which are read for the last one too.
    // Method: step twice inside one repeat interval, with a poll before each paint.
    let path = recording_path("files-step-watched");
    let (_recording, page, mut context) = watched(cx, path);

    for (second, temperature) in [(MORNING + 1, 55.0), (MORNING, 50.0)] {
        page.update(&mut context, |page, cx| {
            page.chart_step(-1, cx);
            page.files_chart_tick(cx);
        });
        context.run_until_parked();
        page.read_with(&context, |page, _| {
            assert_eq!(page.shown_second(), Some(second));
            assert_eq!(page.pinned_second(), Some(second));
            assert_eq!(temperature_shown(page), Some(temperature));
        });
        context.executor().advance_clock(Duration::from_millis(20));
    }

    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    assert!(page.read_with(&context, |page, _| page.held_reading().unwrap().complete));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_step_into_an_earlier_run_uses_that_runs_boot_time(cx: &mut TestAppContext) {
    // The later run booted after the earlier reading. Even before the
    // preview timer fires, the earlier second must show its own uptime.
    let path = recording_path("files-step-boot");
    let recording = Recording::open(&path).unwrap();
    for (run, first, boot) in [(1, MORNING, MORNING - 60), (2, MORNING + 3, MORNING + 3)] {
        let facts = recording_files::facts::Facts {
            boot_wall_ns: Some(boot * SECOND_NS),
            ..super::recordings::THIS_MAC
        };
        super::recordings::append_ticks(&recording, [run; 16], &facts, first);
    }
    let (page, mut context) =
        super::tests::window_from_files_after(cx, EVERYTHING_ROUTE, path, MORNING + 6, |page| {
            page.files_chart_wake_with(std::sync::Arc::new(|| {}));
        });

    page.update(&mut context, |page, cx| page.chart_step(-3, cx));
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING + 2));
        assert_eq!(page.shown_summary()["uptime_seconds"], 62);
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_watched_hover_rechecks_access_when_the_pointer_stops(cx: &mut TestAppContext) {
    // A permission change may not wake the watch. Check the final hover
    // independently and withdraw the preview if its files are unreadable.
    let path = recording_path("files-hover-access");
    let (_recording, page, mut context) = watched(cx, path.clone());
    set_mode(&path, 0o300);
    hover(&page, &mut context, MORNING);
    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    set_mode(&path, 0o700);

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), None);
        assert_eq!(
            TimedHover::latest(&page.hover_timings),
            [TimedHover::unfinished(EVERYTHING_ROUTE, MORNING)]
        );
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_tick_or_append_between_pointer_input_and_paint_keeps_the_cursor_moving(
    cx: &mut TestAppContext,
) {
    // Deliver a timer tick and then a watch wake before the corresponding
    // frames. Neither can pin the next frame to the worker's old selection.
    let path = recording_path("files-hover-before-paint");
    let (recording, page, mut context) = watched(cx, path);
    context.update(|window, cx| {
        for (index, offset) in [0, 1, 0].into_iter().enumerate() {
            page.update(cx, |page, cx| {
                page.hover_reading_target(
                    "board-cpu-plot".into(),
                    Target::of_second(MORNING + offset),
                    Instant::now(),
                    cx,
                );
                if index == 1 {
                    append_run_readouts(&recording, [2; 16], MORNING + 3, [(70.0, 0)]);
                    page.files_chart_wake(cx);
                } else {
                    page.files_chart_tick(cx);
                }
            });
            window.refresh();
            window.draw(cx).clear(cx);
            let drawn = page.read(cx);
            assert_eq!(drawn.shown_second(), Some(MORNING + offset));
            let expected = if offset == 0 { 50.0 } else { 55.0 };
            assert_eq!(temperature_shown(drawn), Some(expected));
            assert_eq!(drawn.files_loading(), index != 0);
        }
    });
    context.run_until_parked();
    assert_eq!(newest_second(&page, &context), MORNING + 3);
    // The append brought the new plot, even though its own selection is
    // obsolete. Only the final preview still needs its separate check.
    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING));
        assert_eq!(temperature_shown(page), Some(50.0));
        assert!(page.preview_awaiting_reply());
        assert!(!page.files_loading());
    });
    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    assert!(!page.read_with(&context, |page, _| page.preview_awaiting_reply()));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn opening_another_recording_cancels_the_wait_for_a_hover(cx: &mut TestAppContext) {
    // The opening read borrows the old queue's owner. Its hover must not
    // restart the queue and retire that owner while the new recording opens.
    let path = recording_path("files-hover-switch");
    let (_recording, page, mut context) = watched(cx, path);
    let other = recording_path("files-hover-other");
    append_readouts(&Recording::open(&other).unwrap(), MORNING, [(65.0, 0)]);
    hover(&page, &mut context, MORNING + 1);
    page.update(&mut context, |page, cx| {
        assert!(page.preview_awaiting_reply());
        page.begin_recording(other, cx).detach();
        assert!(page.files_chart.as_ref().unwrap().opening_wake);
    });
    context.run_until_parked();
    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    assert_eq!(newest_second(&page, &context), MORNING);
    close_dashboard_window(&mut context, &page);
}

fn watched(
    cx: &mut TestAppContext,
    path: std::path::PathBuf,
) -> (Recording, Entity<LiveDashboard>, VisualTestContext) {
    let recording = Recording::open(&path).unwrap();
    append_readouts(&recording, MORNING, [(50.0, 0), (55.0, 1), (60.0, 2)]);
    // Deliver wakes explicitly at the point in the frame each test needs.
    let (page, context) =
        super::tests::window_from_files_after(cx, EVERYTHING_ROUTE, path, MORNING + 4, |page| {
            page.files_chart_wake_with(std::sync::Arc::new(|| {}));
        });
    (recording, page, context)
}

#[gpui::test]
fn every_hover_frame_names_the_reading_its_readouts_and_table_show(cx: &mut TestAppContext) {
    // Draw inside one dispatch so no deferred callback can repair an earlier
    // frame. Cross a gap in both directions and then leave the chart.
    let path = recording_path("files-hover-frames");
    let recording = Recording::open(&path).unwrap();
    append_readouts(&recording, MORNING, [(50.0, 0), (55.0, 1), (60.0, 2)]);
    append_run_readouts(&recording, [2; 16], MORNING + 4, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 5);

    context.update(|window, cx| {
        for (offset, expected) in [
            (0, Some(50.0)),
            (3, None),
            (1, Some(55.0)),
            (4, Some(70.0)),
            (3, None),
            (2, Some(60.0)),
        ] {
            let second = MORNING + offset;
            page.update(cx, |page, cx| {
                page.hover_reading_target(
                    "board-cpu-plot".into(),
                    Target::of_second(second),
                    Instant::now(),
                    cx,
                );
            });
            window.refresh();
            window.draw(cx).clear(cx);

            let drawn = page.read(cx);
            assert_eq!(drawn.shown_second(), Some(second));
            assert_eq!(temperature_shown(drawn), expected);
            let table = drawn.files_board_table().and_then(|table| table.second);
            assert_eq!(table, Some(second));
        }

        page.update(cx, LiveDashboard::end_reading_preview);
        window.refresh();
        window.draw(cx).clear(cx);
        assert_eq!(page.read(cx).shown_second(), Some(MORNING + 4));
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_s_readouts_read_that_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: a hover on a page the files draw shows the hovered second's readings, read from the
    // files.
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open Heat and power over the files, rest the pointer on the oldest second of its processor
    // chart, and read the temperature its readouts give.
    let recording = recording_path("files-hover-readouts");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let celsius = page.read_with(&context, |page, _| temperature_shown(page));
    assert_eq!(celsius, Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_second_the_page_shows(cx: &mut TestAppContext) {
    // Goal: the second a page the files draw names beside its readouts is the hovered one while
    // the pointer rests on it, so the readouts and their second agree.
    // Method: open Everything over the files of three seconds, rest the pointer on the oldest
    // second of its processor chart, and read the second the page shows.
    let recording = recording_path("files-hover-second");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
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
    // failed read left them read in part.
    // Method: append three seconds ending a second ago at 50, 55 and 61.5 degrees, open Heat and
    // power over the files, which shows the newest, let the page enter the recording's directory
    // but not list it, rest the pointer on the oldest second of its processor chart, whose read
    // fails, and read the second the page shows and count its charts.
    let recording = recording_path("files-hover-failed");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) =
        window_from_files_on(cx, "power-dashboard", recording.clone(), now_second());
    let oldest = newest_second(&page, &context) - 2;
    set_mode(&recording, 0o300);

    hover(&page, &mut context, oldest);

    set_mode(&recording, 0o700);
    let shown = page.read_with(&context, |page, _| (page.shown_second(), page.panels.len()));
    assert_eq!(shown, (None, 0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_whose_files_read_failed_is_timed_as_unfinished(cx: &mut TestAppContext) {
    // Goal: the hover timings the control socket reports count a hover whose files read failed
    // as unfinished, not as a hover whose readings arrived, so a failing read does not pass for
    // a fast one.
    // Method: append three seconds ending a second ago, open Everything over the files, let the
    // page enter the recording's directory but not list it, rest the pointer on the oldest second
    // of its processor chart, whose read fails, and read the page's hover timings.
    let recording = recording_path("files-hover-failed-timed");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) =
        window_from_files_on(cx, EVERYTHING_ROUTE, recording.clone(), now_second());
    let oldest = newest_second(&page, &context) - 2;
    set_mode(&recording, 0o300);

    hover(&page, &mut context, oldest);

    set_mode(&recording, 0o700);
    let timed = page.read_with(&context, |page, _| TimedHover::latest(&page.hover_timings));
    assert_eq!(timed, [TimedHover::unfinished(EVERYTHING_ROUTE, oldest)]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_s_timing_ends_once_the_files_read_its_second(cx: &mut TestAppContext) {
    // Goal: the hover timings the control socket reports time a hover on a page the files draw
    // up to the files' read of the hovered second, which brings its readings, so a measurement
    // of the hover measures that read.
    // Method: open Everything over the files of three seconds, rest the pointer on the oldest
    // second of its processor chart, and read the page's hover timings.
    let recording = recording_path("files-hover-timed");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let timed = page.read_with(&context, |page, _| TimedHover::latest(&page.hover_timings));
    assert_eq!(timed, [TimedHover::complete(EVERYTHING_ROUTE, oldest)]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_tick_before_the_files_read_a_hovered_second_ends_no_timing(cx: &mut TestAppContext) {
    // Goal: a tick of the page between a hover and the files' read of its second leaves the hover
    // timed, so the timing still ends at that read rather than at the tick .
    // Method: open Everything over the files of three seconds, hover its oldest second and tick
    // the hover before the page draws a frame, which reads the files, and read the hover timings
    // the tick left.
    let recording = recording_path("files-hover-ticked");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    let timed = page.update(&mut context, |page, cx| {
        let target = Target::of_second(oldest);
        page.hover_reading_target("board-cpu".into(), target, Instant::now(), cx);
        page.preview_tick(cx);
        TimedHover::latest(&page.hover_timings)
    });

    assert_eq!(timed, []);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_s_end_shows_the_newest_second_again(cx: &mut TestAppContext) {
    // Goal: once the pointer leaves the chart, a page the files draw shows the newest second's
    // readings again, as before the hover.
    // Method: open Heat and power over the files of three seconds whose CPU reads 50, 55 and 61.5
    // degrees, rest the pointer on the oldest second of its processor chart, move it off the
    // chart, and read the temperature the readouts give.
    let recording = recording_path("files-hover-left");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    hover(&page, &mut context, oldest);

    leave_chart(&mut context);

    let celsius = page.read_with(&context, |page, _| temperature_shown(page));
    assert_eq!(celsius, Some(61.5));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn hiding_the_window_during_a_hover_ends_it(cx: &mut TestAppContext) {
    // Goal: hiding a window ends the hover it showed, so the page shows its newest second again
    // when the window returns.
    // Method: open Heat and power over the files of three seconds whose CPU reads 50, 55 and 61.5
    // degrees, rest the pointer on the oldest second, report the window hidden as macOS does and
    // step the page, then read the hover and the temperature the readouts give.
    let recording = recording_path("files-hover-hidden");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    hover(&page, &mut context, oldest);

    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
        page.tick(cx);
    });

    let shown = page.read_with(&context, |page, _| {
        let celsius = temperature_shown(page);
        (page.preview.is_some(), celsius)
    });
    assert_eq!(shown, (false, Some(61.5)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_on_a_page_the_files_draw_reads_live_while_they_keep_up(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a chart of a page the files draw, the page says it is live
    // as long as the files' newest second keeps up with the clock, since the charts go on
    // following the newest second under a hover.
    // Method: append three seconds ending a second ago, open Everything over the files, rest the
    // pointer on the oldest second of its processor chart, and read its status a second after the
    // newest.
    let recording = recording_path("files-hover-status");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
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
    //.
    // Method: open Everything over the files of three seconds, rest the pointer on the oldest
    // second of its processor chart, and read which point the chart shows and which point is the
    // oldest second's.
    let recording = recording_path("files-hover-point");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let (shown, oldest_point) = page.read_with(&context, |page, cx| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "board-cpu")
            .unwrap();
        (
            page.chart_look(cpu, Look::Page, cx).index,
            point_of(cpu, oldest).unwrap(),
        )
    });
    assert_eq!(shown, Some(oldest_point));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_where_the_chart_s_cursor_stands(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a second of a chart of a page the files draw, the chart's
    // cursor stands at that second's point.
    // Method: open Everything over the files of three seconds, rest the pointer on the oldest
    // second of its processor chart, and read where the cursor stands and where the oldest second's
    // point stands.
    let recording = recording_path("files-hover-cursor");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hover(&page, &mut context, oldest);

    let (cursor, oldest_position) = page.read_with(&context, |page, cx| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "board-cpu")
            .unwrap();
        let oldest_point = point_of(cpu, oldest).unwrap();
        let positions = cpu.positions.as_ref().unwrap();
        (
            page.chart_look(cpu, Look::Page, cx).cursor,
            positions.get(oldest_point).copied(),
        )
    });
    let apart = cursor.unwrap() - oldest_position.unwrap();
    assert!(apart.abs() < 0.000_1, "{apart}");
    close_dashboard_window(&mut context, &page);
}

/// Rests the pointer on `second` of the CPU chart of `page`, as a person hovers it.
pub(super) fn hover(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    hover_on(page, context, "board-cpu-plot", second);
}

/// Moves the pointer off the CPU chart, to the window's left edge beside it.
pub(super) fn leave_chart(context: &mut VisualTestContext) {
    let bounds = context.debug_bounds("board-cpu-plot").unwrap();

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
    places.iter().position(|place| place.wall_second == second)
}

#[gpui::test]
fn a_hovered_second_s_table_lists_the_apps_of_that_second(cx: &mut TestAppContext) {
    // Goal: a hover on Everything lists the Apps of the hovered second in
    // its table, rather than the newest second's.
    // Method: append ticks 0 to 5, Steady's process at half a core each tick and Surge's at two
    // cores in ticks 4 and 5 alone, open Everything over the files, rest the pointer on tick 3 of
    // its processor chart, and read the Apps its table lists and the second it lists them at.
    let recording = recording_of_apps(
        ("files-hover-top-apps", 6),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, MORNING + 6);

    hover(&page, &mut context, MORNING + 3);

    let listed = page.read_with(&context, |page, _| {
        let table = page.files_board_table().unwrap();
        let names = table.apps.iter().map(|app| app.name.clone());
        (names.collect::<Vec<_>>(), table.second)
    });
    assert_eq!(listed, (vec!["Steady".to_owned()], Some(MORNING + 3)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_reading_of_the_chart_by_app(cx: &mut TestAppContext) {
    // Goal: a hover on a chart of Everything shows its chart of memory
    // by App at the hovered second, as it shows every other chart there.
    // Method: append ticks 0 to 5, Steady's process holding half a GiB each tick and Surge's
    // at two GiB in ticks 4 and 5 alone, open Everything over the files, rest the pointer on tick
    // 3 of its processor chart, and read what the chart by App shows of Steady.
    let recording = recording_of_apps(
        ("files-hover-chart-by-app", 6),
        FOOTPRINT_BYTES,
        [1 << 29, 1 << 31],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, MORNING + 6);
    show_every_chart(&mut context);

    hover(&page, &mut context, MORNING + 3);

    let shown = page.read_with(&context, |page, _| {
        (
            page.shown_second(),
            graph_reading(page, "board-memory", "Steady"),
        )
    });
    assert_eq!(shown, (Some(MORNING + 3), Some(0.5)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_step_shows_the_chart_by_app_at_the_second_stepped_to(cx: &mut TestAppContext) {
    // Goal: an arrow step on a chart of Everything shows its chart of resident
    // memory by App at the second stepped to, as a hover of that second does.
    // Method: append ticks 0 to 5 as the hover's test does, open Everything over the files, focus
    // its processor chart and step left twice from tick 5, and read what the chart by App shows of
    // Steady.
    let recording = recording_of_apps(
        ("files-step-chart-by-app", 6),
        FOOTPRINT_BYTES,
        [1 << 29, 1 << 31],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, MORNING + 6);
    show_every_chart(&mut context);
    let plot = context.debug_bounds("board-cpu-plot").unwrap();
    // A right press picks no second, and gives the chart the keys until it ends, as Tab does.
    context.simulate_mouse_down(plot.center(), gpui::MouseButton::Right, Modifiers::none());

    context.simulate_keystrokes("left left");
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| {
        (
            page.shown_second(),
            graph_reading(page, "board-memory", "Steady"),
        )
    });
    assert_eq!(shown, (Some(MORNING + 3), Some(0.5)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_span_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, a hover shows the point of the span that holds the
    // hovered second, so the chart shows the mean of its span (GLOSSARY Point).
    // Method: append one reading 3,000 seconds back, in a span of its own, and three seconds
    // ending at a span's end, open Everything over the files with the range at an hour,
    // which reads ten-second spans, so its processor chart draws two points,
    // rest the pointer on a second inside the older reading's span, and read which point the
    // chart shows.
    let recording = recording_path("files-hover-span-point");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    append_run_readouts(&opened, [3; 16], clock - 3_000, [(40.0, 0)]);
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    hover(&page, &mut context, clock - 3_000 + 5);

    let (shown, points) = page.read_with(&context, |page, cx| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "board-cpu")
            .unwrap();
        let points = cpu.positions.as_ref().map(Vec::len);
        (page.chart_look(cpu, Look::Page, cx).index, points)
    });
    assert_eq!((shown, points), (Some(0), Some(2)));
    close_dashboard_window(&mut context, &page);
}

macro_rules! span_mean_cases {
    ($(
        $name:ident, $route:expr, $plot:literal, $reading:expr, $values:expr, $row:literal;
    )*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: where the charts read spans, a hover over a chart by App shows what each App
            // used over the span its point stands for, the mean the chart draws there, rather
            // than one second of it (GLOSSARY Point).
            // Method: append 30 ticks, Steady's process at one reading each second and Surge's
            // at four times it in the last two alone, open the page over the files with the
            // range at an hour, which reads ten-second spans, rest
            // the pointer on the newest span of the chart by App, and look for Surge's row in
            // its tooltip.
            let recording = recording_of_apps((stringify!($name), 30), $reading, $values);
            let (page, mut context) = window_from_files_on(cx, $route, recording, MORNING + 30);
            page.update(&mut context, |page, cx| {
                page.set_range(Range::minutes(60), cx);
            });
            narrowed_to_spans(&page, &mut context);

            hover_on(&page, &mut context, $plot, MORNING + 25);

            assert!(context.debug_bounds($row).is_some(), "no {}", $row);
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

span_mean_cases! {
    a_hovered_span_of_cores_by_app_reads_each_app_s_mean, EVERYTHING_ROUTE,
        "board-cpu-plot", USER_NS, [SECOND_NS / 2, 2 * SECOND_NS],
        "chart-tooltip-row:board-cpu:Surge:20%";
    a_hovered_span_of_memory_by_app_reads_each_app_s_mean, "memory-dashboard",
        "board-memory-plot", FOOTPRINT_BYTES, [1 << 29, 1 << 31],
        "chart-tooltip-row:board-memory:Surge:0.40";
}

#[gpui::test]
fn an_app_with_a_long_name_moves_no_edge_of_the_card_at_the_pointer(cx: &mut TestAppContext) {
    // Goal: the card at the pointer keeps its width as Apps come and go under it, however long
    // their names are.
    // Method: record an App with a long name in the middle of twelve seconds, then point at a
    // second before it ran and at one it ran in.
    let app = "An App Whose Name Is Longer Than The Card At The Pointer Is Wide";
    let path = recording_path("hover-long-name");
    let app_path = format!("/Applications/{app}.app");
    let program = |program| match program {
        0 => two_apps(0),
        _ => Program {
            executable_name: b"long",
            app_path: Some(app_path.as_bytes()),
        },
    };
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let mut second = Second::new();
    for tick in 0..12 {
        tick_at(&mut second, MORNING + tick, tick);
        let running = if (4..8).contains(&tick) { 0..2 } else { 0..1 };
        for program in running {
            let half = cpu(i64::try_from(SECOND_NS / 2).unwrap());
            second.processes.push(app_process(program, half));
        }
        assert_eq!(appender.append(&second, program), Outcome::Written);
    }
    appender.close();
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 12);
    let mut width_at = |second| {
        hover_on(&page, &mut context, "board-cpu-plot", second);
        let row = format!("chart-tooltip-row:board-cpu:{app}:25%");
        let listed = context.debug_bounds(row.leak()).is_some();
        let card = context.debug_bounds("chart-tooltip:board-cpu").unwrap();
        (listed, card.size.width)
    };

    let before = width_at(MORNING + 2);
    let running = width_at(MORNING + 5);

    assert_eq!(running, (true, before.1));
    assert!(!before.0);
    close_dashboard_window(&mut context, &page);
}

/// Rests the pointer on `second` of the chart whose plot is `plot`, as a person hovers it.
fn hover_on(
    page: &Entity<LiveDashboard>,
    context: &mut VisualTestContext,
    plot: &'static str,
    second: u64,
) {
    let window = page.read_with(context, |page, _| page.view_window().unwrap());
    let bounds = crate::charts::plot_bounds(context.debug_bounds(plot).unwrap());
    let fraction = window.fraction_of(second).unwrap();
    let position = gpui::point(
        bounds.left() + bounds.size.width * fraction,
        bounds.center().y,
    );

    context.simulate_mouse_move(position, None, Modifiers::none());
    context.run_until_parked();
}

/// Makes the window tall enough to show every chart of the page, since the files read no chart
/// out of view.
fn show_every_chart(context: &mut VisualTestContext) {
    context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(3_600.0)));
    context.run_until_parked();
}

#[gpui::test]
fn an_arrow_step_over_spans_moves_one_point(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, an arrow step moves to the next point the charts draw
    // in either direction, since a point stands for its whole span (GLOSSARY Point), so stepping
    // across an hour of ten-second spans takes one press a point rather than one a second.
    // Method: append four runs of three seconds, each ending at a span's end, open Everything
    // over the files with the range at an hour, which reads
    // ten-second spans and so draws four points, step left once from the newest point, right
    // once, and then left once more than the points before it, and read which point the CPU
    // chart shows after each.
    let recording = recording_path("files-hover-span-step");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    for (run, ago) in [(3, 33), (4, 23), (5, 13), (6, 3)] {
        append_run_readouts(&opened, [run; 16], clock - ago, [(50.0, 0); 3]);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);
    let shown = |page: &LiveDashboard, cx: &gpui::App| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "board-cpu")
            .unwrap();
        (
            page.chart_look(cpu, Look::Page, cx).index,
            cpu.positions.as_ref().map(Vec::len),
        )
    };

    page.update(&mut context, |page, cx| page.chart_step(-1, cx));
    context.run_until_parked();
    let left = page.read_with(&context, shown);
    page.update(&mut context, |page, cx| page.chart_step(1, cx));
    context.run_until_parked();
    let right = page.read_with(&context, shown);
    for _ in 0..4 {
        page.update(&mut context, |page, cx| page.chart_step(-1, cx));
        context.run_until_parked();
    }
    let past_oldest = page.read_with(&context, shown);

    assert_eq!(
        [left, right, past_oldest],
        [(Some(2), Some(4)), (Some(3), Some(4)), (Some(0), Some(4))]
    );
    close_dashboard_window(&mut context, &page);
}
