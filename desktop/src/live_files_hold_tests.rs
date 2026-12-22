use std::path::{Path, PathBuf};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use recording_files::column::ColumnFile;
use recording_files::directory::Directory;
use recording_files::lifecycle::{
    InProcessBuild, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::machine::code;
use recording_files::minute::{MINUTE_MAGIC, ids};
use recording_files::names::{FileName, name_parse};
use recording_files::read::ReadingName;
use recording_files::retention::{Clock, ClockReading, RetentionPeriod};
use recording_files::second::{MachineValue, Second, Series, USER_NS};

use super::app_list_tests::bundle_key;
use super::apps_tests::{STEADY, app_process, recording_of_apps};
use super::groups_tests::{Readings, cpu, recording_of_programs_running, steady_groups};
use super::hover_tests::{heatmap_cell_of, hover, leave_chart, point_of, step_heatmap_left};
use super::tests::{
    MORNING, SECOND_NS, append_at, append_machine, append_readouts, append_run_readouts,
    narrowed_to_spans, now_second, page_files_read, recording_each_minute_sealed,
    recording_of_every_reading, wall_second, window_from_files_on,
};
use super::{Chosen, FilesChart, Laid};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::{
    append_fans, appender_start, recording_path, tick_at,
};
use crate::live_request::AppKey;
use crate::time_range::Range;

#[gpui::test]
fn a_held_second_s_reading_is_complete_once_the_files_read_it(cx: &mut TestAppContext) {
    // Goal: the reading of a second held on a page the files draw is complete only once the
    // files read it, so a timed hold, as the control socket's hold profile times it, ends at
    // the frame that shows the held second's readings rather than at the page's tick (TASK-224
    // AC #13; TASK-224.7 review, spec finding 4).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and say whether its reading is complete after
    // the tick's look at the hold, before the files read it, and then after a frame they read
    // it for.
    let recording = recording_of_every_reading("files-hold-complete");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    let before_read = page.update(&mut context, |page, cx| {
        page.pin_second(oldest, cx);
        page.held_reading().unwrap().complete
    });
    context.run_until_parked();

    let after_read = page.read_with(&context, |page, _| page.held_reading().unwrap().complete);
    assert_eq!((before_read, after_read), (false, true));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_says_it_is_paused_while_a_second_is_held(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, its status says the page is paused,
    // as it says on a page its reader draws, though the files' newest second keeps up with the
    // clock (TASK-224.7 scenario 1).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read the page's status a second after the
    // newest.
    let recording = recording_of_every_reading("files-hold-status-paused");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let newest = newest_second(&page, &context);

    hold(&page, &mut context, newest - 2);

    let status = page.read_with(&context, |page, _| page.status_at(wall_second(newest + 1)));
    assert_eq!(status, "Paused");
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_the_files_draw_dims_its_source_dot_while_a_second_is_held(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, the dot beside its source pill is
    // muted, as it is on a page its reader draws, though the files' newest second keeps up with
    // the clock (TASK-224.8 spec review note 9).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read the dot's colour a second after the
    // newest.
    let recording = recording_of_every_reading("files-hold-dot-muted");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let newest = newest_second(&page, &context);

    hold(&page, &mut context, newest - 2);

    let dot = page.read_with(&context, |page, _| page.source_pill_dot());
    assert_eq!(dot, crate::charts::MUTED);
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

#[gpui::test]
fn a_second_of_a_minute_sealed_after_the_page_read_it_shows_its_reading(cx: &mut TestAppContext) {
    // Goal: the recording process seals the open file a page already read into a minute file,
    // and a hover or a hold of a second of that minute reads it from the minute file, rather
    // than from the open file that no longer exists or from nothing.
    // Method: append three seconds at 50, 55 and 60 degrees from MORNING, open the CPU page over
    // the files a second after them, seal the minute as the recording process does when it
    // starts two minutes later, then hover the newest second and hold the middle one, and read
    // the temperature the readouts give after each.
    let recording = recording_path("files-hold-sealed-after");
    let opened = Recording::open(&recording).unwrap();
    append_readouts(&opened, MORNING, [(50.0, 0), (55.0, 1), (60.0, 2)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording.clone(), MORNING + 3);
    process_started(&opened, MORNING + 120);
    let open_files = std::fs::read_dir(recording.join("open")).unwrap().count();
    assert_eq!(open_files, 0, "the minute is sealed");
    let celsius =
        |page: &LiveDashboard, _: &gpui::App| page.shown_summary()["cpu_celsius"].as_f64();

    hover(&page, &mut context, MORNING + 2);
    let hovered = page.read_with(&context, celsius);
    hold(&page, &mut context, MORNING + 1);
    let held = page.read_with(&context, celsius);

    assert_eq!((hovered, held), (Some(60.0), Some(55.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_is_the_second_the_page_shows(cx: &mut TestAppContext) {
    // Goal: the second a page the files draw names beside its readouts is the held one, so the
    // readouts and their second agree (TASK-224.7 scenario 2).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest, and read the second the page shows.
    let recording = recording_of_every_reading("files-hold-second");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(oldest));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_page_s_charts_keep_their_range_as_the_files_gain_a_second(cx: &mut TestAppContext) {
    // Goal: while a second is held, the charts keep the range they showed when the hold began,
    // though the recording goes on collecting (GLOSSARY Hold; TASK-224.7 scenario 3).
    // Method: append three seconds ending a second ago, open the Overview over the files, hold
    // the oldest, and note the seconds its charts show. Then append the clock's own second and
    // read the files again, as the watch's wake does.
    let path = recording_path("files-hold-range");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, "overview", path, now);
    hold(&page, &mut context, now - 3);
    let held = chart_windows(&page, &context);
    assert!(
        !held.is_empty(),
        "the held page draws its charts against the clock"
    );

    append_at(&mut appender, now, 3);
    page.update(&mut context, LiveDashboard::files_chart_read);
    context.run_until_parked();

    assert_eq!(chart_windows(&page, &context), held);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_two_runs_read_shows_the_reading_the_hold_names(cx: &mut TestAppContext) {
    // Goal: where two runs read the held second, as a collector restart can, the page shows the
    // reading the hold names, as a pick of a line's highest names it, rather than the second's
    // newest (GLOSSARY Peak; TASK-224.7 scenario 4).
    // Method: append run 1's three seconds ending a second ago, at 50, 55 and 61.5 degrees, and
    // run 2's reading of the oldest of them at 70 degrees, which sorts after run 1's. Open the
    // CPU page over the files, hold run 1's reading of that second, and read the temperature its
    // readouts give.
    let recording = recording_path("files-hold-run");
    let opened = Recording::open(&recording).unwrap();
    let first = now_second() - 3;
    append_readouts(&opened, first, [(50.0, 0), (55.0, 1), (61.5, 2)]);
    append_run_readouts(&opened, [2; 16], first, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let named = ReadingName {
        wall_second: first,
        run: [1; 16],
        part: 0,
        tick: 0,
    };

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(named), cx);
    });
    context.run_until_parked();

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, Some(50.0));
    page.update(&mut context, |page, cx| {
        page.navigate_range(crate::time_range::Navigation::ZoomIn, cx)
            .unwrap();
    });
    context.run_until_parked();
    assert_eq!(
        page.read_with(&context, |page, _| {
            page.shown_summary()["cpu_celsius"].as_f64()
        }),
        Some(50.0)
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_resident_reading_in_a_partial_span_names_the_app(cx: &mut TestAppContext) {
    // Hold a tick in the last five seconds, past the last full ten-second span.
    let path = recording_of_apps(
        ("files-resident-edge", 35),
        recording_files::second::RESIDENT_BYTES,
        [1 << 29, 1 << 31],
    );
    let (page, mut context) = window_from_files_on(cx, "memory", path, MORNING + 35);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);
    page.update(&mut context, |page, cx| {
        page.select_range(
            Range::Between {
                first: MORNING - 3400,
                last: MORNING + 34,
            },
            cx,
        );
    });
    context.run_until_parked();

    let named = ReadingName {
        wall_second: MORNING + 33,
        run: [1; 16],
        part: 0,
        tick: 33,
    };
    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(named), cx);
    });
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        let panel = page
            .panels
            .iter()
            .find(|panel| panel.id == crate::live_app_charts::RESIDENT_PANEL_ID)
            .unwrap();
        assert_eq!(page.chart_inspection_index(panel), None);
        let (_, reading) = page.chart_accessibility_reading(panel);
        assert!(reading.contains("Steady: 512 MiB"), "{reading}");
    });
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn an_app_peak_names_the_tick_behind_a_span_mean(cx: &mut TestAppContext) {
    // Find Surge's first 200% tick in the Data table where the trend reads 40%.
    let path = recording_of_apps(
        ("files-app-peak", 30),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 30);
    let peak = ReadingName {
        wall_second: MORNING + 28,
        run: [1; 16],
        part: 0,
        tick: 28,
    };
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);
    assert!(
        context
            .debug_bounds("chart-legend:live-cpu-apps:Surge:40% combined")
            .is_some()
    );

    let data = context.debug_bounds("chart-data:live-cpu-apps").unwrap();
    context.simulate_click(data.center(), Modifiers::none());
    context.run_until_parked();

    page.read_with(&context, |page, cx| {
        let (panel, table) = page.chart_inspector_shown(cx).unwrap();
        let surge = panel
            .lines
            .iter()
            .find(|line| line.name == "Surge")
            .unwrap();
        assert_eq!(surge.values.last(), Some(&Some(40.0)));
        let row = table
            .lines
            .iter()
            .find(|row| row.cells[0] == "Surge")
            .unwrap();
        assert_eq!(row.place, Some(peak));
        assert_eq!(row.cells[3], "200%");
        assert!(row.detail.contains("Latest 200%"), "{}", row.detail);
    });

    // The first keyboard stop is Steady. Other has no contributing processes.
    context.simulate_keystrokes("tab tab enter");
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(peak.wall_second));
        assert_eq!(page.reading_target().and_then(Target::name), Some(peak));
    });
    assert!(
        context
            .debug_bounds("chart-legend:live-cpu-apps:Surge:200%")
            .is_some()
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_peak_in_the_first_partial_span_holds_the_first_tied_reading_in_view(cx: &mut TestAppContext) {
    // Clip the span just after a hotter tick and pick a peak that two runs tied in view.
    let recording = recording_path("files-hold-leading-peak");
    let opened = Recording::open(&recording).unwrap();
    let first = MORNING + 4;
    let last = MORNING + 3_482;
    append_readouts(&opened, first - 1, [(99.0, 0), (90.0, 0)]);
    append_run_readouts(&opened, [2; 16], first, [(90.0, 0)]);
    append_run_readouts(&opened, [3; 16], MORNING + 10, [(60.0, 0)]);
    append_run_readouts(&opened, [4; 16], last, [(50.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, last + 1);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::Between { first, last }, cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);
    context.simulate_resize(gpui::size(gpui::px(450.0), gpui::px(6000.0)));
    context.run_until_parked();

    open_chart_data(&mut context, "chart-data:live-cpu-temperature");
    context.simulate_keystrokes("tab enter");
    context.run_until_parked();

    let held = page.read_with(&context, |page, _| {
        page.reading_target().and_then(Target::name)
    });
    assert_eq!(
        held,
        Some(ReadingName {
            wall_second: first,
            run: [1; 16],
            part: 0,
            tick: 1,
        })
    );
    assert_peak_legend(&mut context);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_peak_in_a_cut_span_can_be_held_when_the_plot_has_no_readings(cx: &mut TestAppContext) {
    // Expire the first tick of both runs and pick the lone retained reading in view.
    let recording = recording_path("files-hold-only-edge");
    let opened = Recording::open(&recording).unwrap();
    let first = MORNING + 4;
    let last = MORNING + 3_482;
    let wired = |gibibytes: i64| [("memory_wired_bytes", gibibytes << 30)];
    append_machine(&opened, [1; 16], first, [wired(8), wired(4)]);
    append_machine(&opened, [2; 16], last + 20, [wired(8), wired(8)]);
    let now = ClockReading {
        boot: 2,
        continuous_ns: 0,
        wall_ns: (RetentionPeriod::DEFAULT.seconds() + 2) * SECOND_NS,
    };
    Clock::started_at(&now)
        .write(&Directory::open(&recording).unwrap())
        .unwrap();
    let (page, mut context) = window_from_files_on(cx, "memory", recording, last + 22);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::Between { first, last }, cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    open_chart_data(&mut context, "chart-data:live-memory");
    context.simulate_keystrokes("tab enter");
    context.run_until_parked();

    assert_eq!(
        page.read_with(&context, |page, _| page.pinned_second()),
        Some(first + 1)
    );
    assert!(
        context
            .debug_bounds("chart-legend:live-memory:Wired:4 GiB")
            .is_some()
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_peak_behind_a_complete_span_keeps_its_own_temperature(cx: &mut TestAppContext) {
    // The span starts at 60 °C. Both runs report the second, but only the first reaches 90 °C.
    let recording = recording_path("files-hold-interior-peak");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    let mut seconds = [(60.0, 0); 4];
    seconds[2] = (90.0, 0);
    append_readouts(&opened, clock - 30, seconds);
    append_run_readouts(&opened, [2; 16], clock - 28, [(60.0, 0)]);
    append_run_readouts(&opened, [3; 16], clock - 1, [(50.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    context.simulate_resize(gpui::size(gpui::px(450.0), gpui::px(6000.0)));
    context.run_until_parked();
    let data = context
        .debug_bounds("chart-data:live-cpu-temperature")
        .unwrap();
    context.simulate_click(data.center(), Modifiers::none());
    context.run_until_parked();
    context.simulate_keystrokes("tab enter");
    context.run_until_parked();

    assert!(page.read_with(&context, |page, _| page.files_read_spans()));
    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(clock - 28)
    );
    assert_peak_legend(&mut context);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_higher_network_rate_beats_an_edge_reading_that_rounds_to_the_same_value(
    cx: &mut TestAppContext,
) {
    // The two rates differ by one byte per second and round to the same chart value.
    // Pick Receive's peak to check which tick the table kept.
    let held = held_network_peak(cx, "files-hold-edge-rate", MORNING + 37);

    assert_eq!(held, Some(MORNING + 61));
}

#[gpui::test]
fn two_whole_minutes_keep_their_network_peaks_apart_at_one_byte_per_second(
    cx: &mut TestAppContext,
) {
    // Align the day with the clock so both rates come from whole-minute summaries.
    let held = held_network_peak(cx, "files-hold-whole-rate", MORNING);

    assert_eq!(held, Some(MORNING + 61));
}

/// Pick Receive's peak in a day where its two rates differ by one byte per second.
fn held_network_peak(cx: &mut TestAppContext, label: &str, first: u64) -> Option<u64> {
    let recording = recording_path(label);
    let opened = Recording::open(&recording).unwrap();
    let last = first + 86_399;
    let received = |bytes| [("interfaces_seen", 1), ("interface_received_bytes", bytes)];
    append_machine(&opened, [1; 16], first, [received(0), received(16_777_216)]);
    append_machine(
        &opened,
        [2; 16],
        MORNING + 60,
        [received(0), received(16_777_217)],
    );
    append_machine(&opened, [3; 16], last, [received(0)]);
    let (page, mut context) = day_from_files(cx, "network", recording, last);

    pick_highest(
        &mut context,
        "chart-data:live-network",
        "chart-maximum:live-network:Receive",
    );

    let held = page.read_with(&context, |page, _| page.pinned_second());
    close_dashboard_window(&mut context, &page);
    held
}

#[gpui::test]
fn a_fan_only_read_in_the_first_partial_minute_has_a_peak_to_hold(cx: &mut TestAppContext) {
    // Let Fan 0 run all day and pick Fan 1's only reading, in the first cut minute.
    let recording = recording_path("files-hold-edge-fan");
    let opened = Recording::open(&recording).unwrap();
    let first = MORNING + 37;
    let last = first + 86_399;
    append_fans(
        &opened,
        first,
        [&[1_000.0], &[1_000.0, 3_400.0], &[1_000.0]],
    );
    let fan = [("fan_rpm", 1_000.0_f64.to_bits().cast_signed())];
    append_machine(&opened, [2; 16], MORNING + 60, [fan]);
    append_machine(&opened, [3; 16], last, [fan]);
    let (page, mut context) = day_from_files(cx, "energy", recording, last);

    pick_highest(
        &mut context,
        "chart-data:live-fans",
        "chart-maximum:live-fans:Fan 1",
    );

    page.read_with(&context, |page, _| {
        assert_eq!(page.pinned_second(), Some(first + 1));
        assert_eq!(page.energy_cooling_quantities()[1].2, "3,400 rpm");
    });
    assert!(
        context
            .debug_bounds("chart-legend:live-fans:Fan 1:3.4 k rpm")
            .is_some()
    );
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_stack_in_cut_spans_holds_its_highest_total_at_one_tick(cx: &mut TestAppContext) {
    // Clip two higher totals and leave one whole span between the layer and stack peaks.
    let recording = recording_path("files-hold-edge-total");
    let opened = Recording::open(&recording).unwrap();
    let first = MORNING + 4;
    let last = MORNING + 3_482;
    append_machine(
        &opened,
        [1; 16],
        first - 1,
        [memory_stack(9, 9, 9), memory_stack(4, 1, 1)],
    );
    append_machine(&opened, [2; 16], MORNING + 10, [memory_stack(4, 3, 1)]);
    append_machine(
        &opened,
        [3; 16],
        last,
        [memory_stack(2, 3, 5), memory_stack(9, 9, 9)],
    );
    let (page, mut context) = window_from_files_on(cx, "memory", recording, last + 2);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::Between { first, last }, cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    open_chart_data(&mut context, "chart-data:live-memory");

    page.read_with(&context, |page, cx| {
        let (_, table) = page.chart_inspector_shown(cx).unwrap();
        let [app, wired, compressed, installed] = table.lines.as_slice() else {
            panic!("the memory stack and its guide");
        };
        assert_eq!(app.cells[2], "1 GiB");
        assert_eq!(app.cells[3], "5 GiB");
        assert_eq!(app.cells[5], "1 / 1");
        assert_eq!(wired.place.unwrap().wall_second, first);
        assert_eq!(compressed.place.unwrap().wall_second, MORNING + 10);
        assert_eq!(installed.place, None);
        assert_eq!(table.total.unwrap().cells[3], "10 GiB");
    });
    context.simulate_keystrokes("shift-tab enter");
    context.run_until_parked();

    assert_eq!(
        page.read_with(&context, |page, _| page.pinned_second()),
        Some(last)
    );
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_stack_keeps_a_real_edge_total_over_components_from_different_ticks(cx: &mut TestAppContext) {
    // Let the first minute contribute 10 GiB at once. The next minute's separate
    // readings would add to 24 GiB, but no tick measured the whole stack there.
    let recording = recording_path("files-hold-edge-components");
    let opened = Recording::open(&recording).unwrap();
    let first = MORNING + 37;
    let last = first + 86_399;
    append_machine(&opened, [1; 16], first, [memory_stack(2, 3, 5)]);
    append_machine(
        &opened,
        [2; 16],
        MORNING + 60,
        [[("memory_wired_bytes", 8 << 30)]],
    );
    append_machine(
        &opened,
        [3; 16],
        MORNING + 61,
        [[
            ("memory_compressed_bytes", 8 << 30),
            ("memory_anonymous_bytes", 8 << 30),
            ("memory_purgeable_bytes", 0),
        ]],
    );
    append_machine(&opened, [4; 16], last, [[("memory_wired_bytes", 1 << 30)]]);
    let (page, mut context) = day_from_files(cx, "memory", recording, last);

    show_every_chart(&mut context);
    open_chart_data(&mut context, "chart-data:live-memory");

    page.read_with(&context, |page, cx| {
        let (_, table) = page.chart_inspector_shown(cx).unwrap();
        assert_eq!(table.total.unwrap().cells[3], "10 GiB");
    });
    let total = context
        .debug_bounds("chart-maximum:live-memory:Total")
        .unwrap();
    context.simulate_click(total.center(), Modifiers::none());
    context.run_until_parked();
    assert_eq!(
        page.read_with(&context, |page, _| page.pinned_second()),
        Some(first)
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_span_s_highest_picked_in_the_data_table_holds_the_reading_the_files_named(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read spans, picking a line's highest in the Data table holds the
    // second and run the files named for it and shows its value, even where another run read
    // the same second (GLOSSARY Peak; TASK-224.7 scenario 6).
    // Method: append run 1's three seconds ending at a span's end at 50, 90 and 50 degrees, and
    // run 2's reading of the middle second at 60 degrees, which sorts after run 1's. Open the CPU
    // page over the files with the range at an hour in a window 450 points wide, which reads
    // ten-second spans, pick the CPU line's highest in the temperature chart's Data table, and
    // read the second shown and its temperature in the summary and the legend.
    let recording = recording_path("files-hold-span-highest");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    pick_highest(
        &mut context,
        "chart-data:live-cpu-temperature",
        "chart-maximum:live-cpu-temperature:CPU",
    );

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(clock - 2), Some(90.0)));
    assert_peak_legend(&mut context);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_is_the_point_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, each chart shows the held second's
    // point beside its lines, as the readouts show its readings (TASK-224.7 scenario 2).
    // Method: open the Overview over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read which point the CPU chart shows and
    // which point is the oldest second's.
    let recording = recording_of_every_reading("files-hold-point");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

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
fn a_held_second_is_the_cell_a_chart_of_states_shows(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, a chart of states shows the cell
    // that holds the held second, since such a chart lays its readings out as cells rather than
    // points (TASK-224.7 scenario 2).
    // Method: open the Memory page over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read which cell the memory pressure chart
    // shows and which cell holds the oldest second.
    let recording = recording_of_every_reading("files-hold-cell");
    let (page, mut context) = window_from_files_on(cx, "memory", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let (shown, oldest_cell) = page.read_with(&context, |page, _| {
        let pressure = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-memory-pressure");
        let pressure = pressure.unwrap();
        let window = pressure.window.unwrap();
        let cells = u64::try_from(pressure.positions.as_ref().unwrap().len()).unwrap();
        let cell = (oldest - window.first) * cells / window.span;
        (page.chart_look(pressure).index, usize::try_from(cell).ok())
    });
    assert_eq!(shown, oldest_cell);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn gpu_inspection_reads_the_selected_second_inside_a_span(cx: &mut TestAppContext) {
    // Place two distinct driver samples and a missing second in the same span.
    // The chart and raw time must agree on the tick, even above float precision.
    let path = recording_path("gpu-second-in-span");
    let recording = Recording::open(&path).unwrap();
    let clock = now_second() / 10 * 10;
    let driver = |percent, time| {
        [
            ("gpu_device_percent", percent),
            ("gpu_last_recovery_time", time),
        ]
    };
    append_machine(
        &recording,
        [1; 16],
        clock - 5,
        [driver(10, 0), driver(90, (1 << 54) + 1)],
    );
    let (page, mut context) = window_from_files_on(cx, "gpu", path, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    for (second, percent, time) in [
        (clock - 4, "90%", "18014398509481985"),
        (clock - 6, "Unavailable", "Unavailable"),
        (clock - 5, "10%", "0"),
    ] {
        hold(&page, &mut context, second);
        page.read_with(&context, |page, _| {
            let panel = page
                .panels
                .iter()
                .find(|panel| panel.id == crate::live_projection::GPU_DRIVER_ID)
                .unwrap();
            let index = page.chart_inspection_index(panel);
            assert_eq!(page.chart_line_reading(panel, 0, index), percent);
            let quantities = page.gpu_driver_quantities();
            let raw = quantities
                .iter()
                .find(|field| field.0 == "gpu_last_recovery_time")
                .unwrap();
            assert_eq!(raw.2, time);
        });
    }
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_is_the_span_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, a held second shows the point of the span that holds
    // it, so the chart shows the mean of the held second's span (GLOSSARY Point; TASK-224.7
    // scenario 2).
    // Method: append one reading 3,000 seconds back, in a span of its own, and three seconds
    // ending at a span's end, open the CPU page over the files with the range at an hour in a
    // window 450 points wide, which reads ten-second spans, so its CPU chart draws two points,
    // hold a second inside the older reading's span, and read which point the chart shows.
    let recording = recording_path("files-hold-span-point");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    append_run_readouts(&opened, [3; 16], clock - 3_000, [(40.0, 0)]);
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    hold(&page, &mut context, clock - 3_000 + 5);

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

#[gpui::test]
fn a_second_s_highest_picked_in_the_data_table_holds_the_reading_the_files_named(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read seconds, picking a line's highest in the Data table holds the
    // reading that read it, by its run, and shows its value, even where another run read the
    // same second (GLOSSARY Peak; TASK-224.7 scenario 6).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading of the middle second at 60 degrees, which sorts after run 1's. Open the CPU
    // page over the files at its 15 minutes, which read seconds, pick the CPU line's highest in
    // the temperature chart's Data table, and read the second shown and its temperature.
    let recording = recording_path("files-hold-second-highest");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);

    pick_highest(
        &mut context,
        "chart-data:live-cpu-temperature",
        "chart-maximum:live-cpu-temperature:CPU",
    );

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(clock - 2), Some(90.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_s_highest_picked_in_the_data_table_shows_in_the_chart_s_legend(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read seconds, the legend of the chart whose highest the user picked
    // in the Data table shows the reading that read it, by its run, rather than another run's
    // reading of the same second (GLOSSARY Peak; TASK-224.7 scenario 6).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading of the middle second at 60 degrees, which sorts after run 1's. Open the CPU
    // page over the files at its 15 minutes, which read seconds, pick the CPU line's highest in
    // the temperature chart's Data table, and look for the legend's two readings of that second.
    let recording = recording_path("files-hold-second-highest-legend");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);

    pick_highest(
        &mut context,
        "chart-data:live-cpu-temperature",
        "chart-maximum:live-cpu-temperature:CPU",
    );

    assert_peak_legend(&mut context);
    close_dashboard_window(&mut context, &page);
}

fn assert_peak_legend(context: &mut VisualTestContext) {
    let legends = [
        "chart-legend:live-cpu-temperature:CPU:90 °C",
        "chart-legend:live-cpu-temperature:CPU:60 °C",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());

    assert_eq!(legends, [true, false]);
}

#[gpui::test]
fn a_second_s_highest_picked_in_the_data_table_stands_the_cursor_on_its_point(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read seconds, the cursor of the chart whose highest the user picked
    // in the Data table stands on the point of the reading that read it, by its run, rather than
    // on another run's reading of the same second (GLOSSARY Peak; TASK-224.7 scenario 6).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading half a second into the middle second at 60 degrees, so the two readings stand
    // apart. Open the CPU page over the files at its 15 minutes, which read seconds, pick the CPU
    // line's highest in the temperature chart's Data table, and read where the cursor stands.
    let recording = recording_path("files-hold-second-highest-cursor");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_late_readout(&opened, clock - 2, 60.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);

    pick_highest(
        &mut context,
        "chart-data:live-cpu-temperature",
        "chart-maximum:live-cpu-temperature:CPU",
    );

    let (cursor, positions) = page.read_with(&context, |page, _| {
        let temperature = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu-temperature")
            .unwrap();
        let positions = temperature.positions.clone().unwrap();
        (page.chart_look(temperature).cursor, positions)
    });
    let run_1_reading = 1; // after the oldest second's, before run 2's of the same second
    assert_eq!(cursor, positions.get(run_1_reading).copied());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_stacked_line_s_highest_picked_in_the_data_table_holds_the_reading_that_read_it(
    cx: &mut TestAppContext,
) {
    // Goal: picking the highest of a stacked line, whose points stand for their own readings
    // alone, holds the reading that read it, by its run, and shows its value, even where another
    // run read the same second (GLOSSARY Peak; TASK-224.7 scenario 6).
    // Method: append run 1's three seconds ending a second ago with 1, 3 and 1 GiB of anonymous
    // memory, none of it purgeable, which is App memory, and run 2's reading of the middle second
    // with 2 GiB, which sorts after run 1's. Open the Memory page over the files at its 15
    // minutes, which read seconds, pick the App memory line's highest in the memory chart's Data
    // table, and read the second shown and its App memory.
    const GIBIBYTE: i64 = 1 << 30;
    let recording = recording_path("files-hold-stacked-highest");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    let app_memory = |gibibytes| {
        [
            ("memory_anonymous_bytes", gibibytes * GIBIBYTE),
            ("memory_purgeable_bytes", 0),
        ]
    };
    append_machine(&opened, [1; 16], clock - 3, [1, 3, 1].map(app_memory));
    append_machine(&opened, [2; 16], clock - 2, [app_memory(2)]);
    let (page, mut context) = window_from_files_on(cx, "memory", recording, clock);

    pick_highest(
        &mut context,
        "chart-data:live-memory",
        "chart-maximum:live-memory:App memory",
    );

    let shown = page.read_with(&context, |page, _| {
        let bytes = page.shown_summary()["memory_app_bytes"].as_i64();
        (page.shown_second(), bytes)
    });
    assert_eq!(shown, (Some(clock - 2), Some(3 * GIBIBYTE)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_heatmap_cell_picked_holds_the_reading_it_draws(cx: &mut TestAppContext) {
    // Goal: picking a cell of the CPU page's heatmap, which the files draw, holds the reading the
    // cell draws, by its run, and shows its value, even where another run read the same second
    // (GLOSSARY Hold; TASK-224.7 scenario 6).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading of the middle second at 60 degrees, which sorts after run 1's and, as its run's
    // first, draws no cell. Open the CPU page over the files, move the pointer to the heatmap's
    // cell of the middle second and click it, and read the second shown and its temperature.
    let recording = recording_path("files-hold-heatmap-cell");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);

    let cell = heatmap_cell_of(&page, &mut context, clock - 2);
    context.simulate_mouse_move(cell, None, Modifiers::none());
    context.simulate_click(cell, Modifiers::none());
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(clock - 2), Some(90.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_key_steps_the_heatmap_from_the_reading_of_a_held_second(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, the heatmap inspects the reading of
    // it the page shows, so a key steps from that reading rather than from the newest (GLOSSARY
    // Hold; TASK-224.7 scenario 8).
    // Method: append four seconds ending a second ago, open the CPU page over the files, hold
    // the third second, step left with the heatmap focused, and read the second the page shows.
    let recording = recording_path("files-hold-heatmap-step");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 4,
        [(50.0, 0); 4],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let third = newest_second(&page, &context) - 1;
    hold(&page, &mut context, third);

    step_heatmap_left(&page, &mut context);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(third - 1));
    close_dashboard_window(&mut context, &page);
}

#[test]
fn a_held_second_s_app_list_lists_the_apps_of_that_second() {
    // Goal: while a second is held, the Apps page lists the Apps of the held second rather than
    // the newest second's (TASK-224.7 scenario 8).
    // Method: append ticks 0 to 5, Steady's process at half a core each tick and Surge's at two
    // cores in ticks 4 and 5 alone, and read the Apps page holding tick 3 over the four seconds
    // that end at tick 5.
    let path = recording_of_apps_surging_last("files-hold-app-list");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            last_four_held(),
            wall_second(MORNING + 6),
            &held(None, MORNING + 3),
        )
        .unwrap();

    let list = chart
        .page
        .app_list
        .map(|list| list.listed)
        .unwrap_or_default();
    let names: Vec<_> = list["apps"].as_array().into_iter().flatten().collect();
    let names: Vec<_> = names
        .iter()
        .map(|app| app["display_name"].as_str())
        .collect();
    assert_eq!(names, [Some("Steady.app")]);
}

#[test]
fn a_held_second_s_top_apps_rank_the_apps_of_that_second() {
    // Goal: while a second is held, the Top apps cards rank the Apps of the held second rather
    // than the newest second's (TASK-224.7 scenario 8).
    // Method: append ticks 0 to 5, Steady's process at half a core each tick and Surge's at two
    // cores in ticks 4 and 5 alone, read the CPU page holding tick 3 over the four seconds that
    // end at tick 5, and read the Apps its CPU card ranks.
    let path = recording_of_apps_surging_last("files-hold-top-apps");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            last_four_held(),
            wall_second(MORNING + 6),
            &held(None, MORNING + 3),
        )
        .unwrap();

    let top = chart
        .rankings
        .as_ref()
        .map(|apps| &apps.top.metrics[0].entries);
    let names: Vec<_> = top
        .into_iter()
        .flatten()
        .map(|entry| entry.app.name.as_str())
        .collect();
    assert_eq!(names, ["Steady"]);
}

#[test]
fn a_held_second_s_process_groups_are_those_of_that_second() {
    // Goal: while a second is held, the Apps page's process group table lists the chosen App's
    // groups at the held second rather than at the newest second (TASK-224.7 scenario 8).
    // Method: append ticks 0 to 5 of Steady's main process and its helper in ticks 4 and 5
    // alone, choose Steady, read the Apps page holding tick 3 over the four seconds that end at
    // tick 5, and read the table's groups.
    let path = recording_of_programs_running(
        "files-hold-groups",
        steady_groups,
        &[(0, cpu(500_000_000), 0..6), (1, cpu(250_000_000), 4..6)],
    );
    let mut chart = FilesChart::new(path);
    let steady = bundle_key(STEADY);

    chart
        .read(
            "apps",
            last_four_held(),
            wall_second(MORNING + 6),
            &held(Some(&steady), MORNING + 3),
        )
        .unwrap();

    let groups: Vec<_> = chart
        .executables
        .iter()
        .map(|group| group.name.as_str())
        .collect();
    assert_eq!(groups, ["steady"]);
}

#[test]
fn a_held_second_draws_the_app_its_list_lists_first() {
    // Goal: while a second is held on the Apps page with no App chosen, the page draws the totals
    // and process groups of the App the held second lists first, the App its list shows on top,
    // rather than the newest second's (TASK-224.7 scenario 8).
    // Method: append ticks 0 to 5, Steady's process at half a core each tick and Surge's at two
    // cores in ticks 4 and 5 alone, read the Apps page holding tick 3 over the four seconds that
    // end at tick 5 with no App chosen, and read the App the page draws.
    let path = recording_of_apps_surging_last("files-hold-app-drawn");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            last_four_held(),
            wall_second(MORNING + 6),
            &held(None, MORNING + 3),
        )
        .unwrap();

    assert_eq!(chart.app, Some(bundle_key(STEADY)));
}

#[test]
fn a_held_second_the_files_hold_no_reading_of_ranks_no_apps() {
    // Goal: a hold of a second in a gap ranks no Apps in the Top apps cards, as its readouts show
    // no reading, rather than the Apps of the second before the gap (GLOSSARY Hold; TASK-224.7
    // scenario 9).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING` and run 2's at seconds 4 to 6,
    // Steady's process at half a core in each, read the CPU page holding second 3, which no
    // run read, and read the Apps its CPU card ranks.
    let path = recording_of_two_runs(
        "files-hold-gap-top-apps",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 4, 0, cpu(500_000_000)),
        ],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            runs_held(),
            wall_second(MORNING + 7),
            &held(None, MORNING + 3),
        )
        .unwrap();

    assert_eq!(cpu_ranked(&chart), Vec::<&str>::new());
}

#[test]
fn a_group_peak_names_the_busier_run_of_a_repeated_second() {
    // Both runs read Steady at the same seconds. Its chart combines them
    // into 60%, but the Data row must hold the second run's first 100%.
    let path = recording_of_two_runs(
        "files-group-peak",
        &[
            (MORNING, 0, cpu(200_000_000)),
            (MORNING, 0, cpu(1_000_000_000)),
        ],
    );
    let mut chart = FilesChart::new(path);
    chart.inspected = Some("live-process-groups-cpu".to_owned());

    chart
        .read(
            "apps",
            runs_held(),
            wall_second(MORNING + 7),
            &Chosen {
                second: Some(MORNING + 1),
                name: Some(ReadingName {
                    wall_second: MORNING + 1,
                    run: [1; 16],
                    part: 0,
                    tick: 1,
                }),
                ..run_1_held(Some(&bundle_key(STEADY)))
            },
        )
        .unwrap();

    let panel = chart
        .panels
        .iter()
        .find(|panel| panel.id == "live-process-groups-cpu")
        .unwrap();
    let line = &panel.lines[0];
    assert_eq!(line.values.last(), Some(&Some(60.0)));
    let selected = line.owner.unwrap().selected.unwrap();
    assert_eq!(selected.place.run, [1; 16]);
    assert_eq!(selected.value.to_bits(), 20.0_f32.to_bits());
    assert_eq!(
        line.owner.unwrap().peak,
        Some(crate::data::NamedReading {
            value: 100.0,
            place: ReadingName {
                wall_second: MORNING + 1,
                run: [2; 16],
                part: 0,
                tick: 1
            },
            partial: false,
        })
    );
}

#[test]
fn a_held_reading_s_top_apps_rank_the_apps_of_the_run_that_read_it() {
    // Goal: where two runs read the held second, the Top apps cards rank the Apps of the reading
    // the hold names alone, rather than both runs' Apps together (GLOSSARY Hold; TASK-224.7
    // scenario 9).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING`, Steady's process at half a
    // core, and run 2's at seconds 1 to 3, Surge's at two cores, read the CPU page holding run
    // 1's reading of second 2, and read the Apps its CPU card ranks.
    let path = recording_of_two_runs(
        "files-hold-run-top-apps",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 1, 2, cpu(2_000_000_000)),
        ],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            runs_held(),
            wall_second(MORNING + 7),
            &run_1_held(None),
        )
        .unwrap();

    assert_eq!(cpu_ranked(&chart), ["Steady"]);
}

#[gpui::test]
fn two_ticks_in_one_second_open_their_own_app_and_executable_readings(cx: &mut TestAppContext) {
    // Goal: a person who holds either of two ticks of one second sees that tick's CPU on the
    // Top apps card and when following its link to the Apps list and executable table.
    // Method: after a baseline, step the clock back as Steady goes idle. Hold each tick, narrow
    // the window to read spans, follow the card's link to Steady and select the executable.
    // Repeat after sealing the minute.
    let path = recording_path("files-hold-two-ticks");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for (tick, user_ns) in [(0, 0), (1, 1_000_000_000), (2, 0)] {
        tick_at(&mut second, MORNING + tick.min(1), tick);
        second.processes.push(app_process(0, cpu(user_ns)));
        assert_eq!(appender.append(&second, steady_groups), Outcome::Written);
    }
    appender.close();

    let check_both = |cx: &mut TestAppContext| {
        check_held_app(cx, &path, 1, 100.0, "ranking:CPU:Steady:100.0%");
        check_held_app(cx, &path, 2, 0.0, "ranking:CPU:Steady:0.0%");
    };
    check_both(cx);
    process_started(&recording, MORNING + 120);
    assert_eq!(std::fs::read_dir(path.join("open")).unwrap().count(), 0);
    check_both(cx);
}

fn check_held_app(
    cx: &mut TestAppContext,
    path: &Path,
    tick: u64,
    percent: f64,
    selector: &'static str,
) {
    let (page, mut context) = window_from_files_on(cx, "cpu", path.to_owned(), MORNING + 3);
    let name = ReadingName {
        wall_second: MORNING + 1,
        run: [1; 16],
        part: 0,
        tick,
    };
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    show_every_chart(&mut context);
    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(name), cx);
    });
    context.run_until_parked();

    let check_card = |page: &LiveDashboard, _: &gpui::App| {
        let (top, target) = page.ranking_reading().unwrap();
        assert_eq!(target, Target::of_name(name));
        assert_eq!(top.metrics[0].entries[0].rate, Some(percent));
    };
    page.read_with(&context, check_card);
    let legend = match tick {
        1 => "chart-legend:live-cpu-apps:Steady:100%",
        2 => "chart-legend:live-cpu-apps:Steady:0%",
        _ => unreachable!(),
    };
    assert!(context.debug_bounds(legend).is_some());
    narrowed_to_spans(&page, &mut context, 450.0);
    page.read_with(&context, check_card);
    let card = context.debug_bounds(selector).unwrap();
    context.simulate_click(card.center(), Modifiers::none());
    context.run_until_parked();

    let check_app = |page: &LiveDashboard, _: &gpui::App| {
        assert_eq!(page.request.app, Some(bundle_key(STEADY)));
        assert_eq!(page.files_chart.as_ref().unwrap().shown(), Some(name));
        let app = &page.files_app_list().unwrap()["apps"][0];
        assert_eq!(app["cpu_percent_one_core"].as_f64(), Some(percent));
        let group = &page.files_executables().unwrap()[0];
        assert_eq!(group.name, "steady");
        assert_eq!(group.metrics()[0], format!("{percent:.1}%"));
    };
    page.read_with(&context, check_app);
    show_every_chart(&mut context);
    page.read_with(&context, check_app);
    let executable = context.debug_bounds("steady").unwrap();
    context.simulate_click(executable.center(), Modifiers::none());
    context.run_until_parked();

    page.read_with(&context, check_app);
    page.read_with(&context, |page, _| {
        assert_eq!(
            page.request.executable,
            Some(super::groups_tests::executable_filter(b"steady"))
        );
        assert_eq!(
            page.incident_status().as_deref(),
            Some("CPU samples · 1 measured · 0 unavailable")
        );
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_reading_s_top_apps_open_an_app_at_that_reading(cx: &mut TestAppContext) {
    // Goal: an App picked in the Top apps cards of a held reading opens at that reading, rather
    // than at the newest reading of its second, which another run may have read (GLOSSARY Hold).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING`, Steady's process at half a
    // core, and run 2's at seconds 1 to 3, Surge's at two cores, open the CPU page over the files,
    // hold run 1's reading of second 2, and read the reading the cards open an App at.
    let path = recording_of_two_runs(
        "files-hold-run-top-apps-target",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 1, 2, cpu(2_000_000_000)),
        ],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 4);
    let name = run_1_held(None).name.unwrap();

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(name), cx);
    });
    context.run_until_parked();

    let target = page.read_with(&context, |page, _| {
        page.files_top_apps()
            .map(|apps| apps.map(|(_, target)| target))
    });
    assert_eq!(target, Some(Ok(Target::of_name(name))));
    close_dashboard_window(&mut context, &page);
}

#[test]
fn a_held_reading_s_app_list_lists_the_apps_of_the_run_that_read_it() {
    // Goal: where two runs read the held second, the Apps page lists the Apps of the reading the
    // hold names alone, rather than both runs' Apps together (GLOSSARY Hold; TASK-224.7
    // scenario 9).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING`, Steady's process at half a
    // core, and run 2's at seconds 1 to 3, Surge's at two cores, read the Apps page holding run
    // 1's reading of second 2, and read the Apps it lists.
    let path = recording_of_two_runs(
        "files-hold-run-app-list",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 1, 2, cpu(2_000_000_000)),
        ],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            runs_held(),
            wall_second(MORNING + 7),
            &run_1_held(None),
        )
        .unwrap();

    let list = chart
        .page
        .app_list
        .map(|list| list.listed)
        .unwrap_or_default();
    let apps = list["apps"].as_array().into_iter().flatten();
    let names: Vec<_> = apps.map(|app| app["display_name"].as_str()).collect();
    assert_eq!(names, [Some("Steady.app")]);
}

#[test]
fn a_held_reading_draws_the_app_the_run_that_read_it_lists_first() {
    // Goal: where two runs read the held second and the Apps page chose no App, the page draws
    // the totals and process groups of the App the reading the hold names lists first, rather
    // than the App the other run's reading lists first (GLOSSARY Hold).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING`, Steady's process at half a
    // core, and run 2's at seconds 1 to 3, Surge's at two cores, read the Apps page holding run
    // 1's reading of second 2 with no App chosen, and read the App the page draws.
    let path = recording_of_two_runs(
        "files-hold-run-app-drawn",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 1, 2, cpu(2_000_000_000)),
        ],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            runs_held(),
            wall_second(MORNING + 7),
            &run_1_held(None),
        )
        .unwrap();

    assert_eq!(chart.app, Some(bundle_key(STEADY)));
}

#[test]
fn a_held_reading_s_process_groups_are_those_of_the_run_that_read_it() {
    // Goal: where two runs read the held second, the Apps page's process group table lists the
    // chosen App's groups in the reading the hold names alone, rather than both runs' groups
    // together (GLOSSARY Hold; TASK-224.7 scenario 9).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING`, Steady's main process at half
    // a core, and run 2's at seconds 1 to 3, Steady's helper at a quarter, choose Steady, read
    // the Apps page holding run 1's reading of second 2, and read the table's groups.
    let path = recording_of_two_runs(
        "files-hold-run-groups",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 1, 1, cpu(250_000_000)),
        ],
    );
    let mut chart = FilesChart::new(path);
    let steady = bundle_key(STEADY);

    chart
        .read(
            "apps",
            runs_held(),
            wall_second(MORNING + 7),
            &run_1_held(Some(&steady)),
        )
        .unwrap();

    let groups: Vec<_> = chart
        .executables
        .iter()
        .map(|group| group.name.as_str())
        .collect();
    assert_eq!(groups, ["steady"]);
}

#[gpui::test]
fn a_held_second_s_cpu_bars_read_that_second(cx: &mut TestAppContext) {
    // Goal: while a second is held, the CPU page's bars show the logical CPUs of the held second
    // rather than the newest second's (TASK-224.7 scenario 8).
    // Method: append three seconds ending a second ago, whose two logical CPUs grow busier each
    // tick, open the CPU page over the files, hold the middle second, and read each CPU's busy
    // share in the bars.
    let recording = recording_path("files-hold-bars");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0); 3],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let middle = newest_second(&page, &context) - 1;

    hold(&page, &mut context, middle);

    let bars = page.read_with(&context, |page, _| {
        let cpus = page.shown_cpu_detail().map(|activity| activity.cpus.iter());
        cpus.into_iter()
            .flatten()
            .map(|cpu| cpu.busy_percent)
            .collect::<Vec<_>>()
    });
    assert_eq!(bars, [Some(10.0), Some(20.0)]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_s_heatmap_draws_every_second_the_charts_show(cx: &mut TestAppContext) {
    // Goal: while a second is held, the CPU page's heatmap keeps drawing the seconds up to the
    // newest the charts show, as the charts keep their range, rather than stop at the held
    // second (GLOSSARY Hold).
    // Method: append three seconds ending a second ago, whose two logical CPUs grow busier each
    // tick, open the CPU page over the files, hold the middle second, and read each CPU's busy
    // share in the heatmap's rows.
    let recording = recording_path("files-hold-heatmap");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0); 3],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let middle = newest_second(&page, &context) - 1;

    hold(&page, &mut context, middle);

    let rows = page.read_with(&context, |page, _| {
        let rows = page
            .shown_cpu_history()
            .map(|history| history.cpus().iter());
        rows.into_iter()
            .flatten()
            .map(|row| row.busy_percent().to_vec())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        rows,
        [
            vec![None, Some(10.0), Some(20.0)],
            vec![None, Some(20.0), Some(40.0)],
        ]
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_s_heatmap_draws_every_second_the_charts_show_where_they_read_spans(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read spans, the CPU page's heatmap keeps drawing the seconds up to
    // the newest the charts show while a second is held, though the page reads the held second
    // apart from them (GLOSSARY Hold).
    // Method: append three seconds ending a second ago, whose two logical CPUs grow busier each
    // tick, open the CPU page over the files with the range at an hour in a window 450 points
    // wide, which reads ten-second spans, hold the middle second, and read each CPU's busy share
    // in the heatmap's rows.
    let recording = recording_path("files-hold-heatmap-spans");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0); 3]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

    hold(&page, &mut context, clock - 2);

    let rows = page.read_with(&context, |page, _| {
        let rows = page
            .shown_cpu_history()
            .map(|history| history.cpus().iter());
        rows.into_iter()
            .flatten()
            .map(|row| row.busy_percent().to_vec())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        rows,
        [
            vec![None, Some(10.0), Some(20.0)],
            vec![None, Some(20.0), Some(40.0)],
        ]
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn pausing_a_page_the_files_draw_holds_the_second_it_shows(cx: &mut TestAppContext) {
    // Goal: Pause on a page the files draw holds the second the page shows, so the page stops
    // following the files as they gain seconds (GLOSSARY Hold; TASK-224.7 scenario 7).
    // Method: append three seconds ending a second ago, open the Overview over the files, pause
    // it, then append the clock's own second and read the files again, as the watch's wake does,
    // and read the second the page shows.
    let path = recording_path("files-hold-paused");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, "overview", path, now);
    page.update(&mut context, LiveDashboard::pause);
    context.run_until_parked();

    append_at(&mut appender, now, 3);
    page.update(&mut context, LiveDashboard::files_chart_read);
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(now - 1));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_dragged_over_a_page_the_files_draw_holds_the_second_it_shows(cx: &mut TestAppContext) {
    // Goal: a range dragged over a page the files draw holds the second the page shows, as Pause
    // does, so the page stops following the files as they gain seconds (GLOSSARY Hold;
    // TASK-224.7 scenario 7).
    // Method: append three seconds ending a second ago, open the CPU page over the files, drag
    // across its CPU chart from the left edge to the oldest of them and move the pointer off it,
    // then append the clock's own second, read the files again, and read the second the page
    // shows.
    let path = recording_path("files-hold-dragged");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, "cpu", path, now);
    drag_from_left_edge(&page, &mut context, now - 3);
    leave_chart(&mut context);

    append_at(&mut appender, now, 3);
    page.update(&mut context, LiveDashboard::files_chart_read);
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(now - 1));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_picked_while_a_second_is_held_is_laid_against_that_second(cx: &mut TestAppContext) {
    // Goal: a range picked while a second is held shows that second, read from the files, rather
    // than the range ending at the newest second (TASK-224 AC #7; TASK-224.7 scenario 7).
    // Method: append run 1's three seconds 800 seconds back, whose middle second reads 61.5
    // degrees and the others 40, and run 2's three seconds ending a second ago at 45. Open the CPU
    // page over the files, hold that middle second, pick the last minute, and read the seconds
    // the temperature chart shows and its highest reading in view.
    let recording = recording_path("files-hold-range-picked");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    let held = clock - 800;
    append_readouts(&opened, held - 1, [(40.0, 0), (61.5, 0), (40.0, 0)]);
    append_run_readouts(&opened, [2; 16], clock - 3, [(45.0, 0); 3]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    show_every_chart(&mut context);
    hold(&page, &mut context, held);

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(1), cx);
    });
    context.run_until_parked();

    let temperature = page.read_with(&context, |page, _| {
        let panel = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu-temperature");
        panel.map(|panel| (panel.window, highest_in_view(panel)))
    });
    let window = TimeWindow {
        first: held - 29,
        span: 60,
    };
    assert_eq!(temperature, Some((Some(window), Some(61.5))));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_the_files_hold_no_reading_of_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a hold of a second in a gap shows the gap, no reading, rather than a reading of a
    // second beside it (GLOSSARY Tick; TASK-224.7 scenario 9).
    // Method: append run 1's two seconds at 50 and 55 degrees and, after a second with no
    // reading, run 2's two seconds at 60 and 65, ending a second ago. Open the CPU page over the
    // files, hold the second between the runs, and read the second the page shows and its
    // temperature.
    let recording = recording_path("files-hold-gap");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 5, [(50.0, 0), (55.0, 0)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0), (65.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);

    hold(&page, &mut context, clock - 3);

    let shown = page.read_with(&context, |page, _| {
        let celsius = page.shown_summary()["cpu_celsius"].as_f64();
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(clock - 3), None));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_the_files_hold_no_reading_of_names_the_core_levels_the_charts_name(
    cx: &mut TestAppContext,
) {
    // Goal: a hold of a second in a gap names the chip's core levels as the charts' legend does,
    // since the gap has no Mac of its own, rather than the names the page shows before its first
    // reading (TASK-224.7 scenario 9).
    // Method: append run 1's two seconds and, after a second with no reading, run 2's two, both
    // of a chip whose facts name Super and Performance cores. Open the CPU page over the files,
    // hold the second between the runs, and read the names of the levels the page shows.
    let recording = recording_path("files-hold-gap-levels");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 5, [(50.0, 0), (55.0, 0)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0), (65.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);

    hold(&page, &mut context, clock - 3);

    let names = page.read_with(&context, |page, _| {
        let levels = page.performance_levels();
        levels.map(|levels| levels.map(|level| level.name))
    });
    assert_eq!(names, Some(["Super".to_owned(), "Performance".to_owned()]));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_reading_the_files_no_longer_hold_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a hold that names a reading the files no longer hold shows no reading, rather than
    // another run's reading of the same second (GLOSSARY Hold; TASK-224.7 scenario 9).
    // Method: append run 1's three seconds ending a second ago at 50, 55 and 61.5 degrees, open
    // the CPU page over the files, hold run 9's reading of the middle second, which no file
    // holds, and read its temperature.
    let recording = recording_path("files-hold-unheld-name");
    let clock = now_second();
    append_readouts(
        &Recording::open(&recording).unwrap(),
        clock - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    let named = ReadingName {
        wall_second: clock - 2,
        run: [9; 16],
        part: 0,
        tick: 1,
    };

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(named), cx);
    });
    context.run_until_parked();

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(celsius, None);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_of_a_minute_file_cut_short_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a minute file cut short, as a disk that lost its tail leaves it, draws as a gap that
    // a hold shows, no reading, rather than a panic or a reading of a second beside it (TASK-224
    // AC #9; decision.md decision 10).
    // Method: seal three minutes, each of its own run, cut the middle one's file in half, open
    // the CPU page over the files, hold the middle second of that minute, and read the second
    // the page shows, its temperature and its CPU share.
    let recording = recording_of_three_sealed_minutes("files-hold-cut-short");
    truncated(&minute_file(&recording, [2; 16], MORNING + 60));
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, MORNING + 4 * 60);

    hold(&page, &mut context, MORNING + 61);

    let shown = page.read_with(&context, |page, _| {
        let summary = page.shown_summary();
        let readings = [
            summary["cpu_celsius"].as_f64(),
            summary["cpu_percent"].as_f64(),
        ];
        (page.shown_second(), readings)
    });
    assert_eq!(shown, (Some(MORNING + 61), [None, None]));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_whose_column_is_damaged_shows_no_reading_of_it(cx: &mut TestAppContext) {
    // Goal: a damaged column of a minute file draws as a gap of what it holds alone, which a hold
    // shows as no reading, rather than a panic or a reading of a second beside it (TASK-224 AC
    // #9; decision.md decision 10).
    // Method: seal three minutes, each of its own run, flip a byte of the CPU temperature's
    // column in the middle one's file, open the CPU page over the files, hold the middle second
    // of that minute, and read the second the page shows, its temperature and its CPU share,
    // which another column holds.
    let recording = recording_of_three_sealed_minutes("files-hold-column-damaged");
    let temperature = ids::machine(Series {
        reading: code("cpu_celsius"),
        instance: 0,
    });
    column_damaged(&minute_file(&recording, [2; 16], MORNING + 60), temperature);
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, MORNING + 4 * 60);

    hold(&page, &mut context, MORNING + 61);

    let shown = page.read_with(&context, |page, _| {
        let summary = page.shown_summary();
        let readings = [
            summary["cpu_celsius"].as_f64(),
            summary["cpu_percent"].as_f64(),
        ];
        (page.shown_second(), readings)
    });
    assert_eq!(shown, (Some(MORNING + 61), [None, Some(15.0)]));
    close_dashboard_window(&mut context, &page);
}

#[test]
fn a_damaged_group_column_explains_the_app_and_executable_readings_it_lost() {
    // Goal: a refused measure names its loss even if its column could provide no owner names.
    // Method: seal Steady and Surge, damage the process groups' energy column and hold
    // Steady. Inspect the App's power card, the group row and their remaining counts.
    let path = recording_of_apps(("apps-damaged-group-column", 6), USER_NS, [SECOND_NS, 0]);
    process_started(&Recording::open(&path).unwrap(), MORNING + 120);
    let measure = crate::live_projection::measure_index("energy_nj");
    column_damaged(
        &minute_file(&path, [1; 16], MORNING),
        ids::group_seconds(measure),
    );
    let mut chart = FilesChart::new(path);
    let key = bundle_key(STEADY);
    let mut chosen = super::tests::app_chosen(Some(&key));
    chosen.second = Some(MORNING + 5);
    let window = TimeWindow {
        first: MORNING,
        span: 6,
    };

    chart
        .read(
            "apps",
            Laid::Held(window),
            wall_second(MORNING + 120),
            &chosen,
        )
        .unwrap();

    let list = &chart.app_list.as_ref().unwrap().listed;
    let app = &list["apps"][0];
    let cards = crate::live_app_views::app_cards(Some(app));
    assert_eq!(cards[0].reading, "100%");
    assert_eq!(cards[3].reading, "Unavailable");
    assert_eq!(cards[3].note, "1 refused");
    assert_eq!(app["members"], 1);
    let executable = &chart.executables[0];
    assert_eq!(executable.instances, Some(1));
    assert_eq!(executable.metrics()[4], "Refused");
}

macro_rules! one_file_hold_cases {
    ($($name:ident: $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: holding a second reads the one file that holds it, since the charts keep the
            // range they drew, so a hold costs one file however long the range, on a page of
            // charts and on the Computer page, which shows the held second's facts (TASK-224 AC
            // #7; TASK-224.7 unknown 11 and scenario 10; TASK-224.8 observation 1).
            // Method: open page `$route` over five sealed minute files, one reading each, as the
            // newest of them ends, hold the reading of the middle minute, and count the files the
            // page's readers opened for the hold.
            let label = concat!("files-hold-one-file-", $route);
            let recording = recording_each_minute_sealed(label, 5);
            let (page, mut context) =
                window_from_files_on(cx, $route, recording, MORNING + 4 * 60);
            let before = files_read(&page, &context);

            hold(&page, &mut context, MORNING + 2 * 60);

            assert_eq!(files_read(&page, &context) - before, 1);
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

one_file_hold_cases! {
    a_hold_reads_only_the_file_holding_its_second: "overview";
    a_hold_on_the_computer_page_reads_only_the_file_holding_its_second: "computer";
}

#[gpui::test]
fn a_hold_of_a_reading_two_runs_read_reads_only_the_named_run_s_file(cx: &mut TestAppContext) {
    // Goal: a hold names the run that read its reading, so it reads only that run's minute file,
    // even where another run read the same minute (decision.md decision 8; GLOSSARY Hold).
    // Method: append run 1's three seconds from MORNING and run 2's from a second later, seal
    // both runs' minute as the recording process does when it starts four minutes later, open
    // the Overview over the files then, hold run 1's reading of a second both runs read, and
    // count the files the page's readers opened for the hold.
    let recording = recording_path("files-hold-named-run");
    let opened = Recording::open(&recording).unwrap();
    append_readouts(&opened, MORNING, [(50.0, 0), (55.0, 0), (60.0, 0)]);
    append_run_readouts(
        &opened,
        [2; 16],
        MORNING + 1,
        [(70.0, 0), (75.0, 0), (80.0, 0)],
    );
    process_started(&opened, MORNING + 4 * 60);
    let (page, mut context) = window_from_files_on(cx, "overview", recording, MORNING + 4 * 60);
    let before = files_read(&page, &context);
    let named = ReadingName {
        wall_second: MORNING + 2,
        run: [1; 16],
        part: 0,
        tick: 2,
    };

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_name(named), cx);
    });
    context.run_until_parked();

    let celsius = page.read_with(&context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    });
    assert_eq!(
        (files_read(&page, &context) - before, celsius),
        (1, Some(60.0))
    );
    close_dashboard_window(&mut context, &page);
}

/// A recording of ticks 0 to 5 of one run from `MORNING`, in which Steady's process takes half a
/// core each tick and Surge's two cores in ticks 4 and 5 alone.
fn recording_of_apps_surging_last(label: &str) -> std::path::PathBuf {
    let cores = [SECOND_NS / 2, 2 * SECOND_NS];
    recording_of_apps((label, 6), USER_NS, cores)
}

/// A recording of two runs, run 1 and run 2, each of three ticks a second apart: run `index + 1`
/// from wall second `runs[index].0`, with one process of program `runs[index].1`, as
/// `steady_groups` names them, which reads `runs[index].2` each tick.
fn recording_of_two_runs(label: &str, runs: &[(u64, u32, Readings); 2]) -> std::path::PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut second = Second::new();
    for (run, &(first, program, values)) in (1..).zip(runs) {
        let mut appender = appender_start(&recording, [run; 16]);
        for tick in 0..3 {
            tick_at(&mut second, first + tick, tick);
            second.processes.push(app_process(program, values));
            assert_eq!(appender.append(&second, steady_groups), Outcome::Written);
        }
        appender.close();
    }
    path
}

/// The seconds 0 to 6 of `MORNING`, which a hold of `recording_of_two_runs` keeps.
fn runs_held() -> Laid {
    Laid::Held(TimeWindow {
        first: MORNING,
        span: 7,
    })
}

/// What a page chose that holds run 1's reading of second 2 of `MORNING`, its third tick, and
/// chose App `app`.
fn run_1_held(app: Option<&AppKey>) -> Chosen<'_> {
    Chosen {
        app,
        executable: None,
        second: Some(MORNING + 2),
        name: Some(ReadingName {
            wall_second: MORNING + 2,
            run: [1; 16],
            part: 0,
            tick: 2,
        }),
    }
}

/// The names of the Apps `chart`'s CPU card ranks, none where it ranks none.
fn cpu_ranked(chart: &FilesChart) -> Vec<&str> {
    let top = chart
        .rankings
        .as_ref()
        .map(|apps| &apps.top.metrics[0].entries);
    top.into_iter()
        .flatten()
        .map(|entry| entry.app.name.as_str())
        .collect()
}

/// The four seconds that end at tick 5 of `MORNING`, as a hold keeps them.
fn last_four_held() -> Laid {
    Laid::Held(TimeWindow {
        first: MORNING + 2,
        span: 4,
    })
}

/// What a page chose that holds `second` and chose App `app`.
fn held(app: Option<&AppKey>, second: u64) -> Chosen<'_> {
    Chosen {
        app,
        executable: None,
        second: Some(second),
        name: None,
    }
}

/// The seconds each chart of `page` shows that is drawn against the clock.
pub(super) fn chart_windows(
    page: &Entity<LiveDashboard>,
    context: &VisualTestContext,
) -> Vec<TimeWindow> {
    page.read_with(context, |page, _| {
        page.panels
            .iter()
            .filter_map(|panel| panel.window)
            .collect()
    })
}

/// Appends run 2's one tick half a second into wall second `wall_second`, reading the CPU at
/// `celsius`.
fn append_late_readout(recording: &Recording, wall_second: u64, celsius: f64) {
    let mut appender = appender_start(recording, [2; 16]);
    let mut second = Second::new();
    tick_at(&mut second, wall_second, 0);
    second.tick.wall_ns += SECOND_NS / 2;
    second.machine.push(MachineValue {
        series: Series {
            reading: code("cpu_celsius"),
            instance: 0,
        },
        value: celsius.to_bits().cast_signed(),
    });

    let outcome = appender.append(&second, |_| unreachable!("no process is appended"));

    assert_eq!(outcome, Outcome::Written);
    appender.close();
}

/// Seals the minutes `recording` holds and builds the file of each ended hour, as the recording
/// process does when it starts at wall second `now`.
pub(super) fn process_started(recording: &Recording, now: u64) {
    let run = Run {
        identity: [3; 16],
        boot: 1,
        shared: Shared::new(),
    };
    let now = ClockReading {
        boot: 1,
        continuous_ns: (now - MORNING) * SECOND_NS,
        wall_ns: now * SECOND_NS,
    };

    Sealer::start(recording, run, InProcessBuild, &now, &mut no_steps).unwrap();
}

/// The full day ending at the last tick, drawn from minute summaries.
fn day_from_files(
    cx: &mut TestAppContext,
    route: &str,
    recording: PathBuf,
    last: u64,
) -> (Entity<LiveDashboard>, VisualTestContext) {
    let (page, mut context) = window_from_files_on(cx, route, recording, last + 1);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(1_440), cx);
    });
    context.run_until_parked();

    (page, context)
}

/// One tick's memory stack, each layer in GiB.
#[cfg(feature = "automation")]
fn memory_stack(wired: i64, compressed: i64, app: i64) -> [(&'static str, i64); 4] {
    [
        ("memory_wired_bytes", wired << 30),
        ("memory_compressed_bytes", compressed << 30),
        ("memory_anonymous_bytes", app << 30),
        ("memory_purgeable_bytes", 0),
    ]
}

fn open_chart_data(context: &mut VisualTestContext, data: &'static str) {
    let data = context.debug_bounds(data).unwrap();
    context.simulate_click(data.center(), Modifiers::none());
    context.run_until_parked();
}

/// Opens a chart's Data table through its control `data` and picks a line's highest reading
/// through that row's control `maximum`, as a person holds it.
fn pick_highest(context: &mut VisualTestContext, data: &'static str, maximum: &'static str) {
    show_every_chart(context);
    open_chart_data(context, data);

    let maximum = context.debug_bounds(maximum);
    let maximum = maximum.expect("the Data table offers the line's highest reading to hold");
    context.simulate_click(maximum.center(), Modifiers::none());
    context.run_until_parked();
}

/// A recording of run 1's three seconds at 50, 55 and 60 degrees from `MORNING`, run 2's at 70,
/// 75 and 80 a minute later and run 4's at 85, 90 and 95 a minute after that, every minute sealed
/// as the recording process seals them when it starts four minutes after `MORNING`.
fn recording_of_three_sealed_minutes(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    append_readouts(&recording, MORNING, [(50.0, 0), (55.0, 0), (60.0, 0)]);
    let readouts = [(70.0, 0), (75.0, 0), (80.0, 0)];
    append_run_readouts(&recording, [2; 16], MORNING + 60, readouts);
    let readouts = [(85.0, 0), (90.0, 0), (95.0, 0)];
    append_run_readouts(&recording, [4; 16], MORNING + 120, readouts);
    process_started(&recording, MORNING + 4 * 60);
    path
}

/// The minute file run `run` sealed of the minute holding `second` in the recording at `path`.
pub(super) fn minute_file(path: &Path, run: [u8; 16], second: u64) -> PathBuf {
    let wall_minute = second / 60; // floors, to the minute that holds the second
    let entries = std::fs::read_dir(path).unwrap().map(Result::unwrap);
    let days = entries.filter(|entry| entry.file_type().unwrap().is_dir());
    let files = days.flat_map(|day| {
        let directory = day.file_name().into_string().unwrap();
        let files = std::fs::read_dir(day.path()).unwrap();
        files.map(move |file| (directory.clone(), file.unwrap()))
    });
    let found: Vec<PathBuf> = files
        .filter(|(directory, file)| {
            let name = file.file_name().into_string().unwrap();
            matches!(
                name_parse(directory, &name),
                Ok(FileName::Minute { wall_minute: minute, run: named, .. })
                    if minute == wall_minute && named == run
            )
        })
        .map(|(_, file)| file.path())
        .collect();
    assert_eq!(
        found.len(),
        1,
        "the minute files of run {run:?} holding {second}"
    );
    found[0].clone()
}

/// Cuts the file at `path` in half.
fn truncated(path: &Path) {
    let bytes = std::fs::read(path).unwrap();
    std::fs::write(path, &bytes[..bytes.len() / 2]).unwrap();
}

/// Flips a byte of column `id` of the minute file `file`, so the column's CRC no longer matches
/// its bytes and the file's header still does.
pub(super) fn column_damaged(file: &Path, id: u64) {
    let mut bytes = std::fs::read(file).unwrap();
    let mut columns = ColumnFile::new();
    columns.read(bytes.as_slice(), MINUTE_MAGIC).unwrap();
    let entry = columns
        .entries()
        .iter()
        .find(|entry| entry.id == id)
        .copied()
        .unwrap();
    let damaged = usize::try_from(entry.offset + entry.stored_bytes / 2).unwrap();
    bytes[damaged] ^= 1;
    std::fs::write(file, bytes).unwrap();
}

/// Holds `second` on `page`, as a click on a chart does.
fn hold(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, second: u64) {
    page.update(context, |page, cx| page.pin_second(second, cx));
    context.run_until_parked();
}

/// Drags across the CPU chart of `page` from its left edge to second `to`, as a person picks a
/// range.
fn drag_from_left_edge(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, to: u64) {
    let window = page.read_with(context, |page, _| page.view_window().unwrap());
    let plot = crate::charts::plot_bounds(context.debug_bounds("live-cpu-plot").unwrap());
    let start = gpui::point(plot.left(), plot.center().y);
    let fraction = window.fraction_of(to).unwrap();
    let end = gpui::point(plot.left() + plot.size.width * fraction, plot.center().y);

    context.simulate_mouse_down(
        start,
        gpui::MouseButton::Left,
        Modifiers {
            shift: true,
            ..Modifiers::none()
        },
    );
    context.simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::none());
    context.simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::none());
    context.run_until_parked();
}

/// The files the readers of `page` opened since it opened.
fn files_read(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| {
        page_files_read(page.files_chart.as_ref().unwrap())
    })
}

/// Makes the window tall enough that the list draws every chart of the CPU page, the temperature
/// chart last, so the files read for each of them.
pub(super) fn show_every_chart(context: &mut VisualTestContext) {
    context.simulate_resize(gpui::size(gpui::px(1_000.0), gpui::px(3_600.0)));
    context.run_until_parked();
}

/// The newest second the files drew on `page`.
pub(super) fn newest_second(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| page.files_anchor().unwrap().context_last)
}

/// The highest reading any line of `panel` draws in view.
fn highest_in_view(panel: &crate::data::Panel) -> Option<f32> {
    let positions = panel.positions.as_ref()?;
    let drawn = panel
        .lines
        .iter()
        .flat_map(|line| line.values.iter().zip(positions));
    drawn
        .filter(|(_, at)| (0.0..=1.0).contains(*at))
        .filter_map(|(value, _)| *value)
        .reduce(f32::max)
}

#[gpui::test]
fn a_held_page_shown_again_awaits_no_reply(cx: &mut TestAppContext) {
    // Goal: the files bring every second a held page shows, so a window hidden and shown again
    // over a held second waits for nothing, and the app polls no reader every few milliseconds.
    // Method: append three seconds ending a second ago, open the CPU page over the files, hold
    // the oldest second, hide the window and show it again as macOS does with a tick after
    // each, and ask whether the page awaits a reply.
    let recording = recording_path("files-hold-shown-again");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;
    hold(&page, &mut context, oldest);

    page.update(&mut context, |page, cx| {
        page.observe_visibility_callback(false, cx);
        page.tick(cx);
        page.observe_visibility_callback(true, cx);
        page.tick(cx);
    });

    assert!(!page.read_with(&context, |page, _| page.awaiting_reply()));
    close_dashboard_window(&mut context, &page);
}
