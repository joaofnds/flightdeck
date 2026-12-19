use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{RESIDENT_BYTES, Second, USER_NS};

use super::apps_tests::recording_of_apps;
use super::hold_tests::newest_second;
use super::tests::{
    MORNING, SECOND_NS, append_readouts, append_run_readouts, narrowed_to_spans, now_second,
    set_mode, wall_second, window_from_files_on,
};
use crate::live_app_charts::RESIDENT_PANEL_ID as RESIDENT;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_hover::Target;
use crate::live_hover::timings::tests::TimedHover;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::time_range::Range;

#[gpui::test]
fn scrubbing_watched_seconds_checks_the_last_reading_after_the_pointer_stops(
    cx: &mut TestAppContext,
) {
    // Each move shows the plotted rows immediately. Only the last needs the
    // separate read that checks the preceding CPU interval.
    let path = recording_path("files-hover-watched");
    let (recording, page, mut context) = watched_cpu(cx, path);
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
            assert_eq!(
                page.shown_summary()["cpu_celsius"].as_f64(),
                Some(temperature)
            );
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
        assert!(page.shown_cpu_detail().unwrap().cpus.is_empty());
    });
    assert!(reads(&context) > before);

    // At the start of a slide the pointer still covers the second
    // checked by the append itself.
    hover(&page, &mut context, MORNING + 1);
    append_run_readouts(&recording, [2; 16], MORNING + 3, [(70.0, 0)]);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    assert_eq!(newest_second(&page, &context), MORNING + 3);
    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(MORNING + 1)
    );
    assert!(!page.read_with(&context, |page, _| page.preview_awaiting_reply()));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn reduced_motion_checks_the_reading_that_replaces_the_hover_on_append(cx: &mut TestAppContext) {
    // With no slide the next second reaches the pointer at once.
    // Check its plotted value immediately and again after the preview settles.
    let path = recording_path("files-hover-watched-reduced");
    let (recording, page, mut context) = watched_cpu(cx, path);
    page.update(&mut context, |page, _| {
        page.hardware_state = std::rc::Rc::new(crate::hardware_motion::HardwareState::new(|| true));
    });
    hover(&page, &mut context, MORNING + 1);

    append_run_readouts(&recording, [2; 16], MORNING + 3, [(70.0, 0)]);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING + 2));
        assert_eq!(page.shown_summary()["cpu_celsius"].as_f64(), Some(60.0));
        assert!(page.preview_awaiting_reply());
    });
    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING + 2));
        assert_eq!(page.shown_summary()["cpu_celsius"].as_f64(), Some(60.0));
        assert!(!page.preview_awaiting_reply());
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn arrow_steps_show_each_second_before_checking_the_last_one(cx: &mut TestAppContext) {
    // Step twice inside one repeat interval. Even a poll before paint must
    // leave both previews on the plotted readings until the keys stop.
    let path = recording_path("files-step-watched");
    let (_recording, page, mut context) = watched_cpu(cx, path);
    let reads = |context: &VisualTestContext| {
        page.read_with(context, |page, _| {
            super::tests::page_files_read(page.files_chart.as_ref().unwrap())
        })
    };
    let before = reads(&context);

    for (second, temperature) in [(MORNING + 1, 55.0), (MORNING, 50.0)] {
        page.update(&mut context, |page, cx| {
            page.chart_step(-1, cx);
            page.files_chart_tick(cx);
        });
        context.run_until_parked();
        page.read_with(&context, |page, _| {
            assert_eq!(page.shown_second(), Some(second));
            assert_eq!(
                page.shown_summary()["cpu_celsius"].as_f64(),
                Some(temperature)
            );
        });
        assert_eq!(reads(&context), before);
        context.executor().advance_clock(Duration::from_millis(20));
    }

    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    assert!(reads(&context) > before);
    assert!(!page.read_with(&context, |page, _| page.preview_awaiting_reply()));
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
            ..super::computer_tests::THIS_MAC
        };
        super::computer_tests::append_ticks(&recording, [run; 16], &facts, first);
    }
    let (page, mut context) =
        super::tests::window_from_files_after(cx, "cpu", path, MORNING + 6, |page| {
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
    let (_recording, page, mut context) = watched_cpu(cx, path.clone());
    set_mode(&path, 0o300);
    hover(&page, &mut context, MORNING);
    context.executor().advance_clock(Duration::from_secs(1));
    context.run_until_parked();
    set_mode(&path, 0o700);

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), None);
        assert_eq!(
            TimedHover::latest(&page.hover_timings),
            [TimedHover::unfinished("cpu", MORNING)]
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
    let (recording, page, mut context) = watched_cpu(cx, path);
    context.update(|window, cx| {
        for (index, offset) in [0, 1, 0].into_iter().enumerate() {
            page.update(cx, |page, cx| {
                page.hover_reading_target(
                    "live-cpu-plot".into(),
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
            assert_eq!(
                drawn.shown_summary()["cpu_celsius"].as_f64(),
                Some(expected)
            );
            assert_eq!(drawn.files_loading(), index != 0);
        }
    });
    context.run_until_parked();
    assert_eq!(newest_second(&page, &context), MORNING + 3);
    // The append brought the new plot, even though its own selection is
    // obsolete. Only the final preview still needs its separate check.
    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING));
        assert_eq!(page.shown_summary()["cpu_celsius"].as_f64(), Some(50.0));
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
    let (_recording, page, mut context) = watched_cpu(cx, path);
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

fn watched_cpu(
    cx: &mut TestAppContext,
    path: std::path::PathBuf,
) -> (Recording, Entity<LiveDashboard>, VisualTestContext) {
    let recording = Recording::open(&path).unwrap();
    append_readouts(&recording, MORNING, [(50.0, 0), (55.0, 1), (60.0, 2)]);
    // Deliver wakes explicitly at the point in the frame each test needs.
    let (page, context) =
        super::tests::window_from_files_after(cx, "cpu", path, MORNING + 4, |page| {
            page.hardware_state =
                std::rc::Rc::new(crate::hardware_motion::HardwareState::new(|| false));
            page.files_chart_wake_with(std::sync::Arc::new(|| {}));
        });
    (recording, page, context)
}

#[gpui::test]
fn every_hover_frame_names_the_reading_its_readout_and_links_show(cx: &mut TestAppContext) {
    // Draw inside one dispatch so no deferred callback can repair an earlier
    // frame. Cross a gap in both directions and then leave the chart.
    let path = recording_path("files-hover-frames");
    let recording = Recording::open(&path).unwrap();
    append_readouts(&recording, MORNING, [(50.0, 0), (55.0, 1), (60.0, 2)]);
    append_run_readouts(&recording, [2; 16], MORNING + 4, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 5);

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
                    "live-cpu-plot".into(),
                    Target::of_second(second),
                    Instant::now(),
                    cx,
                );
            });
            window.refresh();
            window.draw(cx).clear(cx);

            let drawn = page.read(cx);
            assert_eq!(drawn.shown_second(), Some(second));
            assert_eq!(drawn.shown_summary()["cpu_celsius"].as_f64(), expected);
            let link = drawn
                .files_top_apps()
                .unwrap()
                .ok()
                .map(|(_, target)| target.second);
            assert_eq!(link, expected.map(|_| second));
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
fn hiding_the_window_during_a_hover_ends_it(cx: &mut TestAppContext) {
    // Goal: hiding a window ends the hover it showed, so the page shows its newest second again
    // when the window returns.
    // Method: open the CPU page over the files of three seconds whose CPU reads 50, 55 and 61.5
    // degrees, rest the pointer on the oldest second, report the window hidden as macOS does and
    // step the page, then read the hover and the temperature the readouts give.
    let recording = recording_path("files-hover-hidden");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    hover(&page, &mut context, oldest);

    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
        page.tick(cx);
    });

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.preview.is_some(), celsius)
    });
    assert_eq!(shown, (false, Some(61.5)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_on_a_page_the_files_draw_reads_live_while_they_keep_up(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a chart of a page the files draw, the page says it is live
    // as long as the files' newest second keeps up with the clock, since the charts go on
    // following the newest second under a hover (TASK-224.7 scenario 5).
    // Method: append three seconds ending a second ago, open the CPU page over the files, rest
    // the pointer on the oldest second of its CPU chart, and read its status a second after the
    // newest.
    let recording = recording_path("files-hover-status");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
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
    hover_on(page, context, "live-cpu-plot", second);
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
    places.iter().position(|place| place.wall_second == second)
}

#[gpui::test]
fn a_hovered_second_s_hardware_figure_reads_that_second(cx: &mut TestAppContext) {
    // Goal: a hover on the Overview the files draw shows the hovered second's CPU temperature and
    // use in its hardware figure, as it shows the newest second's without one.
    // Method: append three seconds ending a second ago, whose CPU temperature and use change
    // each second, open Overview over the files, rest the pointer on the middle second of its
    // CPU chart, and read the figure's CPU temperature and use.
    let recording = recording_path("files-hover-hardware");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let middle = newest_second(&page, &context) - 1;

    hover(&page, &mut context, middle);

    let figure = page.read_with(&context, |page, _| {
        let (readings, _) = page.live_hardware_readings();
        (readings.temperatures[0], readings.utilization[0])
    });
    assert_eq!(figure, (Some(55.0), Some(15.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_s_top_apps_rank_the_apps_of_that_second(cx: &mut TestAppContext) {
    // Goal: a hover on the Overview the files draw ranks the Apps of the hovered second in its
    // Top apps cards, rather than the newest second's.
    // Method: append ticks 0 to 5, Steady's process at half a core each tick and Surge's at two
    // cores in ticks 4 and 5 alone, open Overview over the files, rest the pointer on tick 3 of
    // its CPU chart, and read the Apps its CPU card ranks and the second it ranks them at.
    let recording = recording_of_apps(
        ("files-hover-top-apps", 6),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let (page, mut context) = window_from_files_on(cx, "overview", recording, MORNING + 6);

    hover(&page, &mut context, MORNING + 3);

    let ranked = page.read_with(&context, |page, _| {
        let (top, target) = page.ranking_reading().unwrap();
        let names: Vec<_> = top.metrics[0]
            .entries
            .iter()
            .map(|entry| entry.app.name.clone())
            .collect();
        (names, target.second)
    });
    assert_eq!(ranked, (vec!["Steady".to_owned()], MORNING + 3));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_reading_of_the_chart_by_app(cx: &mut TestAppContext) {
    // Goal: a hover on a chart of the Overview the files draw shows its chart of resident memory
    // by App at the hovered second, as it shows every other chart there.
    // Method: append ticks 0 to 5, Steady's process resident at half a GiB each tick and Surge's
    // at two GiB in ticks 4 and 5 alone, open Overview over the files, rest the pointer on tick
    // 3 of its CPU chart, and read the chart by App as macOS's accessibility reads it.
    let recording = recording_of_apps(
        ("files-hover-chart-by-app", 6),
        RESIDENT_BYTES,
        [1 << 29, 1 << 31],
    );
    let (page, mut context) = window_from_files_on(cx, "overview", recording, MORNING + 6);
    show_every_chart(&mut context);

    hover(&page, &mut context, MORNING + 3);

    assert_eq!(
        chart_reading(&page, &context, RESIDENT),
        (Some(MORNING + 3), "Steady: 512 MiB".to_owned())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_step_shows_the_chart_by_app_at_the_second_stepped_to(cx: &mut TestAppContext) {
    // Goal: an arrow step on a chart of the Overview the files draw shows its chart of resident
    // memory by App at the second stepped to, as a hover of that second does.
    // Method: append ticks 0 to 5 as the hover's test does, open Overview over the files, focus
    // its CPU chart and step left twice from tick 5, and read the chart by App as macOS's
    // accessibility reads it.
    let recording = recording_of_apps(
        ("files-step-chart-by-app", 6),
        RESIDENT_BYTES,
        [1 << 29, 1 << 31],
    );
    let (page, mut context) = window_from_files_on(cx, "overview", recording, MORNING + 6);
    show_every_chart(&mut context);
    let plot = context.debug_bounds("live-cpu-plot").unwrap();
    context.simulate_mouse_down(plot.center(), gpui::MouseButton::Right, Modifiers::none());
    context.simulate_mouse_up(plot.center(), gpui::MouseButton::Right, Modifiers::none());

    context.simulate_keystrokes("left left");
    context.run_until_parked();

    assert_eq!(
        chart_reading(&page, &context, RESIDENT),
        (Some(MORNING + 3), "Steady: 512 MiB".to_owned())
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_s_cpu_bars_read_that_second(cx: &mut TestAppContext) {
    // Goal: a hover on the CPU page the files draw shows the logical CPUs of the hovered second
    // in its bars, every one of them on a Mac with more than a page of the heatmap's.
    // Method: append three seconds ending a second ago of 40 logical CPUs, each CPU busier than
    // the one before and each second busier than the one before, open the CPU page over the
    // files, rest the pointer on the middle second of its CPU chart, and read each CPU's busy
    // share in the bars.
    let recording = recording_path("files-hover-bars");
    append_cpus(&Recording::open(&recording).unwrap(), now_second() - 3, 40);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let middle = newest_second(&page, &context) - 1;

    hover(&page, &mut context, middle);

    let bars = page.read_with(&context, |page, _| {
        let cpus = page.shown_cpu_detail().map(|activity| activity.cpus.iter());
        cpus.into_iter()
            .flatten()
            .map(|cpu| cpu.busy_percent)
            .collect::<Vec<_>>()
    });
    let expected: Vec<_> = (0_u16..40).map(|cpu| Some(f32::from(cpu) + 1.0)).collect();
    assert_eq!(bars, expected);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_is_the_span_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, a hover shows the point of the span that holds the
    // hovered second, so the chart shows the mean of its span (GLOSSARY Point).
    // Method: append one reading 3,000 seconds back, in a span of its own, and three seconds
    // ending at a span's end, open the CPU page over the files with the range at an hour in a
    // window 450 points wide, which reads ten-second spans, so its CPU chart draws two points,
    // rest the pointer on a second inside the older reading's span, and read which point the
    // chart shows.
    let recording = recording_path("files-hover-span-point");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    append_run_readouts(&opened, [3; 16], clock - 3_000, [(40.0, 0)]);
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    hover(&page, &mut context, clock - 3_000 + 5);

    let (shown, points) = page.read_with(&context, |page, _| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu")
            .unwrap();
        let points = cpu.positions.as_ref().map(Vec::len);
        (page.chart_look(cpu).index, points)
    });
    assert_eq!((shown, points), (Some(0), Some(2)));
    close_dashboard_window(&mut context, &page);
}

macro_rules! span_mean_cases {
    ($(
        $name:ident, $route:literal, $plot:literal, $reading:expr, $values:expr, $row:literal;
    )*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: where the charts read spans, a hover over a chart by App shows what each App
            // used over the span its point stands for, the mean the chart draws there, rather
            // than one second of it (GLOSSARY Point).
            // Method: append 30 ticks, Steady's process at one reading each second and Surge's
            // at four times it in the last two alone, open the page over the files with the
            // range at an hour in a window 450 points wide, which reads ten-second spans, rest
            // the pointer on the newest span of the chart by App, and look for Surge's row in
            // its tooltip.
            let recording = recording_of_apps((stringify!($name), 30), $reading, $values);
            let (page, mut context) = window_from_files_on(cx, $route, recording, MORNING + 30);
            page.update(&mut context, |page, cx| {
                page.set_range(Range::minutes(60), cx);
            });
            narrowed_to_spans(&page, &mut context, 450.0);

            context.simulate_resize(gpui::size(gpui::px(450.0), gpui::px(9_000.0)));
            context.run_until_parked();
            hover_on(&page, &mut context, $plot, MORNING + 25);

            assert!(context.debug_bounds($row).is_some(), "no {}", $row);
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

span_mean_cases! {
    a_hovered_span_of_the_overview_s_cpu_by_app_reads_each_app_s_mean, "overview",
        "live-cpu-apps-plot", USER_NS, [SECOND_NS / 2, 2 * SECOND_NS],
        "chart-tooltip-row:live-cpu-apps:2:Surge:40% combined";
    a_hovered_span_of_the_cpu_page_s_cpu_by_app_reads_each_app_s_mean, "cpu",
        "live-cpu-apps-plot", USER_NS, [SECOND_NS / 2, 2 * SECOND_NS],
        "chart-tooltip-row:live-cpu-apps:2:Surge:40% combined";
    a_hovered_span_of_the_overview_s_memory_by_app_reads_each_app_s_mean, "overview",
        "live-memory-app-resident-plot", RESIDENT_BYTES, [1 << 29, 1 << 31],
        "chart-tooltip-row:live-memory-app-resident:1:Surge:410 MiB combined";
    a_hovered_span_of_the_memory_page_s_memory_by_app_reads_each_app_s_mean, "memory",
        "live-memory-app-resident-plot", RESIDENT_BYTES, [1 << 29, 1 << 31],
        "chart-tooltip-row:live-memory-app-resident:1:Surge:410 MiB combined";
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

/// The second chart `id` of `page` names and the end of its reading, after the second, as
/// macOS's accessibility reads them.
fn chart_reading(
    page: &Entity<LiveDashboard>,
    context: &VisualTestContext,
    id: &str,
) -> (Option<u64>, String) {
    page.read_with(context, |page, _| {
        let chart = page.panels.iter().find(|panel| panel.id == id).unwrap();
        let (second, reading) = page.chart_accessibility_reading(chart);
        (second, reading.rsplit("; ").next().unwrap().to_owned())
    })
}

/// Appends three ticks of run 1 a second apart from wall second `first`, each reading `cpus`
/// logical CPUs, where CPU `n` spends `n + 1` of the 100 ticks of its clock busy in the second
/// tick and twice that in the third, as `cpu_second_at` reads each tick's own.
fn append_cpus(recording: &Recording, first: u64, cpus: u32) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();
    for (tick, share) in (0..).zip([0.0, 1.0, 2.0]) {
        tick_at(&mut second, first + tick, tick);
        for cpu in 0..cpus {
            let busy = f64::from(cpu + 1) * share;
            second.machine.extend([
                files_value("cpu_user_ticks", cpu, busy),
                files_value("cpu_system_ticks", cpu, 0.0),
                files_value("cpu_nice_ticks", cpu, 0.0),
                files_value("cpu_idle_ticks", cpu, 100.0 - busy),
            ]);
        }
        second.machine.sort_by_key(|value| value.series);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

#[gpui::test]
fn a_chart_hover_replaces_a_step_of_the_heatmap(cx: &mut TestAppContext) {
    // Goal: a hover on a chart of the CPU page the files draw shows the hovered second though a
    // step of its heatmap showed another, since the latest of the two inspections is the one the
    // page shows.
    // Method: append four seconds ending a second ago, open the CPU page over the files, step
    // the focused heatmap left from the newest second, rest the pointer on the oldest second of
    // the CPU chart, and read the second the page shows.
    let recording = recording_path("files-hover-after-step");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 4,
        [(50.0, 0); 4],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let newest = newest_second(&page, &context);
    show_every_chart(&mut context);
    step_heatmap_left(&page, &mut context);

    hover(&page, &mut context, newest - 3);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(newest - 3));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_second_without_a_cpu_interval_reads_no_logical_cpus(cx: &mut TestAppContext) {
    // Goal: a hover on a second the files hold readings of but no CPU interval, as the first
    // tick of a run, shows that second's other readings and says its logical CPUs are
    // unavailable, rather than show the bars of a second beside it.
    // Method: append three seconds ending a second ago, the first a run's first tick, open the
    // CPU page over the files in a window that shows its bars, rest the pointer on the first
    // second of its CPU chart, and read its temperature, its bars and the bars' note.
    let recording = recording_path("files-hover-no-interval");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    show_every_chart(&mut context);
    assert!(context.debug_bounds(CPUS_UNAVAILABLE).is_none());

    hover(&page, &mut context, oldest);

    let (celsius, bars) = page.read_with(&context, |page, _| {
        let cpus = page.shown_cpu_detail().map(|activity| activity.cpus.len());
        (page.shown_summary()["cpu_celsius"].as_f64(), cpus)
    });
    assert_eq!((celsius, bars), (Some(50.0), Some(0)));
    assert!(context.debug_bounds(CPUS_UNAVAILABLE).is_some());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_moved_to_a_second_without_a_cpu_interval_keeps_no_bars_of_the_second_before(
    cx: &mut TestAppContext,
) {
    // Goal: moving a hover from a second that drew CPU bars to one the files hold no CPU interval
    // of, as a run's first tick, shows no bars of the second before and says the logical CPUs
    // are unavailable.
    // Method: append three seconds ending a second ago, the first a run's first tick, open the
    // CPU page over the files in a window that shows its bars, rest the pointer on the middle
    // second, which draws two bars, then on the first, and read its bars and the bars' note.
    let recording = recording_path("files-hover-no-interval-after-bars");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    show_every_chart(&mut context);
    let bars = |page: &Entity<LiveDashboard>, context: &VisualTestContext| {
        page.read_with(context, |page, _| {
            page.shown_cpu_detail().map(|activity| activity.cpus.len())
        })
    };
    hover(&page, &mut context, oldest + 1);
    assert_eq!(bars(&page, &context), Some(2));

    hover(&page, &mut context, oldest);

    assert_eq!(bars(&page, &context), Some(0));
    assert!(context.debug_bounds(CPUS_UNAVAILABLE).is_some());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn leaving_the_heatmap_for_its_row_labels_shows_the_newest_second(cx: &mut TestAppContext) {
    // Goal: the pointer leaving the heatmap's cells for its row labels, which lie beside the
    // cells in the same chart, ends the hover, so the page shows the newest second again.
    // Method: append three seconds ending a second ago, open the CPU page over the files, rest
    // the pointer on the heatmap's cell of the middle reading, move it onto the row labels, and
    // read the second the page shows and the reading it inspects.
    let recording = recording_path("files-hover-heatmap-labels");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let newest = newest_second(&page, &context);
    let cell = heatmap_cell_of(&page, &mut context, newest - 1);
    context.simulate_mouse_move(cell, None, Modifiers::none());
    context.run_until_parked();

    hover_row_labels(&mut context);

    let shown = page.read_with(&context, |page, _| {
        (page.shown_second(), page.reading_target().is_none())
    });
    assert_eq!(shown, (Some(newest), true));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_heatmap_cell_before_the_first_reading_reads_nothing(cx: &mut TestAppContext) {
    // Goal: a hover on a cell of the heatmap before the files' first reading shows that second
    // with no reading, rather than the newest second's readings, and holds nothing.
    // Method: append three seconds ending a second ago, open the CPU page over the files, rest
    // the pointer on the heatmap's cell ten seconds before the oldest reading, and read the
    // second the page shows, its temperature and the held second.
    let recording = recording_path("files-hover-heatmap-empty");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let empty = newest_second(&page, &context) - 12;
    let cell = heatmap_cell_of(&page, &mut context, empty);

    context.simulate_mouse_move(cell, None, Modifiers::none());
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius, page.pinned_second())
    });
    assert_eq!(shown, (Some(empty), None, None));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_heatmap_step_outlasts_the_pointer_leaving_and_enter_holds_it(cx: &mut TestAppContext) {
    // Goal: a step of the heatmap stays the page's reading when the pointer leaves the heatmap,
    // since the pointer's leaving ends a hover and not a step, and Enter then holds the second
    // stepped to.
    // Method: append four seconds ending a second ago, open the CPU page over the files, step
    // the focused heatmap left from the newest second, move the pointer onto its row labels,
    // read the second the page shows, press Enter, and read the held second.
    let recording = recording_path("files-step-heatmap-leave");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 4,
        [(50.0, 0); 4],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let newest = newest_second(&page, &context);
    step_heatmap_left(&page, &mut context);

    hover_row_labels(&mut context);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(newest - 1));
    context.simulate_keystrokes("enter");
    context.run_until_parked();
    let held = page.read_with(&context, |page, _| page.pinned_second());
    assert_eq!(held, Some(newest - 1));
    close_dashboard_window(&mut context, &page);
}

/// The note the CPU page's bars show for a second whose logical CPUs it has no reading of.
const CPUS_UNAVAILABLE: &str = "Logical CPU readings unavailable.";

/// Moves the pointer onto the row labels of the CPU page's heatmap, beside its cells.
fn hover_row_labels(context: &mut VisualTestContext) {
    let cells = context.debug_bounds("cpu-history-cells").unwrap();

    context.simulate_mouse_move(
        gpui::point(cells.left() - gpui::px(10.0), cells.center().y),
        None,
        Modifiers::none(),
    );
    context.run_until_parked();
}

#[gpui::test]
fn an_arrow_step_over_spans_moves_one_point(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, an arrow step moves to the next point the charts draw
    // in either direction, since a point stands for its whole span (GLOSSARY Point), so stepping
    // across an hour of ten-second spans takes one press a point rather than one a second.
    // Method: append four runs of three seconds, each ending at a span's end, open the CPU page
    // over the files with the range at an hour in a window 450 points wide, which reads
    // ten-second spans and so draws four points, step left once from the newest point, right
    // once, and then left once more than the points before it, and read which point the CPU
    // chart shows after each.
    let recording = recording_path("files-hover-span-step");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    for (run, ago) in [(3, 33), (4, 23), (5, 13), (6, 3)] {
        append_run_readouts(&opened, [run; 16], clock - ago, [(50.0, 0); 3]);
    }
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);
    let shown = |page: &LiveDashboard, _: &gpui::App| {
        let cpu = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu")
            .unwrap();
        (
            page.chart_look(cpu).index,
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
