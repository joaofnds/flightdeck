use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use recording_files::ReadError;
use recording_files::directory::Directory;
use recording_files::level::Level;
use recording_files::lifecycle::{
    Appender, Build, BuildRequest, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::lines::Line;
use recording_files::machine::code;
use recording_files::names::open_name;
use recording_files::period::LeftOut;
use recording_files::read::{Points, Reader};
use recording_files::retention::{ClockReading, RetentionPeriod};
use recording_files::second::{DISK_READ_BYTES, MachineValue, Second, Series};

use super::super::{LiveDashboard, Presence};
use super::everything_tests::append_tick;
use super::hover_tests::hover;
use super::recordings::recording_of_apps;
use super::watch::FilesWatch;
use super::watch::tests::{WAIT, signal_channel, signaled_when};
use super::{
    Chosen, ChosenBy, Drawn, FilesChart, FilesError, Laid, NEWEST_TRAIL_SECONDS, Page, reached,
};
use crate::chart_axes::TimeWindow;
use crate::charts::condense::Condense;
use crate::live_dashboards::{DASHBOARDS, EVERYTHING_ROUTE};
use crate::live_hover::Target;
use crate::live_plot::time::seconds_f64;
use crate::live_projection::files_projection::tests::{
    append_every_reading, append_run, appender_start, cpu_second_at, open_file_damage,
    open_file_of, recording_path, tick_at,
};
use crate::time_range::{HISTORY_SECONDS, Range};

/// 2026-12-01 at 10:00 UTC, the first second of a minute.
pub(super) const MORNING: u64 = 1_796_119_200;
pub(super) const HOUR_SECONDS: u64 = 3600;
/// The longest range offered whose charts read each second.
pub(super) const HALF_HOUR_SECONDS: u64 = 1800;
const DAY_SECONDS: u64 = 86_400;
pub(super) const SECOND_NS: u64 = 1_000_000_000;

#[test]
fn extended_ranges_fit_the_widest_plot_even_at_partial_edges() {
    // At 8,192 pixels a month of ten-minute summaries exceeds the panel's
    // 4,096 slots, and so do the seconds of an hour with those past its ends. Include the
    // preceding tick and a partial leading span.
    for (duration, expected) in [
        (HALF_HOUR_SECONDS, Level::Second),
        (HOUR_SECONDS, Level::TenSeconds),
        (6 * HOUR_SECONDS, Level::TenSeconds),
        (DAY_SECONDS, Level::Minute),
        (7 * DAY_SECONDS, Level::TenMinutes),
        (30 * DAY_SECONDS, Level::Hour),
        (90 * DAY_SECONDS, Level::Hour),
    ] {
        let level = super::chart_level(duration, recording_files::level::PLOT_PIXELS_MAX);
        assert_eq!(level, expected);
        let read = duration + 2 * super::reach_margin(duration) + 1;
        let count = read.div_ceil(level.span_seconds()) + 1;
        assert!(usize::try_from(count).unwrap() <= crate::data::LIVE_SAMPLE_LIMIT);
    }
}

#[test]
fn a_board_reads_no_finer_than_it_draws() {
    // Goal: a long range of every App costs little to rank each second, and a chart draws the
    // points it would draw from finer readings. Method: ask for the level of each range on the
    // default window's widest chart, and check that each point there holds whole readings.
    for (duration, expected) in [
        (60, Level::Second),
        (1_800, Level::Second),
        (HOUR_SECONDS, Level::TenSeconds),
        (4 * HOUR_SECONDS, Level::Minute),
        (12 * HOUR_SECONDS, Level::Minute),
        (DAY_SECONDS, Level::TenMinutes),
        (7 * DAY_SECONDS, Level::Hour),
    ] {
        let level = super::board_level(duration, 684, Condense::Average);
        assert_eq!(level, expected, "{duration} seconds");
        let drawn = crate::charts::board_span_seconds(duration, 684);
        assert_eq!(drawn % level.span_seconds(), 0, "{duration} seconds");
    }
}

#[test]
fn a_board_whose_points_draw_a_part_reads_several_readings_a_point() {
    // Goal: a busiest stretch is picked among at least three, and still costs no more than what
    // the widest chart needs. Method: ask for the level of each range on the same chart.
    for (duration, expected) in [
        (1_800, Level::Second),
        (HOUR_SECONDS, Level::TenSeconds),
        (4 * HOUR_SECONDS, Level::TenSeconds),
        (12 * HOUR_SECONDS, Level::Minute),
        (DAY_SECONDS, Level::Minute),
        (7 * DAY_SECONDS, Level::TenMinutes),
    ] {
        for condense in [Condense::BusiestStretch, Condense::HighestSecond] {
            let level = super::board_level(duration, 684, condense);
            assert_eq!(level, expected, "{duration} seconds");
        }
    }
}

#[gpui::test]
fn a_shown_overview_draws_its_cpu_chart_from_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, Everything's processor graph draws the seconds the
    // files hold (TASK-224 AC #2).
    // Method: append three seconds ending a second ago, open Everything over the files, and tick
    // it.
    let recording = recording_ending_now("files-chart-shown");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);

    tick_and_read(cx, &page);

    let whole_mac = page.read_with(cx, |page, _| {
        whole_mac_drawn(page.files_chart_shown().unwrap())
    });
    assert_eq!(whole_mac, [None, Some(15.0), Some(30.0)]);
}

#[gpui::test]
fn a_shown_page_lays_its_time_axis_over_the_range_the_files_draw(cx: &mut TestAppContext) {
    // Goal: the time axis of a page drawn from the files names the seconds its charts show, which
    // end at the files' newest second, though no other reading gave the page a second.
    // Method: append three seconds ending a second ago, open Everything over the files, pick the
    // default range, tick it, and ask the window the page shows.
    let (recording, newest) = recording_ending_now_at("files-chart-time-axis");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    page.update(cx, |page, cx| page.set_range(Range::default(), cx));

    tick_and_read(cx, &page);

    let window = page.read_with(cx, |page, _| page.view_window());
    assert_eq!(
        window,
        Some(TimeWindow {
            first: newest + 1 - HISTORY_SECONDS,
            span: HISTORY_SECONDS,
        })
    );
}

#[gpui::test]
fn a_page_the_files_draw_shows_their_newest_second(cx: &mut TestAppContext) {
    // Goal: a page the files draw shows their newest second, which its time captions and the range
    // menu name, though no other reading gave the page a second (TASK-224.6 scenario 31).
    // Method: append three seconds ending a second ago, open Everything over the files, tick it,
    // and ask which second it shows.
    let (recording, newest) = recording_ending_now_at("files-chart-shown-second");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);

    tick_and_read(cx, &page);

    let shown = page.read_with(cx, |page, _| page.shown_second());
    assert_eq!(shown, Some(newest));
}

#[gpui::test]
fn a_page_the_files_draw_reads_live_while_their_newest_second_keeps_up(cx: &mut TestAppContext) {
    // Goal: the status of a page the files draw says it is live while the files' newest second
    // keeps up with the clock (TASK-224.6 scenario 32).
    // Method: append three seconds ending a second ago, open Everything over the files, tick it,
    // and read its status a second after the newest.
    let (recording, newest) = recording_ending_now_at("files-chart-status-live");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);

    tick_and_read(cx, &page);

    let status = page.read_with(cx, |page, _| page.status_at(wall_second(newest + 1)));
    assert_eq!(status, "Live");
}

#[gpui::test]
fn a_page_the_files_draw_waits_once_their_newest_second_falls_behind(cx: &mut TestAppContext) {
    // Goal: the status of a page the files draw says it waits once the files' newest second falls
    // more than three seconds behind the clock (TASK-224.6 scenario 33).
    // Method: append three seconds ending a second ago, open Everything over the files, tick it,
    // and read its status ten seconds after the newest.
    let (recording, newest) = recording_ending_now_at("files-chart-status-waiting");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);

    tick_and_read(cx, &page);

    let status = page.read_with(cx, |page, _| page.status_at(wall_second(newest + 10)));
    assert_eq!(status, "Waiting");
}

#[gpui::test]
fn a_page_settings_covered_waits_only_once_its_files_are_read_again(cx: &mut TestAppContext) {
    // Goal: no word flashes past as Settings closes over graphs that stood still under it, and a
    // recording that did stop meanwhile is still said to wait.
    // Method: cover Everything with Settings over a tick, go back, and read the status ten seconds
    // after the newest second, before the files are read and once they are.
    let (recording, newest) = recording_ending_now_at("files-chart-status-covered");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    tick_and_read(cx, &page);
    let status = |page: &LiveDashboard| page.status_at(wall_second(newest + 10));

    page.update(cx, |page, cx| {
        page.open_settings(cx);
        page.tick(cx);
        page.leave_settings(cx);
    });
    let back = page.read_with(cx, |page, _| status(page));
    tick_and_read(cx, &page);

    assert_eq!(back, "Live");
    assert_eq!(page.read_with(cx, |page, _| status(page)), "Waiting");
}

#[gpui::test]
fn the_first_frame_back_from_settings_draws_the_newest_second(cx: &mut TestAppContext) {
    // Goal: the graphs do not stand a moment as they were before Settings covered them and then
    // leap to the present. Method: cover Everything with Settings, record a second more, go back,
    // and read which second the page shows once it has drawn one frame.
    let path = recording_path("files-chart-uncovered");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 2);
    context.executor().set_block_on_ticks(1_000..=1_000);
    page.update(&mut context, |page, cx| {
        page.open_settings(cx);
        page.tick(cx);
    });

    append_at(&mut appender, MORNING + 2, 2);
    page.update(&mut context, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 3));
        page.leave_settings(cx);
    });

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(MORNING + 2));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_that_grows_by_itself_comes_with_its_readings(cx: &mut TestAppContext) {
    // Goal: the default range of a new recording is longer once it is a minute old, and its graphs
    // take the longer range and its readings in one frame. Method: watch sixty seconds of a live
    // recording, record and read one more, and read which seconds the graphs stand on once the
    // page has drawn one frame.
    let path = recording_path("files-chart-range-grown");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    let mut append = |tick| {
        tick_at(&mut second, MORNING + tick, tick);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    };
    (0..60).for_each(&mut append);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 60);
    let shown = |context: &VisualTestContext| {
        page.read_with(context, |page, _| {
            let chart = page.files_chart.as_ref().unwrap();
            chart.panels_seconds.clone()
        })
    };
    // The strip tells the page how long the recording is.
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();
    let minute = shown(&context);

    context.executor().set_block_on_ticks(1_000..=1_000);
    append(60);
    page.update(&mut context, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 61));
        // The reading that makes the recording longer than a minute.
        assert!(page.files_chart_read_page(cx));
        cx.notify();
    });

    assert_eq!(minute, MORNING..MORNING + 60);
    assert_eq!(shown(&context), MORNING - 29..MORNING + 61);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_window_shown_again_waits_for_no_long_read(cx: &mut TestAppContext) {
    // Goal: a window over a day of recording comes back at once, with the graphs it had until the
    // read of what it missed ends. Method: hide a window, record a second more, show it while a
    // read outlasts the wait of a frame, and read which second it shows then and once the read
    // has ended.
    let path = recording_path("files-chart-shown-long-read");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 2);
    let shown =
        |context: &VisualTestContext| page.read_with(context, |page, _| page.shown_second());
    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
    });
    append_at(&mut appender, MORNING + 2, 2);

    context.executor().set_block_on_ticks(0..=0);
    page.update(&mut context, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 3));
        page.observe_visibility_callback(true, cx);
    });
    let meanwhile = shown(&context);
    context.run_until_parked();

    assert_eq!(meanwhile, Some(MORNING + 1));
    assert_eq!(shown(&context), Some(MORNING + 2));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hidden_window_has_its_graphs_where_a_shown_one_has_them(cx: &mut TestAppContext) {
    // Goal: macOS draws a window coming back from the Dock with the last frame it drew hidden, so
    // its graphs must not stand elsewhere there than in the next frame. Method: draw Everything
    // shown, then hidden, and compare the right edge of a graph.
    let path = recording_path("files-chart-hidden-edge");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 2);
    context.update(|_, cx| cx.set_reduce_motion(false));
    let right = |context: &mut VisualTestContext| {
        page.update(context, |_, cx| cx.notify());
        context.run_until_parked();
        page.read_with(context, |page, cx| {
            let axis = page.plots.axis("board-cpu", cx.background_executor().now());
            axis.unwrap().right
        })
    };
    let shown = right(&mut context);

    let window = context.update(|window, _| window.window_handle());
    context.simulate_window_visibility_change(window, gpui::WindowVisibility::Hidden);
    let hidden = right(&mut context);

    assert!(shown < seconds_f64(MORNING + 1), "{shown}");
    assert_eq!(hidden.to_bits(), shown.to_bits());
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_board_waits_for_the_second_tick_of_a_recording_just_begun(cx: &mut TestAppContext) {
    // Goal: no graph of a recording that is only beginning says it has no reading, since a rate has
    // none until the second tick, and a recorder that stopped after its first is not waited for.
    // Method: open Everything over no tick, over one with the clock a second after it and ten
    // seconds after, and over two, and ask whether the processor's graph and the table wait, and
    // whether Simple would say that the recording has just begun.
    let waits = |cx: &mut TestAppContext, label: &str, ticks: u64, clock_second: u64| {
        let path = recording_path(label);
        let recording = Recording::open(&path).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        for tick in 0..ticks {
            append_at(&mut appender, MORNING + tick, tick);
        }
        let page = page_from_files_on(cx, EVERYTHING_ROUTE, path, clock_second);
        tick_and_read(cx, &page);
        page.read_with(cx, |page, _| {
            let newest = ticks.checked_sub(1).map(|tick| MORNING + tick);
            assert_eq!(page.shown_second(), newest);
            let said = page.simple_spoken().map(|spoken| spoken.headline);
            let begun = "Flightdeck has just started recording";
            [
                page.board_awaits("board-cpu"),
                page.files_board_table().is_none(),
                said.as_deref() == Some(begun),
            ]
        })
    };

    let none = waits(cx, "files-chart-no-tick", 0, MORNING);
    assert_eq!(none, [true, true, false]);
    let one = waits(cx, "files-chart-one-tick", 1, MORNING + 1);
    assert_eq!(one, [true, true, true]);
    let old = waits(cx, "files-chart-one-tick-old", 1, MORNING + 10);
    assert_eq!(old, [false; 3]);
    let two = waits(cx, "files-chart-two-ticks", 2, MORNING + 2);
    assert_eq!(two, [false; 3]);
}

#[gpui::test]
fn a_dashboard_moved_to_draws_its_own_charts_from_the_files(cx: &mut TestAppContext) {
    // Goal: the charts the files drew for one page never show on another, and the page moved to
    // draws its own from the files at once, without waiting for the files to change.
    // Method: append three seconds ending a second ago, open Everything over the files, give it a
    // wake and tick it, which begins a watch that follows the files, then move to Memory, whose
    // kinds of memory Everything does not draw, and tick it again.
    let recording = recording_of_every_reading("files-chart-moved");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    assert!(watching(cx, &page));

    page.update(cx, |page, _| page.switch_route("memory-dashboard"));
    tick_and_read(cx, &page);

    let drawn = drawn_charts(cx, &page);
    assert!(drawn.contains(&("board-memory-kinds".to_owned(), true)));
}

#[gpui::test]
fn the_files_chart_shows_the_range_the_page_picked(cx: &mut TestAppContext) {
    // Goal: the files' chart shows the range the user picked, laid against the files' newest
    // second, as the page's own charts are laid against theirs.
    // Method: append three seconds ending a second ago, open Everything over the files, pick the
    // last minute, and tick it.
    let (recording, newest) = recording_ending_now_at("files-chart-range");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    page.update(cx, |page, cx| page.set_range(Range::minutes(1), cx));

    tick_and_read(cx, &page);

    let window = page.read_with(cx, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "board-cpu");
        cpu.and_then(|cpu| cpu.window)
    });
    assert_eq!(
        window,
        Some(TimeWindow {
            first: newest - 59,
            span: 60
        })
    );
}

#[gpui::test]
fn a_custom_range_past_an_hour_keeps_the_requested_width(cx: &mut TestAppContext) {
    // Place a run at either end of a 69-minute chart and check the rendered span.
    let path = recording_path("files-chart-past-the-hour");
    let recording = Recording::open(&path).unwrap();
    let clock = now_second();
    append_run(&recording, [1; 16], clock - 69 * 60);
    append_run(&recording, [2; 16], clock - 3);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, clock);

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(69), cx);
    });
    context.run_until_parked();

    let span = page.read_with(&context, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "board-cpu");
        cpu.and_then(|cpu| cpu.window).map(|window| window.span)
    });
    assert_eq!(span, Some(69 * 60));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_hour_two_runs_read_draws_no_more_points_than_a_chart_paints(cx: &mut TestAppContext) {
    // Goal: a chart draws an hour whose seconds two runs read, as after the Mac's clock was set
    // back half an hour, with no more points than it paints, rather than a point for each
    // reading, which would stop the app (TASK-224 AC #9).
    // Method: append two runs that read the same 35 minutes, each its load average, open the CPU
    // page over them in a window wide enough to read seconds over an hour, pick an hour, and read
    // the load average chart's points once the window has painted.
    let path = recording_path("files-chart-runs-read-twice");
    let recording = Recording::open(&path).unwrap();
    let first = now_second() - OVERLAP_SECONDS - NEWEST_TRAIL_SECONDS;
    append_load_averages(&recording, [1; 16], first);
    append_load_averages(&recording, [2; 16], first);
    let clock = first + OVERLAP_SECONDS + NEWEST_TRAIL_SECONDS;
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, clock);
    let readings = usize::try_from(2 * OVERLAP_SECONDS).unwrap();
    assert!(readings > crate::data::LIVE_SAMPLE_LIMIT);

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    context.run_until_parked();

    let drawn = page.read_with(&context, |page, _| {
        let chart = page.panels.iter().find(|panel| panel.id == "board-load");
        chart.map(|chart| {
            let points = chart.lines.iter().map(|line| line.values.len()).max();
            let values = chart.lines.iter().flat_map(|line| &line.values);
            let highest = values.flatten().copied().reduce(f32::max);
            (
                points.is_some_and(|points| points <= crate::data::LIVE_SAMPLE_LIMIT),
                highest,
            )
        })
    });
    assert_eq!(drawn, Some((true, Some(2.25))));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

/// The seconds each run of `an_hour_two_runs_read_draws_no_more_points_than_a_chart_paints`
/// reads, more than half of the points a chart paints, so two runs of them pass it.
const OVERLAP_SECONDS: u64 = 2_100;

/// Appends run `run`'s load average over a minute, 2.25, at each of `OVERLAP_SECONDS` seconds
/// from wall second `first`.
fn append_load_averages(recording: &Recording, run: [u8; 16], first: u64) {
    let mut appender = appender_start(recording, run);
    for offset in 0..OVERLAP_SECONDS {
        let mut second = Second::new();
        tick_at(&mut second, first + offset, offset);
        push_cpu_ticks(&mut second, 0, 25);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("load_average_1"),
                instance: 0,
            },
            value: 2.25_f64.to_bits().cast_signed(),
        });
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
}

#[gpui::test]
fn a_range_of_spans_shows_the_newest_second_the_files_hold(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, the page shows and follows the newest second the files
    // hold, not the end of the span that holds it, which lies ahead of the clock until the span
    // ends, so the page neither reads "Clock changed" nor shows a second still to come.
    // Method: append three seconds at the start of a minute, open Everything over the files with
    // the clock a second past them, pick an hour, which draws a point
    // for each ten seconds, and read the second the page shows and its status.
    let (recording, newest) = recording_of_a_morning_run("files-chart-span-newest");
    let (page, mut context) = window_from_files(cx, recording, newest + NEWEST_TRAIL_SECONDS);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    let shown = page.read_with(&context, |page, _| {
        let status = page.status_at(wall_second(newest + NEWEST_TRAIL_SECONDS));
        (page.shown_second(), status)
    });
    assert_eq!(shown, (Some(newest), "Live".to_owned()));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hovered_range_of_spans_follows_the_newest_second_the_files_hold(cx: &mut TestAppContext) {
    // Goal: while the pointer rests on a chart that reads spans, the page goes on following the
    // newest second the files hold, not the end of the span that holds it, so its status does
    // not read "Clock changed" while the readouts read the hovered second.
    // Method: append three seconds at the start of a minute, open the CPU page over the files
    // with the clock a second past them, pick an hour, which draws a
    // point for each ten seconds, rest the pointer on the CPU chart at the oldest of the three,
    // and read the second the page shows and its status.
    let (recording, newest) = recording_of_a_morning_run("files-chart-span-hover");
    let clock = newest + NEWEST_TRAIL_SECONDS;
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    hover(&page, &mut context, newest - 2);

    let status = page.read_with(&context, |page, _| {
        (page.shown_second(), page.status_at(wall_second(clock)))
    });
    assert_eq!(status, (Some(newest - 2), "Live".to_owned()));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn pausing_a_range_of_spans_the_files_sealed_holds_their_newest_second(cx: &mut TestAppContext) {
    // Goal: where the newest span the charts read is sealed, which a stopped run leaves, Pause
    // holds the newest second the files hold, the one the readouts show, not the end of the span,
    // which may hold no reading (GLOSSARY Hold).
    // Method: record a second at the start of each of three minutes and seal them, open Everything
    // over the files, pick an hour, which draws a point for each ten
    // seconds, pause, and read the second the page holds.
    let recording = recording_each_minute_sealed("files-chart-span-sealed-pause", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files(cx, recording, newest + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    page.update(&mut context, LiveDashboard::pause);
    context.run_until_parked();

    let held = page.read_with(&context, |page, _| page.request.second);
    assert_eq!(held, Some(newest));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn pausing_a_range_of_spans_the_files_sealed_on_a_page_of_charts_by_app_holds_their_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: where the newest span is sealed, which a stopped run leaves, a page whose charts by
    // App read spans holds the newest second the files hold, as Everything does, though the
    // minute file keeps the Apps of every span of its minute.
    // Method: record a second at the start of each of three minutes and seal them, open the
    // Memory page over the files, pick an hour, which draws a point
    // for each ten seconds, pause, and read the second the page holds.
    let recording = recording_each_minute_sealed("files-chart-span-sealed-apps-pause", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files_on(cx, "memory-dashboard", recording, newest + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    page.update(&mut context, LiveDashboard::pause);
    context.run_until_parked();

    let held = page.read_with(&context, |page, _| page.request.second);
    assert_eq!(held, Some(newest));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn pausing_a_hovered_range_of_spans_the_files_sealed_holds_their_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: while the pointer rests on a chart whose newest span is sealed, which a stopped run
    // leaves, Pause holds the newest second the files hold, as it does without the hover, not the
    // end of the span, which may hold no reading (GLOSSARY Hold).
    // Method: record a second at the start of each of three minutes and seal them, open the CPU
    // page over the files, pick an hour, which draws a point for each
    // ten seconds, rest the pointer on the CPU chart at the oldest second, pause, and read the
    // second the page holds.
    let recording = recording_each_minute_sealed("files-chart-span-sealed-hover-pause", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, newest + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);
    hover(&page, &mut context, MORNING);

    page.update(&mut context, LiveDashboard::pause);
    context.run_until_parked();

    let held = page.read_with(&context, |page, _| page.request.second);
    assert_eq!(held, Some(newest));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn files_the_page_cannot_read_show_why(cx: &mut TestAppContext) {
    // Goal: a read of the files that fails shows its error rather than an empty chart.
    // Method: open Everything over files of a recording that does not exist, and tick it.
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording_path("files-chart-missing"));

    tick_and_read(cx, &page);

    assert_eq!(
        files_error(cx, &page),
        Some(FilesError::Read(ReadError::Unreadable(
            io::ErrorKind::NotFound
        )))
    );
}

#[gpui::test]
fn why_the_files_could_not_be_read_goes_once_they_read(cx: &mut TestAppContext) {
    // Goal: the error of a read of the files that failed goes once a read of them succeeds,
    // rather than stay over a chart that is current again.
    // Method: open Everything over files that do not exist yet, and tick it. Then make the
    // recording with a run of three seconds, and tick it again.
    let path = recording_path("files-chart-error-goes");
    let page = page_from_files(cx, EVERYTHING_ROUTE, path.clone());
    tick_and_read(cx, &page);
    assert!(files_error(cx, &page).is_some());
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], now_second() - 3);

    tick_and_read(cx, &page);

    assert_eq!(files_error(cx, &page), None);
}

#[gpui::test]
fn a_hidden_window_reads_no_file_for_a_page_it_opens(cx: &mut TestAppContext) {
    // Goal: a window macOS hides reads none of the files for a page the files draw that it opens
    // while hidden, though it rests the page's reader (TASK-224.6 scenario 26).
    // Method: append three seconds ending a second ago, open Everything over the files, report it
    // hidden as macOS does and tick it, then open the CPU page and tick it.
    let recording = recording_ending_now("files-chart-hidden-opens-a-page");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    page.update(cx, |page, cx| page.observe_visibility_callback(false, cx));
    tick_and_read(cx, &page);

    page.update(cx, |page, cx| page.navigate("memory-dashboard", cx));
    tick_and_read(cx, &page);

    assert_eq!(files_read(cx, &page), 0);
}

#[gpui::test]
fn a_window_shown_again_draws_its_first_frame_from_the_files_as_they_stand_at_the_show(
    cx: &mut TestAppContext,
) {
    // Goal: the first frame a window draws once it shows again draws the seconds the files hold
    // at the show, so no frame shows readings from before the window hid, even one drawn before
    // macOS's report of the show arrives (TASK-224 AC #13).
    // Method: draw Everything of a run of two seconds in a window, report it hidden as macOS
    // does, append a third second and move the clock past it, then draw a frame with no report
    // of the show.
    let path = recording_path("files-chart-shown-again");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let shown = MORNING + 1 + NEWEST_TRAIL_SECONDS;
    let (page, mut context) = window_from_files(cx, path, shown);
    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
    });
    append_at(&mut appender, MORNING + 2, 2);
    page.update(&mut context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS));
    });
    let renders = page.read_with(&context, |page, _| page.renders);

    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    let drawn = page.read_with(&context, |page, _| {
        (page.renders - renders, page.files_newest_second())
    });
    assert_eq!(drawn, (1, Some(MORNING + 2)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_new_second_draws_the_window_once(cx: &mut TestAppContext) {
    // Goal: a second that lands costs one frame, the one that shows its readings. A frame drawn
    // when the read starts would show nothing new, once a second for as long as the window is open.
    // Method: append a second to the recording a window follows, wake the window as the files'
    // watch does, and count the frames until its readings are on the page.
    let path = recording_path("files-chart-one-frame-a-second");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files(cx, path, MORNING + 1 + NEWEST_TRAIL_SECONDS);
    append_at(&mut appender, MORNING + 2, 2);
    let renders = page.update(&mut context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS));
        page.renders
    });

    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    let drawn = page.read_with(&context, |page, _| {
        (page.renders - renders, page.files_newest_second())
    });
    assert_eq!(drawn, (1, Some(MORNING + 2)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_window_shown_again_on_settings_reads_no_file_in_its_first_frame(cx: &mut TestAppContext) {
    // Goal: the first frame of a window shown again with Settings open, which draws no chart,
    // reads none of the files, so their read does not hold up the frame, and the page's next tick
    // reads them (TASK-224 AC #13).
    // Method: draw Everything of a run of two seconds in a window, open Settings, report the
    // window hidden as macOS does, append a third second and move the clock past it, then draw a
    // frame with no report of the show and count the files read.
    let path = recording_path("files-chart-shown-again-on-settings");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files(cx, path, MORNING + 1 + NEWEST_TRAIL_SECONDS);
    page.update(&mut context, LiveDashboard::open_settings);
    context.run_until_parked();
    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
    });
    append_at(&mut appender, MORNING + 2, 2);
    page.update(&mut context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS));
    });
    let read = page.read_with(&context, |page, _| {
        page_files_read(page.files_chart.as_ref().unwrap())
    });

    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    let read_after = page.read_with(&context, |page, _| {
        page_files_read(page.files_chart.as_ref().unwrap())
    });
    assert_eq!(read_after, read);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_window_opened_again_draws_its_first_frame_from_the_files_as_they_stand_at_the_open(
    cx: &mut TestAppContext,
) {
    // Goal: a window the user closed and opened again draws, in its first frame, the seconds the
    // files hold when it opens, rather than an empty page until its first tick reads them
    // (TASK-224 AC #13).
    // Method: draw Everything of a run of two seconds in a window, keep what the window keeps
    // when the user closes it and close it, append a third second, and open a window again from
    // what the closed one kept with the clock past the third second, which draws its first frame.
    let path = recording_path("files-chart-opened-again");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) = window_from_files(cx, path, MORNING + 1 + NEWEST_TRAIL_SECONDS);
    let state = page.update(&mut context, |page, _| page.window_state());
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
    append_at(&mut appender, MORNING + 2, 2);

    let (page, mut context) = window_opened_again(cx, state, MORNING + 2 + NEWEST_TRAIL_SECONDS);

    let drawn = page.read_with(&context, |page, _| {
        (page.renders, page.files_newest_second())
    });
    assert_eq!(drawn, (1, Some(MORNING + 2)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_window_opened_again_reads_none_of_the_sealed_minutes_the_closed_window_read(
    cx: &mut TestAppContext,
) {
    // Goal: a window the user closed and opened again draws the sealed minutes the closed window
    // read without reading them again, as a window macOS hid and showed again does, so opening it
    // again costs no more than a show (TASK-224 AC #13).
    // Method: draw Everything of three sealed minutes in a window, keep what the window keeps
    // when the user closes it and close it, take away the read permission of every minute file,
    // open a window again from what the closed one kept at the same clock, and read why its
    // charts may not be current and the newest second they draw.
    let recording = recording_each_minute_sealed("files-chart-opened-again-sealed", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files(cx, recording.clone(), newest + 60);
    let state = page.update(&mut context, |page, _| page.window_state());
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
    assert_eq!(minute_files_set_mode(&recording, 0o000), 3);

    let (page, mut context) = window_opened_again(cx, state, newest + 60);
    context.run_until_parked();

    minute_files_set_mode(&recording, 0o600);
    let drawn = page.read_with(&context, |page, _| {
        (
            page.files_chart_error().cloned(),
            page.files_newest_second(),
        )
    });
    assert_eq!(drawn, (None, Some(newest)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_shown_overview_given_a_wake_watches_its_files(cx: &mut TestAppContext) {
    // Goal: a second appended to the files wakes the page that draws its chart from them, so
    // the chart draws the second as it lands (TASK-224 AC #3).
    // Method: append a second, open Everything over the files, give it a wake, and tick it. Then
    // append the next second, and wait for the wake.
    let path = recording_path("files-chart-watch");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let now_second = now_second();
    append_at(&mut appender, now_second - 2, 0);
    let page = page_from_files(cx, EVERYTHING_ROUTE, path);
    let (signal, signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);

    append_at(&mut appender, now_second - 1, 1);

    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
}

#[gpui::test]
fn a_wake_while_opening_draws_the_append_before_the_show_report(cx: &mut TestAppContext) {
    // Let the watch see a new second after the first read. Give the page its wake
    // without a visibility report, a timer tick or a later append to refresh it.
    let path = recording_path("files-chart-wake-opening");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (signal, signaled) = signal_channel();
    let (page, mut context) = window_from_files_after(
        cx,
        EVERYTHING_ROUTE,
        path,
        MORNING + 2 + NEWEST_TRAIL_SECONDS,
        |page| page.files_chart_wake_with(signal),
    );
    page.update(&mut context, |page, _| page.presence = Presence::Opening);
    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(MORNING + 1)
    );
    append_at(&mut appender, MORNING + 2, 2);
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));

    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(MORNING + 2)
    );
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn opening_wakes_share_one_read_even_after_macos_reports_the_show(cx: &mut TestAppContext) {
    // Report the show between two wakes and their draw. Count opens of the
    // single growing file across that frame and another with no changes.
    let (path, newest) = recording_of_a_morning_run("files-chart-opening-wakes");
    let (page, mut context) = window_from_files(cx, path, newest + NEWEST_TRAIL_SECONDS);
    page.update(&mut context, |page, _| page.presence = Presence::Opening);
    let before = files_read(cx, &page);

    page.update(&mut context, |page, cx| {
        page.files_chart_wake(cx);
        page.files_chart_wake(cx);
        page.observe_visibility_callback(true, cx);
    });
    context.run_until_parked();
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    assert_eq!(files_read(cx, &page) - before, 1);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_wake_while_opening_keeps_the_held_second(cx: &mut TestAppContext) {
    // Hold an earlier second and deliver a wake before the show report.
    // The next frame must still show that second even though a newer one exists.
    let (path, newest) = recording_of_a_morning_run("files-chart-opening-hold");
    let (page, mut context) = window_from_files(cx, path, newest + NEWEST_TRAIL_SECONDS);
    hold_second(&page, &mut context, MORNING);
    page.update(&mut context, |page, _| page.presence = Presence::Opening);
    let before = files_read(cx, &page);

    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    assert!(files_read(cx, &page) > before);
    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(MORNING)
    );
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_whose_watch_follows_the_files_reads_none_at_its_tick(cx: &mut TestAppContext) {
    // Goal: while a watch follows the files, its wake alone reads them, so the window's tick,
    // four times a second, reads none, which cost a visible window about 1.9% of a core.
    // Method: append three seconds ending a second ago, open Everything over the files, give it a
    // wake, and tick it, which begins the watch and reads the files. Then tick it again.
    let recording = recording_ending_now("files-chart-watched-tick");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    let read = files_read(cx, &page);

    tick_and_read(cx, &page);

    assert_eq!(files_read(cx, &page), read);
}

#[gpui::test]
fn a_page_whose_watch_follows_the_files_reads_them_at_its_tick_for_a_new_plot_width(
    cx: &mut TestAppContext,
) {
    // Goal: a plot measured at a width that draws points the charts were not read for has them
    // read at the next tick, since a watch's wake waits for the files to change.
    // Method: append three seconds ending a second ago, open Everything over the files and the
    // last quarter hour, give it a wake, and tick it, which begins the watch and reads the files.
    // Then measure the plot at a width whose points stand for longer and tick it again.
    let recording = recording_ending_now("files-chart-watched-width");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    page.update(cx, |page, cx| page.set_range(Range::minutes(15), cx));
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    let read = files_read(cx, &page);
    page.update(cx, |page, _| {
        page.files_chart.as_mut().unwrap().window.plot_points = 100;
    });

    tick_and_read(cx, &page);

    assert!(files_read(cx, &page) > read);
}

#[gpui::test]
fn a_second_the_watch_saw_appended_is_timed_to_the_frame_that_drew_it(cx: &mut TestAppContext) {
    // Goal: a timed run reports, for each second the chart drew, how long after its tick it was
    // appended and how long after the append a frame drew it (TASK-224 AC #3).
    // Method: append a second, open Everything over the files, give it a wake, and tick it. Then
    // append the next second, wait for the wake, run it as the app does, and draw a frame 7 ms
    // after the watch saw the append.
    let path = recording_path("files-chart-timed");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let now_second = now_second();
    append_at(&mut appender, now_second - 2, 0);
    let page = page_from_files(cx, EVERYTHING_ROUTE, path);
    let (signal, signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    append_at(&mut appender, now_second - 1, 1);
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    page.update(cx, LiveDashboard::files_chart_wake);
    cx.run_until_parked();
    let changed_ns = page.read_with(cx, |page, _| {
        let watch = page
            .files_chart
            .as_ref()
            .and_then(|chart| chart.watch.as_ref());
        watch.and_then(FilesWatch::changed_ns).unwrap()
    });
    let rendered = UNIX_EPOCH + Duration::from_nanos(changed_ns + 7_000_000);

    page.update(cx, |page, _| page.files_chart_rendered(rendered));

    let report = page.read_with(cx, |page, _| page.files_chart_report());
    let milliseconds = |nanoseconds| Duration::from_nanos(nanoseconds).as_secs_f64() * 1000.0;
    assert_eq!(report["count"], 1);
    assert_eq!(report["latest"][0]["second"], now_second - 1);
    assert_eq!(
        report["latest"][0]["append_ms"],
        milliseconds(changed_ns - (now_second - 1) * 1_000_000_000)
    );
    assert_eq!(report["latest"][0]["draw_ms"], milliseconds(7_000_000));
    assert!(report["error"].is_null());
}

#[test]
fn a_second_is_timed_from_the_tick_that_read_it() {
    // Goal: a second's append is timed from the tick that took its readings, so the report
    // shows how long the recording process took to append it, whatever part of its wall second
    // the tick fell in.
    // Method: time a second read at 100.3 s whose append the watch saw at 100.45 s, drawn at
    // 100.46 s.
    let drawn = Drawn {
        wall_ns: 100_300_000_000,
        changed_ns: Some(100_450_000_000),
    };

    let timing = drawn.timing(100_460_000_000);

    assert_eq!(timing.second, 100);
    assert_eq!(timing.append, Some(Duration::from_millis(150)));
    assert_eq!(timing.draw, Some(Duration::from_millis(10)));
}

#[test]
fn a_second_read_before_the_watch_saw_it_appended_has_no_times() {
    // Goal: a second the page's timer read before the watch saw its append is not timed against
    // an earlier second's append, which would report a draw that came before the append.
    // Method: time a second read at 100.3 s whose watch last saw the files change at 100.2 s.
    let drawn = Drawn {
        wall_ns: 100_300_000_000,
        changed_ns: Some(100_200_000_000),
    };

    let timing = drawn.timing(100_400_000_000);

    assert_eq!(timing.second, 100);
    assert_eq!(timing.append, None);
    assert_eq!(timing.draw, None);
}

#[test]
fn a_second_drawn_before_the_watch_saw_its_append_by_the_clock_has_no_draw_time() {
    // Goal: a frame the wall clock places before the watch saw the append, as after the clock
    // was set back, reports no draw time rather than a made-up one.
    // Method: time a second read at 100.3 s whose append the watch saw at 100.45 s, drawn at
    // 100.4 s.
    let drawn = Drawn {
        wall_ns: 100_300_000_000,
        changed_ns: Some(100_450_000_000),
    };

    let timing = drawn.timing(100_400_000_000);

    assert_eq!(timing.append, Some(Duration::from_millis(150)));
    assert_eq!(timing.draw, None);
}

#[test]
fn a_read_whose_newest_second_a_frame_drew_times_no_second() {
    // Goal: each second is timed once, when it first becomes the chart's newest, so a read that
    // changes the chart only by letting its oldest seconds go, as a shorter range does, is not
    // timed against a later change to the files.
    // Method: read a run of three seconds, let a frame take the second it drew, and read the
    // last two seconds of the run.
    let path = recording_path("files-chart-newest-drawn");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    let mut chart = FilesChart::new(path);
    let first_read = chart.read(
        Laid::Newest(Range::History),
        wall_second(MORNING + 3),
        &newest_chosen(),
    );
    assert_eq!(first_read, Ok(true));
    assert!(chart.drawn.take().is_some());

    let changed = chart.read(
        Laid::Newest(Range::Last(2)),
        wall_second(MORNING + 3),
        &newest_chosen(),
    );

    assert_eq!(changed, Ok(true));
    assert!(chart.drawn.is_none());
}

#[test]
fn a_read_that_follows_the_newest_again_after_a_hover_times_no_second() {
    // Goal: each second is timed once, when it first becomes the charts' newest, so a read of a
    // hovered second, whose readouts read an older second, leaves the newest second timed, and
    // the read that follows the newest again after it times no second.
    // Method: read a run of three seconds, let a frame take the second it drew, read it with its
    // oldest second hovered, and read it following the newest again.
    let path = recording_path("files-chart-hover-drawn");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], MORNING);
    let mut chart = FilesChart::new(path);
    let now = wall_second(MORNING + 3);
    let laid = || Laid::Newest(Range::History);
    assert_eq!(chart.read(laid(), now, &newest_chosen()), Ok(true));
    assert!(chart.drawn.take().is_some());
    let hovered = Chosen {
        second: Some(MORNING),
        ..newest_chosen()
    };
    assert_eq!(chart.read(laid(), now, &hovered), Ok(true));

    let followed = chart.read(laid(), now, &newest_chosen());

    assert_eq!(followed, Ok(true));
    assert!(chart.drawn.is_none());
}

#[gpui::test]
fn a_window_macos_hides_lets_go_of_its_watch(cx: &mut TestAppContext) {
    // Goal: a hidden window keeps no watch on the files, so their appends do not wake it.
    // Method: open Everything over the files, give it a wake, and tick it. Then hide it, and tick
    // it again.
    let recording = recording_ending_now("files-chart-watch-hidden");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    assert!(watching(cx, &page));
    page.update(cx, |page, _| page.presence = Presence::Hidden);

    tick_and_read(cx, &page);

    assert!(!watching(cx, &page));
}

#[gpui::test]
fn a_wake_that_lands_once_macos_hid_the_window_reads_no_file(cx: &mut TestAppContext) {
    // Goal: a hidden window reads none of the files, even at a wake of the watch it kept until
    // its next tick (TASK-224 AC #3).
    // Method: open Everything over the files, give it a wake, and tick it. Then hide it, and run
    // the wake as the app does.
    let recording = recording_ending_now("files-chart-wake-hidden");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    let read = files_read(cx, &page);
    page.update(cx, |page, _| page.presence = Presence::Hidden);

    page.update(cx, LiveDashboard::files_chart_wake);
    cx.run_until_parked();

    assert_eq!(files_read(cx, &page), read);
}

#[gpui::test]
fn a_wake_that_lands_before_the_tick_after_macos_hid_the_window_reads_no_file(
    cx: &mut TestAppContext,
) {
    // Goal: a window reads none of the files from the moment macOS reports it hidden, not only
    // from the tick that rests its reader (TASK-224 AC #3).
    // Method: open Everything over the files, give it a wake, and tick it. Then report the window
    // hidden as macOS does, and run the wake as the app does before the next tick.
    let recording = recording_ending_now("files-chart-wake-hiding");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    let read = files_read(cx, &page);
    page.update(cx, |page, cx| page.observe_visibility_callback(false, cx));

    page.update(cx, LiveDashboard::files_chart_wake);
    cx.run_until_parked();

    assert_eq!(files_read(cx, &page), read);
}

#[gpui::test]
fn a_page_watches_files_the_recording_makes_after_it_opened(cx: &mut TestAppContext) {
    // Goal: a window that opens before the recording process makes its files watches them once
    // they exist.
    // Method: open Everything over files that do not exist yet, give it a wake, and tick it, which
    // shows the read's error alone. Then make the recording, and tick it again.
    let path = recording_path("files-chart-watch-later");
    let page = page_from_files(cx, EVERYTHING_ROUTE, path.clone());
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    assert!(!watching(cx, &page));
    assert_eq!(
        files_error(cx, &page),
        Some(FilesError::Read(ReadError::Unreadable(
            io::ErrorKind::NotFound
        )))
    );
    let _recording = Recording::open(&path).unwrap();

    tick_and_read(cx, &page);

    assert!(watching(cx, &page));
}

#[gpui::test]
fn a_read_that_failed_reads_again_at_the_next_tick(cx: &mut TestAppContext) {
    // Goal: a read of the files that fails is tried again at the page's next tick, though a watch
    // follows the files and they did not change, rather than leave its error up until the next
    // append, which never comes once the recording stopped (TASK-224.7 scenario 11). The status
    // meanwhile does not say that the recording has yet to begin.
    // Method: open Everything over a stopped recording, give it a wake, and tick it, which watches
    // and reads the files. Then let the page enter the recording's directory but not list it, and
    // run a wake, whose read fails. Then let the page list it again, and tick it with the files
    // unchanged.
    let recording = recording_ending_now("files-chart-read-again");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording.clone());
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    set_mode(&recording, 0o300);
    page.update(cx, LiveDashboard::files_chart_wake);
    cx.run_until_parked();
    set_mode(&recording, 0o700);
    assert!(watching(cx, &page));
    assert_eq!(
        files_error(cx, &page),
        Some(FilesError::Read(ReadError::Unreadable(
            io::ErrorKind::PermissionDenied
        )))
    );
    let status = page.read_with(cx, |page, _| page.status_at(SystemTime::now()));
    assert_eq!(status, "No readings");

    tick_and_read(cx, &page);

    assert_eq!(files_error(cx, &page), None);
}

#[gpui::test]
fn a_watch_that_stops_shows_why(cx: &mut TestAppContext) {
    // Goal: a page whose watch on the files stopped says why, rather than drawing a chart that
    // has quietly stopped following the appends.
    // Method: open Everything over the files, give it a wake, and tick it. Then remove the
    // recording and wait for the watch to stop. Removing the first file can wake the
    // page before the directory is gone. Restore the recording so the read can succeed.
    let path = recording_path("files-chart-watch-gone");
    let recording = Recording::open(&path).unwrap();
    let page = page_from_files(cx, EVERYTHING_ROUTE, path.clone());
    let (signal, signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    drop(recording);
    std::fs::remove_dir_all(&path).unwrap();
    page.read_with(cx, |page, _| {
        let chart = page.files_chart.as_ref().unwrap();
        let watch = chart.watch.as_ref().unwrap();
        assert!(signaled_when(&signaled, || watch.failure().is_some()));
    });
    let replacement = Recording::open(&path).unwrap();

    tick_and_read(cx, &page);

    assert_eq!(
        files_error(cx, &page),
        Some(FilesError::Watch(io::ErrorKind::NotFound))
    );
    // Only the new watch can signal on this channel.
    let (wake, new_changes) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(wake));
    tick_and_read(cx, &page);
    assert!(watching(cx, &page));
    assert_eq!(files_error(cx, &page), None);

    let mut appender = appender_start(&replacement, [1; 16]);
    append_at(&mut appender, now_second() - 1, 0);
    assert_eq!(new_changes.recv_timeout(WAIT), Ok(()));
}

#[test]
fn the_watch_follows_a_week_at_every_hour_of_the_day() {
    // Goal: the longest range never says that the files could not be watched, whatever the time.
    // Method: end a week at each hour of a day, once at the newest second and once long before it,
    // and follow all the days its charts read, with a held second across a midnight.
    let recording = recording_path("files-chart-watch-week");
    let _recording = Recording::open(&recording).unwrap();
    let (signal, _signaled) = signal_channel();
    let mut watch = FilesWatch::start(&recording, signal).unwrap();
    let midnight = MORNING / DAY_SECONDS * DAY_SECONDS;

    for hour in 0..24 {
        let end = midnight + hour * HOUR_SECONDS;
        for now in [end, end + 30 * DAY_SECONDS] {
            let week = reached(&(end - super::HISTORY_SECONDS_MAX..end), now);
            watch.follow_days(&recording, week, Some(midnight - 1..midnight + 1));
            assert!(watch.failure().is_none(), "hour {hour}, {now}");
        }
    }
}

#[gpui::test]
fn a_watch_that_cannot_begin_leaves_the_files_drawn(cx: &mut TestAppContext) {
    // Goal: a page whose watch on the files cannot begin still draws what the files hold, and
    // says why it may not be current, rather than draw nothing at every tick.
    // Method: append three seconds ending a second ago, and add sixteen open files not yet
    // begun, more than a watch follows and no more than a read reads. Open Everything over the
    // files, give it a wake, and tick it.
    let recording = recording_ending_now("files-chart-watch-refused");
    for run in 2..18 {
        let unbegun = open_name(now_second() / 60, [run; 16], 0);
        std::fs::File::create(recording.join("open").join(unbegun.as_str())).unwrap();
    }
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));

    tick_and_read(cx, &page);

    let whole_mac = page.read_with(cx, |page, _| {
        whole_mac_drawn(page.files_chart_shown().unwrap())
    });
    assert_eq!(whole_mac, [None, Some(15.0), Some(30.0)]);
    assert_eq!(
        files_error(cx, &page),
        Some(FilesError::Watch(io::ErrorKind::Other))
    );
}

#[test]
fn a_readout_of_a_point_that_spans_ten_minutes_reads_its_newest_minute() {
    // Goal: the readouts of a range whose newest point spans ten minutes read the newest minute of
    // it rather than every minute it holds, since the newest second lies in that minute.
    // Method: read a recording of a reading at the start of each of 30 minutes over a week, which
    // reads ten-minute spans, as the newest of them ends, and count the files the readouts opened.
    let path = recording_each_minute("files-chart-hour-readouts", 30);
    let mut chart = chart_saved(path);

    let read = chart.read(
        Laid::Newest(Range::Last(7 * DAY_SECONDS)),
        wall_second(MORNING + 29 * 60),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.readers.seconds.files_read(), 1);
    assert_eq!(chart.newest_wall_ns, Some((MORNING + 29 * 60) * SECOND_NS));
}

#[test]
fn a_readout_whose_newest_minute_is_empty_reads_the_whole_span() {
    // Goal: the readouts of a point that spans ten minutes find its newest reading where the newest
    // minute up to now holds none, as when the run stopped.
    // Method: read a recording of a reading at the start of each of 30 minutes over a week, which
    // reads ten-minute spans, 20 minutes after the newest of them.
    let path = recording_each_minute("files-chart-hour-readouts-stopped", 30);
    let mut chart = chart_saved(path);

    let read = chart.read(
        Laid::Newest(Range::Last(7 * DAY_SECONDS)),
        wall_second(MORNING + 49 * 60),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.newest_wall_ns, Some((MORNING + 29 * 60) * SECOND_NS));
}

#[test]
fn a_hovered_read_of_spans_finds_the_newest_reading_in_the_newest_minute() {
    // Goal: under a hover, a page finds the newest reading of a range of spans in the
    // newest minute alone. The readouts then read the hovered second.
    // Method: read a recording of a reading at the start of each of 20 minutes over
    // an hour on a plot 100 pixels wide, which reads minutes, with its oldest
    // second hovered, and count the files opened for the newest minute and for the hovered second.
    let path = recording_each_minute("files-chart-hover-newest-minute", 20);
    let mut chart = chart_saved(path);
    chart.window.plot_points = 100;
    let hovered = Chosen {
        second: Some(MORNING),
        ..newest_chosen()
    };

    let read = chart.read(
        Laid::Newest(Range::minutes(60)),
        wall_second(MORNING + 19 * 60),
        &hovered,
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.readers.newest.files_read(), 1);
    assert_eq!(chart.readers.seconds.files_read(), 1);
    assert_eq!(chart.newest_wall_ns, Some((MORNING + 19 * 60) * SECOND_NS));
}

#[test]
fn a_second_held_while_its_range_moves_is_decoded_once() {
    // Goal: a drag along the timeline decodes the held second's file only on its first step.
    // That takes longer than reading the charts of a short range.
    // Method: hold the first second of a recording of 20 sealed minutes of a reading each,
    // on a plot 100 pixels wide, which reads an hour by the minute, and read an hour that ends in
    // its last minutes and then one that ends a minute sooner.
    let path = recording_each_minute_sealed("files-chart-held-range-moves", 20);
    let mut chart = chart_saved(path);
    chart.window.plot_points = 100;
    let held = Chosen {
        second: Some(MORNING),
        by: ChosenBy::Hold,
        ..newest_chosen()
    };
    let range = |minute: u64| {
        let last = MORNING + minute * 60;
        let first = last - HOUR_SECONDS;
        Laid::Newest(Range::Between { first, last })
    };

    let files_read = [18, 17, 16, 15].map(|minute| {
        let read = chart.read(range(minute), wall_second(MORNING + 19 * 60), &held);
        assert_eq!(read, Ok(true));
        chart.readers.seconds.files_read()
    });

    assert_eq!(chart.points.level(), Level::Minute);
    assert_eq!(files_read, [1, 1, 1, 1]);
}

#[gpui::test]
fn every_dashboard_opens_each_file_once_for_its_charts(cx: &mut TestAppContext) {
    // Goal: at a range whose charts read seconds, every chart of a dashboard comes of one read, so
    // a file opens once however many of them show it.
    // Method: open each dashboard over the last 15 minutes of a recording of five minutes, one
    // file each, as the newest of them ends, and count the files the charts' reader opened. Memory
    // opens each twice, since its charts by App rank by different readings, so a second read draws
    // the Apps the first one ranked.
    let path = recording_each_minute("files-chart-each-file-once", 5);

    let read = DASHBOARDS.map(|shipped| {
        let clock = MORNING + 4 * 60;
        let page = page_from_files_on(cx, shipped.route, path.clone(), clock);
        page.update(cx, |page, cx| page.set_range(Range::minutes(15), cx));
        tick_and_read(cx, &page);
        let files = page.read_with(cx, |page, _| {
            page.files_chart_shown()
                .map(|chart| chart.readers.levels.files_read())
        });
        (shipped.route, files)
    });

    assert_eq!(
        read,
        [
            ("everything", Some(5)),
            ("apps-dashboard", Some(5)),
            ("memory-dashboard", Some(10)),
            ("disk-dashboard", Some(5)),
            ("power-dashboard", Some(5)),
            ("repeats-dashboard", Some(5)),
        ]
    );
}

#[gpui::test]
fn every_chart_of_each_dashboard_draws_its_readings_from_the_files(cx: &mut TestAppContext) {
    // Goal: no dashboard shows a chart that the files hold readings for as empty.
    // Method: open each dashboard over a recording holding every reading, and name the charts
    // that drew none.
    let path = recording_of_every_reading("files-chart-every-dashboard");

    // What keeps coming back is a page without a chart.
    let [charted @ .., _] = &DASHBOARDS;
    let empty = charted.each_ref().map(|shipped| {
        let page = page_from_files(cx, shipped.route, path.clone());
        tick_and_read(cx, &page);
        let charts = drawn_charts(cx, &page);
        assert!(!charts.is_empty());
        let empty = charts.into_iter().filter(|(_, drawn)| !drawn);
        (shipped.route, empty.collect::<Vec<_>>())
    });

    let none = |shipped: &crate::live_dashboards::Shipped| (shipped.route, Vec::new());
    assert_eq!(empty, charted.each_ref().map(none));
}

#[test]
fn a_narrow_plot_reads_an_hour_at_a_minute() {
    // Goal: a chart reads no finer than its own plot draws, so an hour over a plot 100 points
    // wide reads minutes where a plot of an ordinary width reads ten-second spans.
    // Method: read an hour of a recording of 30 minutes as its newest second ends, over a plot
    // measured at 100 points.
    let path = recording_each_minute("files-chart-narrow-plot", 30);
    let mut chart = chart_saved(path);
    chart.window.plot_points = 100;

    let read = chart.read(
        Laid::Newest(Range::minutes(60)),
        wall_second(MORNING + 29 * 60),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.points.level(), Level::Minute);
}

#[test]
fn a_range_that_cuts_a_span_draws_the_spans_it_holds_whole() {
    // Goal: a range need not be a whole number of its level's spans, since the user picks or
    // drags any length, and a span the chart's edge cuts draws nothing.
    // Method: read 55 and a half minutes over a plot 100 points wide, which reads minutes, so the
    // range's first second cuts a minute in half.
    let path = recording_each_minute("files-chart-cut-span", 30);
    let mut chart = chart_saved(path);
    chart.window.plot_points = 100;

    let read = chart.read(
        Laid::Newest(Range::Last(55 * 60 + 30)),
        wall_second(MORNING + 29 * 60),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.points.level(), Level::Minute);
}

#[test]
fn a_range_whose_newest_reading_trails_the_clock_draws_its_oldest_second() {
    // Goal: the charts draw the range that ends at the newest reading, and read all of it,
    // though that reading was taken a second before the clock's second, as it is while the files
    // follow the Mac.
    // Method: append ticks 0 to 5 of one run, a second apart, and read the last four seconds a
    // second after the newest, so the range runs from tick 2 to tick 5.
    let path = recording_of_ticks("files-chart-trailing-newest", 6);
    let mut chart = FilesChart::new(path);

    let read = chart.read(
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 6),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(
        whole_mac_drawn(&chart),
        [Some(30.0), Some(45.0), Some(60.0), Some(75.0)]
    );
}

#[test]
fn a_page_following_the_mac_opens_its_file_once_though_the_newest_reading_trails_the_clock() {
    // Goal: while the charts follow the Mac, whose newest reading lands a second after the clock's,
    // one read takes every second the range that ends at that reading draws.
    // Method: append ticks 0 to 5 of one run, a second apart, in one file, read the last four
    // seconds a second after the newest, and count the files the page opened.
    let path = recording_of_ticks("files-chart-trailing-once", 6);
    let mut chart = FilesChart::new(path);

    let read = chart.read(
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 6),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(page_files_read(&chart), 1);
}

#[test]
fn a_range_whose_newest_reading_stopped_seconds_ago_draws_every_second_up_to_it() {
    // Goal: the charts draw the range that ends at the newest reading however long ago the
    // recording stopped, while that range still holds the clock's.
    // Method: append ticks 0 to 5 of one run, a second apart, and read the last four seconds
    // four seconds after the newest, so the range runs from tick 2 to tick 5.
    let path = recording_of_ticks("files-chart-stopped-newest", 6);
    let mut chart = FilesChart::new(path);

    let read = chart.read(
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 9),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(
        whole_mac_drawn(&chart),
        [Some(30.0), Some(45.0), Some(60.0), Some(75.0)]
    );
}

#[test]
fn a_recording_that_ended_a_while_ago_is_read_once_for_each_page() {
    // Goal: a page turn over a recording that ended a while ago costs one read, since the last one
    // told the page that it ended, and draws the same seconds.
    // Method: append ticks 0 to 5 of one run, a second apart, in one file. Read the last five
    // seconds four seconds after the newest, twice, so the clock's five hold one of the
    // recording's, each on a page that follows the last, and count the files each read of the
    // charts opened.
    let path = recording_of_ticks("files-chart-ended-once", 6);
    let mut chart = FilesChart::new(path);
    let mut turned = || {
        let mut page = chart.page.following();
        std::mem::swap(&mut page.readers, &mut chart.page.readers);
        chart.page = page;
        let before = chart.readers.levels.files_read();
        let range = Laid::Newest(Range::Last(5));
        chart
            .read(range, wall_second(MORNING + 9), &newest_chosen())
            .unwrap();
        let read = chart.readers.levels.files_read() - before;
        (chart.panels_seconds.clone(), read)
    };

    let first = turned();
    let second = turned();

    assert_eq!(first, (MORNING + 1..MORNING + 6, 2));
    assert_eq!(second, (first.0, 1));
}

#[test]
fn a_recording_that_goes_on_after_it_ended_draws_what_lands() {
    // Goal: charts that found their recording ended follow it again once readings land, and look
    // no more for its newest reading apart from the read that draws it.
    // Method: read the last four seconds of ticks 0 to 5 four seconds after the newest, append
    // two of another run at seconds 10 and 11, and read them as they land, counting the files the
    // reader of single seconds opened.
    let path = recording_of_ticks("files-chart-ended-goes-on", 6);
    let mut chart = FilesChart::new(path.clone());
    let mut end_at = |second| {
        let range = Laid::Newest(Range::Last(4));
        let read = chart.read(range, wall_second(MORNING + second), &newest_chosen());
        assert_eq!(read, Ok(true));
        let end = chart.panels_seconds.end - MORNING;
        (end, chart.readers.seconds.files_read())
    };
    assert_eq!(end_at(9).0, 6);

    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [2; 16]);
    append_at(&mut appender, MORNING + 10, 0);
    let landed = end_at(10);
    append_at(&mut appender, MORNING + 11, 1);

    let next = end_at(11);

    assert_eq!([landed.0, next.0], [11, 12]);
    assert_eq!(next.1, landed.1);
    appender.close();
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from `MORNING`.
fn recording_of_ticks(label: &str, ticks: u64) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..ticks {
        append_at(&mut appender, MORNING + tick, tick);
    }
    appender.close();
    path
}

/// The cores the whole Mac kept busy, as the CPU chart of `chart` drew them.
fn whole_mac_drawn(chart: &FilesChart) -> Vec<Option<f32>> {
    line_drawn(chart, "board-cpu", "Whole Mac")
}

/// The readings chart `id` of `chart` drew for line `name`.
fn line_drawn(chart: &FilesChart, id: &str, name: &str) -> Vec<Option<f32>> {
    let Some(panel) = chart.panels.iter().find(|panel| panel.id == id) else {
        unreachable!("the files draw chart {id}");
    };
    let Some(line) = panel.lines.iter().find(|line| line.name == name) else {
        unreachable!("chart {id} draws line {name}");
    };
    line.values.to_vec()
}

#[test]
fn a_dashboard_reuses_its_sealed_minutes_after_layout_and_scroll() {
    // Count file opens as the first frame narrows the charts in view, then a scroll
    // brings a different App ranking into view. The recorded half hour has not changed.
    let path = recording_of_apps(("board-layout", 122), DISK_READ_BYTES, [500_000, 2_000_000]);
    seal_minutes(&path, 3);
    let mut chart = FilesChart::new(path);
    let range = Laid::Newest(Range::Last(HALF_HOUR_SECONDS));
    let now = wall_second(MORNING + 121 + NEWEST_TRAIL_SECONDS);
    let chosen = newest_chosen();
    chart.read(range, now, &chosen).unwrap();
    assert_eq!(chart.readers.levels.files_read(), 3);
    let surge = line_drawn(&chart, "board-disk", "Surge");
    assert_eq!(surge.last(), Some(&Some(2.0)));

    chart.window.shown = Some(["board-cpu".into()].into());
    chart.read(range, now, &chosen).unwrap();
    assert_eq!(whole_mac_drawn(&chart).last(), Some(&Some(37.5)));
    assert_eq!(chart.readers.levels.files_read(), 3);

    chart.window.shown = Some(["board-disk".into()].into());
    chart.read(range, now, &chosen).unwrap();
    assert_eq!(line_drawn(&chart, "board-disk", "Surge"), surge);
    assert_eq!(chart.readers.levels.files_read(), 3);
}

#[test]
fn a_page_read_ahead_takes_the_files_of_the_page_shown_from_memory() {
    // Goal: a page is there as its tab is pressed though the pointer came to it a moment before.
    // Method: read an hour of sealed minutes over a plot 100 points wide, which draws spans, have
    // another page's readers start from those of the first, and count the files each opened.
    let path = recording_each_minute_sealed("files-chart-ahead", 20);
    let hour_read = |chart: &mut FilesChart| {
        chart.window.plot_points = 100;
        let hour = Laid::Newest(Range::minutes(60));
        let read = chart.read(hour, wall_second(MORNING + 19 * 60), &newest_chosen());
        assert_eq!(read, Ok(true));
        assert_eq!(chart.points.level(), Level::Minute);
        chart.readers.levels.files_read()
    };
    let mut shown = chart_saved(path.clone());
    let mut ahead = chart_saved(path);

    let opened = hour_read(&mut shown);
    ahead.page = shown.page.following();
    ahead.readers = shown.readers.apart();

    assert_eq!((opened, hour_read(&mut ahead)), (20, 0));
    assert_eq!(whole_mac_drawn(&ahead), whole_mac_drawn(&shown));
}

#[test]
fn a_read_for_the_charts_a_frame_drew_is_the_read_for_a_frame_that_draws_some_of_them() {
    // Goal: a frame that draws only some of the charts the last read was for, as one does once a
    // scroll takes charts out of view, asks for no read, since each chart it draws holds its
    // readings, and a read for fewer charts changes nothing on screen yet decodes every file in
    // range again (TASK-224 AC #5; decision.md decision 6).
    // Method: read Everything of a morning run for its CPU and memory charts, then have a
    // frame draw only its CPU chart at the same plot width.
    let (path, newest) = recording_of_a_morning_run("files-chart-fewer-shown");
    let mut chart = FilesChart::new(path);
    chart.window.shown = Some(BTreeSet::from(["board-cpu".into(), "board-memory".into()]));
    let read = chart.read(
        Laid::Newest(Range::History),
        wall_second(newest + NEWEST_TRAIL_SECONDS),
        &newest_chosen(),
    );
    assert_eq!(read, Ok(true));

    chart.window.shown = Some(BTreeSet::from(["board-cpu".into()]));

    assert!(chart.read_for_frame(&newest_chosen()));
}

#[test]
fn a_read_for_every_chart_is_the_read_for_a_frame_that_draws_some_of_them() {
    // Goal: a frame that draws some of a page's charts asks for no read once the files were read
    // for every chart of the page, as they are before a page's first frame, since each chart it
    // draws holds its readings (TASK-224 AC #5; decision.md decision 6).
    // Method: read Everything of a morning run before any frame named its charts, then have a
    // frame draw only its CPU chart at the same plot width.
    let (path, newest) = recording_of_a_morning_run("files-chart-every-shown");
    let mut chart = FilesChart::new(path);
    let read = chart.read(
        Laid::Newest(Range::History),
        wall_second(newest + NEWEST_TRAIL_SECONDS),
        &newest_chosen(),
    );
    assert_eq!(read, Ok(true));

    chart.window.shown = Some(BTreeSet::from(["board-cpu".into()]));

    assert!(chart.read_for_frame(&newest_chosen()));
}

#[test]
fn a_plot_that_draws_the_same_points_at_another_width_asks_for_no_read() {
    // Goal: widening the window reads the files again only once a graph draws other points, since
    // a read of a day decodes every hour of it.
    // Method: read an hour for a plot 600 points wide, whose points stand for thirty seconds each,
    // and ask at the narrowest and the widest plots that draw those, and past both.
    let path = recording_each_minute_sealed("files-chart-widths", 5);
    let mut chart = chart_saved(path);
    chart.window.plot_points = 600;
    let hour = Laid::Newest(Range::minutes(60));
    let read = chart.read(hour, wall_second(MORNING + 4 * 60), &newest_chosen());
    assert_eq!(read, Ok(true));

    let served = [479, 480, 600, 719, 720].map(|points| {
        chart.window.plot_points = points;
        chart.read_for_frame(&newest_chosen())
    });

    assert_eq!(served, [false, true, true, true, false]);
}

#[test]
fn a_read_that_fails_is_the_read_for_the_frame_it_was_asked_for() {
    // Goal: a frame asks for a read only where the last read was not for what it drew, so a read
    // that fails waits for the next tick or wake rather than being asked for again at every
    // frame while its error lasts.
    // Method: read a recording whose path names a file rather than a directory, for a plot
    // width the chart was not read for.
    let path = recording_path("files-chart-failed-read");
    std::fs::write(&path, b"").unwrap();
    let mut chart = FilesChart::new(path);
    chart.window.plot_points = 100;

    let read = chart.read(
        Laid::Newest(Range::History),
        wall_second(MORNING),
        &newest_chosen(),
    );

    assert!(read.is_err());
    assert!(chart.read_for_frame(&newest_chosen()));
}

#[gpui::test]
fn a_window_shown_again_whose_first_read_fails_reads_the_files_again_at_its_tick_alone(
    cx: &mut TestAppContext,
) {
    // Goal: a window shown again reads the files in one frame, so a read that fails waits for the
    // page's next tick or wake rather than reading them again at every frame while its error
    // lasts.
    // Method: draw Everything of a run of two seconds in a window, report the window hidden as
    // macOS does, take away the read permission of the open file the run appends to and draw a
    // frame, whose read fails. Then give the permission back, append a third second, draw another
    // frame with no tick, and read why the charts may not be current.
    let path = recording_path("files-chart-shown-again-failed-read");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    append_at(&mut appender, MORNING + 1, 1);
    let (page, mut context) =
        window_from_files(cx, path.clone(), MORNING + 1 + NEWEST_TRAIL_SECONDS);
    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
    });
    let open_file = open_file_of(&path);
    set_mode(&open_file, 0o000);
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();
    set_mode(&open_file, 0o600);
    append_at(&mut appender, MORNING + 2, 2);
    page.update(&mut context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS));
    });

    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    let error = page.read_with(&context, |page, _| page.files_chart_error().cloned());
    assert_eq!(
        error,
        Some(FilesError::Read(ReadError::Unreadable(
            io::ErrorKind::PermissionDenied
        )))
    );
    #[cfg(feature = "automation")]
    page.read_with(&context, |page, cx| {
        assert_eq!(page.page_report(cx)["error"], error.unwrap().to_string());
    });
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_failed_page_waits_for_a_tick_even_when_the_error_changes_the_plot_width(
    cx: &mut TestAppContext,
) {
    // The failed App chart leaves a different set of plots. Retrying for that
    // layout can restore the App chart, fail on it again, and never settle.
    let path = recording_path("memory-error-layout");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    let (page, mut context) = window_from_files_on(
        cx,
        "memory-dashboard",
        path.clone(),
        MORNING + NEWEST_TRAIL_SECONDS,
    );
    set_mode(&path, 0o300);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    set_mode(&path, 0o700);
    assert!(page.read_with(&context, |page, _| page.files_read_failed()));

    context.simulate_resize(gpui::size(gpui::px(1280.0), gpui::px(4000.0)));
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    assert!(page.read_with(&context, |page, _| page.files_read_failed()));
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();
    assert!(!page.read_with(&context, |page, _| page.files_read_failed()));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

/// Opens the Memory page on a recording of its own named `name`, and fails its next read, which
/// takes `took`, by taking away the permission to list the recording until that read ends.
fn window_whose_read_failed_in(
    cx: &mut TestAppContext,
    name: &str,
    took: Duration,
) -> (Entity<LiveDashboard>, VisualTestContext) {
    let path = recording_path(name);
    let recording = Recording::open(&path).unwrap();
    append_at(&mut appender_start(&recording, [1; 16]), MORNING, 0);
    let (page, mut context) = window_from_files_on(
        cx,
        "memory-dashboard",
        path.clone(),
        MORNING + NEWEST_TRAIL_SECONDS,
    );

    set_mode(&path, 0o300);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.dispatcher.scheduler().clock().advance(took);
    context.run_until_parked();
    set_mode(&path, 0o700);

    assert!(page.read_with(&context, |page, _| page.files_read_failed()));
    (page, context)
}

/// Whether the page's read still stands failed after the files woke it and its tick came.
fn failed_after_a_wake_and_a_tick(
    page: &Entity<LiveDashboard>,
    context: &mut VisualTestContext,
) -> bool {
    page.update(context, LiveDashboard::files_chart_wake);
    page.update(context, LiveDashboard::tick);
    context.run_until_parked();
    page.read_with(context, |page, _| page.files_read_failed())
}

#[gpui::test]
fn a_failed_read_rests_fifty_times_as_long_as_it_took(cx: &mut TestAppContext) {
    // Goal: an error that lasts costs a small share of a core, however often the files change.
    // Method: fail a read that takes 300 ms, let the files read again, then wake and tick the
    // page a millisecond before its rest ends and once it has ended.
    let (page, mut context) =
        window_whose_read_failed_in(cx, "failed-read-rests", Duration::from_millis(300));

    context
        .executor()
        .advance_clock(Duration::from_millis(14_999));
    let resting = failed_after_a_wake_and_a_tick(&page, &mut context);
    context.executor().advance_clock(Duration::from_millis(1));
    let rested = failed_after_a_wake_and_a_tick(&page, &mut context);

    assert!(resting);
    assert!(!rested);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_failed_read_rests_a_minute_at_most(cx: &mut TestAppContext) {
    // Goal: a page whose read failed slowly recovers soon after its files do.
    // Method: fail a read that takes 10 s, let the files read again, then wake and tick the page
    // a millisecond before a minute has passed and once it has.
    let (page, mut context) =
        window_whose_read_failed_in(cx, "failed-read-rest-bound", Duration::from_secs(10));

    context
        .executor()
        .advance_clock(Duration::from_millis(59_999));
    let resting = failed_after_a_wake_and_a_tick(&page, &mut context);
    context.executor().advance_clock(Duration::from_millis(1));
    let rested = failed_after_a_wake_and_a_tick(&page, &mut context);

    assert!(resting);
    assert!(!rested);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn another_range_reads_at_once_while_a_failed_one_rests(cx: &mut TestAppContext) {
    // Goal: the error asks for a shorter range, so picking one must not wait for the rest.
    // Method: fail a read that takes 300 ms, let the files read again, then pick five minutes.
    let (page, mut context) =
        window_whose_read_failed_in(cx, "failed-read-other-range", Duration::from_millis(300));

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(5), cx);
    });
    context.run_until_parked();

    assert!(!page.read_with(&context, |page, _| page.files_read_failed()));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[test]
fn a_dragged_range_that_ends_inside_a_span_leaves_that_span_out() {
    // Goal: a range dragged to end inside a span draws the spans before it, though the read
    // gives a point for the span the range's last second lies in.
    // Method: read a range of 50 minutes that ends 30 seconds into a minute of a recording of
    // 30 minutes, over a plot 100 pixels wide, and look for a point at the range's last second.
    let path = recording_each_minute("files-chart-cut-last-span", 30);
    let mut chart = FilesChart::new(path);
    chart.window.plot_points = 100;
    let last = MORNING + 25 * 60 + 30;

    let read = chart.read(
        Laid::Newest(Range::Between {
            first: last - 3_000,
            last,
        }),
        wall_second(MORNING + 29 * 60),
        &newest_chosen(),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.points.level(), Level::Minute);
    assert_eq!(
        crate::live_projection::files_point_index(&chart.points, &chart.panels_seconds, last, None),
        None
    );
}

#[gpui::test]
fn a_chart_has_its_readings_before_it_scrolls_into_view(cx: &mut TestAppContext) {
    // Goal: a scroll shows no chart empty and reads no file, however fast it goes.
    // Method: draw Heat and power over the files in a window short enough to show only its first
    // charts, scroll to the chart of the chip's temperature near its end in one update, as a
    // scroll wheel does, let the window draw what that asks for and nothing more, and read whether
    // that chart drew from the files before and after, and how many files the scroll opened.
    let (recording, newest) = recording_of_a_morning_run("files-chart-scrolled-into-view");
    let (page, mut context) = window_from_files_on(
        cx,
        "power-dashboard",
        recording,
        newest + NEWEST_TRAIL_SECONDS,
    );
    context.simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(500.0)));
    context.run_until_parked();
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();
    let chart_drawn = |context: &mut gpui::VisualTestContext| {
        page.read_with(context, |page, _| {
            let panels = page.panels.iter();
            let below = panels.filter(|panel| panel.id == "board-chip-temperature");
            let drawn = below.map(|panel| panel.window.is_some());
            let read = page.files_chart.as_ref().map(page_files_read);
            (drawn.collect::<Vec<_>>(), read.unwrap_or_default())
        })
    };
    let (before, read_before) = chart_drawn(&mut context);

    page.update(&mut context, |page, cx| {
        page.list.scroll_by(gpui::px(1800.0));
        cx.notify();
    });
    context.run_until_parked();

    let (after, read_after) = chart_drawn(&mut context);
    assert_eq!((before, after), (vec![true], vec![true]));
    assert_eq!(read_after, read_before);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn every_dashboard_moved_to_draws_from_the_files_with_no_tick(cx: &mut TestAppContext) {
    // Goal: a dashboard moved to reads the files for its own charts once its first frame ends and
    // draws them in the next, without waiting up to a second for the page's next tick, even where
    // it draws a chart the dashboard left drew too.
    // Method: draw Everything over a recording holding every reading in a window, move to each
    // other dashboard as a click on its tab does, let the window draw what that asks for with the
    // clock stopped, so no tick comes, and name the charts on screen that hold no reading.
    let recording = recording_of_every_reading("files-moved-no-tick");
    let (page, mut context) = window_from_files(cx, recording, now_second());
    let others = [
        "apps-dashboard",
        "memory-dashboard",
        "disk-dashboard",
        "power-dashboard",
    ];

    let empty = others.map(|route| {
        navigate(&page, &mut context, route);
        page.read_with(&context, |page, _| {
            let chart = page.files_chart_shown().unwrap();
            let on_screen = chart.window.shown.as_ref().unwrap();
            assert!(!on_screen.is_empty());
            let drawn = |id: &String| {
                let panel = chart.panels.iter().find(|panel| panel.id == *id);
                panel.is_some_and(|panel| panel_holds_a_reading(panel))
            };
            let empty = on_screen.iter().filter(|id| !drawn(id)).cloned();
            (route, empty.collect::<Vec<_>>())
        })
    });

    assert_eq!(empty, others.map(|route| (route, Vec::new())));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_frame_that_draws_no_chart_keeps_the_charts_the_page_drew(cx: &mut TestAppContext) {
    // Goal: a frame that draws no chart, such as one of the settings, leaves the files read for
    // the charts the frame before it drew, so those charts keep their readings while the
    // settings are open rather than reading none.
    // Method: draw Everything of the files in a window, note which of its charts have
    // readings, open the settings over it, and note them again once frames have drawn.
    let (recording, newest) = recording_of_a_morning_run("files-chart-under-settings");
    let (page, mut context) = window_from_files(cx, recording, newest + NEWEST_TRAIL_SECONDS);
    let with_readings = |context: &mut gpui::VisualTestContext| {
        page.read_with(context, |page, _| {
            let panels = page.panels.iter();
            let drawn = panels.filter(|panel| panel.window.is_some());
            drawn.map(|panel| panel.id.clone()).collect::<Vec<_>>()
        })
    };
    let before = with_readings(&mut context);

    page.update(&mut context, LiveDashboard::open_settings);
    context.run_until_parked();
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    assert!(!before.is_empty());
    assert_eq!(with_readings(&mut context), before);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_page_the_files_drew_is_settled_for_a_screenshot(cx: &mut TestAppContext) {
    // Goal: a screenshot of a page the files draw waits for the files' read.
    // Method: draw Everything from a recording whose readings exist only in the files, let the
    // window's ticks read the day and the week that What happened counts, and ask whether the page
    // has settled as a screenshot asks.
    let (recording, newest) = recording_of_a_morning_run("files-chart-settled");
    let (page, mut context) = window_from_files(cx, recording, newest + NEWEST_TRAIL_SECONDS);
    for _ in 0..2 {
        page.update(&mut context, LiveDashboard::tick);
        context.run_until_parked();
    }

    let settled = page.read_with(&context, |page, _| crate::control::page_settled(page));

    assert!(settled);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

/// Everything drawn from `recording` in a window, as `window_from_files_on` draws a page.
fn window_from_files(
    cx: &mut TestAppContext,
    recording: PathBuf,
    clock_second: u64,
) -> (Entity<LiveDashboard>, gpui::VisualTestContext) {
    window_from_files_on(cx, EVERYTHING_ROUTE, recording, clock_second)
}

/// Page `route` drawn from `recording` in a window, as a launch given `--files` opens it,
/// once a frame has measured its plots and the files have been read for them. Its clock stays at
/// wall second `clock_second`, the second the test appended `recording` against, so no second
/// passing while the test runs moves the range or how far the newest reading trails the clock.
pub(super) fn window_from_files_on(
    cx: &mut TestAppContext,
    route: &str,
    recording: PathBuf,
    clock_second: u64,
) -> (Entity<LiveDashboard>, gpui::VisualTestContext) {
    window_from_files_after(cx, route, recording, clock_second, |_| {})
}

/// Gives the window of `page` a width at which an hour reads ten-second spans, and makes it tall
/// enough to show every chart, then asserts the charts read those spans.
pub(super) fn narrowed_to_spans(
    page: &Entity<LiveDashboard>,
    context: &mut gpui::VisualTestContext,
) {
    context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(3_600.0)));
    context.run_until_parked();
    page.update(context, |_, cx| cx.notify());
    context.run_until_parked();

    let level = page.read_with(context, |page, _| {
        page.files_chart.as_ref().map(|chart| chart.points.level())
    });
    assert_eq!(level, Some(Level::TenSeconds));
}

/// The temperature the graph of `page` shows beside the processor's name, none where it shows no
/// reading.
pub(super) fn temperature_shown(page: &LiveDashboard) -> Option<f64> {
    graph_reading(page, "board-temperature", "Processor")
}

/// What the graph `chart` of `page` shows beside the name of its line `line`, none where it shows
/// no reading.
pub(super) fn graph_reading(page: &LiveDashboard, chart: &str, line: &str) -> Option<f64> {
    let panel = page.panels.iter().find(|panel| panel.id == chart).unwrap();
    let index = panel.lines.iter().position(|named| named.name == line)?;
    let shown = page.board_value(panel, index, page.chart_inspection_index(panel));
    shown.map(f64::from)
}

/// The window opened again from `state`, what a window the user closed kept, once it drew its
/// first frame. Its clock stays at wall second `clock_second`, as `window_from_files_on` keeps it.
pub(super) fn window_opened_again(
    cx: &mut TestAppContext,
    state: crate::live_dashboard::WindowState,
    clock_second: u64,
) -> (Entity<LiveDashboard>, gpui::VisualTestContext) {
    let opened = wall_second(clock_second);
    let window = cx.update(|cx| {
        cx.open_window(gpui::WindowOptions::default(), |_, cx| {
            cx.new(|_| {
                let mut page = LiveDashboard::restore(state);
                let Some(chart) = &mut page.files_chart else {
                    unreachable!("the closed window drew its pages from the files");
                };
                chart.window.clock = Box::new(move || opened);
                page
            })
        })
        .unwrap()
    });
    let page = window.root(cx).unwrap();
    let context = gpui::VisualTestContext::from_window(window.into(), cx);
    (page, context)
}

#[test]
fn the_readers_of_a_page_decode_the_open_minute_once() {
    // Goal: the charts, the readouts and the owners hold the open minute's rows once and decode
    // each second of it once, also while a worker holds one of their readers.
    // Method: read the minute on the charts' reader, damage the middle of its file, which a read
    // from the file's start stops at, lend that reader, and read it on each of the others.
    let path = recording_path("page-readers-open");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..30 {
        append_tick(&mut appender, tick, false);
    }
    let mut page = Page::new(path.clone());
    let read = |reader: &mut Reader| {
        let mut points = Points::new(&[Line::CpuBusy]);
        reader
            .read_seconds(&path, MORNING..MORNING + 60, &mut points)
            .unwrap();
        points.count()
    };
    let whole = read(page.readers.levels.get(Level::Second));
    open_file_damage(&path);
    let mut lent = page.readers.lend(wall_second(MORNING), &[Level::Second]);

    let counts = [
        lent.levels.get(Level::Second),
        page.readers.levels.get(Level::Second),
        page.readers.seconds.get(),
        page.readers.owners.get(),
    ]
    .map(read);

    assert_eq!(counts, [whole; 4]);
    appender.close();
}

/// Sets the permissions of every minute file of `recording` to `mode`. How many it set.
fn minute_files_set_mode(recording: &std::path::Path, mode: u32) -> usize {
    let mut count = 0;
    for day in std::fs::read_dir(recording).unwrap() {
        let day = day.unwrap().path();
        if !day.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(&day).unwrap() {
            let file = file.unwrap().path();
            if file.extension() == Some("minute".as_ref()) {
                set_mode(&file, mode);
                count += 1;
            }
        }
    }
    count
}

/// Holds every page of `page` to wall second `second` itself, as a pick of that second on a
/// chart does, and lets the page read it.
pub(super) fn hold_second(
    page: &Entity<LiveDashboard>,
    context: &mut gpui::VisualTestContext,
    second: u64,
) {
    page.update(context, |page, cx| {
        page.pin_target(Target::of_second(second), cx);
    });
    context.run_until_parked();
}

/// A saved recording with no writer keeps the requested chart range.
fn chart_saved(recording: PathBuf) -> FilesChart {
    let mut chart = FilesChart::new(recording);
    chart.window.live = None;
    chart
}

/// Page `route` drawn from `recording` in a window, as `window_from_files_on` draws it, with
/// `prepare` done to the page before the files are first read.
pub(super) fn window_from_files_after(
    cx: &mut TestAppContext,
    route: &str,
    recording: PathBuf,
    clock_second: u64,
    prepare: impl FnOnce(&mut LiveDashboard),
) -> (Entity<LiveDashboard>, gpui::VisualTestContext) {
    let opened = wall_second(clock_second);
    let window = cx.update(|cx| {
        // Charts that glide trail the clock by the seconds their points need.
        cx.set_reduce_motion(true);
        cx.open_window(gpui::WindowOptions::default(), |_, cx| {
            let clock = Box::new(move || opened);
            cx.new(|_| {
                let mut page = LiveDashboard::new_from_files(route.into(), None, recording, clock);
                prepare(&mut page);
                page
            })
        })
        .unwrap()
    });
    let page = window.root(cx).unwrap();
    let mut context = gpui::VisualTestContext::from_window(window.into(), cx);
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();
    (page, context)
}

/// A recording that keeps 30 days, of one run with a reading at the start of each of the first
/// `minutes` minutes from `MORNING`.
pub(super) fn recording_each_minute(label: &str, minutes: u64) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let month = RetentionPeriod::from_seconds(30 * DAY_SECONDS).unwrap();
    month.write(&Directory::open(&path).unwrap()).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for minute in 0..minutes {
        minute_tick_at(&mut second, minute);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    path
}

/// Makes `second` tick `minute` of run 1, at the start of minute `minute` from `MORNING` and a
/// minute after the tick before on the continuous clock too, so each minute's file carries its own
/// stamp, with the CPUs of tick 1.
pub(super) fn minute_tick_at(second: &mut Second, minute: u64) {
    cpu_second_at(second, MORNING + minute * 60, 1);
    second.tick.tick = minute;
    second.tick.continuous_ns = (minute * 60 + 1) * SECOND_NS;
    second.tick.awake_ns = second.tick.continuous_ns;
    second.tick.elapsed_ns = (minute > 0).then_some(60 * SECOND_NS);
}

/// The recording of `recording_each_minute`, whose minutes the next start of the recording
/// process sealed, as it seals the minutes a run left open, in the minute after the newest.
pub(super) fn recording_each_minute_sealed(label: &str, minutes: u64) -> PathBuf {
    let path = recording_each_minute(label, minutes);
    seal_minutes(&path, minutes);
    path
}

/// Seals the `minutes` minutes of the recording at `path` that begin at `MORNING`.
pub(super) fn seal_minutes(path: &std::path::Path, minutes: u64) {
    let recording = Recording::open(path).unwrap();
    let run = Run {
        identity: [2; 16],
        boot: 1,
        shared: Shared::new(),
    };
    let now = ClockReading {
        boot: 1,
        continuous_ns: (minutes * 60 + 1) * SECOND_NS,
        wall_ns: (MORNING + minutes * 60) * SECOND_NS,
    };

    Sealer::start(&recording, run, NoHourEnded, &now, &mut no_steps).unwrap();
}

/// The builder of a recording none of whose hours has ended, so it is never asked to build.
struct NoHourEnded;

impl Build for NoHourEnded {
    fn build(
        &mut self,
        _recording: &std::path::Path,
        _request: &BuildRequest<'_>,
    ) -> io::Result<Option<LeftOut>> {
        unreachable!("no hour of the recording has ended")
    }
}

/// A recording of one run of three seconds, the newest a second before now.
pub(super) fn recording_ending_now(label: &str) -> PathBuf {
    recording_ending_now_at(label).0
}

/// A recording of one run of three seconds, the newest a second before now, and that newest
/// second.
fn recording_ending_now_at(label: &str) -> (PathBuf, u64) {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let now_second = now_second();
    append_run(&recording, [1; 16], now_second - 3);
    (path, now_second - 1)
}

/// A recording of one run of three seconds from `MORNING`, all in one minute, and its newest
/// second.
pub(super) fn recording_of_a_morning_run(label: &str) -> (PathBuf, u64) {
    let path = recording_path(label);
    append_run(&Recording::open(&path).unwrap(), [1; 16], MORNING);
    (path, MORNING + 2)
}

/// A recording of one run of three seconds, the newest a second before now, each holding every
/// reading a page draws.
pub(super) fn recording_of_every_reading(label: &str) -> PathBuf {
    let path = recording_path(label);
    append_every_reading(&Recording::open(&path).unwrap(), [1; 16], now_second() - 3);
    path
}

/// What a page chose that follows the newest second.
pub(super) fn newest_chosen() -> Chosen {
    Chosen {
        second: None,
        name: None,
        by: ChosenBy::Hold,
    }
}

/// The clock at the start of wall second `second`.
pub(super) fn wall_second(second: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(second)
}

/// The wall second of now.
pub(super) fn now_second() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Appends tick `tick` of the run at wall second `wall_second`.
pub(super) fn append_at(appender: &mut Appender, wall_second: u64, tick: u64) {
    let mut second = Second::new();
    cpu_second_at(&mut second, wall_second, tick);
    let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
    assert_eq!(outcome, Outcome::Written);
}

/// Pushes to `second` the four tick readings of logical CPU `cpu`, `busy` of its 100 busy.
fn push_cpu_ticks(second: &mut Second, cpu: u32, busy: u64) {
    let readings = [
        ("cpu_user_ticks", busy),
        ("cpu_system_ticks", 0),
        ("cpu_nice_ticks", 0),
        ("cpu_idle_ticks", 100 - busy),
    ];
    for (reading, value) in readings {
        second.machine.push(MachineValue {
            series: Series {
                reading: code(reading),
                instance: cpu,
            },
            value: i64::try_from(value).unwrap(),
        });
    }
}

/// Appends a tick of run 1 at each wall second from `first`, each reading the CPUs of
/// `cpu_second_at` and the CPU temperature and memory pressure of `readouts`.
pub(super) fn append_readouts<const COUNT: usize>(
    recording: &Recording,
    first: u64,
    readouts: [(f64, i64); COUNT],
) {
    append_run_readouts(recording, [1; 16], first, readouts);
}

/// Appends a tick of run `run` at each wall second from `first`, as `append_readouts` appends
/// run 1's.
pub(super) fn append_run_readouts<const COUNT: usize>(
    recording: &Recording,
    run: [u8; 16],
    first: u64,
    readouts: [(f64, i64); COUNT],
) {
    let seconds = readouts.map(|(celsius, pressure)| {
        [
            ("cpu_celsius", celsius.to_bits().cast_signed()),
            ("memory_pressure", pressure),
        ]
    });
    append_machine(recording, run, first, seconds);
}

/// Appends a tick of run `run` at each wall second from `first`, each reading the CPUs of
/// `cpu_second_at` and its own whole-Mac readings of `seconds`, each of instance zero.
pub(super) fn append_machine<const COUNT: usize, const READINGS: usize>(
    recording: &Recording,
    run: [u8; 16],
    first: u64,
    seconds: [[(&str, i64); READINGS]; COUNT],
) {
    let mut appender = appender_start(recording, run);
    let mut second = Second::new();

    for (tick, readings) in (0..).zip(seconds) {
        cpu_second_at(&mut second, first + tick, tick);
        for (reading, value) in readings {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(reading),
                    instance: 0,
                },
                value,
            });
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// A page `route` that draws its charts from `recording`, as a launch given `--files` opens
/// it over the live Mac: over a live reader, which here has no thread and so reads nothing.
pub(super) fn page_from_files(
    cx: &mut TestAppContext,
    route: &str,
    recording: PathBuf,
) -> Entity<LiveDashboard> {
    let clock = Box::new(SystemTime::now);
    cx.new(|_| LiveDashboard::new_from_files(route.into(), None, recording, clock))
}

/// Page `route` drawn from `recording`, as `page_from_files` opens it, with its clock at wall
/// second `clock_second`, so the test places its readings at fixed seconds and no second passing
/// while it runs moves the range.
pub(super) fn page_from_files_on(
    cx: &mut TestAppContext,
    route: &str,
    recording: PathBuf,
    clock_second: u64,
) -> Entity<LiveDashboard> {
    let opened = wall_second(clock_second);
    let clock = Box::new(move || opened);
    cx.new(|_| LiveDashboard::new_from_files(route.into(), None, recording, clock))
}

/// Each chart the dashboard of `page` places, and whether it holds a reading.
fn drawn_charts(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> Vec<(String, bool)> {
    page.read_with(cx, |page, _| {
        let placed = page.board_placed();
        let panels = page.panels.iter();
        panels
            .filter(|panel| placed.contains(&panel.id))
            .map(|panel| (panel.id.clone(), panel_holds_a_reading(panel)))
            .collect()
    })
}

/// Whether a line of `panel` holds a reading.
fn panel_holds_a_reading(panel: &crate::data::Panel) -> bool {
    panel
        .lines
        .iter()
        .any(|line| line.values.iter().any(Option::is_some))
}

/// The files `page` has opened to draw its charts and their readouts.
fn files_read(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> u64 {
    page.read_with(cx, |page, _| {
        let Some(chart) = &page.files_chart else {
            unreachable!("the page draws its charts from the files");
        };
        page_files_read(chart)
    })
}

/// The files every reader of `chart` has opened, for its charts, readouts and tables.
pub(super) fn page_files_read(chart: &FilesChart) -> u64 {
    chart.readers.files_read()
}

/// Why the chart `page` drew from the files may not be current.
fn files_error(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> Option<FilesError> {
    page.read_with(cx, |page, _| page.files_chart_error().cloned())
}

/// Sets the permissions of `path` to `mode`.
pub(super) fn set_mode(path: &std::path::Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Whether `page` watches the files it draws its charts from.
fn watching(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> bool {
    page.read_with(cx, |page, _| {
        let Some(chart) = &page.files_chart else {
            unreachable!("the page draws its charts from the files");
        };
        chart.watch.is_some()
    })
}

/// Opens page `route` in the window of `page`, as a press on its tab does.
pub(super) fn navigate(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, route: &str) {
    page.update(context, |page, cx| page.navigate(route, cx));
    context.run_until_parked();
}

pub(super) fn tick_and_read(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) {
    page.update(cx, LiveDashboard::tick);
    cx.run_until_parked();
}

#[gpui::test]
fn the_window_can_change_routes_before_the_first_read_finishes(cx: &mut TestAppContext) {
    // Start the read without running the executor, then replace the route twice.
    // Only the last page may publish when the executor runs.
    let (recording, newest) = recording_ending_now_at("files-chart-replaced");
    let page = page_from_files(cx, EVERYTHING_ROUTE, recording);

    page.update(cx, LiveDashboard::tick);
    assert_eq!(page.read_with(cx, |page, _| page.shown_second()), None);
    for route in ["apps-dashboard", "memory-dashboard"] {
        page.update(cx, |page, cx| {
            page.navigate(route, cx);
            page.files_chart_tick(cx);
        });
    }
    cx.run_until_parked();

    page.read_with(cx, |page, _| {
        assert_eq!(page.shown_second(), Some(newest));
        assert_eq!(page.request.route, "memory-dashboard");
        let kinds = line_drawn(
            page.files_chart_shown().unwrap(),
            "board-memory-kinds",
            "Apps",
        );
        assert!(!kinds.is_empty());
    });
}

#[gpui::test]
fn a_tick_before_a_read_ends_asks_for_no_other(cx: &mut TestAppContext) {
    // Goal: a read slower than the window's tick is not followed by another of the same files,
    // which over a long range never ended.
    // Method: wake a watched page once, and once more with a tick while it reads, and compare how
    // many files each read opened.
    let (recording, newest) = recording_ending_now_at("files-tick-during-read");
    let (page, mut context) =
        window_from_files_after(cx, EVERYTHING_ROUTE, recording, newest + 1, |page| {
            page.files_chart_wake_with(std::sync::Arc::new(|| {}));
        });
    let opened = |context: &VisualTestContext| {
        page.read_with(context, |page, _| {
            page_files_read(page.files_chart.as_ref().unwrap())
        })
    };
    let before = opened(&context);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    let once = opened(&context) - before;
    assert!(once > 0);

    page.update(&mut context, |page, cx| {
        page.files_chart_wake(cx);
        assert!(page.files_loading());
        page.files_chart_tick(cx);
    });
    context.run_until_parked();

    assert_eq!(opened(&context) - before, 2 * once);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn closing_before_dispatch_cancels_the_page_without_reading_or_starting_a_watch(
    cx: &mut TestAppContext,
) {
    // Drop the queue before the executor runs. The returned state must keep
    // neither the dispatched reader nor any watch installed by a late reply.
    let (path, _) = recording_ending_now_at("files-cancel-dispatched");
    let page = page_from_files(cx, EVERYTHING_ROUTE, path);
    let (signal, signaled) = signal_channel();
    let closed = page.update(cx, |page, cx| {
        page.files_chart_wake_with(signal);
        page.files_chart_tick(cx);
        assert!(page.files_loading());
        page.files_window_state().unwrap()
    });
    cx.run_until_parked();
    assert_eq!(closed.readers.levels.files_read(), 0);
    assert!(closed.watch.is_none());
    assert_eq!(
        signaled.recv_timeout(WAIT),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(!page.read_with(cx, |page, _| page.files_loading()));
}

#[gpui::test]
fn every_dashboard_matches_a_fresh_read_after_an_append_and_a_source_change(
    cx: &mut TestAppContext,
) {
    // Both sources reuse run and tick numbers. Warm the first source,
    // append another run, then open a source with a different newest tick.
    // The clock is far enough past them that no chart rests between two reads.
    let first = recording_path("all-routes-before");
    let second = recording_path("all-routes-after");
    let recording = Recording::open(&first).unwrap();
    append_every_reading(&recording, [1; 16], MORNING);
    append_every_reading(&Recording::open(&second).unwrap(), [1; 16], MORNING + 2);
    let pages = DASHBOARDS.map(|shipped| {
        let page = page_from_files_on(cx, shipped.route, first.clone(), MORNING + 30);
        tick_and_read(cx, &page);
        page
    });
    append_every_reading(&recording, [2; 16], MORNING + 3);

    for page in pages {
        for range in [Range::History, Range::Last(3600)] {
            page.update(cx, |page, cx| {
                page.set_range(range, cx);
                page.files_chart_wake(cx);
            });
            cx.run_until_parked();
            page.read_with(cx, |page, _| assert_fresh(page, MORNING + 5));
        }
        page.update(cx, |page, cx| {
            page.begin_recording(second.clone(), cx).detach();
        });
        cx.run_until_parked();
        page.read_with(cx, |page, _| assert_fresh(page, MORNING + 4));
    }
}

fn assert_fresh(page: &LiveDashboard, newest: u64) {
    let route = &page.request.route;
    let chart = page.files_chart_shown().unwrap();
    assert_eq!(page.shown_second(), Some(newest), "{route}");
    let mut fresh = FilesChart::new(chart.recording.clone());
    fresh.graphs = chart.graphs.clone();
    fresh.placed.clone_from(&chart.placed);
    fresh.window.plot_points = chart.read_width;
    fresh.window.shown.clone_from(&chart.window.shown);
    fresh.window.live.clone_from(&chart.window.live);
    fresh.range_picked = chart.range_picked;
    let laid = Laid::Newest(page.range);
    let now = (chart.window.clock)();
    let chosen = Chosen::of(&page.request, None, None);
    fresh.read(laid, now, &chosen).unwrap();
    assert!(chart.panels == fresh.panels, "panels on {route}");
    assert_eq!(chart.summary, fresh.summary, "{route}");
    assert_eq!(chart.shown(), fresh.shown());
    assert_eq!(chart.panels_seconds, fresh.panels_seconds);
}

#[gpui::test]
fn settings_cannot_consume_the_final_wake_of_a_stopped_recording(cx: &mut TestAppContext) {
    let path = recording_path("settings-final-wake");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 2);
    page.update(&mut context, LiveDashboard::open_settings);
    context.run_until_parked();
    append_at(&mut appender, MORNING + 1, 1);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    navigate(&page, &mut context, EVERYTHING_ROUTE);
    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(MORNING + 1)
    );
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_pin_on_a_span_waits_for_its_readout_before_moving_the_cursor(cx: &mut TestAppContext) {
    let (path, newest) = recording_of_a_morning_run("span-cursor");
    let page = page_from_files_on(cx, EVERYTHING_ROUTE, path, newest + 1);
    page.update(cx, |page, cx| {
        page.files_chart.as_mut().unwrap().window.plot_points = 4;
        page.set_range(Range::Last(3600), cx);
    });
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        assert_ne!(
            page.files_chart_shown().unwrap().points.level(),
            Level::Second
        );
        page.pin_second(MORNING, cx);
        page.files_chart_read(cx);
        assert!(page.files_loading());
        assert_eq!(page.shown_second(), Some(newest));
        assert_eq!(page.displayed_pin(), None);
        assert_eq!(page.reading_target(), None);
    });
    cx.run_until_parked();
    page.read_with(cx, |page, _| {
        assert_eq!(page.shown_second(), Some(MORNING));
        assert_eq!(page.displayed_pin(), Some(MORNING));
    });
}

#[gpui::test]
fn refreshing_overview_keeps_the_published_second_until_the_next_read_finishes(
    cx: &mut TestAppContext,
) {
    // Append four runs so both result buffers are reused. Inspect the old
    // selection before dispatch, then compare the new page with a fresh read.
    let path = recording_path("overview-refresh");
    let recording = Recording::open(&path).unwrap();
    append_every_reading(&recording, [1; 16], MORNING);
    let page = page_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 15);
    tick_and_read(cx, &page);

    for run in 2_u8..=5 {
        let start = MORNING + u64::from(run - 1) * 3;
        append_every_reading(&recording, [run; 16], start);

        page.update(cx, |page, cx| {
            page.files_chart_wake(cx);
            assert!(page.files_loading());
            let points = &page.files_chart_shown().unwrap().points;
            assert_eq!(points.wall_second(points.count() - 1), start - 1);
            assert_eq!(page.shown_second(), Some(start - 1));
        });
        cx.run_until_parked();

        page.read_with(cx, |page, _| assert_fresh(page, start + 2));
    }
}

#[gpui::test]
fn a_dashboard_releases_the_half_hour_table_for_a_one_minute_view(cx: &mut TestAppContext) {
    // Warm both half hour tables. Check the worker cannot take the spare for
    // a one-minute view and the next publication releases the old one.
    let path = recording_each_minute("board-minute-table", 30);
    let page = page_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 29 * 60);
    for minute in [29, 30] {
        page.update(cx, |page, cx| {
            // A minute later the charts rest no more.
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(MORNING + minute * 60));
            page.set_range(Range::Last(HALF_HOUR_SECONDS), cx);
        });
        cx.run_until_parked();
    }

    page.update(cx, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        assert!(chart.spare.is_some());
        assert!(
            chart
                .take_spare(Level::Second, &(MORNING..MORNING + 60))
                .is_none()
        );
        assert!(chart.spare.is_none());
        page.set_range(Range::Last(60), cx);
    });
    cx.run_until_parked();

    page.read_with(cx, |page, _| {
        assert!(page.files_chart_shown().unwrap().spare.is_none());
    });
}
