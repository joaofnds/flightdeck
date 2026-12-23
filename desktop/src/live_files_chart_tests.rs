use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::directory::Directory;
use recording_files::level::Level;
use recording_files::lifecycle::{
    Appender, Build, BuildRequest, Outcome, Recording, Run, Sealer, Shared, no_steps,
};
use recording_files::machine::code;
use recording_files::names::open_name;
use recording_files::period::LeftOut;
use recording_files::read::{FileFacts, NamedLevel};
use recording_files::retention::{ClockReading, RetentionPeriod};
use recording_files::second::{
    DISK_READ_BYTES, MachineValue, PROCESS_READINGS, RESIDENT_BYTES, Second, Series,
};

use super::super::{LiveDashboard, Presence, Row};
use super::app_list_tests::bundle_key;
use super::apps_tests::{STEADY, app_lines, recording_of_apps};
use super::groups_tests::{Readings, recording_of_programs, steady_groups};
use super::hover_tests::hover;
use super::watch::FilesWatch;
use super::watch::tests::{WAIT, signal_channel, signaled_when};
use super::{Chosen, Drawn, DrawnCharts, FilesChart, FilesError, Laid, NEWEST_TRAIL_SECONDS};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::LOADING;
use crate::live_hover::Target;
use crate::live_inventory::logical_cpu_name;
use crate::live_projection::files_projection::tests::{
    BOOT_WALL_SECOND, append_every_reading, append_run, appender_start, cpu_second_at, files_value,
    recording_path, tick_at,
};
use crate::live_projection::{FILES_ROUTES, THERMAL_PRESSURE_ID, empty_panels};
use crate::live_request::AppKey;
use crate::time_range::{HISTORY_SECONDS, Range};

/// 2026-12-01 at 10:00 UTC, the first second of a minute.
pub(super) const MORNING: u64 = 1_796_119_200;
pub(super) const HOUR_SECONDS: u64 = 3600;
const DAY_SECONDS: u64 = 86_400;
pub(super) const SECOND_NS: u64 = 1_000_000_000;

#[test]
fn extended_ranges_fit_the_widest_plot_even_at_partial_edges() {
    // At 8,192 pixels a month of ten-minute summaries exceeds the panel's
    // 4,096 slots. Include the preceding tick and a partial leading span.
    for (duration, expected) in [
        (HOUR_SECONDS, Level::Second),
        (6 * HOUR_SECONDS, Level::TenSeconds),
        (DAY_SECONDS, Level::Minute),
        (7 * DAY_SECONDS, Level::TenMinutes),
        (30 * DAY_SECONDS, Level::Hour),
        (90 * DAY_SECONDS, Level::Hour),
    ] {
        let level = super::chart_level(duration, recording_files::level::PLOT_PIXELS_MAX);
        assert_eq!(level, expected);
        let count = (duration + 1).div_ceil(level.span_seconds()) + 1;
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
        (DAY_SECONDS, Level::Minute),
        (7 * DAY_SECONDS, Level::TenMinutes),
    ] {
        let level = super::board_level(duration, 684);
        assert_eq!(level, expected, "{duration} seconds");
        let drawn = crate::charts::board_span_seconds(duration, 684);
        assert_eq!(drawn % level.span_seconds(), 0, "{duration} seconds");
    }
}

macro_rules! readout_cases {
    ($($name:ident, $route:literal, [$($unread:literal),*];)*) => {$(
        #[test]
        fn $name() {
            // Goal: every summary card of a page the files draw reads its reading from the files'
            // lines, so a key the readouts leave out fails rather than reading Unavailable, and a
            // card the files do not read yet is named.
            // Method: give every line a value of 1, the thermal state Fair and the Apps one
            // watt on a chip with both performance levels. List cards with no reading.
            let facts = FileFacts {
                model: None,
                chip: None,
                architecture: None,
                cpu_cores: None,
                gpu_cores: None,
                memory_bytes: None,
                levels: Some(["Super", "Performance"].map(|name| NamedLevel {
                    name: name.into(),
                    logical_cpus: 1,
                })),
                boot_wall_ns: None,
            };
            let beside = crate::live_projection::BesideLines {
                facts: Some(&facts),
                apps_watts: Some(1.0),
                states: Some(recording_files::read::States {
                    thermal_state: Some(1),
                    ..Default::default()
                }),
            };
            let summary = crate::live_projection::readout_summary_of(&beside, |_| Some(1.0));

            let cards = crate::live_views::summary::cards_of_summary($route, &summary);

            let unread: Vec<_> = cards
                .into_iter()
                .filter(|card| [LOADING, "Unavailable"].contains(&card.reading.as_str()))
                .map(|card| card.label)
                .collect();
            assert_eq!(unread, Vec::<&str>::from([$($unread),*]));
        }
    )*};
}

readout_cases! {
    every_card_of_the_overview_reads_a_line_of_the_files, "overview", [];
    every_card_of_the_cpu_page_reads_a_line_of_the_files, "cpu", [];
    every_card_of_the_memory_page_reads_a_line_of_the_files, "memory", [];
    every_card_of_the_gpu_page_reads_a_line_of_the_files, "gpu", [];
    every_card_of_the_storage_page_reads_a_line_of_the_files, "storage", [];
    every_card_of_the_energy_page_reads_a_line_of_the_files, "energy", [];
    every_card_of_the_network_page_reads_a_line_of_the_files, "network", [];
    every_card_of_the_battery_page_reads_a_line_of_the_files, "battery", [];
}

#[gpui::test]
fn a_shown_overview_draws_its_cpu_chart_from_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the Overview's CPU chart draws the seconds the
    // files hold (TASK-224 AC #2).
    // Method: append three seconds ending a second ago, open Overview over the files, and tick it.
    let recording = recording_ending_now("files-chart-shown");
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let all_cores = page.read_with(cx, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "live-cpu");
        cpu.map(|cpu| cpu.lines[0].values.clone())
    });
    assert_eq!(all_cores, Some(vec![None, Some(15.0), Some(30.0)]));
}

#[gpui::test]
fn a_shown_page_lays_its_time_axis_over_the_range_the_files_draw(cx: &mut TestAppContext) {
    // Goal: the time axis of a page drawn from the files names the seconds its charts show, which
    // end at the files' newest second, though no other reading gave the page a second.
    // Method: append three seconds ending a second ago, open Overview over the files, tick it, and
    // ask the window the page shows.
    let (recording, newest) = recording_ending_now_at("files-chart-time-axis");
    let page = page_from_files(cx, "overview", recording);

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
    // Method: append three seconds ending a second ago, open Overview over the files, tick it, and
    // ask which second it shows.
    let (recording, newest) = recording_ending_now_at("files-chart-shown-second");
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let shown = page.read_with(cx, |page, _| page.shown_second());
    assert_eq!(shown, Some(newest));
}

#[gpui::test]
fn a_page_the_files_draw_reads_live_while_their_newest_second_keeps_up(cx: &mut TestAppContext) {
    // Goal: the status of a page the files draw says it is live while the files' newest second
    // keeps up with the clock (TASK-224.6 scenario 32).
    // Method: append three seconds ending a second ago, open Overview over the files, tick it, and
    // read its status a second after the newest.
    let (recording, newest) = recording_ending_now_at("files-chart-status-live");
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let status = page.read_with(cx, |page, _| page.status_at(wall_second(newest + 1)));
    assert_eq!(status, "Live");
    let age = page.read_with(cx, |page, _| page.latest_age(wall_second(newest + 1)));
    assert_eq!(age, Some(Duration::from_secs(1)));
    let future = page.read_with(cx, |page, _| page.latest_age(wall_second(newest - 1)));
    assert_eq!(future, None);
}

#[gpui::test]
fn a_page_the_files_draw_waits_once_their_newest_second_falls_behind(cx: &mut TestAppContext) {
    // Goal: the status of a page the files draw says it waits once the files' newest second falls
    // more than three seconds behind the clock (TASK-224.6 scenario 33).
    // Method: append three seconds ending a second ago, open Overview over the files, tick it, and
    // read its status ten seconds after the newest.
    let (recording, newest) = recording_ending_now_at("files-chart-status-waiting");
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let status = page.read_with(cx, |page, _| page.status_at(wall_second(newest + 10)));
    assert_eq!(status, "Waiting");
    let later = page.read_with(cx, |page, _| {
        page.source_status_at(wall_second(newest + 11))
    });
    assert_eq!(later, ("Waiting".into(), Some("11 s ago".into())));
}

#[gpui::test]
fn a_page_the_files_draw_lights_its_source_dot_while_it_follows_their_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: the dot beside the source pill of a page the files draw is green while the page
    // follows the files' newest second, as it is on a page its reader draws (TASK-224.8 spec
    // review note 9).
    // Method: append three seconds ending a second ago, open Overview over the files, tick it, and
    // read the dot's colour a second after the newest.
    let (recording, _) = recording_ending_now_at("files-chart-dot-follows");
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let dot = page.read_with(cx, |page, _| page.source_pill_dot());
    assert_eq!(dot, crate::charts::GREEN);
}

#[gpui::test]
fn a_page_over_files_holding_no_second_dims_its_source_dot(cx: &mut TestAppContext) {
    // Goal: the dot beside the source pill of a page the files draw stays muted while the files
    // hold no second for it to follow (TASK-224.8 spec review note 9).
    // Method: open Overview over a recording holding no second, tick it, and read the dot's
    // colour.
    let recording = recording_path("files-chart-dot-empty");
    let page = page_from_files_on(cx, "overview", recording, MORNING);

    tick_and_read(cx, &page);

    let dot = page.read_with(cx, |page, _| page.source_pill_dot());
    assert_eq!(dot, crate::charts::MUTED);
}

macro_rules! shown_page_cases {
    ($($name:ident, $route:literal, $by_app:expr;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: in a window given `--files`, every chart of a page the files draw draws
            // the readings of the files (TASK-224 AC #2).
            // Method: append three seconds ending a second ago, each holding every reading a page
            // draws, open the page over the files, tick it, and ask which charts hold a reading.
            let recording = recording_of_every_reading(concat!("files-chart-every-", $route));
            let page = page_from_files(cx, $route, recording);

            tick_and_read(cx, &page);

            assert_eq!(drawn_charts(cx, &page), charts_with_readings($route, &$by_app));
        }
    )*};
}

shown_page_cases! {
    a_shown_overview_draws_each_of_its_charts_from_the_files, "overview", OVERVIEW_BY_APP;
    a_shown_cpu_page_draws_each_of_its_charts_from_the_files, "cpu", ["live-cpu-apps"];
    a_shown_memory_page_draws_each_of_its_charts_from_the_files, "memory",
        ["live-memory-app-resident"];
    a_shown_gpu_page_draws_each_of_its_charts_from_the_files, "gpu", [];
    a_shown_storage_page_draws_each_of_its_charts_from_the_files, "storage", ["live-disk-apps"];
    a_shown_energy_page_draws_each_of_its_charts_from_the_files, "energy", ["live-power-apps"];
    a_shown_network_page_draws_each_of_its_charts_from_the_files, "network", [];
    a_shown_battery_page_draws_each_of_its_charts_from_the_files, "battery", [];
}

/// The Overview's charts by App, which follow its other charts.
const OVERVIEW_BY_APP: [&str; 4] = [
    "live-cpu-apps",
    "live-memory-app-resident",
    "live-disk-apps",
    "live-power-apps",
];

#[gpui::test]
fn overview_keeps_its_status_without_guessing_the_hardware_before_a_reading(
    cx: &mut TestAppContext,
) {
    // Goal: Overview shows its status while waiting for the first reading and its model.
    // Method: open Overview over a recording that holds no second, tick it and read its rows,
    // then move it to the CPU page and read them again.
    let recording = recording_path("files-chart-artwork");
    Recording::open(&recording).unwrap();
    let page = page_from_files(cx, "overview", recording);
    tick_and_read(cx, &page);
    let has = |page: &LiveDashboard, wanted: fn(&Row) -> bool| page.rows.iter().any(wanted);
    let overview = page.read_with(cx, |page, _| {
        let hardware = has(page, |row| matches!(row, Row::Hardware));
        (
            hardware,
            has(page, |row| matches!(row, Row::OverviewStatus)),
        )
    });

    page.update(cx, |page, cx| page.navigate("cpu", cx));

    let cpu = page.read_with(cx, |page, _| has(page, |row| matches!(row, Row::Hardware)));
    assert_eq!((overview, cpu), ((false, true), false));
}

#[gpui::test]
fn a_window_opened_to_show_the_hardware_scrolls_to_it(cx: &mut TestAppContext) {
    // Goal: a launch given `--hardware` opens Overview scrolled to the hardware figure, now that
    // the files draw the page and no reply of a reader arrives to scroll it there.
    // Method: open Overview over the files of a morning run as such a launch opens it, draw it,
    // and read whether the list left its top and the hardware figure's row lies inside the
    // list's viewport.
    let recording = recording_path("files-chart-reveal-hardware");
    append_every_reading(&Recording::open(&recording).unwrap(), [1; 16], MORNING);
    let (page, mut context) =
        window_from_files_after(cx, "overview", recording, MORNING + 3, |page| {
            page.reveal_hardware = true;
        });
    context.run_until_parked();

    let (scrolled, shown) = page.read_with(&context, |page, _| {
        let hardware = page
            .rows
            .iter()
            .position(|row| matches!(row, Row::Hardware));
        let bounds = hardware.and_then(|row| page.list.bounds_for_item(row));
        let viewport = page.list.viewport_bounds();
        let shown = bounds.is_some_and(|bounds| {
            bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()
        });
        (page.list.logical_scroll_top().item_ix > 0, shown)
    });
    assert_eq!((scrolled, shown), (true, true));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn overview_keeps_a_missing_fan_in_a_range_of_spans(cx: &mut TestAppContext) {
    // Goal: a channel measured earlier in the range still has a row when the latest tick lacks it.
    // Method: draw six hours with channel 3 present in the first tick alone.
    let path = recording_path("files-chart-span-fans");
    let opened = Recording::open(&path).unwrap();
    let mut appender = appender_start(&opened, [1; 16]);
    let mut second = Second::new();
    for tick in 0..3 {
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(files_value("fan_rpm", 0, 0.0));
        if tick == 0 {
            second.machine.push(files_value("fan_rpm", 3, 3400.0));
        }
        let outcome = appender.append(&second, |_| unreachable!("no processes"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let page = page_from_files_on(cx, "overview", path, MORNING + 3);
    page.update(cx, |page, cx| page.set_range(Range::minutes(360), cx));

    tick_and_read(cx, &page);

    let fans = page.read_with(cx, |page, _| page.energy_cooling_quantities());
    assert_eq!(fans.len(), 4);
    assert_eq!(fans[0].2, "0 rpm");
    assert_eq!(fans[3].2, "Unavailable");
}

#[gpui::test]
fn no_fan_speeds_leave_the_channel_count_unknown(cx: &mut TestAppContext) {
    // Goal: a recording with no fan samples cannot tell us how many fans there are.
    // Method: read the Energy page of a CPU-only recording and inspect its cooling card.
    let (path, _) = recording_of_a_morning_run("files-chart-no-fans");
    let page = page_from_files(cx, "energy", path);

    tick_and_read(cx, &page);

    let fans = page.read_with(cx, |page, _| page.energy_cooling_quantities());
    assert_eq!(fans, [("fans", "Fans", "Unavailable".into())]);
}

#[gpui::test]
fn a_shown_overview_s_cooling_card_reads_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: Overview's "Cooling and battery" card reads the newest second the files hold, as its
    // charts do.
    // Method: append three seconds ending a second ago with four fans, including one stopped fan.
    // Open Overview over the files, tick it, and read the card.
    let path = recording_path("files-chart-cooling");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    let first = now_second() - 3;
    for tick in 0..3 {
        let step = tick.to_f64().unwrap();
        cpu_second_at(&mut second, first + tick, tick);
        second.machine.extend([
            files_value("soc_celsius", 0, 40.0 + step),
            files_value("fan_rpm", 0, 1_000.0 + step * 100.0),
            files_value("fan_rpm", 1, 2_000.0 + step * 100.0),
            files_value("fan_rpm", 2, 0.0),
            files_value("fan_rpm", 3, 3_400.0),
            files_value("battery_charge_current", 0, 50.0 + step * 10.0),
            files_value("battery_charge_maximum", 0, 100.0),
        ]);
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let page = page_from_files(cx, "overview", path);

    tick_and_read(cx, &page);

    let card = page.read_with(cx, |page, _| page.overview_cooling_quantities());
    assert_eq!(
        card,
        [
            ("soc", "SoC temperature", "42.0 °C".into()),
            ("fan0", "Fan channel 0", "1,200 rpm".into()),
            ("fan1", "Fan channel 1", "2,200 rpm".into()),
            ("fan2", "Fan channel 2", "0 rpm".into()),
            ("fan3", "Fan channel 3", "3,400 rpm".into()),
            ("charge", "Battery charge", "70.0%".into()),
        ]
    );
}

#[gpui::test]
fn a_shown_overview_s_utilization_panel_reads_the_newest_second_of_the_files(
    cx: &mut TestAppContext,
) {
    // Goal: Overview's utilization panel reads the newest second the files hold, as its charts
    // do.
    // Method: append three seconds ending a second ago whose memory pressure and swap in use
    // change each second, open Overview over the files, tick it, and read the panel's pressure
    // and its swap share.
    let recording = recording_path("files-chart-utilization");
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 3,
        [0, 1, 2].map(|step| {
            [
                ("memory_pressure", step),
                ("swap_total_bytes", 1 << 30),
                ("swap_used_bytes", (1 << 28) * (step + 1)),
            ]
        }),
    );
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let panel = page.read_with(cx, |page, _| {
        let readings = page.overview_utilization();
        let swap = readings
            .utilizations
            .iter()
            .find(|share| share.name == "Swap");
        (readings.pressure, swap.and_then(|swap| swap.percent))
    });
    assert_eq!(panel, ("Critical", Some(75.0)));
}

#[gpui::test]
fn a_shown_overview_s_cards_read_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the Overview's summary cards read the newest second
    // the files hold, as its charts do (TASK-224 AC #2).
    // Method: append three seconds ending a second ago, whose CPU temperature and memory pressure
    // change each second, open Overview over the files, tick it, and read the cards of the CPU and
    // of the memory pressure.
    let recording = recording_path("files-chart-cards");
    let first = now_second() - 3;
    append_readouts(
        &Recording::open(&recording).unwrap(),
        first,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let cards = page.read_with(cx, |page, _| {
        let cards = page.summary_cards();
        let shown = |label: &str| {
            let card = cards.iter().find(|card| card.label == label);
            card.map(|card| (card.reading.clone(), card.note.clone()))
        };
        [shown("CPU"), shown("Memory pressure")]
    });
    assert_eq!(
        cards,
        [
            Some(("61.5 °C".into(), "Utilization 30%".into())),
            Some(("Critical".into(), "macOS verdict".into())),
        ]
    );
}

#[gpui::test]
fn a_page_moved_to_from_overview_draws_its_own_charts_from_the_files(cx: &mut TestAppContext) {
    // Goal: the charts the files drew for one page never show on another, and the page moved to
    // draws its own from the files at once, without waiting for the files to change.
    // Method: append three seconds ending a second ago, open Overview over the files, give it a
    // wake and tick it, which begins a watch that follows the files, then move to the CPU page
    // and tick it again.
    let recording = recording_of_every_reading("files-chart-moved");
    let page = page_from_files(cx, "overview", recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    assert!(watching(cx, &page));

    page.update(cx, |page, _| page.switch_route("cpu"));
    tick_and_read(cx, &page);

    assert_eq!(
        drawn_charts(cx, &page),
        charts_with_readings("cpu", &["live-cpu-apps"])
    );
}

#[gpui::test]
fn the_files_charts_take_the_place_of_the_charts_the_page_drew(cx: &mut TestAppContext) {
    // Goal: where the recording `--recording` names gave the page its own charts, the files'
    // charts take the place of its own, in the same places, and its charts by App follow them.
    // Method: append three seconds ending a second ago, open Overview over the files with the
    // charts a reading of the Overview draws, empty, and read the files. The page's own tick
    // would read the recording `--recording` names, which holds nothing here, and clear them.
    let recording = recording_ending_now("files-chart-in-place");
    let page = page_from_files(cx, "overview", recording);
    let drawn = empty_panels("overview").unwrap();
    page.update(cx, |page, _| page.panels = drawn.clone());

    page.update(cx, LiveDashboard::files_chart_tick);
    cx.run_until_parked();

    let shown = page.read_with(cx, |page, _| {
        let ids: Vec<_> = page.panels.iter().map(|panel| panel.id.clone()).collect();
        (ids, page.panels[0].lines[0].values.clone())
    });
    let mut ids: Vec<_> = drawn.iter().map(|panel| panel.id.clone()).collect();
    ids.extend(OVERVIEW_BY_APP.map(String::from));
    assert_eq!(shown, (ids, vec![None, Some(15.0), Some(30.0)]));
}

#[gpui::test]
fn the_files_chart_shows_the_range_the_page_picked(cx: &mut TestAppContext) {
    // Goal: the files' chart shows the range the user picked, laid against the files' newest
    // second, as the page's own charts are laid against theirs.
    // Method: append three seconds ending a second ago, open Overview over the files, pick the
    // last minute, and tick it.
    let (recording, newest) = recording_ending_now_at("files-chart-range");
    let page = page_from_files(cx, "overview", recording);
    page.update(cx, |page, cx| page.set_range(Range::minutes(1), cx));

    tick_and_read(cx, &page);

    let window = page.read_with(cx, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "live-cpu");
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
    let (page, mut context) = window_from_files_on(cx, "overview", path, clock);

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(69), cx);
    });
    context.run_until_parked();

    let span = page.read_with(&context, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "live-cpu");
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
    let (page, mut context) = window_from_files_on(cx, "cpu", path, clock);
    let readings = usize::try_from(2 * OVERLAP_SECONDS).unwrap();
    assert!(readings > crate::data::LIVE_SAMPLE_LIMIT);

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    context.run_until_parked();

    let drawn = page.read_with(&context, |page, _| {
        let chart = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-load-average");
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
    let history = page.read_with(&context, |page, _| {
        page.cpu_history_drawn()
            .map(|history| history.observation_count())
    });
    assert_eq!(history, Some(readings));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[test]
fn an_hour_of_core_history_still_covers_every_second_after_repeated_clock_changes() {
    // Four passes through the same 35 minutes exceed the heatmap's tick limit.
    let path = recording_path("cores-repeated-hour");
    let recording = Recording::open(&path).unwrap();
    for run in 3..=6 {
        append_load_averages(&recording, [run; 16], MORNING);
    }
    drop(recording);
    seal_minutes(&path, 35);
    let mut chart = FilesChart::new(path);
    chart
        .read(
            "cpu",
            Laid::Held(TimeWindow {
                first: MORNING,
                span: HOUR_SECONDS,
            }),
            wall_second(MORNING + HOUR_SECONDS),
            &app_chosen(None),
        )
        .unwrap();

    let history = chart.cores.heatmap.as_ref().unwrap();
    let values = history.cpus()[0].busy_percent();
    assert_eq!(values.len(), usize::try_from(OVERLAP_SECONDS).unwrap());
    assert_eq!(values[0], None);
    assert!(values[1..].iter().all(|&value| value == Some(25.0)));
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
fn the_default_recording_offers_quick_ranges_through_a_day(cx: &mut TestAppContext) {
    // Open the ordinary picker over files kept for one day and check both boundaries.
    let (recording, newest) = recording_ending_now_at("files-chart-offered-ranges");
    let (page, mut context) = window_from_files_on(cx, "overview", recording, newest + 1);

    crate::live_dashboard::input_tests::menu_control_bounds(&mut context, "time-range-5m");

    let offered = [
        "time-range-1m",
        "time-range-5m",
        "time-range-10m",
        "time-range-15m",
        "time-range-30m",
        "time-range-60m",
        "time-range-360m",
        "time-range-1440m",
        "time-range-10080m",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(
        offered,
        [true, true, true, true, true, true, true, true, false]
    );
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_of_spans_shows_the_newest_second_the_files_hold(cx: &mut TestAppContext) {
    // Goal: where the charts read spans, the page shows and follows the newest second the files
    // hold, not the end of the span that holds it, which lies ahead of the clock until the span
    // ends, so the page neither reads "Clock changed" nor shows a second still to come.
    // Method: append three seconds at the start of a minute, open Overview over the files with
    // the clock a second past them, pick an hour in a window 450 points wide, which draws a point
    // for each ten seconds, and read the second the page shows and its status.
    let (recording, newest) = recording_of_a_morning_run("files-chart-span-newest");
    let (page, mut context) = window_from_files(cx, recording, newest + NEWEST_TRAIL_SECONDS);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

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
    // with the clock a second past them, pick an hour in a window 450 points wide, which draws a
    // point for each ten seconds, rest the pointer on the CPU chart at the oldest of the three,
    // and read the second the page shows and its status.
    let (recording, newest) = recording_of_a_morning_run("files-chart-span-hover");
    let clock = newest + NEWEST_TRAIL_SECONDS;
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, clock);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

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
    // Method: record a second at the start of each of three minutes and seal them, open Overview
    // over the files, pick an hour in a window 450 points wide, which draws a point for each ten
    // seconds, pause, and read the second the page holds.
    let recording = recording_each_minute_sealed("files-chart-span-sealed-pause", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files(cx, recording, newest + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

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
    // App read spans holds the newest second the files hold, as the Overview does, though the
    // minute file keeps the Apps of every span of its minute.
    // Method: record a second at the start of each of three minutes and seal them, open the
    // Memory page over the files, pick an hour in a window 450 points wide, which draws a point
    // for each ten seconds, pause, and read the second the page holds.
    let recording = recording_each_minute_sealed("files-chart-span-sealed-apps-pause", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files_on(cx, "memory", recording, newest + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);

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
    // page over the files, pick an hour in a window 450 points wide, which draws a point for each
    // ten seconds, rest the pointer on the CPU chart at the oldest second, pause, and read the
    // second the page holds.
    let recording = recording_each_minute_sealed("files-chart-span-sealed-hover-pause", 3);
    let newest = MORNING + 2 * 60;
    let (page, mut context) = window_from_files_on(cx, "cpu", recording, newest + 60);
    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(60), cx);
    });
    narrowed_to_spans(&page, &mut context, 450.0);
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
    // Method: open Overview over files of a recording that does not exist, and tick it.
    let page = page_from_files(cx, "overview", recording_path("files-chart-missing"));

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
    // Method: open Overview over files that do not exist yet, and tick it. Then make the
    // recording with a run of three seconds, and tick it again.
    let path = recording_path("files-chart-error-goes");
    let page = page_from_files(cx, "overview", path.clone());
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
    // Method: append three seconds ending a second ago, open Overview over the files, report it
    // hidden as macOS does and tick it, then open the CPU page and tick it.
    let recording = recording_ending_now("files-chart-hidden-opens-a-page");
    let page = page_from_files(cx, "overview", recording);
    page.update(cx, |page, cx| page.observe_visibility_callback(false, cx));
    tick_and_read(cx, &page);

    page.update(cx, |page, cx| page.navigate("cpu", cx));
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
    // Method: draw the Overview of a run of two seconds in a window, report it hidden as macOS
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
    // Method: draw the Overview of a run of two seconds in a window, open Settings, report the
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
    // Method: draw the Overview of a run of two seconds in a window, keep what the window keeps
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
    // Method: draw the Overview of three sealed minutes in a window, keep what the window keeps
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
    // Method: append a second, open Overview over the files, give it a wake, and tick it. Then
    // append the next second, and wait for the wake.
    let path = recording_path("files-chart-watch");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let now_second = now_second();
    append_at(&mut appender, now_second - 2, 0);
    let page = page_from_files(cx, "overview", path);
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
        "overview",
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
    // Method: append three seconds ending a second ago, open Overview over the files, give it a
    // wake, and tick it, which begins the watch and reads the files. Then tick it again.
    let recording = recording_ending_now("files-chart-watched-tick");
    let page = page_from_files(cx, "overview", recording);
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
    // Goal: a plot measured at a width the charts were not read for has them read at the next
    // tick, since a watch's wake waits for the files to change.
    // Method: append three seconds ending a second ago, open Overview over the files, give it a
    // wake, and tick it, which begins the watch and reads the files. Then measure the plot at
    // another width and tick it again.
    let recording = recording_ending_now("files-chart-watched-width");
    let page = page_from_files(cx, "overview", recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));
    tick_and_read(cx, &page);
    let read = files_read(cx, &page);
    page.update(cx, |page, _| {
        page.files_chart.as_mut().unwrap().window.plot_pixels = 100;
    });

    tick_and_read(cx, &page);

    assert!(files_read(cx, &page) > read);
}

#[gpui::test]
fn a_second_the_watch_saw_appended_is_timed_to_the_frame_that_drew_it(cx: &mut TestAppContext) {
    // Goal: a timed run reports, for each second the chart drew, how long after its tick it was
    // appended and how long after the append a frame drew it (TASK-224 AC #3).
    // Method: append a second, open Overview over the files, give it a wake, and tick it. Then
    // append the next second, wait for the wake, run it as the app does, and draw a frame 7 ms
    // after the watch saw the append.
    let path = recording_path("files-chart-timed");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let now_second = now_second();
    append_at(&mut appender, now_second - 2, 0);
    let page = page_from_files(cx, "overview", path);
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
        "overview",
        Laid::Newest(Range::History),
        wall_second(MORNING + 3),
        &app_chosen(None),
    );
    assert_eq!(first_read, Ok(true));
    assert!(chart.drawn.take().is_some());

    let changed = chart.read(
        "overview",
        Laid::Newest(Range::Last(2)),
        wall_second(MORNING + 3),
        &app_chosen(None),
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
    assert_eq!(
        chart.read("overview", laid(), now, &app_chosen(None)),
        Ok(true)
    );
    assert!(chart.drawn.take().is_some());
    let hovered = Chosen {
        second: Some(MORNING),
        ..app_chosen(None)
    };
    assert_eq!(chart.read("overview", laid(), now, &hovered), Ok(true));

    let followed = chart.read("overview", laid(), now, &app_chosen(None));

    assert_eq!(followed, Ok(true));
    assert!(chart.drawn.is_none());
}

#[gpui::test]
fn a_window_macos_hides_lets_go_of_its_watch(cx: &mut TestAppContext) {
    // Goal: a hidden window keeps no watch on the files, so their appends do not wake it.
    // Method: open Overview over the files, give it a wake, and tick it. Then hide it, and tick
    // it again.
    let recording = recording_ending_now("files-chart-watch-hidden");
    let page = page_from_files(cx, "overview", recording);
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
    // Method: open Overview over the files, give it a wake, and tick it. Then hide it, and run
    // the wake as the app does.
    let recording = recording_ending_now("files-chart-wake-hidden");
    let page = page_from_files(cx, "overview", recording);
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
    // Method: open Overview over the files, give it a wake, and tick it. Then report the window
    // hidden as macOS does, and run the wake as the app does before the next tick.
    let recording = recording_ending_now("files-chart-wake-hiding");
    let page = page_from_files(cx, "overview", recording);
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
    // Method: open Overview over files that do not exist yet, give it a wake, and tick it, which
    // shows the read's error alone. Then make the recording, and tick it again.
    let path = recording_path("files-chart-watch-later");
    let page = page_from_files(cx, "overview", path.clone());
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
    // append, which never comes once the recording stopped (TASK-224.7 scenario 11).
    // Method: open Overview over a stopped recording, give it a wake, and tick it, which watches
    // and reads the files. Then let the page enter the recording's directory but not list it, and
    // run a wake, whose read fails. Then let the page list it again, and tick it with the files
    // unchanged.
    let recording = recording_ending_now("files-chart-read-again");
    let page = page_from_files(cx, "overview", recording.clone());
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

    tick_and_read(cx, &page);

    assert_eq!(files_error(cx, &page), None);
}

#[gpui::test]
fn a_watch_that_stops_shows_why(cx: &mut TestAppContext) {
    // Goal: a page whose watch on the files stopped says why, rather than drawing a chart that
    // has quietly stopped following the appends.
    // Method: open Overview over the files, give it a wake, and tick it. Then remove the
    // recording and wait for the watch to stop. Removing the first file can wake the
    // page before the directory is gone. Restore the recording so the read can succeed.
    let path = recording_path("files-chart-watch-gone");
    let recording = Recording::open(&path).unwrap();
    let page = page_from_files(cx, "overview", path.clone());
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

#[gpui::test]
fn a_watch_that_cannot_begin_leaves_the_files_drawn(cx: &mut TestAppContext) {
    // Goal: a page whose watch on the files cannot begin still draws what the files hold, and
    // says why it may not be current, rather than draw nothing at every tick.
    // Method: append three seconds ending a second ago, and add sixteen open files not yet
    // begun, more than a watch follows and no more than a read reads. Open Overview over the
    // files, give it a wake, and tick it.
    let recording = recording_ending_now("files-chart-watch-refused");
    for run in 2..18 {
        let unbegun = open_name(now_second() / 60, [run; 16], 0);
        std::fs::File::create(recording.join("open").join(unbegun.as_str())).unwrap();
    }
    let page = page_from_files(cx, "overview", recording);
    let (signal, _signaled) = signal_channel();
    page.update(cx, |page, _| page.files_chart_wake_with(signal));

    tick_and_read(cx, &page);

    let all_cores = page.read_with(cx, |page, _| {
        let cpu = page.panels.iter().find(|panel| panel.id == "live-cpu");
        cpu.map(|cpu| cpu.lines[0].values.clone())
    });
    assert_eq!(all_cores, Some(vec![None, Some(15.0), Some(30.0)]));
    assert_eq!(
        files_error(cx, &page),
        Some(FilesError::Watch(io::ErrorKind::Other))
    );
}

#[test]
fn a_readout_of_a_point_that_spans_an_hour_reads_its_newest_minute() {
    // Goal: the readouts of a range whose newest point spans an hour read the newest minute of
    // it rather than every minute the hour holds, since the newest second lies in that minute.
    // Method: read a recording of a reading at the start of each of 30 minutes over an hour on
    // a plot one pixel wide, which draws the hour as one point, as the newest of them ends, and
    // count the files the readouts opened.
    let path = recording_each_minute("files-chart-hour-readouts", 30);
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 1;

    let read = chart.read(
        "overview",
        Laid::Newest(Range::minutes(60)),
        wall_second(MORNING + 29 * 60),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.seconds_reader.files_read(), 1);
    assert_eq!(chart.newest_wall_ns, Some((MORNING + 29 * 60) * SECOND_NS));
}

#[test]
fn a_readout_whose_newest_minute_is_empty_reads_the_whole_span() {
    // Goal: the readouts of a point that spans an hour find its newest reading where the newest
    // minute up to now holds none, as when the run stopped.
    // Method: read a recording of a reading at the start of each of 30 minutes over an hour on a
    // plot one pixel wide, which draws the hour as one point, 20 minutes after the newest of them.
    let path = recording_each_minute("files-chart-hour-readouts-stopped", 30);
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 1;

    let read = chart.read(
        "overview",
        Laid::Newest(Range::minutes(60)),
        wall_second(MORNING + 49 * 60),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.newest_wall_ns, Some((MORNING + 29 * 60) * SECOND_NS));
}

#[test]
fn a_hovered_read_of_spans_on_the_cpu_page_finds_the_newest_reading_in_the_newest_minute() {
    // Goal: under a hover, the CPU page finds the newest reading of a range of spans in the
    // newest minute alone. The readouts and bars then read the hovered second.
    // Method: read a recording of a reading at the start of each of 20 minutes on the CPU page
    // over an hour on a plot 100 pixels wide, which reads ten-second spans, with its oldest
    // second hovered, and count the files the readouts opened, one for the newest minute and one
    // for the hovered second.
    let path = recording_each_minute("files-chart-hover-newest-minute", 20);
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 100;
    let hovered = Chosen {
        second: Some(MORNING),
        ..app_chosen(None)
    };

    let read = chart.read(
        "cpu",
        Laid::Newest(Range::minutes(60)),
        wall_second(MORNING + 19 * 60),
        &hovered,
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.seconds_reader.files_read(), 2);
    assert_eq!(chart.newest_wall_ns, Some((MORNING + 19 * 60) * SECOND_NS));
}

#[gpui::test]
fn every_page_the_files_draw_but_everything_and_the_computer_s_lays_out_a_row_of_cards(
    cx: &mut TestAppContext,
) {
    // Goal: a page the files draw lays out its summary cards in a row of their own. The Computer
    // page, which tells of the Mac's parts, and Everything, whose modules carry their own
    // readings, have no cards and lay out none.
    // Method: open each page of `FILES_ROUTES` over a recording holding no second, tick it, and
    // say whether its rows hold the cards.
    let recording = recording_path("files-chart-summary-rows");
    Recording::open(&recording).unwrap();

    let laid: Vec<_> = FILES_ROUTES
        .into_iter()
        .map(|route| {
            let page = page_from_files(cx, route, recording.clone());
            tick_and_read(cx, &page);
            let rows = page.read_with(cx, |page, _| page.reading_rows());
            (route, rows.iter().any(|row| matches!(row, Row::Summary)))
        })
        .collect();

    let cards: Vec<_> = FILES_ROUTES
        .map(|route| (route, !matches!(route, "everything" | "computer")))
        .into();
    assert_eq!(laid, cards);
}

#[test]
fn every_page_the_files_draw_opens_each_file_once_for_its_charts() {
    // Goal: at a range whose charts read seconds, every reading a page shows of the files, its
    // charts, its summary cards, and on the CPU page its heatmap and bars, comes of one read, so
    // a file opens once however many of them show it (TASK-224 AC #5). Where the charts read
    // spans, the readouts read the newest minute apart from them. The Apps page's list ranks
    // every App at the displayed second apart from its charts, which read the chosen App alone.
    // Method: read each page of `FILES_ROUTES` over the last 15 minutes of a recording of five
    // minutes, one file each, as the newest of them ends, with an App chosen, as the Apps page
    // reads once it keeps the App it drew, and count the files the charts' readers and the
    // seconds' reader opened. The Apps list needs only the file of the displayed second.
    let path = recording_each_minute("files-chart-each-file-once", 5);
    let steady = bundle_key(STEADY);

    let read: Vec<_> = FILES_ROUTES
        .into_iter()
        .map(|route| {
            let mut chart = FilesChart::new(path.clone());
            let read = chart.read(
                route,
                Laid::Newest(Range::History),
                wall_second(MORNING + 4 * 60),
                &app_chosen(Some(&steady)),
            );
            let charts = chart.reader.files_read() + chart.cores.files_read();
            (route, read, charts, chart.seconds_reader.files_read())
        })
        .collect();

    let once: Vec<_> = FILES_ROUTES
        .map(|route| (route, Ok(true), 5, u64::from(route == "apps")))
        .into();
    assert_eq!(read, once);
}

#[test]
fn a_cpu_page_whose_recording_holds_no_reading_lets_go_of_its_heatmap_and_bars() {
    // Goal: the CPU page's heatmap and bars show only readings the recording holds, so once a
    // new recording replaces the one they were drawn from, they draw nothing rather than the
    // old recording's newest second.
    // Method: read the CPU page of a recording of five minutes, replace the recording with an
    // empty one, and read the page again.
    let path = recording_each_minute("files-chart-cpu-emptied", 5);
    let mut chart = FilesChart::new(path.clone());
    let now = wall_second(MORNING + 4 * 60);
    let first = chart.read("cpu", Laid::Newest(Range::History), now, &app_chosen(None));
    let drawn = |chart: &FilesChart| {
        (
            chart.cores.heatmap.is_some(),
            chart.cores.activity.is_some(),
        )
    };
    let before = drawn(&chart);
    std::fs::remove_dir_all(&path).unwrap();
    Recording::open(&path).unwrap();

    let read = chart.read("cpu", Laid::Newest(Range::History), now, &app_chosen(None));

    assert_eq!((first, before), (Ok(true), (true, true)));
    assert_eq!((read, drawn(&chart)), (Ok(true), (false, false)));
}

#[test]
fn an_hour_of_core_history_keeps_the_oldest_interval_when_live_trails_the_clock() {
    // The last tick arrived a second behind the clock. The first interval
    // still needs its predecessor just outside the hour.
    let mut chart = hour_of_cores("cores-live-hour", 568, MORNING);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::minutes(60)),
            wall_second(MORNING + HOUR_SECONDS),
            &app_chosen(None),
        )
        .unwrap();

    assert_hour_of_cores(&chart);
}

#[test]
fn a_live_summary_plot_keeps_the_whole_hour_of_core_history() {
    // The newest tick starts a ten-second span. Its nine future seconds
    // must not push the first nine seconds of the heatmap off the page.
    let mut chart = hour_of_cores("cores-live-summary", 100, MORNING + 1);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::minutes(60)),
            wall_second(MORNING + HOUR_SECONDS),
            &app_chosen(None),
        )
        .unwrap();

    assert_hour_of_cores(&chart);
}

#[test]
fn a_hold_on_a_summary_plot_keeps_the_whole_hour_of_core_history() {
    // Hold an early reading while the line charts use ten-second summaries.
    let mut chart = hour_of_cores("cores-held-hour", 100, MORNING);
    let chosen = Chosen {
        second: Some(MORNING + 1),
        ..app_chosen(None)
    };

    chart
        .read(
            "cpu",
            Laid::Held(TimeWindow {
                first: MORNING,
                span: HOUR_SECONDS,
            }),
            wall_second(MORNING + HOUR_SECONDS),
            &chosen,
        )
        .unwrap();

    assert_hour_of_cores(&chart);
}

#[test]
fn the_held_bars_and_the_hour_of_core_history_can_need_different_cpu_counts() {
    // An older run has more cores than the one in the last hour.
    let path = recording_path("cores-two-counts");
    let recording = Recording::open(&path).unwrap();
    append_cores(&recording, 1, MORNING, 48, 25);
    append_cores(&recording, 2, MORNING + HOUR_SECONDS, 40, 25);

    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 100;
    let chosen = Chosen {
        second: Some(MORNING + 1),
        ..app_chosen(None)
    };
    chart
        .read(
            "cpu",
            Laid::Held(TimeWindow {
                first: MORNING,
                span: 69 * 60,
            }),
            wall_second(MORNING + 69 * 60),
            &chosen,
        )
        .unwrap();

    assert_eq!(chart.cores.activity.as_ref().unwrap().cpus.len(), 48);
    let history = chart.cores.heatmap.as_ref().unwrap();
    assert_eq!(history.cpus().len(), 40);
    assert_eq!(history.cpus()[39].busy_percent(), [None, Some(25.0)]);
}

#[test]
fn an_overlapping_run_only_covers_the_cores_it_read() {
    // At a repeated wall time the second run read only CPU 0.
    let path = recording_path("cores-overlapping-counts");
    let recording = Recording::open(&path).unwrap();
    append_cores(&recording, 1, MORNING, 2, 25);
    append_cores(&recording, 2, MORNING, 1, 50);

    let mut chart = FilesChart::new(path);
    chart
        .read(
            "cpu",
            Laid::Held(TimeWindow {
                first: MORNING,
                span: HOUR_SECONDS,
            }),
            wall_second(MORNING + HOUR_SECONDS),
            &app_chosen(None),
        )
        .unwrap();

    let history = chart.cores.heatmap.as_ref().unwrap();
    let at = |row| {
        history
            .inspect(row, 0.0)
            .and_then(|cell| history.value(cell))
    };
    assert_eq!(at(0), Some(50.0));
    assert_eq!(at(1), Some(25.0));
}

fn append_cores(recording: &Recording, run: u8, first: u64, cpus: u32, busy: u64) {
    let mut appender = appender_start(recording, [run; 16]);
    let mut second = Second::new();
    for tick in 0..2 {
        tick_at(&mut second, first + tick, tick);
        for cpu in 0..cpus {
            push_cpu_ticks(&mut second, cpu, busy);
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

fn hour_of_cores(label: &str, pixels: u32, first: u64) -> FilesChart {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let end = first + HOUR_SECONDS;
    let mut second = Second::new();
    for (time, tick) in [
        (first - 1, 0),
        (first, 1),
        (first + 1, 2),
        (end - 2, 3),
        (end - 1, 4),
    ] {
        cpu_second_at(&mut second, time, tick);
        second.tick.wall_ns += SECOND_NS / 2;
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();

    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = pixels;
    chart
}

fn assert_hour_of_cores(chart: &FilesChart) {
    let history = chart.cores.heatmap.as_ref().unwrap();
    let rows = history.cpus();

    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].busy_percent(),
        [Some(10.0), Some(20.0), None, Some(40.0)]
    );
    assert_eq!(
        rows[1].busy_percent(),
        [Some(20.0), Some(40.0), None, Some(80.0)]
    );
    let at = |row, fraction| {
        history
            .inspect(row, fraction)
            .and_then(|cell| history.value(cell))
    };
    assert_eq!(at(0, 0.0), Some(10.0));
    assert_eq!(history.inspect(0, 0.5), None);
    assert_eq!(at(1, 3599.0 / 3600.0), Some(80.0));
}

#[test]
fn a_narrow_plot_reads_an_hour_at_ten_minutes() {
    // Goal: a chart reads the widest span no wider than one pixel's time of its own plot, so an
    // hour over a plot 4 pixels wide reads ten-minute spans where 568 pixels read seconds.
    // Method: read an hour of a recording of 30 minutes as its newest second ends, over a plot
    // measured at 4 pixels.
    let path = recording_each_minute("files-chart-narrow-plot", 30);
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 4;

    let read = chart.read(
        "overview",
        Laid::Newest(Range::minutes(60)),
        wall_second(MORNING + 29 * 60),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.points.level(), Level::TenMinutes);
}

#[test]
fn a_range_that_cuts_a_span_draws_the_spans_it_holds_whole() {
    // Goal: a range need not be a whole number of its level's spans, since the user picks or
    // drags any length, and a span the chart's edge cuts draws nothing.
    // Method: read 55 minutes over a plot 4 pixels wide, which reads ten-minute spans, so the
    // range's first second cuts a span in half.
    let path = recording_each_minute("files-chart-cut-span", 30);
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 4;

    let read = chart.read(
        "overview",
        Laid::Newest(Range::minutes(55)),
        wall_second(MORNING + 29 * 60),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.points.level(), Level::TenMinutes);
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
        "overview",
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 6),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(
        all_cores_drawn(&chart),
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
        "overview",
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 6),
        &app_chosen(None),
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
        "overview",
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 9),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(
        all_cores_drawn(&chart),
        [Some(30.0), Some(45.0), Some(60.0), Some(75.0)]
    );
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

/// The busy share of all cores the Overview's CPU chart of `chart` drew.
fn all_cores_drawn(chart: &FilesChart) -> Vec<Option<f32>> {
    let Some(panel) = chart.panels.iter().find(|panel| panel.id == "live-cpu") else {
        unreachable!("the Overview draws its CPU chart");
    };
    let Some(line) = panel.lines.iter().find(|line| line.name == "All cores") else {
        unreachable!("the CPU chart draws all cores");
    };
    line.values.clone()
}

#[test]
fn returning_to_the_hour_after_a_shorter_overview_reuses_the_sealed_minutes() {
    // Refresh the shorter view as Live does, then check both file opens and
    // which readings make it back into the hour.
    let path = recording_each_minute_sealed("overview-restore-hour", 59);
    let mut chart = FilesChart::new(path);
    let hour = Laid::Newest(Range::Last(HOUR_SECONDS));
    let short = Laid::Newest(Range::History);
    let chosen = app_chosen(None);
    let now = wall_second(MORNING + 58 * 60 + NEWEST_TRAIL_SECONDS);
    chart.read("overview", hour, now, &chosen).unwrap();
    assert_eq!(chart.points.count(), 59);
    let before = chart.reader.files_read();

    chart.read("overview", short, now, &chosen).unwrap();
    chart.read("overview", short, now, &chosen).unwrap();
    assert!(chart.points.count() < 59);
    chart.read("overview", hour, now, &chosen).unwrap();

    assert_eq!(chart.reader.files_read(), before);
    assert_eq!(chart.points.count(), 59);
    assert_eq!(chart.points.wall_second(0), MORNING);
}

#[test]
fn returning_from_apps_reuses_the_overview_minutes_and_their_rankings() {
    // Count file opens across a visit to Apps and compare the disk ranking on return.
    let path = recording_of_apps(
        ("overview-sealed-return", 122),
        DISK_READ_BYTES,
        [500_000, 2_000_000],
    );
    seal_minutes(&path, 3);
    let mut chart = FilesChart::new(path);
    let range = Laid::Newest(Range::Last(HOUR_SECONDS));
    let now = wall_second(MORNING + 121 + NEWEST_TRAIL_SECONDS);
    let chosen = app_chosen(None);
    chart.read("overview", range, now, &chosen).unwrap();
    let disk = app_lines(&chart, "live-disk-apps").unwrap();
    chart.read("apps", range, now, &chosen).unwrap();
    let before = chart.reader.files_read();

    chart.read("overview", range, now, &chosen).unwrap();

    assert_eq!(chart.reader.files_read(), before);
    assert_eq!(app_lines(&chart, "live-disk-apps"), Some(disk));
}

#[gpui::test]
fn overview_keeps_its_minutes_across_an_apps_worker_refresh(cx: &mut TestAppContext) {
    // Let navigation and a refresh each lend the reader to a new worker.
    // The main reader should open no file when the window returns to Overview.
    let path = recording_of_apps(
        ("overview-return-worker", 122),
        DISK_READ_BYTES,
        [500_000, 2_000_000],
    );
    seal_minutes(&path, 3);
    let (page, mut context) = window_from_files(cx, path, MORNING + 121 + NEWEST_TRAIL_SECONDS);
    navigate(&page, &mut context, "apps");
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    let before = page.read_with(&context, |page, _| {
        let chart = page.files_chart_shown().unwrap();
        assert_eq!(chart.route, "apps");
        chart.reader.files_read()
    });

    navigate(&page, &mut context, "overview");

    page.read_with(&context, |page, _| {
        let chart = page.files_chart_shown().unwrap();
        assert_eq!(chart.route, "overview");
        assert_eq!(chart.reader.files_read(), before);
    });
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[test]
fn overview_reuses_its_sealed_minutes_after_layout_and_scroll() {
    // Count file opens as the first frame narrows the charts in view, then a scroll
    // brings a different App ranking into view. The recorded hour has not changed.
    let path = recording_of_apps(
        ("overview-layout", 122),
        DISK_READ_BYTES,
        [500_000, 2_000_000],
    );
    seal_minutes(&path, 3);
    let mut chart = FilesChart::new(path);
    let range = Laid::Newest(Range::Last(HOUR_SECONDS));
    let now = wall_second(MORNING + 121 + NEWEST_TRAIL_SECONDS);
    let chosen = app_chosen(None);
    chart.read("overview", range, now, &chosen).unwrap();
    assert_eq!(chart.reader.files_read(), 3);
    let disk = app_lines(&chart, "live-disk-apps").unwrap();
    assert!(
        disk.iter()
            .any(|(name, values)| name == "Surge" && values.last() == Some(&Some(2.0)))
    );

    chart.window.drew("overview", ["live-cpu".into()].into());
    chart.read("overview", range, now, &chosen).unwrap();
    assert_eq!(all_cores_drawn(&chart).last(), Some(&Some(37.5)));
    assert_eq!(chart.reader.files_read(), 3);

    chart
        .window
        .drew("overview", ["live-disk-apps".into()].into());
    chart.read("overview", range, now, &chosen).unwrap();
    assert_eq!(app_lines(&chart, "live-disk-apps"), Some(disk));
    assert_eq!(chart.reader.files_read(), 3);
}

#[test]
fn a_read_for_the_charts_a_frame_drew_is_the_read_for_a_frame_that_draws_some_of_them() {
    // Goal: a frame that draws only some of the charts the last read was for, as one does once a
    // scroll takes charts out of view, asks for no read, since each chart it draws holds its
    // readings, and a read for fewer charts changes nothing on screen yet decodes every file in
    // range again (TASK-224 AC #5; decision.md decision 6).
    // Method: read the Overview of a morning run for its CPU and memory charts, then have a
    // frame draw only its CPU chart at the same plot width.
    let (path, newest) = recording_of_a_morning_run("files-chart-fewer-shown");
    let mut chart = FilesChart::new(path);
    chart.window.shown = Some(DrawnCharts {
        route: "overview",
        ids: BTreeSet::from(["live-cpu".into(), "live-memory".into()]),
    });
    let read = chart.read(
        "overview",
        Laid::Newest(Range::History),
        wall_second(newest + NEWEST_TRAIL_SECONDS),
        &app_chosen(None),
    );
    assert_eq!(read, Ok(true));

    chart.window.shown = Some(DrawnCharts {
        route: "overview",
        ids: BTreeSet::from(["live-cpu".into()]),
    });

    assert!(chart.read_for_frame(&app_chosen(None)));
}

#[test]
fn a_read_for_every_chart_is_the_read_for_a_frame_that_draws_some_of_them() {
    // Goal: a frame that draws some of a page's charts asks for no read once the files were read
    // for every chart of the page, as they are before a page's first frame, since each chart it
    // draws holds its readings (TASK-224 AC #5; decision.md decision 6).
    // Method: read the Overview of a morning run before any frame named its charts, then have a
    // frame draw only its CPU chart at the same plot width.
    let (path, newest) = recording_of_a_morning_run("files-chart-every-shown");
    let mut chart = FilesChart::new(path);
    let read = chart.read(
        "overview",
        Laid::Newest(Range::History),
        wall_second(newest + NEWEST_TRAIL_SECONDS),
        &app_chosen(None),
    );
    assert_eq!(read, Ok(true));

    chart.window.shown = Some(DrawnCharts {
        route: "overview",
        ids: BTreeSet::from(["live-cpu".into()]),
    });

    assert!(chart.read_for_frame(&app_chosen(None)));
}

#[test]
fn a_page_moved_to_reads_every_chart_of_its_own() {
    // Goal: the charts the page left drew name none of the page moved to, so its first read
    // reads every chart of its own, even where the two pages share a chart, rather than only
    // those the page left drew in view.
    // Method: read the Overview of three seconds holding every reading for its CPU and GPU
    // activity charts, then read the GPU page, which draws GPU activity too, before any frame
    // drew it.
    let path = recording_path("files-chart-moved-every");
    append_every_reading(&Recording::open(&path).unwrap(), [1; 16], MORNING);
    let mut chart = FilesChart::new(path);
    let now = wall_second(MORNING + 2 + NEWEST_TRAIL_SECONDS);
    chart.window.shown = Some(DrawnCharts {
        route: "overview",
        ids: BTreeSet::from(["live-cpu".into(), "live-gpu-activity".into()]),
    });
    let overview = chart.read(
        "overview",
        Laid::Newest(Range::History),
        now,
        &app_chosen(None),
    );
    assert_eq!(overview, Ok(true));

    let gpu = chart.read("gpu", Laid::Newest(Range::History), now, &app_chosen(None));

    assert_eq!(gpu, Ok(true));
    let read: Vec<_> = chart
        .panels
        .iter()
        .map(|panel| (panel.id.clone(), panel_holds_a_reading(panel)))
        .collect();
    assert_eq!(read, charts_with_readings("gpu", &[]));
}

#[test]
fn a_failed_page_switch_waits_for_the_next_tick() {
    // Goal: a failed first read belongs to the new page even before it draws any plots.
    // Method: read only the Overview's CPU chart, move the recording away, then open Apps.
    let (path, newest) = recording_of_a_morning_run("files-chart-failed-switch");
    let mut chart = FilesChart::new(path.clone());
    chart.window.shown = Some(DrawnCharts {
        route: "overview",
        ids: BTreeSet::from(["live-cpu".into()]),
    });
    let range = Laid::Newest(Range::History);
    let now = wall_second(newest);
    let chosen = app_chosen(None);
    chart.read("overview", range, now, &chosen).unwrap();
    std::fs::rename(&path, recording_path("files-chart-moved-away")).unwrap();

    let read = chart.read("apps", range, now, &chosen);

    assert!(read.is_err());
    assert!(chart.read_for_frame(&chosen));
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
    chart.window.plot_pixels = 100;

    let read = chart.read(
        "overview",
        Laid::Newest(Range::History),
        wall_second(MORNING),
        &app_chosen(None),
    );

    assert!(read.is_err());
    assert!(chart.read_for_frame(&app_chosen(None)));
}

#[gpui::test]
fn a_window_shown_again_whose_first_read_fails_reads_the_files_again_at_its_tick_alone(
    cx: &mut TestAppContext,
) {
    // Goal: a window shown again reads the files in one frame, so a read that fails waits for the
    // page's next tick or wake rather than reading them again at every frame while its error
    // lasts.
    // Method: draw the Overview of a run of two seconds in a window, report the window hidden as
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
    let (page, mut context) =
        window_from_files_on(cx, "memory", path.clone(), MORNING + NEWEST_TRAIL_SECONDS);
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
    let (page, mut context) =
        window_from_files_on(cx, "memory", path.clone(), MORNING + NEWEST_TRAIL_SECONDS);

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

macro_rules! refused_request_cases {
    ($($name:ident: $kind:literal, $bytes_hex:literal, $executable:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: what a page chose that fails the checks a page's request must pass, its App's
            // key or its executable filter, is reported as the page's request, rather than stopping
            // the app or reading as charts that failed to draw.
            // Method: read the Apps page of a recording that holds every reading with that choice.
            let mut chart = FilesChart::new(recording_of_every_reading(stringify!($name)));
            let app = AppKey {
                kind: $kind.into(),
                bytes_hex: $bytes_hex.into(),
            };
            let chosen = Chosen {
                app: Some(&app),
                executable: $executable,
                second: None,
                name: None,
            };

            let now = wall_second(now_second());
            let read = chart.read("apps", Laid::Newest(Range::History), now, &chosen);

            assert!(matches!(read, Err(FilesError::Request(_))), "{read:?}");
        }
    )*};
}

refused_request_cases! {
    an_app_key_of_no_kind_of_app_is_refused_as_the_request: "process", "41", None;
    an_app_key_that_is_not_hexadecimal_is_refused_as_the_request: "bundle", "zz", None;
    an_executable_filter_without_its_prefix_is_refused_as_the_request: "bundle", "41", Some("41");
}

macro_rules! refused_reading_cases {
    ($($name:ident: $route:literal, $residents:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a reading the files hold that no Mac reads, memory below zero, is reported as
            // bytes of the files that fail their checks, as the read layer reports them, rather
            // than as charts that failed to draw.
            // Method: read page `$route` of a recording of ticks 0 to 5 in which each process of
            // Steady's main executable and its helper reads its resident memory of `$residents`
            // each second, choosing no App.
            let processes = $residents.map(|(program, resident_bytes)| {
                let mut readings: Readings = [0; PROCESS_READINGS];
                readings[RESIDENT_BYTES] = resident_bytes;
                (program, readings)
            });
            let path = recording_of_programs(stringify!($name), steady_groups, &processes);
            let mut chart = FilesChart::new(path);
            let now = wall_second(MORNING + 6);

            let read = chart.read($route, Laid::Newest(Range::Last(4)), now, &app_chosen(None));

            assert!(matches!(read, Err(FilesError::Read(ReadError::Refused))), "{read:?}");
        }
    )*};
}

refused_reading_cases! {
    an_app_s_reading_below_zero_in_the_app_list_is_refused_as_the_files_bytes:
        "apps", [(0, -(1 << 30))];
    an_app_s_reading_below_zero_in_top_apps_is_refused_as_the_files_bytes:
        "overview", [(0, -(1 << 30))];
    a_process_group_s_reading_below_zero_is_refused_as_the_files_bytes:
        "apps", [(0, 1 << 31), (1, -(1 << 30))];
}

#[test]
fn a_count_of_processes_past_what_a_card_counts_is_refused_as_the_files_bytes() {
    // Goal: a second the files say ran more processes than a card counts, which no Mac runs, is
    // reported as bytes of the files that fail their checks, rather than as charts that failed to
    // draw.
    // Method: count one more process than a `u32` holds, which no recording a test can write
    // reaches.
    let count = u64::from(u32::MAX) + 1;

    let counted = super::rankings::counted(count);

    assert_eq!(counted, Err(FilesError::Read(ReadError::Refused)));
}

#[test]
fn a_dragged_range_that_ends_inside_a_span_leaves_that_span_out() {
    // Goal: a range dragged to end inside a span draws the spans before it, though the read
    // gives a point for the span the range's last second lies in.
    // Method: read a range of 50 minutes that ends five minutes into the third ten-minute span
    // of a recording of 30 minutes, over a plot 4 pixels wide.
    let path = recording_each_minute("files-chart-cut-last-span", 30);
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 4;
    let last = MORNING + 25 * 60;

    let read = chart.read(
        "overview",
        Laid::Newest(Range::Between {
            first: last - 3_000,
            last,
        }),
        wall_second(MORNING + 29 * 60),
        &app_chosen(None),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(chart.points.level(), Level::TenMinutes);
}

#[gpui::test]
fn a_chart_out_of_view_reads_when_it_scrolls_into_view(cx: &mut TestAppContext) {
    // Goal: only the charts on screen read the files, and a chart out of view reads once it
    // comes into view and draws its readings with no frame asked for but the scroll's, since
    // nothing else asks for one while the window shows the same second (TASK-224 AC #5 and #13;
    // decision.md decision 6).
    // Method: draw the Overview of the files in a window short enough to show only its first
    // charts, scroll its list to the last chart, the thermal pressure, in one update, as a scroll
    // wheel does, let the window draw what that asks for and nothing more, and read whether the
    // thermal pressure drew from the files before and after, and how many files the scroll opened,
    // here the open file once, since the frame after the one that showed the thermal pressure draws
    // only some of the charts that one read for.
    let (recording, newest) = recording_of_a_morning_run("files-chart-scrolled-into-view");
    let (page, mut context) = window_from_files(cx, recording, newest + NEWEST_TRAIL_SECONDS);
    context.simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(500.0)));
    context.run_until_parked();
    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();
    let thermal_drawn = |context: &mut gpui::VisualTestContext| {
        page.read_with(context, |page, _| {
            let panels = page.panels.iter();
            let thermal = panels.filter(|panel| panel.id == THERMAL_PRESSURE_ID);
            let drawn = thermal.map(|panel| panel.window.is_some());
            let read = page.files_chart.as_ref().map(page_files_read);
            (drawn.collect::<Vec<_>>(), read.unwrap_or_default())
        })
    };
    let (before, read_before) = thermal_drawn(&mut context);

    page.update(&mut context, |page, cx| {
        // The Overview's row of status cards draws the thermal pressure.
        let row = page
            .rows
            .iter()
            .position(|row| matches!(row, Row::OverviewStatus));
        page.list.scroll_to(gpui::ListOffset {
            item_ix: row.unwrap(),
            offset_in_item: gpui::px(0.0),
        });
        cx.notify();
    });
    context.run_until_parked();

    let (after, read_after) = thermal_drawn(&mut context);
    assert_eq!((before, after), (vec![false], vec![true]));
    assert_eq!(read_after - read_before, 1);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_moved_to_draws_its_charts_from_the_files_with_no_tick(cx: &mut TestAppContext) {
    // Goal: a page moved to reads the files for its own charts once its first frame ends and draws
    // them in the next, without waiting for the page's tick a second later, even where it draws
    // a chart the page left drew too, as the GPU page and the Overview both draw GPU activity.
    // Method: draw the Overview of a recording holding every reading in a window, move to the
    // GPU page as a click on its link does, let the window draw what that asks for with the clock
    // stopped, so no tick comes, and read which of the GPU page's charts the files drew.
    let recording = recording_of_every_reading("files-chart-moved-no-tick");
    let (page, mut context) = window_from_files(cx, recording, now_second());

    page.update(&mut context, |page, cx| page.navigate("gpu", cx));
    context.run_until_parked();

    let drawn = page.read_with(&context, |page, _| {
        let chart = page.files_chart_shown();
        let panels = chart.map(|chart| chart.panels.iter()).into_iter().flatten();
        let drawn = panels.map(|panel| (panel.id.clone(), panel_holds_a_reading(panel)));
        drawn.collect::<Vec<_>>()
    });
    assert_eq!(drawn, charts_with_readings("gpu", &[]));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

macro_rules! moved_to_with_no_tick_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: every page the files draw, moved to from the Overview, draws from the files
            // with no tick, so none waits up to a second for the page's next tick, including a
            // page whose charts the files' read itself lists, as the Apps page lists its Apps.
            // Method: draw the Overview of a recording holding every reading in a window, move to
            // the page as a click on its link does, let the window draw what that asks for with
            // the clock stopped, so no tick comes, and read which page the files drew.
            let recording = recording_of_every_reading(concat!("files-moved-no-tick-", $route));
            let (page, mut context) = window_from_files(cx, recording, now_second());

            page.update(&mut context, |page, cx| page.navigate($route, cx));
            context.run_until_parked();

            let drawn = page.read_with(&context, |page, _| {
                page.files_chart_shown().map(|chart| chart.route)
            });
            assert_eq!(drawn, Some($route));
            crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
        }
    )*};
}

moved_to_with_no_tick_cases! {
    a_cpu_page_moved_to_draws_from_the_files_with_no_tick, "cpu";
    a_memory_page_moved_to_draws_from_the_files_with_no_tick, "memory";
    a_storage_page_moved_to_draws_from_the_files_with_no_tick, "storage";
    an_energy_page_moved_to_draws_from_the_files_with_no_tick, "energy";
    a_network_page_moved_to_draws_from_the_files_with_no_tick, "network";
    a_battery_page_moved_to_draws_from_the_files_with_no_tick, "battery";
    an_apps_page_moved_to_draws_from_the_files_with_no_tick, "apps";
    a_computer_page_moved_to_draws_from_the_files_with_no_tick, "computer";
    a_self_page_moved_to_draws_from_the_files_with_no_tick, "self";
}

#[gpui::test]
fn a_page_moved_to_that_draws_no_chart_reads_nothing_for_its_next_frame(cx: &mut TestAppContext) {
    // Goal: a page that draws no chart, as the Computer page, reads the files once when moved
    // to, and a frame after that, which asks for nothing new, reads none, though the charts
    // last drawn are the page it left's.
    // Method: draw the Overview of a recording holding every reading in a window, move to the
    // Computer page and let the window draw what that asks for, then ask for one more frame and
    // count the files the page opens for it.
    let recording = recording_of_every_reading("files-moved-to-no-chart");
    let (page, mut context) = window_from_files(cx, recording, now_second());
    page.update(&mut context, |page, cx| page.navigate("computer", cx));
    context.run_until_parked();
    let opened = |context: &mut gpui::VisualTestContext| {
        page.read_with(context, |page, _| {
            page.files_chart.as_ref().map(page_files_read)
        })
    };
    let before = opened(&mut context);

    page.update(&mut context, |_, cx| cx.notify());
    context.run_until_parked();

    assert_eq!(opened(&mut context), before);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_frame_that_draws_no_chart_keeps_the_charts_the_page_drew(cx: &mut TestAppContext) {
    // Goal: a frame that draws no chart, such as one of the settings, leaves the files read for
    // the charts the frame before it drew, so those charts keep their readings while the
    // settings are open rather than reading none.
    // Method: draw the Overview of the files in a window, note which of its charts have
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
    // Method: draw the Overview from a recording whose readings exist only in the files, and ask
    // whether the page has settled as a screenshot asks.
    let (recording, newest) = recording_of_a_morning_run("files-chart-settled");
    let (page, mut context) = window_from_files(cx, recording, newest + NEWEST_TRAIL_SECONDS);

    let settled = page.read_with(&context, |page, _| crate::control::page_settled(page));

    assert!(settled);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

/// The Overview drawn from `recording` in a window, as `window_from_files_on` draws a page.
fn window_from_files(
    cx: &mut TestAppContext,
    recording: PathBuf,
    clock_second: u64,
) -> (Entity<LiveDashboard>, gpui::VisualTestContext) {
    window_from_files_on(cx, "overview", recording, clock_second)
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

/// Narrows the window of `page` to `width` points, as a person narrows it until its widest plot
/// holds at most 360 pixels, so the charts read an hour at ten-second spans, and makes it tall
/// enough to show every chart, then asserts they read those spans, since the width that takes
/// differs from page to page.
pub(super) fn narrowed_to_spans(
    page: &Entity<LiveDashboard>,
    context: &mut gpui::VisualTestContext,
    width: f32,
) {
    context.simulate_resize(gpui::size(gpui::px(width), gpui::px(3_600.0)));
    context.run_until_parked();
    page.update(context, |_, cx| cx.notify());
    context.run_until_parked();

    let level = page.read_with(context, |page, _| {
        page.files_chart.as_ref().map(|chart| chart.points.level())
    });
    assert_eq!(level, Some(Level::TenSeconds), "at {width} points wide");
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

/// The one open file of `recording`, the one its run appends to.
fn open_file_of(recording: &std::path::Path) -> PathBuf {
    let open = std::fs::read_dir(recording.join("open")).unwrap();
    let mut paths: Vec<PathBuf> = open.map(|entry| entry.unwrap().path()).collect();
    assert_eq!(paths.len(), 1);
    paths.remove(0)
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

fn seal_minutes(path: &std::path::Path, minutes: u64) {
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
    fn build(&mut self, _: &std::path::Path, _: &BuildRequest<'_>) -> io::Result<LeftOut> {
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

/// What a page chose that chose App `app` and named none of its process groups.
pub(super) fn app_chosen(app: Option<&AppKey>) -> Chosen<'_> {
    Chosen {
        app,
        executable: None,
        second: None,
        name: None,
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

#[gpui::test]
fn a_shown_memory_page_s_quantities_read_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the Memory page's cached and free memory read the
    // newest second the files hold, as its charts do (TASK-224 AC #2).
    // Method: append two seconds ending a second ago whose free, file-backed and purgeable memory
    // change, open Memory over the files, tick it, and read its cached and free quantities.
    const GIBIBYTE: i64 = 1 << 30;
    let recording = recording_path("files-chart-memory-quantities");
    let memory = |free, file_backed, purgeable| {
        [
            ("memory_free_bytes", free * GIBIBYTE),
            ("memory_file_backed_bytes", file_backed * GIBIBYTE),
            ("memory_purgeable_bytes", purgeable * GIBIBYTE),
        ]
    };
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 2,
        [memory(9, 9, 9), memory(5, 2, 1)],
    );
    let page = page_from_files(cx, "memory", recording);

    tick_and_read(cx, &page);

    let quantities = page.read_with(cx, |page, _| {
        let quantities = crate::live_memory::quantities(page.shown_summary());
        quantities
            .into_iter()
            .filter(|quantity| ["Cached", "Free"].contains(&quantity.name))
            .map(|quantity| (quantity.name, quantity.reading))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        quantities,
        [("Cached", "3.0 GiB".into()), ("Free", "5.0 GiB".into())]
    );
}

#[gpui::test]
fn a_shown_battery_page_s_cards_read_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the Battery page's charging and health cards read
    // the newest second the files hold, as its charts do (TASK-224 AC #2).
    // Method: append two seconds ending a second ago, the first charging at full health after 10
    // cycles, the newest not charging, holding 3,820 of a 4,000 mAh design after 11 cycles, open
    // Battery over the files, tick it, and read its charging and health cards.
    let recording = recording_path("files-chart-battery-cards");
    let battery = |charging, full, cycles| {
        [
            ("battery_charging", charging),
            ("battery_full_charge_capacity", full),
            ("battery_design_capacity", 4_000),
            ("battery_cycle_count", cycles),
        ]
    };
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 2,
        [battery(1, 4_000, 10), battery(0, 3_820, 11)],
    );
    let page = page_from_files(cx, "battery", recording);

    tick_and_read(cx, &page);

    let cards = page.read_with(cx, |page, _| {
        let cards = page.summary_cards();
        let shown = |label: &str| {
            let card = cards.iter().find(|card| card.label == label);
            card.map(|card| (card.reading.clone(), card.note.clone()))
        };
        [shown("Charging"), shown("Health")]
    });
    assert_eq!(
        cards,
        [
            Some(("No".into(), "Battery-controller state".into())),
            Some(("95.5%".into(), "11 cycles".into())),
        ]
    );
}

#[gpui::test]
fn a_shown_battery_page_s_details_read_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the Battery page's details card reads its health,
    // cycles and adapter rating from the newest second the files hold, as its charts do
    // (TASK-224 AC #2).
    // Method: append two seconds ending a second ago, the first at full health after 10 cycles on a
    // 70 W adapter, the newest holding 3,820 of a 4,000 mAh design after 11 cycles on a 96 W
    // adapter, open Battery over the files, tick it, and read its details.
    let recording = recording_path("files-chart-battery-details");
    let battery = |full, cycles, adapter| {
        [
            ("battery_full_charge_capacity", full),
            ("battery_design_capacity", 4_000),
            ("battery_cycle_count", cycles),
            ("battery_adapter_watts", adapter),
        ]
    };
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 2,
        [battery(4_000, 10, 70), battery(3_820, 11, 96)],
    );
    let page = page_from_files(cx, "battery", recording);

    tick_and_read(cx, &page);

    let details = page.read_with(cx, |page, _| page.battery_details_readings());
    assert_eq!(details, ["95.5%", "11", "96 W"]);
}

#[gpui::test]
fn a_page_the_files_gave_a_second_reads_it_while_the_worker_owes_its_first_reading(
    cx: &mut TestAppContext,
) {
    // Goal: a page drawn from the files shows the files' readings once they gave it a second,
    // rather than reading Loading, as the summary cards already do.
    // Method: append a second of the battery ending a second ago, open Battery over the files, tick
    // it, and read its details.
    let recording = recording_path("files-chart-opening");
    let battery = [
        ("battery_full_charge_capacity", 3_820),
        ("battery_design_capacity", 4_000),
        ("battery_cycle_count", 11),
        ("battery_adapter_watts", 96),
    ];
    append_machine(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        now_second() - 1,
        [battery],
    );
    let page = page_from_files(cx, "battery", recording);
    tick_and_read(cx, &page);

    let details = page.update(cx, |page, _| {
        page.error = None;
        page.battery_details_readings()
    });

    assert_eq!(details, ["95.5%", "11", "96 W"]);
}

#[gpui::test]
fn a_shown_cpu_page_s_uptime_is_that_of_the_newest_second_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the CPU page's uptime is that of the newest second
    // the files hold, as its charts are (TASK-224 AC #2).
    // Method: append three seconds ending a second ago through a run whose facts name the wall
    // clock its Mac booted at, open CPU over the files, tick it, and read the uptime its readouts
    // give.
    let recording = recording_path("files-chart-uptime");
    let first = now_second() - 3;
    append_readouts(
        &Recording::open(&recording).unwrap(),
        first,
        [(50.0, 0), (55.0, 1), (61.5, 2)],
    );
    let page = page_from_files(cx, "cpu", recording);

    tick_and_read(cx, &page);

    let uptime = page.read_with(cx, |page, _| {
        page.shown_summary()["uptime_seconds"].as_u64()
    });
    assert_eq!(uptime, Some(first + 2 - BOOT_WALL_SECOND));
}

#[gpui::test]
fn a_shown_cpu_page_s_cores_read_the_logical_cpus_of_the_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the CPU page's bars read the logical CPUs of the
    // newest second the files hold, and its heatmap those of each second before it, as its
    // charts do (TASK-224 AC #2).
    // Method: append three seconds ending a second ago, whose two logical CPUs grow busier each
    // tick, open CPU over the files, tick it, and read each CPU's busy share in the bars and in the
    // heatmap's rows. A run's first tick has no busy share.
    let recording = recording_path("files-chart-cores");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0); 3],
    );
    let page = page_from_files(cx, "cpu", recording);

    tick_and_read(cx, &page);

    let cores = page.read_with(cx, |page, _| {
        let bars = page.shown_cpu_detail().map(|activity| {
            let cpus = activity.cpus.iter();
            cpus.map(|cpu| cpu.busy_percent).collect::<Vec<_>>()
        });
        let rows = page.shown_cpu_history().map(|history| {
            let rows = history.cpus().iter();
            rows.map(|row| row.busy_percent().to_vec())
                .collect::<Vec<_>>()
        });
        (bars, rows)
    });
    assert_eq!(
        cores,
        (
            Some(vec![Some(20.0), Some(40.0)]),
            Some(vec![
                vec![None, Some(10.0), Some(20.0)],
                vec![None, Some(20.0), Some(40.0)],
            ]),
        )
    );
}

#[gpui::test]
fn the_bars_and_heatmap_read_every_logical_cpu_of_a_mac_with_more_than_a_page(
    cx: &mut TestAppContext,
) {
    // Goal: the initial read of 32 cores does not limit either the bars or the heatmap.
    // Method: append ticks 0 to 2 ending a second ago, each reading forty logical CPUs that are
    // each busy for ten times the tick's number of their 100 ticks, open CPU over the files, tick
    // it, and check the bars and the last row of the heatmap.
    let recording = recording_path("files-chart-many-cores");
    let mut appender = appender_start(&Recording::open(&recording).unwrap(), [1; 16]);
    let mut second = Second::new();
    let now = now_second();
    for tick in 0..3 {
        cpu_second_at(&mut second, now - 3 + tick, tick);
        second.machine.clear();
        for cpu in 0..40 {
            push_cpu_ticks(&mut second, cpu, 10 * tick);
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let page = page_from_files(cx, "cpu", recording);

    tick_and_read(cx, &page);

    // The test appender advertises only two CPUs. Do not apply those labels to forty.
    page.read_with(cx, |page, _| {
        assert!(page.performance_levels().is_none());
        let cards = crate::live_views::summary::cards_of_summary("cpu", page.shown_summary());
        assert_eq!(cards[0].note, "All 40 cores");
    });
    let bars = page.read_with(cx, |page, _| {
        page.shown_cpu_detail().map(|activity| {
            let cpus = activity.cpus.iter();
            cpus.map(|cpu| cpu.busy_percent).collect::<Vec<_>>()
        })
    });
    assert_eq!(bars, Some(vec![Some(20.0); 40]));
    page.read_with(cx, |page, _| {
        let history = page.shown_cpu_history().unwrap();
        assert_eq!(history.cpus().len(), 40);
        assert_eq!(
            history.cpus()[39].busy_percent(),
            [None, Some(10.0), Some(20.0)]
        );
    });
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

#[gpui::test]
fn a_shown_cpu_page_names_its_cores_by_the_levels_of_the_files(cx: &mut TestAppContext) {
    // Goal: the CPU page drawn from the files names each logical CPU of its heatmap by the
    // performance level the files' facts name.
    // Method: append three seconds of a chip of one Performance and one Super CPU ending a second
    // ago, open CPU over the files, tick it, and name each row of the heatmap.
    let recording = recording_path("files-chart-core-levels");
    append_readouts(
        &Recording::open(&recording).unwrap(),
        now_second() - 3,
        [(50.0, 0); 3],
    );
    let page = page_from_files(cx, "cpu", recording);

    tick_and_read(cx, &page);

    let names = page.read_with(cx, |page, _| {
        let levels = page.performance_levels();
        page.shown_cpu_history().map(|history| {
            let rows = history.cpus().iter();
            rows.map(|row| logical_cpu_name(levels.as_ref(), row.cpu()))
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(names, Some(vec!["performance 0".into(), "super 1".into()]));
}

#[gpui::test]
fn a_shown_overview_s_hardware_figure_reads_the_newest_second_of_the_files(
    cx: &mut TestAppContext,
) {
    // Goal: in a window given `--files`, the Overview's hardware figure reads the newest
    // second the files hold, as its charts and cards do (TASK-224 AC #2).
    // Method: append three seconds ending a second ago, whose CPU temperature and use change each
    // second, open Overview over the files, tick it, and read the figure's CPU temperature and use.
    let recording = recording_path("files-chart-hardware");
    let first = now_second() - 3;
    let opened = Recording::open(&recording).unwrap();
    let mut appender =
        crate::live_projection::files_projection::tests::macbook_appender(&opened, [1; 16]);
    let mut second = Second::new();
    for (tick, celsius) in (0..).zip([50.0, 55.0, 61.5]) {
        cpu_second_at(&mut second, first + tick, tick);
        second.machine.push(files_value("cpu_celsius", 0, celsius));
        let outcome = appender.append(&second, |_| unreachable!("no processes"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
    let page = page_from_files(cx, "overview", recording);

    tick_and_read(cx, &page);

    let figure = page.read_with(cx, |page, _| {
        assert!(
            page.rows
                .iter()
                .any(|row| matches!(row, crate::live_dashboard::Row::Hardware))
        );
        let (readings, failures) = page.live_hardware_readings();
        (readings.temperatures[0], readings.utilization[0], failures)
    });
    assert_eq!(figure, (Some(61.5), Some(30.0), [None, None]));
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

/// Each chart `page` shows, and whether it holds a reading.
fn drawn_charts(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> Vec<(String, bool)> {
    page.read_with(cx, |page, _| {
        let panels = page.panels.iter();
        panels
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

/// Each chart of page `route`, then the page's charts by App `by_app`, each with readings.
fn charts_with_readings(route: &str, by_app: &[&str]) -> Vec<(String, bool)> {
    let panels = empty_panels(route).unwrap();
    let ids = panels.iter().map(|panel| panel.id.clone());
    ids.chain(by_app.iter().map(|&id| id.to_owned()))
        .map(|id| (id, true))
        .collect()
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

/// The files every reader of `chart` has opened, for its charts, readouts, heatmap and bars.
pub(super) fn page_files_read(chart: &FilesChart) -> u64 {
    chart.reader.files_read() + chart.seconds_reader.files_read() + chart.cores.files_read()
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

/// Opens page `route` in the window of `page`, as the sidebar does.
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
    let page = page_from_files(cx, "overview", recording);

    page.update(cx, LiveDashboard::tick);
    assert_eq!(page.read_with(cx, |page, _| page.shown_second()), None);
    for route in ["cpu", "memory"] {
        page.update(cx, |page, cx| {
            page.navigate(route, cx);
            page.files_chart_tick(cx);
        });
    }
    cx.run_until_parked();

    page.read_with(cx, |page, _| {
        assert_eq!(page.shown_second(), Some(newest));
        assert_eq!(page.files_chart_shown().unwrap().route, "memory");
    });
}

#[gpui::test]
fn a_tick_before_a_read_ends_asks_for_no_other(cx: &mut TestAppContext) {
    // Goal: a read slower than the window's tick is not followed by another of the same files,
    // which over a long range never ended.
    // Method: wake a watched page once, and once more with a tick while it reads, and compare how
    // many files each read opened.
    let (recording, newest) = recording_ending_now_at("files-tick-during-read");
    let (page, mut context) = window_from_files_after(cx, "cpu", recording, newest + 1, |page| {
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
    let page = page_from_files(cx, "cpu", path);
    let (signal, signaled) = signal_channel();
    let closed = page.update(cx, |page, cx| {
        page.files_chart_wake_with(signal);
        page.files_chart_tick(cx);
        assert!(page.files_loading());
        page.files_window_state().unwrap()
    });
    cx.run_until_parked();
    assert_eq!(closed.reader.files_read(), 0);
    assert!(closed.watch.is_none());
    assert_eq!(
        signaled.recv_timeout(WAIT),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(!page.read_with(cx, |page, _| page.files_loading()));
}

#[gpui::test]
fn every_route_matches_a_fresh_read_after_an_append_and_a_source_change(cx: &mut TestAppContext) {
    // Both sources reuse run and tick numbers. Warm the first source,
    // append another run, then open a source with a different newest tick.
    let first = recording_path("all-routes-before");
    let second = recording_path("all-routes-after");
    let recording = Recording::open(&first).unwrap();
    append_every_reading(&recording, [1; 16], MORNING);
    append_every_reading(&Recording::open(&second).unwrap(), [1; 16], MORNING + 2);
    let pages: Vec<_> = FILES_ROUTES
        .into_iter()
        .map(|route| {
            let page = page_from_files_on(cx, route, first.clone(), MORNING + 7);
            tick_and_read(cx, &page);
            page
        })
        .collect();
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
    let chart = page.files_chart_shown().unwrap();
    assert_eq!(page.shown_second(), Some(newest), "{}", chart.route);
    let mut fresh = FilesChart::new(chart.recording.clone());
    fresh.window.plot_pixels = chart.read_pixels;
    fresh.window.shown.clone_from(&chart.window.shown);
    fresh
        .read(
            chart.route,
            Laid::Newest(page.range),
            (chart.window.clock)(),
            &Chosen::of(&page.request, None, None),
        )
        .unwrap();
    assert!(chart.panels == fresh.panels, "panels on {}", chart.route);
    assert_eq!(chart.summary, fresh.summary, "{}", chart.route);
    assert!(
        chart.rankings == fresh.rankings,
        "rankings on {}",
        chart.route
    );
    assert!(
        chart.app_list == fresh.app_list,
        "App list on {}",
        chart.route
    );
    assert!(
        chart.executables == fresh.executables,
        "groups on {}",
        chart.route
    );
    assert_eq!(chart.shown(), fresh.shown());
    assert_eq!(chart.panels_seconds, fresh.panels_seconds);
}

#[gpui::test]
fn settings_cannot_consume_the_final_wake_of_a_stopped_recording(cx: &mut TestAppContext) {
    let path = recording_path("settings-final-wake");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append_at(&mut appender, MORNING, 0);
    let (page, mut context) = window_from_files_on(cx, "overview", path, MORNING + 2);
    page.update(&mut context, LiveDashboard::open_settings);
    context.run_until_parked();
    append_at(&mut appender, MORNING + 1, 1);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    navigate(&page, &mut context, "overview");
    assert_eq!(
        page.read_with(&context, |page, _| page.shown_second()),
        Some(MORNING + 1)
    );
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_pin_on_a_span_waits_for_its_readout_before_moving_the_cursor(cx: &mut TestAppContext) {
    let (path, newest) = recording_of_a_morning_run("span-cursor");
    let page = page_from_files_on(cx, "cpu", path, newest + 1);
    page.update(cx, |page, cx| {
        page.files_chart.as_mut().unwrap().window.plot_pixels = 4;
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
    let page = page_from_files_on(cx, "overview", path, MORNING + 15);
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
fn overview_reuses_both_tables_between_the_default_range_and_an_hour(cx: &mut TestAppContext) {
    // Warm both tables at the larger size. Follow their first places through
    // the range changes and compare each published chart with a fresh read.
    let path = recording_each_minute("overview-table", 60);
    let newest = MORNING + 59 * 60;
    let page = page_from_files_on(cx, "overview", path, newest);
    let refresh = |cx: &mut TestAppContext, range| {
        page.update(cx, |page, cx| page.set_range(range, cx));
        cx.run_until_parked();
        page.read_with(cx, |page, _| {
            assert_fresh(page, newest);
            let chart = page.files_chart_shown().unwrap();
            std::ptr::from_ref(chart.points.place(0)).addr()
        })
    };
    let first = refresh(cx, Range::Last(3600));
    let second = refresh(cx, Range::Last(3600));

    let same = refresh(cx, Range::Last(3600));
    let shorter = refresh(cx, Range::History);
    let longer = refresh(cx, Range::Last(3600));

    assert_ne!(first, second);
    assert_eq!(first, same);
    assert_eq!(second, shorter);
    assert_eq!(first, longer);
}

#[gpui::test]
fn overview_reuses_the_table_of_a_superseded_hour_read(cx: &mut TestAppContext) {
    // Warm both tables, then change the range before the worker runs.
    // The replacement should fill the borrowed table with only the new range.
    let path = recording_each_minute("overview-superseded", 60);
    let newest = MORNING + 59 * 60;
    let page = page_from_files_on(cx, "overview", path, newest);
    page.update(cx, |page, cx| page.set_range(Range::Last(HOUR_SECONDS), cx));
    cx.run_until_parked();
    let borrowed = page.read_with(cx, |page, _| {
        let chart = page.files_chart_shown().unwrap();
        std::ptr::from_ref(chart.points.place(0)).addr()
    });
    tick_and_read(cx, &page);

    page.update(cx, |page, cx| {
        page.files_chart_read(cx);
        assert!(page.files_loading());
        page.set_range(Range::History, cx);
    });
    cx.run_until_parked();

    page.read_with(cx, |page, _| {
        assert_fresh(page, newest);
        let chart = page.files_chart_shown().unwrap();
        assert_eq!(std::ptr::from_ref(chart.points.place(0)).addr(), borrowed);
    });
}

#[gpui::test]
fn overview_releases_the_hour_table_for_a_one_minute_view(cx: &mut TestAppContext) {
    // Warm both hour tables. Check the worker cannot take the spare for
    // a one-minute view and the next publication releases the old hour.
    let path = recording_each_minute("overview-minute-table", 60);
    let page = page_from_files_on(cx, "overview", path, MORNING + 59 * 60);
    for _ in 0..2 {
        page.update(cx, |page, cx| page.set_range(Range::Last(3600), cx));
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
