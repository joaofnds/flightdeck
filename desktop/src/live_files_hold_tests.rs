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
use recording_files::second::{FOOTPRINT_BYTES, MachineValue, Second, Series, USER_NS};

use super::hover_tests::{hover, leave_chart, point_of};
use super::recordings::{Readings, app_process, cpu, recording_of_apps, steady_groups};
use super::tests::{
    MORNING, SECOND_NS, append_at, append_machine, append_readouts, append_run_readouts,
    graph_reading, narrowed_to_spans, now_second, page_files_read, recording_each_minute_sealed,
    recording_of_every_reading, temperature_shown, wall_second, window_from_files_on,
};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::board_time::Move;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_hover::Target;
use crate::live_plot::Look;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};
use crate::time_range::Range;

#[gpui::test]
fn a_held_second_s_reading_is_complete_once_the_files_read_it(cx: &mut TestAppContext) {
    // Goal: the reading of a second held on a page the files draw is complete only once the
    // files read it, so a timed hold, as the control socket's hold profile times it, ends at
    // the frame that shows the held second's readings rather than at the page's tick.
    // Method: open Everything over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and say whether its reading is complete after
    // the tick's look at the hold, before the files read it, and then after a frame they read
    // it for.
    let recording = recording_of_every_reading("files-hold-complete");
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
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
    // clock.
    // Method: open Everything over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read the page's status a second after the
    // newest.
    let recording = recording_of_every_reading("files-hold-status-paused");
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let newest = newest_second(&page, &context);

    hold(&page, &mut context, newest - 2);

    let status = page.read_with(&context, |page, _| page.status_at(wall_second(newest + 1)));
    assert_eq!(status, "Paused");
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_s_readouts_read_that_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: the readouts of a page the files draw show the held second's readings rather than
    // the newest second's.
    // Method: append three seconds ending a second ago whose CPU reads 50, 55 and 61.5 degrees,
    // open Heat and power over the files, hold the oldest second, and read the temperature its
    // readouts give.
    let recording = recording_path("files-hold-readouts");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let celsius = page.read_with(&context, |page, _| temperature_shown(page));
    assert_eq!(celsius, Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_of_a_minute_sealed_after_the_page_read_it_shows_its_reading(cx: &mut TestAppContext) {
    // Goal: the recording process seals the open file a page already read into a minute file,
    // and a hover or a hold of a second of that minute reads it from the minute file, rather
    // than from the open file that no longer exists or from nothing.
    // Method: append three seconds at 50, 55 and 60 degrees from MORNING, open Heat and power over
    // the files a second after them, seal the minute as the recording process does when it
    // starts two minutes later, then hover the newest second and hold the middle one, and read
    // the temperature the readouts give after each.
    let recording = recording_path("files-hold-sealed-after");
    let opened = Recording::open(&recording).unwrap();
    append_readouts(&opened, MORNING, [(50.0, 0), (55.0, 1), (60.0, 2)]);
    let (page, mut context) =
        window_from_files_on(cx, "power-dashboard", recording.clone(), MORNING + 3);
    process_started(&opened, MORNING + 120);
    let open_files = std::fs::read_dir(recording.join("open")).unwrap().count();
    assert_eq!(open_files, 0, "the minute is sealed");
    let celsius = |page: &LiveDashboard, _: &gpui::App| temperature_shown(page);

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
    // readouts and their second agree.
    // Method: open Everything over the files of three seconds of every reading, hold the
    // oldest, and read the second the page shows.
    let recording = recording_of_every_reading("files-hold-second");
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(oldest));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_page_s_charts_keep_their_range_as_the_files_gain_a_second(cx: &mut TestAppContext) {
    // Goal: while a second is held, the charts keep the range they showed when the hold began,
    // though the recording goes on collecting (GLOSSARY Hold).
    // Method: append three seconds ending a second ago, open Everything over the files, hold
    // the oldest, and note the seconds its charts show. Then append the clock's own second and
    // read the files again, as the watch's wake does.
    let path = recording_path("files-hold-range");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, now);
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
    // newest (GLOSSARY Peak).
    // Method: append run 1's three seconds ending a second ago, at 50, 55 and 61.5 degrees, and
    // run 2's reading of the oldest of them at 70 degrees, which sorts after run 1's. Open Heat
    // and power over the files, hold run 1's reading of that second, and read the temperature its
    // readouts give.
    let recording = recording_path("files-hold-run");
    let opened = Recording::open(&recording).unwrap();
    let first = now_second() - 3;
    append_readouts(&opened, first, [(50.0, 0), (55.0, 1), (61.5, 2)]);
    append_run_readouts(&opened, [2; 16], first, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, now_second());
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

    let celsius = page.read_with(&context, |page, _| temperature_shown(page));
    assert_eq!(celsius, Some(50.0));
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(5), cx);
    });
    context.run_until_parked();
    assert_eq!(
        page.read_with(&context, |page, _| { temperature_shown(page) }),
        Some(50.0)
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_memory_reading_in_a_partial_span_names_the_app(cx: &mut TestAppContext) {
    // Hold a tick in the last five seconds, past the last full ten-second span.
    let path = recording_of_apps(
        ("files-resident-edge", 35),
        FOOTPRINT_BYTES,
        [1 << 29, 1 << 31],
    );
    let (page, mut context) = window_from_files_on(cx, "memory-dashboard", path, MORNING + 35);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);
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
            .find(|panel| panel.id == "board-memory")
            .unwrap();
        assert_eq!(page.chart_inspection_index(panel), None);
        let (_, reading) = page.chart_accessibility_reading(panel);
        assert!(reading.contains("Steady 0.50;"), "{reading}");
    });
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn an_app_peak_names_the_tick_behind_a_span_mean(cx: &mut TestAppContext) {
    // Find Surge's first tick at two cores in the Data table where the trend reads 0.4.
    let path = recording_of_apps(
        ("files-app-peak", 30),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 30);
    let peak = ReadingName {
        wall_second: MORNING + 28,
        run: [1; 16],
        part: 0,
        tick: 28,
    };
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    let data = context.debug_bounds("board-title:board-cpu").unwrap();
    context.simulate_click(data.center(), Modifiers::none());
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        let (panel, table) = page.chart_inspector_shown().unwrap();
        let surge = panel
            .lines
            .iter()
            .find(|line| line.name == "Surge")
            .unwrap();
        assert_eq!(surge.values.last(), Some(&Some(20.0)));
        let row = table.iter().find(|row| row.cells[0] == "Surge").unwrap();
        assert_eq!(row.place, Some(peak));
        assert_eq!(row.cells[3], "100%");
    });

    // The first keyboard stops are the whole Mac and Steady. Other has no contributing processes.
    context.simulate_keystrokes("tab tab tab enter");
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert_eq!(page.shown_second(), Some(peak.wall_second));
        assert_eq!(page.reading_target().and_then(Target::name), Some(peak));
    });
    assert!(
        context
            .debug_bounds("board-key-reading:board-cpu:Surge:100%")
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
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, last + 1);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::Between { first, last }, cx);
    });
    narrowed_to_spans(&page, &mut context);
    context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(6_000.0)));
    context.run_until_parked();

    open_chart_data(&mut context, "board-title:board-temperature");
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
    let (page, mut context) = window_from_files_on(cx, "memory-dashboard", recording, last + 22);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::Between { first, last }, cx);
    });
    narrowed_to_spans(&page, &mut context);

    open_chart_data(&mut context, "board-title:board-memory-kinds");
    context.simulate_keystrokes("tab enter");
    context.run_until_parked();

    assert_eq!(
        page.read_with(&context, |page, _| page.pinned_second()),
        Some(first + 1)
    );
    assert!(
        context
            .debug_bounds("board-key-reading:board-memory-kinds:Locked:4.0")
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
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    context.simulate_resize(gpui::size(gpui::px(1_320.0), gpui::px(6_000.0)));
    context.run_until_parked();
    let data = context
        .debug_bounds("board-title:board-temperature")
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
    // Pick In's peak to check which tick the table kept.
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

/// Pick In's peak in a day where its two rates differ by one byte per second.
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
    let (page, mut context) = day_from_files(cx, "disk-dashboard", recording, last);

    pick_highest(
        &mut context,
        "board-title:board-network-directions",
        "chart-maximum:board-network-directions:In",
    );

    let held = page.read_with(&context, |page, _| page.pinned_second());
    close_dashboard_window(&mut context, &page);
    held
}

#[gpui::test]
fn a_line_only_read_in_the_first_partial_minute_has_a_peak_to_hold(cx: &mut TestAppContext) {
    // Let the processor's sensor read all day and pick the graphics cores' only reading, in the
    // first cut minute.
    let recording = recording_path("files-hold-edge-line");
    let opened = Recording::open(&recording).unwrap();
    let first = MORNING + 37;
    let last = first + 86_399;
    let processor = ("cpu_celsius", 50.0_f64.to_bits().cast_signed());
    let graphics = ("gpu_celsius", 70.0_f64.to_bits().cast_signed());
    append_machine(&opened, [1; 16], first, [[processor, graphics]]);
    append_machine(&opened, [2; 16], MORNING + 60, [[processor]]);
    append_machine(&opened, [3; 16], last, [[processor]]);
    let (page, mut context) = day_from_files(cx, "power-dashboard", recording, last);

    pick_highest(
        &mut context,
        "board-title:board-temperature",
        "chart-maximum:board-temperature:Graphics",
    );

    assert_eq!(
        page.read_with(&context, |page, _| page.pinned_second()),
        Some(first)
    );
    assert!(
        context
            .debug_bounds("board-key-reading:board-temperature:Graphics:70°")
            .is_some()
    );
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_stack_in_cut_spans_reads_each_layer_s_own_highest(cx: &mut TestAppContext) {
    // Goal: the Data table names each layer's own highest, even in a span the range cuts, and never
    // a reading outside the range.
    // Method: put higher readings just outside a range, and in it a first cut span, a whole span
    // and a last cut span, each the highest of one layer, and hold the last of them.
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
    let (page, mut context) = window_from_files_on(cx, "memory-dashboard", recording, last + 2);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::Between { first, last }, cx);
    });
    narrowed_to_spans(&page, &mut context);

    open_chart_data(&mut context, "board-title:board-memory-kinds");

    page.read_with(&context, |page, _| {
        let (_, table) = page.chart_inspector_shown().unwrap();
        let [app, wired, compressed, _] = table.as_slice() else {
            panic!("the four layers of the stack");
        };
        // The mean of the 1, 1 and 5 GB of the three seconds, as the heading has it.
        assert_eq!(app.cells[2], "2.3");
        assert_eq!(app.cells[3], "5.0");
        assert_eq!(app.cells[5], "1 of 1");
        assert_eq!(wired.place.unwrap().wall_second, first);
        assert_eq!(compressed.place.unwrap().wall_second, MORNING + 10);
    });
    context.simulate_keystrokes("tab enter");
    context.run_until_parked();

    assert_eq!(
        page.read_with(&context, |page, _| page.pinned_second()),
        Some(last)
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_span_s_highest_picked_in_the_data_table_holds_the_reading_the_files_named(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read spans, picking a line's highest in the Data table holds the
    // second and run the files named for it and shows its value, even where another run read
    // the same second (GLOSSARY Peak).
    // Method: append run 1's three seconds ending at a span's end at 50, 90 and 50 degrees, and
    // run 2's reading of the middle second at 60 degrees, which sorts after run 1's. Open Heat and
    // power over the files with the range at an hour, which reads ten-second spans, pick the
    // Processor line's highest in the temperature chart's Data table, and read the second shown
    // and its temperature in the summary and the legend.
    let recording = recording_path("files-hold-span-highest");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    pick_highest(
        &mut context,
        "board-title:board-temperature",
        "chart-maximum:board-temperature:Processor",
    );

    let shown = page.read_with(&context, |page, _| {
        let celsius = temperature_shown(page);
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(clock - 2), Some(90.0)));
    assert_peak_legend(&mut context);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_is_the_point_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, each chart shows the held second's
    // point beside its lines, as the readouts show its readings.
    // Method: open Everything over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read which point the CPU chart shows and
    // which point is the oldest second's.
    let recording = recording_of_every_reading("files-hold-point");
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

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
fn a_held_second_is_the_cell_a_chart_of_states_shows(cx: &mut TestAppContext) {
    // Goal: while a second is held on a page the files draw, a chart of states shows the cell
    // that holds the held second, since such a chart lays its readings out as cells rather than
    // points.
    // Method: open Heat and power over the files of three seconds of every reading, hold the
    // oldest of them as a click on a chart does, and read which second the cell stands for that
    // the chart of states shows.
    let recording = recording_of_every_reading("files-hold-cell");
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, now_second());
    let oldest = newest_second(&page, &context) - 2;

    hold(&page, &mut context, oldest);

    let shown = page.read_with(&context, |page, cx| {
        let pressure = page.panels.iter().find(|panel| panel.id == "board-states");
        let pressure = pressure.unwrap();
        let cell = page.chart_look(pressure, Look::Page, cx).index;
        pressure.reached().second_at(cell.unwrap())
    });
    assert_eq!(shown, Some(oldest));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_of_the_span_still_filling_reads_itself_or_no_reading(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, a held second of the newest span, for which no point
    // stands until its last second is read, reads its own reading rather than none, and a second
    // nobody read still reads none.
    // Method: append seconds at 40 degrees up to a whole span and two at 50 and 60 degrees after
    // it, and hold each of those two and the second before them, which no run read, on Heat and
    // power over an hour.
    let recording = recording_path("files-hold-newest-span");
    let opened = Recording::open(&recording).unwrap();
    let span = now_second() / 10 * 10;
    append_readouts(&opened, span - 3, [(40.0, 0); 3]);
    append_run_readouts(&opened, [2; 16], span + 1, [(50.0, 0), (60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, span + 3);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    let shown = [span, span + 1, span + 2].map(|second| {
        hold(&page, &mut context, second);
        page.read_with(&context, |page, _| temperature_shown(page))
    });

    assert_eq!(shown, [None, Some(50.0), Some(60.0)]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_is_the_span_the_chart_shows(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, a held second shows the point of the span that holds
    // it, so the chart shows the mean of the held second's span (GLOSSARY Point).
    // Method: append one reading 3,000 seconds back, in a span of its own, and three seconds
    // ending at a span's end, open Everything over the files with the range at an hour,
    // which reads ten-second spans, so its CPU chart draws two points,
    // hold a second inside the older reading's span, and read which point the chart shows.
    let recording = recording_path("files-hold-span-point");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second() / 10 * 10;
    append_run_readouts(&opened, [3; 16], clock - 3_000, [(40.0, 0)]);
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    hold(&page, &mut context, clock - 3_000 + 5);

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

#[gpui::test]
fn a_second_s_highest_picked_in_the_data_table_holds_the_reading_the_files_named(
    cx: &mut TestAppContext,
) {
    // Goal: where the charts read seconds, picking a line's highest in the Data table holds the
    // reading that read it, by its run, and shows its value, even where another run read the
    // same second (GLOSSARY Peak).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading of the middle second at 60 degrees, which sorts after run 1's. Open Heat and
    // power over the files at its 15 minutes, which read seconds, pick the Processor line's
    // highest in the temperature chart's Data table, and read the second shown and its
    // temperature.
    let recording = recording_path("files-hold-second-highest");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);

    pick_highest(
        &mut context,
        "board-title:board-temperature",
        "chart-maximum:board-temperature:Processor",
    );

    let shown = page.read_with(&context, |page, _| {
        let celsius = temperature_shown(page);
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
    // reading of the same second (GLOSSARY Peak).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading of the middle second at 60 degrees, which sorts after run 1's. Open Heat and
    // power over the files at its 15 minutes, which read seconds, pick the Processor line's
    // highest in the temperature chart's Data table, and look for the legend's two readings of
    // that second.
    let recording = recording_path("files-hold-second-highest-legend");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);

    pick_highest(
        &mut context,
        "board-title:board-temperature",
        "chart-maximum:board-temperature:Processor",
    );

    assert_peak_legend(&mut context);
    close_dashboard_window(&mut context, &page);
}

fn assert_peak_legend(context: &mut VisualTestContext) {
    let legends = [
        "board-key-reading:board-temperature:Processor:90°",
        "board-key-reading:board-temperature:Processor:60°",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());

    assert_eq!(legends, [true, false]);
}

#[gpui::test]
fn a_second_s_highest_picked_in_the_data_table_is_marked_on_its_point(cx: &mut TestAppContext) {
    // Goal: where the charts read seconds, the mark on the chart whose highest the user picked
    // in the Data table stands on the point of the reading that read it, by its run, rather than
    // on another run's reading of the same second (GLOSSARY Peak).
    // Method: append run 1's three seconds ending a second ago at 50, 90 and 50 degrees, and run
    // 2's reading half a second into the middle second at 60 degrees, so the two readings stand
    // apart. Open Heat and power over the files at its 15 minutes, which read seconds, pick the CPU
    // line's highest in the temperature chart's Data table, and read where the mark stands.
    let recording = recording_path("files-hold-second-highest-cursor");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 3, [(50.0, 0), (90.0, 1), (50.0, 2)]);
    append_late_readout(&opened, clock - 2, 60.0);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);

    pick_highest(
        &mut context,
        "board-title:board-temperature",
        "chart-maximum:board-temperature:Processor",
    );

    let (held, positions) = page.read_with(&context, |page, cx| {
        let temperature = page
            .panels
            .iter()
            .find(|panel| panel.id == "board-temperature")
            .unwrap();
        let positions = temperature.positions.clone().unwrap();
        (page.chart_look(temperature, Look::Page, cx).held, positions)
    });
    let run_1_reading = 1; // after the oldest second's, before run 2's of the same second
    assert_eq!(held, positions.get(run_1_reading).copied());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_stacked_line_s_highest_picked_in_the_data_table_holds_the_reading_that_read_it(
    cx: &mut TestAppContext,
) {
    // Goal: picking the highest of a stacked line, whose points stand for their own readings
    // alone, holds the reading that read it, by its run, and shows its value, even where another
    // run read the same second (GLOSSARY Peak).
    // Method: append run 1's three seconds ending a second ago with 1, 3 and 1 GiB of anonymous
    // memory, none of it purgeable, which is App memory, and run 2's reading of the middle second
    // with 2 GiB, which sorts after run 1's. Open Memory over the files at its 15
    // minutes, which read seconds, pick the Apps line's highest in the memory chart's Data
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
    let (page, mut context) = window_from_files_on(cx, "memory-dashboard", recording, clock);

    pick_highest(
        &mut context,
        "board-title:board-memory-kinds",
        "chart-maximum:board-memory-kinds:Apps",
    );

    let shown = page.read_with(&context, |page, _| {
        let gigabytes = graph_reading(page, "board-memory-kinds", "Apps");
        (page.shown_second(), gigabytes)
    });
    assert_eq!(shown, (Some(clock - 2), Some(3.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_s_table_lists_the_apps_of_that_second(cx: &mut TestAppContext) {
    // Goal: while a second is held, the table lists the Apps of the held second rather than the
    // newest second's.
    // Method: append ticks 0 to 5, Steady's process at half a core each tick and Surge's at two
    // cores in ticks 4 and 5 alone, open Everything over the files, hold tick 3 and read the
    // Apps its table lists.
    let path = recording_of_apps_surging_last("files-hold-app-list");
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 6);

    hold(&page, &mut context, MORNING + 3);

    assert_eq!(apps_listed(&page, &context), ["Steady"]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_the_files_hold_no_reading_of_lists_no_apps(cx: &mut TestAppContext) {
    // Goal: a hold of a second in a gap lists no Apps, as its readouts show no reading, rather
    // than the Apps of the second before the gap (GLOSSARY Hold).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING` and run 2's at seconds 4 to 6,
    // Steady's process at half a core in each, open Everything over the files, hold second 3,
    // which no run read, and read the Apps its table lists.
    let path = recording_of_two_runs(
        "files-hold-gap-apps",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 4, 0, cpu(500_000_000)),
        ],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 7);

    hold(&page, &mut context, MORNING + 3);

    assert_eq!(apps_listed(&page, &context), Vec::<String>::new());
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn an_app_peak_names_the_busier_run_of_a_repeated_second(cx: &mut TestAppContext) {
    // Goal: the Data table reads the held App at the run the hold names, and its highest reading
    // names the busier run that read the same second.
    // Method: append the same seconds of Steady through run 1 at a fifth of a core and run 2 at a
    // whole one, hold run 1's reading of the middle second and open the chart's Data table.
    let path = recording_of_two_runs(
        "files-app-peak-runs",
        &[
            (MORNING, 0, cpu(200_000_000)),
            (MORNING, 0, cpu(1_000_000_000)),
        ],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 7);
    hold_name(&page, &mut context, run_1_read(1));

    open_chart_data(&mut context, "board-title:board-cpu");

    page.read_with(&context, |page, _| {
        let (_, table) = page.chart_inspector_shown().unwrap();
        let mut rows = table.iter();
        let steady = rows.find(|row| row.cells[0] == "Steady").unwrap();
        assert_eq!([&steady.cells[1], &steady.cells[3]], ["10%", "50%"]);
        assert_eq!(steady.place.unwrap().run, [2; 16]);
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn two_ticks_in_one_second_show_their_own_app_readings(cx: &mut TestAppContext) {
    // Goal: a person who holds either of two ticks of one second sees that tick's CPU in the
    // chart by App and in the table.
    // Method: after a baseline, step the clock back as Steady goes idle. Hold each tick, then
    // widen the range to read spans. Repeat after sealing the minute.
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
        check_held_app(cx, &path, (1, 50.0));
        check_held_app(cx, &path, (2, 0.0));
    };
    check_both(cx);
    process_started(&recording, MORNING + 120);
    assert_eq!(std::fs::read_dir(path.join("open")).unwrap().count(), 0);
    check_both(cx);
}

/// Holds tick `tick` of the recording at `path` and checks that the table gives Steady `percent`
/// and so does the chart by App, over seconds, and that the table still does over spans, of which
/// the recording completes none.
fn check_held_app(cx: &mut TestAppContext, path: &Path, (tick, percent): (u64, f64)) {
    let (page, mut context) =
        window_from_files_on(cx, EVERYTHING_ROUTE, path.to_owned(), MORNING + 3);
    let name = ReadingName {
        wall_second: MORNING + 1,
        run: [1; 16],
        part: 0,
        tick,
    };
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(30), cx);
    });
    show_every_chart(&mut context);
    hold_name(&page, &mut context, name);

    let check = |page: &LiveDashboard, _: &gpui::App| {
        assert_eq!(page.files_chart.as_ref().unwrap().shown(), Some(name));
        let steady = &page.files_board_table().unwrap().apps[0];
        assert_eq!(
            (steady.name.as_str(), steady.processor_percent),
            ("Steady", Some(percent))
        );
    };
    page.read_with(&context, check);
    let drawn = page.read_with(&context, |page, _| {
        graph_reading(page, "board-cpu", "Steady")
    });
    assert_eq!(drawn, Some(percent));

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context);

    page.read_with(&context, check);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_reading_s_table_lists_the_apps_of_the_run_that_read_it(cx: &mut TestAppContext) {
    // Goal: where two runs read the held second, the table lists the Apps of the reading the hold
    // names alone, rather than both runs' Apps together (GLOSSARY Hold).
    // Method: append run 1's ticks at seconds 0 to 2 of `MORNING`, Steady's process at half a
    // core, and run 2's at seconds 1 to 3, Surge's at two cores, open Everything over the files,
    // hold run 1's reading of second 2, and read the Apps its table lists.
    let path = recording_of_two_runs(
        "files-hold-run-apps",
        &[
            (MORNING, 0, cpu(500_000_000)),
            (MORNING + 1, 2, cpu(2_000_000_000)),
        ],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 4);

    hold_name(&page, &mut context, run_1_read(2));

    assert_eq!(apps_listed(&page, &context), ["Steady"]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn pausing_a_page_the_files_draw_holds_the_second_it_shows(cx: &mut TestAppContext) {
    // Goal: Pause on a page the files draw holds the second the page shows, so the page stops
    // following the files as they gain seconds (GLOSSARY Hold).
    // Method: append three seconds ending a second ago, open Everything over the files, pause
    // it, then append the clock's own second and read the files again, as the watch's wake does,
    // and read the second the page shows.
    let path = recording_path("files-hold-paused");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, now);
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
fn a_page_let_go_of_goes_from_the_held_readings_to_the_newest_at_once(cx: &mut TestAppContext) {
    // Goal: letting go of a hold never shows the readings of when it began as the newest ones on
    // the way to those, which put three pictures on the screen after a pause of a minute.
    // Method: pause Heat and power, let twenty seconds pass that read more degrees, and let go.
    // Read the very next frame once where the files take long and once where they are quick.
    let shown = |name: &str, ticks| {
        let path = recording_path(name);
        let recording = Recording::open(&path).unwrap();
        append_run_readouts(
            &recording,
            [1; 16],
            MORNING,
            [(50.0, 0), (55.0, 1), (60.0, 2)],
        );
        let mut cx = cx.clone();
        let (page, mut context) =
            window_from_files_on(&mut cx, "power-dashboard", path, MORNING + 3);
        page.update(&mut context, LiveDashboard::pause);
        context.run_until_parked();
        append_run_readouts(&recording, [2; 16], MORNING + 20, [(70.0, 0), (75.0, 1)]);

        context.executor().set_block_on_ticks(ticks);
        page.update(&mut context, |page, cx| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(|| wall_second(MORNING + 22));
            page.pause(cx);
        });
        let shown = page.read_with(&context, |page, _| {
            let moves = page.following_live_charts();
            (temperature_shown(page), page.page_updating(), moves)
        });
        close_dashboard_window(&mut context, &page);
        shown
    };

    let long = shown("files-hold-let-go-long", 0..=0);
    let quick = shown("files-hold-let-go-quick", 1_000..=1_000);

    assert_eq!(long, (Some(60.0), true, false));
    assert_eq!(quick, (Some(75.0), false, true));
}

#[gpui::test]
fn a_second_the_charts_show_can_be_held_before_the_live_mac_is_read_again(cx: &mut TestAppContext) {
    // Goal: every second in view can be picked. A click past the last reading of a range that
    // makes way for the newest seconds ended the app.
    // Method: record three seconds, nothing for ten minutes, and one more, show a range that ends
    // while nothing was recorded, let go of it, and pick a second past its last reading while the
    // files take long.
    let path = recording_path("files-hold-gap-let-go");
    let recording = Recording::open(&path).unwrap();
    append_run_readouts(&recording, [1; 16], MORNING, [(50.0, 0); 3]);
    append_run_readouts(&recording, [2; 16], MORNING + 600, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", path, MORNING + 601);
    page.update(&mut context, |page, cx| {
        page.select_range(Range::selection(MORNING, MORNING + 300).unwrap(), cx);
    });
    context.run_until_parked();

    context.executor().set_block_on_ticks(0..=0);
    page.update(&mut context, LiveDashboard::pause);
    let updating = page.read_with(&context, |page, _| page.page_updating());
    hold(&page, &mut context, MORNING + 200);

    let held = page.read_with(&context, |page, _| page.pinned_second());
    assert!(updating);
    assert_eq!(held, Some(MORNING + 200));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_later_than_the_one_shown_can_be_picked(cx: &mut TestAppContext) {
    // Goal: the user goes from an older range to any later one, such as from one thing What
    // happened lists to another. A hold keeps the newest second there is and not only the last in
    // view, which is before the range picked. Method: record three seconds and, twenty later, three
    // more, and show six seconds around the first and then around the last.
    let path = recording_path("files-hold-later-range");
    let recording = Recording::open(&path).unwrap();
    append_run_readouts(&recording, [1; 16], MORNING, [(50.0, 0); 3]);
    append_run_readouts(&recording, [2; 16], MORNING + 20, [(70.0, 0); 3]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", path, MORNING + 23);

    let mut shown = Vec::new();
    for first in [MORNING, MORNING + 17] {
        page.update(&mut context, |page, cx| {
            page.select_range(Range::selection(first, first + 5).unwrap(), cx);
        });
        context.run_until_parked();
        let seconds = page.read_with(&context, |page, _| page.view_window().unwrap().seconds());
        shown.push(seconds);
    }

    assert_eq!(shown, [MORNING..MORNING + 6, MORNING + 17..MORNING + 23]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_the_charts_show_can_be_held_before_an_older_hold_is_read_again(
    cx: &mut TestAppContext,
) {
    // Goal: every second in view can be picked. A click past the end of the hold the Back button
    // returns to ended the app while the charts still showed the newer seconds.
    // Method: hold a second, pick another range, let go, hold one twenty seconds newer, go back to
    // the first hold, and pick the newer second again while the files take long.
    let path = recording_path("files-hold-went-back");
    let recording = Recording::open(&path).unwrap();
    append_run_readouts(&recording, [1; 16], MORNING, [(50.0, 0); 3]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", path, MORNING + 3);
    hold(&page, &mut context, MORNING + 1);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(5), cx);
        page.pause(cx);
    });
    append_run_readouts(&recording, [2; 16], MORNING + 20, [(70.0, 0); 2]);
    page.update(&mut context, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 22));
        page.files_chart_read(cx);
    });
    context.run_until_parked();
    hold(&page, &mut context, MORNING + 21);

    context.executor().set_block_on_ticks(0..=0);
    page.update(&mut context, |page, cx| page.time_move(Move::Back, cx));
    let updating = page.read_with(&context, |page, _| page.page_updating());
    hold(&page, &mut context, MORNING + 21);

    let held = page.read_with(&context, |page, _| page.pinned_second());
    assert!(updating);
    assert_eq!(held, Some(MORNING + 21));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_dragged_over_a_page_the_files_draw_holds_its_newest_second(cx: &mut TestAppContext) {
    // Goal: a range dragged over a page the files draw holds the range's newest second, so the
    // page stops following the files as they gain seconds (GLOSSARY Hold).
    // Method: append three seconds ending a second ago, open Everything over the files, drag
    // across its CPU chart from the left edge to the oldest of them and move the pointer off it,
    // then append the clock's own second, read the files again, and read the second the page
    // shows.
    let path = recording_path("files-hold-dragged");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let now = now_second();
    for tick in 0..3 {
        append_at(&mut appender, now - 3 + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, now);
    drag_from_left_edge(&page, &mut context, now - 3);
    leave_chart(&mut context);

    append_at(&mut appender, now, 3);
    page.update(&mut context, LiveDashboard::files_chart_read);
    context.run_until_parked();

    let shown = page.read_with(&context, |page, _| page.shown_second());
    assert_eq!(shown, Some(now - 3));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_picked_while_a_second_is_held_is_laid_against_that_second(cx: &mut TestAppContext) {
    // Goal: a range picked while a second is held shows that second, read from the files, rather
    // than the range ending at the newest second.
    // Method: append run 1's three seconds 800 seconds back, whose middle second reads 61.5
    // degrees and the others 40, and run 2's three seconds ending a second ago at 45. Open Heat
    // and power over the files, hold that middle second, pick the last minute, and read the
    // seconds the temperature chart shows and its highest reading in view.
    let recording = recording_path("files-hold-range-picked");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    let held = clock - 800;
    append_readouts(&opened, held - 1, [(40.0, 0), (61.5, 0), (40.0, 0)]);
    append_run_readouts(&opened, [2; 16], clock - 3, [(45.0, 0); 3]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);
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
            .find(|panel| panel.id == "board-temperature");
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
    // second beside it (GLOSSARY Tick).
    // Method: append run 1's two seconds at 50 and 55 degrees and, after a second with no
    // reading, run 2's two seconds at 60 and 65, ending a second ago. Open Heat and power over the
    // files, hold the second between the runs, and read the second the page shows and its
    // temperature.
    let recording = recording_path("files-hold-gap");
    let opened = Recording::open(&recording).unwrap();
    let clock = now_second();
    append_readouts(&opened, clock - 5, [(50.0, 0), (55.0, 0)]);
    append_run_readouts(&opened, [2; 16], clock - 2, [(60.0, 0), (65.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);

    hold(&page, &mut context, clock - 3);

    let shown = page.read_with(&context, |page, _| {
        let celsius = temperature_shown(page);
        (page.shown_second(), celsius)
    });
    assert_eq!(shown, (Some(clock - 3), None));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_reading_the_files_no_longer_hold_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a hold that names a reading the files no longer hold shows no reading, rather than
    // another run's reading of the same second (GLOSSARY Hold).
    // Method: append run 1's three seconds ending a second ago at 50, 55 and 61.5 degrees, open
    // Heat and power over the files, hold run 9's reading of the middle second, which no file
    // holds, and read its temperature.
    let recording = recording_path("files-hold-unheld-name");
    let clock = now_second();
    append_readouts(
        &Recording::open(&recording).unwrap(),
        clock - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, "power-dashboard", recording, clock);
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

    let celsius = page.read_with(&context, |page, _| temperature_shown(page));
    assert_eq!(celsius, None);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_of_a_minute_file_cut_short_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a minute file cut short, as a disk that lost its tail leaves it, draws as a gap that
    // a hold shows, no reading, rather than a panic or a reading of a second beside it.
    // Method: seal three minutes, each of its own run, cut the middle one's file in half, open
    // Heat and power over the files, hold the middle second of that minute, and read the second
    // the page shows, its temperature and its CPU share.
    let recording = recording_of_three_sealed_minutes("files-hold-cut-short");
    truncated(&minute_file(&recording, [2; 16], MORNING + 60));
    let (page, mut context) =
        window_from_files_on(cx, "power-dashboard", recording, MORNING + 4 * 60);

    hold(&page, &mut context, MORNING + 61);

    let shown = page.read_with(&context, |page, _| {
        let readings = [
            temperature_shown(page),
            graph_reading(page, "board-cpu", "Whole Mac"),
        ];
        (page.shown_second(), readings)
    });
    assert_eq!(shown, (Some(MORNING + 61), [None, None]));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_whose_column_is_damaged_shows_no_reading_of_it(cx: &mut TestAppContext) {
    // Goal: a damaged column of a minute file draws as a gap of what it holds alone, which a hold
    // shows as no reading, rather than a panic or a reading of a second beside it.
    // Method: seal three minutes, each of its own run, flip a byte of the CPU temperature's
    // column in the middle one's file, open Heat and power over the files, hold the middle second
    // of that minute, and read the second the page shows, its temperature and its CPU share,
    // which another column holds.
    let recording = recording_of_three_sealed_minutes("files-hold-column-damaged");
    let temperature = ids::machine(code("cpu_celsius"));
    column_damaged(&minute_file(&recording, [2; 16], MORNING + 60), temperature);
    let (page, mut context) =
        window_from_files_on(cx, "power-dashboard", recording, MORNING + 4 * 60);

    hold(&page, &mut context, MORNING + 61);

    let shown = page.read_with(&context, |page, _| {
        let readings = [
            temperature_shown(page),
            graph_reading(page, "board-cpu", "Whole Mac"),
        ];
        (page.shown_second(), readings)
    });
    assert_eq!(shown, (Some(MORNING + 61), [None, Some(15.0)]));
    close_dashboard_window(&mut context, &page);
}

macro_rules! one_file_hold_cases {
    ($($name:ident: $route:literal, $opened:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: holding a second reads the one file that holds it, since the charts keep the
            // range they drew, so a hold costs one file however long the range. A dashboard
            // that lists the programs of the App that leads opens it once more for them.
            // Method: open page `$route` over five sealed minute files, one reading each, as the
            // newest of them ends, hold the reading of the middle minute, and count the files the
            // page's readers opened for the hold.
            let label = concat!("files-hold-one-file-", $route);
            let recording = recording_each_minute_sealed(label, 5);
            let (page, mut context) =
                window_from_files_on(cx, $route, recording, MORNING + 4 * 60);
            let before = files_read(&page, &context);

            hold(&page, &mut context, MORNING + 2 * 60);

            assert_eq!(files_read(&page, &context) - before, $opened);
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

one_file_hold_cases! {
    a_hold_reads_only_the_file_holding_its_second: "everything", 1;
    a_hold_on_the_apps_dashboard_reads_only_the_file_holding_its_second: "apps-dashboard", 2;
}

#[gpui::test]
fn a_hold_of_a_reading_two_runs_read_reads_only_the_named_run_s_file(cx: &mut TestAppContext) {
    // Goal: a hold names the run that read its reading, so it reads only that run's minute file,
    // even where another run read the same minute (decision.md decision 8; GLOSSARY Hold).
    // Method: append run 1's three seconds from MORNING and run 2's from a second later, seal
    // both runs' minute as the recording process does when it starts four minutes later, open
    // Heat and power over the files then, hold run 1's reading of a second both runs read, and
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
    let (page, mut context) =
        window_from_files_on(cx, "power-dashboard", recording, MORNING + 4 * 60);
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

    let celsius = page.read_with(&context, |page, _| temperature_shown(page));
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

/// The name of run 1's reading of its tick `tick`, a second after `MORNING` for each tick.
fn run_1_read(tick: u64) -> ReadingName {
    ReadingName {
        wall_second: MORNING + tick,
        run: [1; 16],
        part: 0,
        tick,
    }
}

/// The names of the Apps the table of `page` lists, in its order.
fn apps_listed(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> Vec<String> {
    page.read_with(context, |page, _| {
        let table = page.files_board_table().unwrap();
        table.apps.iter().map(|app| app.name.clone()).collect()
    })
}

/// Holds the reading `name` on `page`, as a pick of a line's highest does.
fn hold_name(page: &Entity<LiveDashboard>, context: &mut VisualTestContext, name: ReadingName) {
    page.update(context, |page, cx| {
        page.pin_target(Target::of_name(name), cx);
    });
    context.run_until_parked();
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
fn memory_stack(wired: i64, compressed: i64, app: i64) -> [(&'static str, i64); 5] {
    [
        ("memory_wired_bytes", wired << 30),
        ("memory_compressed_bytes", compressed << 30),
        ("memory_anonymous_bytes", app << 30),
        ("memory_purgeable_bytes", 0),
        ("memory_file_backed_bytes", 0),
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
    let plot = crate::charts::plot_bounds(context.debug_bounds("board-cpu-plot").unwrap());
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

/// Makes the window tall enough that the list draws every chart of a dashboard, so the files read
/// for each of them.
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
    // Method: append three seconds ending a second ago, open Everything over the files, hold
    // the oldest second, hide the window and show it again as macOS does with a tick after
    // each, and ask whether the page awaits a reply.
    let recording = recording_path("files-hold-shown-again");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, now_second());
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
