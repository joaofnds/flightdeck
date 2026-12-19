use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Entity, TestAppContext};
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::read::ReadingName;
use recording_files::second::{
    Absence, Attribution, DISK_READ_BYTES, ENERGY_NJ, MachineValue, PROCESS_READINGS,
    PROGRAM_UNREAD, ProcessIdentity, RESIDENT_BYTES, Second, SecondProcess, USER_NS, Usage,
};
use serde_json::json;

use super::super::LiveDashboard;
use super::groups_tests::{cpu, recording_of_programs_running};
use super::tests::{MORNING, SECOND_NS, app_chosen, page_from_files_on, wall_second};
use super::{DrawnCharts, FilesChart, Laid};
use crate::chart_axes::TimeWindow;
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_projection::{APPS_POWER_KEY, OVERVIEW_PLOT_PIXELS};
use crate::live_rankings::{App, Entry, Metric, Ranking};
use crate::live_request::{AppKey, app_key_bytes_hex};
use crate::time_range::Range;

pub(super) const STEADY: &str = "/Applications/Steady.app";
pub(super) const SURGE: &str = "/Applications/Surge.app";

macro_rules! chart_by_app_cases {
    ($($name:ident, $route:literal, $id:literal, $reading:expr, [$steady:expr, $surge:expr],
        [$steady_drawn:expr, $surge_drawn:expr];)*) => {$(
        #[test]
        fn $name() {
            // Goal: the page's chart by App draws from the files the Apps that led its range on
            // lines of their own, after Other and highest first, each in the chart's unit
            // (TASK-224.6 scenario 7).
            // Method: append ticks 0 to 5 of one run, Steady's process at one reading each tick
            // and Surge's at four times it in ticks 4 and 5 alone, and read the last four seconds
            // a second after the newest, where Surge's mean, and its highest, rank it above
            // Steady.
            let path = recording_of_apps((stringify!($name), 6), $reading, [$steady, $surge]);
            let mut chart = FilesChart::new(path);
            let now = wall_second(MORNING + 6);

            let read = chart.read($route, Laid::Newest(Range::Last(4)), now, &app_chosen(None));

            assert_eq!(read, Ok(true));
            assert_eq!(
                app_lines(&chart, $id),
                Some(vec![
                    ("Other".into(), vec![None; 4]),
                    ("Surge".into(), vec![None, None, Some($surge_drawn), Some($surge_drawn)]),
                    ("Steady".into(), vec![Some($steady_drawn); 4]),
                ])
            );
        }
    )*};
}

chart_by_app_cases! {
    the_cpu_page_draws_its_chart_by_app_from_the_files, "cpu", "live-cpu-apps", USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS], [50.0, 200.0];
    the_storage_page_draws_its_chart_by_app_from_the_files, "storage", "live-disk-apps",
        DISK_READ_BYTES, [500_000, 2_000_000], [0.5, 2.0];
    the_energy_page_draws_its_chart_by_app_from_the_files, "energy", "live-power-apps",
        ENERGY_NJ, [500_000_000, 2_000_000_000], [0.5, 2.0];
    the_memory_page_draws_its_chart_by_app_from_the_files, "memory",
        "live-memory-app-resident", RESIDENT_BYTES, [1 << 29, 1 << 31], [0.5, 2.0];
    the_overview_draws_its_cpu_chart_by_app_from_the_files, "overview", "live-cpu-apps",
        USER_NS, [SECOND_NS / 2, 2 * SECOND_NS], [50.0, 200.0];
    the_overview_draws_its_memory_chart_by_app_from_the_files, "overview",
        "live-memory-app-resident", RESIDENT_BYTES, [1 << 29, 1 << 31], [0.5, 2.0];
    the_overview_draws_its_disk_chart_by_app_from_the_files, "overview", "live-disk-apps",
        DISK_READ_BYTES, [500_000, 2_000_000], [0.5, 2.0];
    the_overview_draws_its_energy_chart_by_app_from_the_files, "overview", "live-power-apps",
        ENERGY_NJ, [500_000_000, 2_000_000_000], [0.5, 2.0];
}

const RANKED_CHARTS: [(&str, &str); 4] = [
    ("cpu", "live-cpu-apps"),
    ("memory", "live-memory-app-resident"),
    ("storage", "live-disk-apps"),
    ("energy", "live-power-apps"),
];

fn ranked_readings(value: i64) -> [i64; PROCESS_READINGS] {
    let mut values = cpu(value);
    values[RESIDENT_BYTES] = value;
    values[DISK_READ_BYTES] = value;
    values[ENERGY_NJ] = value;
    values
}

#[test]
fn each_app_draws_its_own_resident_memory_from_zero() {
    // Shared pages can count in both Apps. Check the plot and its scale on
    // both pages with two Apps resident at the same time.
    let path = recording_of_apps(("resident-lines", 12), RESIDENT_BYTES, [1 << 30, 1 << 31]);
    let mut chart = FilesChart::new(path);

    for route in ["overview", "memory"] {
        let panel = chart_by_app(
            &mut chart,
            route,
            "live-memory-app-resident",
            Range::Last(12),
        );

        let view = crate::charts::Inspection {
            lower: 0,
            selected: 11,
            upper: 11,
        };
        let both = crate::charts::domain(&panel, view, &[]);
        let surge = crate::charts::domain(&panel, view, &["Steady".into()]);

        assert_eq!(both, surge, "{route}");
        assert_eq!(panel.fill, Some(0.0), "{route}");
    }
}

#[test]
fn the_eight_app_leaders_have_distinct_hues() {
    // Compare every pair around the hue circle. Leave the neutral Other out.
    let programs: Vec<_> = (0..8)
        .map(|program| (program, ranked_readings(500_000_000), 0..12))
        .collect();
    let path = recording_of_programs_running("app-hues", apps_with_two_editors, &programs);
    let panel = chart_by_app(
        &mut FilesChart::new(path),
        "overview",
        "live-memory-app-resident",
        Range::Last(12),
    );
    let leaders = &panel.lines[1..];
    assert_eq!(leaders.len(), 8);
    let hue = |color: &str| gpui::Hsla::from(gpui::rgb(crate::charts::color(color))).h;

    for (index, leader) in leaders.iter().enumerate() {
        for earlier in &leaders[..index] {
            let distance = (hue(&leader.color) - hue(&earlier.color)).abs();
            let degrees = distance.min(1.0 - distance) * 360.0;
            assert!(
                degrees >= 18.0,
                "{} and {} are only {degrees} degrees apart",
                leader.color,
                earlier.color
            );
        }
    }
}

#[test]
fn colors_follow_the_apps_when_their_ranks_reverse() {
    // Narrow Overview's range on each resource page until Surge leads on every measure.
    let path = recording_of_programs_running(
        "app-colors",
        two_apps,
        &[
            (0, ranked_readings(800_000_000), 0..10),
            (0, ranked_readings(100_000_000), 10..12),
            (1, ranked_readings(400_000_000), 0..12),
        ],
    );
    let mut chart = FilesChart::new(path);

    for (route, id) in RANKED_CHARTS {
        let before = chart_by_app(&mut chart, "overview", id, Range::Last(12));
        let after = chart_by_app(&mut chart, route, id, Range::Last(2));

        assert_eq!(before.lines[1].name, "Steady", "{route}");
        assert_eq!(after.lines[1].name, "Surge", "{route}");
        assert_ne!(before.lines[1].color, before.lines[2].color, "{route}");
        assert_eq!(after.lines[1].color, before.lines[2].color, "{route}");
        assert_eq!(after.lines[2].color, before.lines[1].color, "{route}");
        assert_eq!(after.lines[0].color, before.lines[0].color, "{route}");
    }
}

#[test]
fn reading_the_energy_leaders_cannot_evict_the_cpu_leaders_colors() {
    // Both Editors lead CPU but miss the eight energy slots. Visit Energy between
    // CPU ranges that swap the Editors' ranks and compare their colors by reading.
    let mut power = cpu(0);
    power[ENERGY_NJ] = 900_000_000;
    let path = recording_of_programs_running(
        "app-colors-apart",
        apps_with_two_editors,
        &[
            (0, cpu(800_000_000), 0..12),
            (1, cpu(900_000_000), 6..12),
            (2, ranked_readings(400_000_000), 0..12),
            (3, ranked_readings(390_000_000), 0..12),
            (4, ranked_readings(380_000_000), 0..12),
            (5, ranked_readings(370_000_000), 0..12),
            (6, ranked_readings(360_000_000), 0..12),
            (7, ranked_readings(350_000_000), 0..12),
            (8, power, 0..12),
            (9, power, 0..12),
        ],
    );
    let mut chart = FilesChart::new(path);
    let before = cpu_by_app(&mut chart, "cpu", Range::Last(12));

    let energy = chart_by_app(&mut chart, "energy", "live-power-apps", Range::Last(12));
    let after = cpu_by_app(&mut chart, "cpu", Range::Last(2));

    assert_eq!(energy.lines.len(), 9);
    assert!(
        !energy
            .lines
            .iter()
            .any(|line| line.name.starts_with("Editor"))
    );
    assert_eq!(before.lines[1].values.last(), Some(&Some(80.0)));
    assert_eq!(after.lines[1].values.last(), Some(&Some(90.0)));
    assert_eq!(after.lines[1].color, before.lines[2].color);
    assert_eq!(after.lines[2].color, before.lines[1].color);
}

#[test]
fn cpu_colors_and_legend_names_distinguish_two_bundles_of_the_same_name() {
    // Keep both Editors identifiable when they exchange ranks and a new leader
    // takes the eighth App's color. Each Editor runs from a different path.
    let path = recording_of_programs_running(
        "cpu-app-colors-duplicate",
        apps_with_two_editors,
        &[
            (0, cpu(800_000_000), 0..12),
            (1, cpu(900_000_000), 6..12),
            (2, cpu(400_000_000), 0..12),
            (3, cpu(390_000_000), 0..12),
            (4, cpu(380_000_000), 0..12),
            (5, cpu(370_000_000), 0..12),
            (6, cpu(360_000_000), 0..12),
            (7, cpu(350_000_000), 0..12),
            (8, cpu(1_200_000_000), 10..12),
        ],
    );
    let mut chart = FilesChart::new(path);
    let before = cpu_by_app(&mut chart, "overview", Range::Last(12));

    let after = cpu_by_app(&mut chart, "overview", Range::Last(2));

    assert_eq!(before.lines[8].name, "H");
    assert_eq!(after.lines[1].name, "New");
    assert_eq!(after.lines[1].color, before.lines[8].color);
    assert_eq!(after.lines[2].values, [Some(90.0); 2]);
    assert_eq!(after.lines[2].color, before.lines[2].color);
    assert_eq!(after.lines[3].color, before.lines[1].color);
    assert_eq!(after.lines[2].name, "Editor (2)");
    assert_eq!(after.lines[3].name, "Editor");
}

#[test]
fn a_new_editor_cannot_inherit_a_hidden_legend_entry_from_an_evicted_editor() {
    // Replace the eighth App with a different bundle of the same name.
    let path = recording_of_programs_running(
        "cpu-app-colors-eviction",
        apps_with_two_editors,
        &[
            (0, cpu(200_000_000), 0..10),
            (1, cpu(500_000_000), 10..12),
            (2, cpu(400_000_000), 0..12),
            (3, cpu(390_000_000), 0..12),
            (4, cpu(380_000_000), 0..12),
            (5, cpu(370_000_000), 0..12),
            (6, cpu(360_000_000), 0..12),
            (7, cpu(350_000_000), 0..12),
            (8, cpu(340_000_000), 0..12),
        ],
    );
    let mut chart = FilesChart::new(path);
    let before = cpu_by_app(&mut chart, "overview", Range::Last(12));
    let after = cpu_by_app(&mut chart, "overview", Range::Last(2));

    assert_eq!(before.lines[8].name, "Editor");
    assert_eq!(after.lines[1].name, "Editor");
    assert_ne!(
        crate::live_chart_view::chart_legend_key(&before, 8),
        crate::live_chart_view::chart_legend_key(&after, 1)
    );
}

#[test]
fn cpu_legend_keeps_the_second_editor_identifiable_after_the_first_leaves() {
    // Narrow the range past the first Editor's exit and check the remaining
    // line still answers to the name used by its legend control.
    let path = recording_of_programs_running(
        "cpu-app-colors-exit",
        apps_with_two_editors,
        &[(0, cpu(800_000_000), 0..10), (1, cpu(500_000_000), 0..12)],
    );
    let mut chart = FilesChart::new(path);
    let before = cpu_by_app(&mut chart, "overview", Range::Last(12));

    let after = cpu_by_app(&mut chart, "overview", Range::Last(2));

    assert_eq!(before.lines[2].name, "Editor (2)");
    assert_eq!(after.lines[1].name, before.lines[2].name);
    assert_eq!(after.lines[1].color, before.lines[2].color);
}

fn apps_with_two_editors(program: u32) -> Program<'static> {
    let paths = [
        "/Applications/Editor.app",
        "/Tools/Editor.app",
        "/C.app",
        "/D.app",
        "/E.app",
        "/F.app",
        "/G.app",
        "/H.app",
        "/New.app",
        "/Power.app",
    ];
    Program {
        executable_name: b"main",
        app_path: Some(paths[usize::try_from(program).unwrap()].as_bytes()),
    }
}

fn cpu_by_app(
    chart: &mut FilesChart,
    route: &'static str,
    range: Range,
) -> std::rc::Rc<crate::data::Panel> {
    chart_by_app(chart, route, "live-cpu-apps", range)
}

fn chart_by_app(
    chart: &mut FilesChart,
    route: &'static str,
    id: &str,
    range: Range,
) -> std::rc::Rc<crate::data::Panel> {
    chart
        .read(
            route,
            Laid::Newest(range),
            wall_second(MORNING + 12),
            &app_chosen(None),
        )
        .unwrap();
    chart
        .panels
        .iter()
        .find(|panel| panel.id == id)
        .unwrap()
        .clone()
}

#[test]
fn the_cpu_page_ranks_its_chart_by_app_over_the_range_it_shows() {
    // Goal: the CPU page's chart by App draws the Apps that led the range it shows, though the
    // page reads the 15 minutes its heatmap shows too (TASK-224.6 review, spec finding F1).
    // Method: append ticks 0 to 11 of one run, Steady's process at half a core each tick and
    // Surge's at two cores in ticks 0 and 1 alone, and read the last four seconds a second after
    // the newest, where Surge read nothing.
    let path = recording_of_apps_surging(
        ("cpu_ranks_shown_range", 12),
        MORNING,
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
        0..2,
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 12),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(
        app_lines(&chart, "live-cpu-apps"),
        Some(vec![
            ("Other".into(), vec![None; 4]),
            ("Steady".into(), vec![Some(50.0); 4])
        ])
    );
}

#[test]
fn returning_to_overview_reads_the_held_ranking_before_the_offscreen_histories() {
    // Goal: returning from Apps keeps the held ranking without reading offscreen histories.
    // Method: hold Surge's last second and compare the return and a scroll with a full read.
    let path = recording_of_apps(
        ("overview-return", 30),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;
    let now = wall_second(MORNING + 30);
    let window = Laid::Held(TimeWindow {
        first: MORNING,
        span: 900,
    });
    let mut chosen = app_chosen(None);
    chosen.second = Some(MORNING + 29);
    chart.read("overview", window, now, &chosen).unwrap();
    let history = app_lines(&chart, "live-cpu-apps").unwrap();
    assert_eq!(history.len(), 3);
    chart.window.drew("overview", ["live-cpu".into()].into());
    chart.window.drew("apps", ["live-app-cpu".into()].into());

    chart.read("overview", window, now, &chosen).unwrap();

    assert!(chart.points.app_measures().is_empty());
    assert_eq!(
        ranking_entries(&chart, Metric::Cpu),
        Some(&vec![
            measured_entry((SURGE, "Surge"), 2 * SECOND_NS, Some(200.0)),
            measured_entry((STEADY, "Steady"), SECOND_NS / 2, Some(50.0)),
        ])
    );
    chart
        .window
        .drew("overview", ["live-cpu-apps".into()].into());
    assert!(!chart.read_for_frame(&chosen));
    chart.read("overview", window, now, &chosen).unwrap();
    assert_eq!(app_lines(&chart, "live-cpu-apps"), Some(history));
    assert!(chart.read_for_frame(&chosen));
}

#[test]
fn the_cpu_page_draws_its_chart_by_app_where_its_charts_read_spans() {
    // Goal: the CPU page's chart by App draws from the files each App's CPU over each span where
    // the charts read spans rather than seconds, so an App that took CPU in the newest seconds
    // alone draws in the newest span alone (TASK-224 AC #8; TASK-224.6 review, testing finding
    // 2).
    // Method: append 30 ticks, Steady's process at half a core each second and Surge's at two
    // cores in the last two, and read the CPU page over its 15 minutes of history on a plot 90
    // pixels wide, which draws ten-second spans, a second after the newest.
    let path = recording_of_apps(
        (
            "the_cpu_page_draws_its_chart_by_app_where_its_charts_read_spans",
            30,
        ),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;

    chart
        .read(
            "cpu",
            Laid::Newest(Range::History),
            wall_second(MORNING + 30),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(
        app_lines(&chart, "live-cpu-apps"),
        Some(vec![
            ("Other".into(), vec![None; 3]),
            ("Steady".into(), vec![Some(50.0); 3]),
            ("Surge".into(), vec![None, None, Some(40.0)]),
        ])
    );
}

#[test]
fn the_cpu_page_s_chart_by_app_ranks_only_the_spans_it_draws() {
    // Goal: where the charts read spans, the CPU page's chart by App ranks its Apps over the
    // whole spans it draws, so an App whose CPU lies only in the span the range's start cuts,
    // which the chart draws nothing of, draws no line of its own (TASK-224.7, spec F6).
    // Method: append 30 ticks, Steady's process at half a core each second and Surge's at two
    // cores in ticks 5 to 7 alone, and read the CPU page over the 15 minutes from tick 5 on a plot
    // 90 pixels wide, which draws ten-second spans from tick 10, and read the chart's line names.
    let path = recording_of_apps_surging(
        (
            "the_cpu_page_s_chart_by_app_ranks_only_the_spans_it_draws",
            30,
        ),
        MORNING,
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
        5..8,
    );
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;
    let window = TimeWindow {
        first: MORNING + 5,
        span: 900,
    };

    chart
        .read(
            "cpu",
            Laid::Held(window),
            wall_second(MORNING + 30),
            &app_chosen(None),
        )
        .unwrap();

    let names = app_lines(&chart, "live-cpu-apps")
        .map(|lines| lines.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
    assert_eq!(names, Some(vec!["Other".to_owned(), "Steady".to_owned()]));
}

#[gpui::test]
fn the_cpu_legend_marks_each_partial_app_and_other_as_a_subtotal(cx: &mut TestAppContext) {
    // Goal: a chart cannot present partial CPU as every process's work.
    // Method: leave one measured and one refused process in each of Steady and Other,
    // then read both legends and the combined amount on the rendered CPU chart.
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = 500_000_000;
    let known = Usage::read(values);
    let mut refused = known;
    refused.withhold(USER_NS, Absence::Refused);
    let path = recording_of_usages(
        "partial-app-and-other",
        &[
            (100, 0, known, Attribution::App),
            (101, 0, refused, Attribution::App),
            (102, PROGRAM_UNREAD, known, Attribution::App),
            (103, PROGRAM_UNREAD, refused, Attribution::App),
        ],
    );

    let (page, mut context) =
        super::tests::window_from_files_on(cx, "cpu", path.clone(), MORNING + 6);
    super::hold_tests::show_every_chart(&mut context);
    let amount = page.read_with(&context, |page, _| {
        let chart = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu-apps")
            .unwrap();
        page.chart_accessibility_reading(chart).1
    });

    assert!(amount.contains("; 100% subtotal;"), "{amount}");
    for label in [
        "chart-legend:live-cpu-apps:Steady:50% subtotal",
        "chart-legend:live-cpu-apps:Other:50% subtotal",
    ] {
        assert!(context.debug_bounds(label).is_some(), "{label}");
    }
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);

    let (page, mut context) = super::tests::window_from_files_on(cx, "apps", path, MORNING + 6);
    super::hold_tests::show_every_chart(&mut context);
    let reading = "chart-reading:live-app-cpu:50% subtotal";
    assert!(context.debug_bounds(reading).is_some());
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[test]
fn the_cpu_page_s_chart_by_app_draws_the_processes_of_no_app_as_other() {
    // Goal: the CPU page's chart by App draws no line for the processes whose program the
    // collector could not read, since they belong to no App, and counts them in Other, as the
    // Top apps cards and the App list do (TASK-224.6 review, spec finding F3).
    // Method: append ticks 0 to 5, each with Steady's process and one process of no program, each
    // at half a core, and read the CPU page's last four seconds a second after the newest.
    let processes = [
        (100, 0, SECOND_NS / 2, Attribution::App),
        (101, PROGRAM_UNREAD, SECOND_NS / 2, Attribution::App),
    ];
    let path = recording_of_processes("cpu_chart_draws_no_app_as_other", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(
        app_lines(&chart, "live-cpu-apps"),
        Some(vec![
            ("Other".into(), vec![Some(50.0); 4]),
            ("Steady".into(), vec![Some(50.0); 4])
        ])
    );
}

macro_rules! whole_mac_total_cases {
    ($($name:ident, $route:literal, $id:literal, $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the CPU and Disk I/O charts by App draw from the files the whole Mac's total
            // as a dashed line beside the Apps, on the Apps' scale, and the other charts by App
            // draw none (TASK-224.6 scenario 7).
            // Method: append ticks 0 to 5, each with two CPUs at 50% and 25% busy and a disk
            // reading 1 MB and writing 2 MB, and read the last four seconds a second after the
            // newest.
            let path = recording_of_apps((stringify!($name), 6), USER_NS, [1, 1]);
            let mut chart = FilesChart::new(path);
            let now = wall_second(MORNING + 6);

            chart.read($route, Laid::Newest(Range::Last(4)), now, &app_chosen(None)).unwrap();

            let expected: Vec<(&str, f32)> = $expected;
            assert_eq!(
                dashed_lines(&chart, $id),
                Some(
                    expected
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), vec![Some(value); 4]))
                        .collect()
                )
            );
        }
    )*};
}

whole_mac_total_cases! {
    the_cpu_chart_by_app_draws_every_cpu_s_busy_share_added_up, "cpu", "live-cpu-apps",
        vec![("All CPU", 75.0)];
    the_disk_chart_by_app_draws_the_bytes_every_disk_read_and_wrote, "storage",
        "live-disk-apps", vec![("All disk I/O", 3.0)];
    the_power_chart_by_app_draws_no_whole_mac_total, "energy", "live-power-apps", vec![];
    the_memory_chart_by_app_draws_no_whole_mac_total, "memory", "live-memory-app-resident",
        vec![];
}

macro_rules! app_chart_reading_cases {
    ($(
        $name:ident, $route:literal, $id:literal, $reading:expr, $values:expr, $expected:expr;
    )*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Read each App's resident memory separately and the rates together,
            // with the whole Mac's total where the chart draws one.
            // Method: append six ticks ending a second before the page's clock, Steady's process
            // at one reading each tick and Surge's at four times it in the last two, open the page
            // over the files, tick it, and read the end of the chart's accessibility reading,
            // after the second it names.
            let recording =
                recording_of_apps_from((stringify!($name), 6), MORNING, $reading, $values);
            let page = page_from_files_on(cx, $route, recording, MORNING + 6);

            super::tests::tick_and_read(cx, &page);

            let reading = page.read_with(cx, |page, _| {
                let panel = page.panels.iter().find(|panel| panel.id == $id).unwrap();
                page.chart_accessibility_reading(panel).1
            });
            let expected: &[&str] = &$expected;
            let parts: Vec<&str> = reading.split("; ").collect();
            assert_eq!(parts[2..], *expected);
        }
    )*};
}

app_chart_reading_cases! {
    the_cpu_chart_by_app_reads_every_app_and_all_cpu_from_the_files, "cpu", "live-cpu-apps",
        USER_NS, [SECOND_NS / 2, 2 * SECOND_NS], ["250% all Apps", "All CPU: 75%"];
    the_disk_chart_by_app_reads_every_app_and_all_disk_io_from_the_files, "storage",
        "live-disk-apps", DISK_READ_BYTES, [500_000, 2_000_000],
        ["2.5 MB/s all Apps", "All disk I/O: 3 MB/s"];
    the_power_chart_by_app_reads_every_app_from_the_files, "energy", "live-power-apps",
        ENERGY_NJ, [500_000_000, 2_000_000_000], ["2.5 W all Apps"];
    the_memory_chart_names_each_apps_resident_memory, "memory",
        "live-memory-app-resident", RESIDENT_BYTES, [1 << 29, 1 << 31],
        ["Other: Unavailable", "Surge: 2 GiB", "Steady: 512 MiB"];
}

macro_rules! ranking_help_cases {
    ($($name:ident, $route:literal, $id:literal, $reading:expr, $ranked_by:literal;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the help of a page's chart by App says how the files ranked the Apps that
            // draw lines of their own, a rate's by their mean and a gauge's by their highest
            // reading (TASK-224 AC #8; TASK-224.6 review, testing finding 9).
            // Method: append ticks 0 to 5 of Steady and Surge under the chart's measure, read the
            // last four seconds, and read the chart's help.
            let path = recording_of_apps((stringify!($name), 6), $reading, [1 << 20, 1 << 22]);
            let mut chart = FilesChart::new(path);
            let now = wall_second(MORNING + 6);

            chart.read($route, Laid::Newest(Range::Last(4)), now, &app_chosen(None)).unwrap();

            let panel = chart.panels.iter().find(|panel| panel.id == $id).unwrap();
            let ranked = concat!("The eight Apps with the ", $ranked_by, " over the range shown");
            assert!(panel.help.as_ref().unwrap().contains(ranked));
        }
    )*};
}

ranking_help_cases! {
    the_cpu_chart_by_app_says_it_ranks_its_apps_by_their_mean, "cpu", "live-cpu-apps", USER_NS,
        "highest mean";
    the_memory_chart_by_app_says_it_ranks_its_apps_by_their_highest_reading, "memory",
        "live-memory-app-resident", RESIDENT_BYTES, "highest reading";
}

#[test]
fn a_chart_by_app_says_its_points_are_means_and_where_a_short_lived_app_is_found() {
    // Goal: a reader who finds no line for an App that ran for a short peak learns from the help
    // of a chart by App the files draw that its points are means, and where that App is named.
    // Method: append ticks 0 to 5 of Steady and Surge, read the CPU page's last four seconds, and
    // read the help of its chart by App.
    let path = recording_of_apps(("files-app-chart-help", 6), USER_NS, [1 << 20, 1 << 22]);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let panel = chart
        .panels
        .iter()
        .find(|panel| panel.id == "live-cpu-apps")
        .unwrap();
    let help = panel.help.as_ref().unwrap();
    assert!(
        help.contains("the App's mean over the seconds it covers"),
        "{help}"
    );
    assert!(
        help.contains("hold the highest reading from the Data table of the Mac's chart"),
        "{help}"
    );
}

macro_rules! process_power_cases {
    ($($name:ident, $ticks:literal, $range:expr, $plot_pixels:expr, $shown:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the Energy page's Process power card reads from the files the power every App
            // spent at the second the readouts read, the newest, whatever the charts read
            // (TASK-224.6 scenario 7).
            // Method: append `$ticks` ticks, Steady's process spending half a joule each second
            // and Surge's two joules in the last two, and read the page with the charts `$shown`
            // names in view, or every chart where it names none, on a plot `$plot_pixels` wide over
            // `$range` a second after the newest, whose readouts read the last tick.
            let path = recording_of_apps(
                (stringify!($name), $ticks),
                ENERGY_NJ,
                [500_000_000, 2_000_000_000],
            );
            let mut chart = FilesChart::new(path);
            chart.window.plot_pixels = $plot_pixels;
            let shown: Option<&[&str]> = $shown;
            chart.window.shown = shown.map(|ids| DrawnCharts {
                route: "energy",
                ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            });

            let now = wall_second(MORNING + $ticks);
            chart.read("energy", Laid::Newest($range), now, &app_chosen(None)).unwrap();

            assert_eq!(
                chart.summary.as_ref().map(|summary| &summary[APPS_POWER_KEY]),
                Some(&json!(2.5))
            );
        }
    )*};
}

process_power_cases! {
    the_energy_page_reads_the_power_every_app_spent_at_its_newest_second, 6, Range::Last(4),
        OVERVIEW_PLOT_PIXELS, None;
    // Ninety pixels draw 15 minutes in ten-second spans, of which 30 ticks fill three.
    the_energy_page_reads_the_power_every_app_spent_where_its_charts_read_spans, 30,
        Range::History, 90, None;
    the_energy_page_reads_the_power_every_app_spent_with_its_chart_by_app_out_of_view, 6,
        Range::Last(4), OVERVIEW_PLOT_PIXELS, Some(&["live-power"]);
}

#[test]
fn the_process_power_card_keeps_the_held_tick_when_the_clock_repeats() {
    // Goal: a full watt and an idle tick at the same second each stay exact.
    // Method: hold each tick on the Energy page before and after the minute seals.
    let path = recording_path("held-process-power");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for (tick, energy) in [(0, 0), (1, SECOND_NS), (2, 0)] {
        tick_at(&mut second, MORNING + tick.min(1), tick);
        apps_processes_push(&mut second, ENERGY_NJ, [Some(energy), None]);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    let mut watts = |tick| {
        let mut chosen = app_chosen(None);
        chosen.second = Some(MORNING + 1);
        chosen.name = Some(ReadingName {
            wall_second: MORNING + 1,
            run: [1; 16],
            part: 0,
            tick,
        });
        let window = TimeWindow {
            first: MORNING,
            span: 3,
        };
        chart
            .read(
                "energy",
                Laid::Held(window),
                wall_second(MORNING + 3),
                &chosen,
            )
            .unwrap();
        chart.summary.as_ref().unwrap()[APPS_POWER_KEY].as_f64()
    };

    let open = [watts(1), watts(2)];
    super::hold_tests::process_started(&recording, MORNING + 120);
    let sealed = [watts(1), watts(2)];

    assert_eq!(open, [Some(1.0), Some(0.0)]);
    assert_eq!(sealed, open);
}

#[test]
fn the_process_power_card_distinguishes_a_subtotal_and_a_gap_from_idle() {
    // Goal: a missing reading does not silently contribute zero power.
    // Method: read two idle processes, then a loss, then two losses, then two refusals.
    let path = recording_path("files-power-refused");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for (tick, unavailable, cause) in [
        (0, 0, Absence::NoBaseline),
        (1, 0, Absence::Gone),
        (2, 1, Absence::Gone),
        (3, 2, Absence::Gone),
        (4, 2, Absence::Refused),
    ] {
        tick_at(&mut second, MORNING + tick, tick);
        apps_processes_push(&mut second, ENERGY_NJ, [Some(0), Some(0)]);
        for process in second.processes.iter_mut().take(unavailable) {
            process.usage.withhold(ENERGY_NJ, cause);
        }
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    let mut card = |tick| {
        let mut chosen = app_chosen(None);
        chosen.second = Some(MORNING + tick);
        let window = TimeWindow {
            first: MORNING,
            span: 5,
        };
        chart
            .read(
                "energy",
                Laid::Held(window),
                wall_second(MORNING + 5),
                &chosen,
            )
            .unwrap();
        let summary = chart.summary.as_ref().unwrap();
        let cards = crate::live_views::summary::cards_of_summary("energy", summary);
        cards
            .into_iter()
            .find(|card| card.label == "Process power")
            .unwrap()
    };

    let idle = card(1);
    let partial = card(2);
    let missing = card(3);
    let refused = card(4);

    assert_eq!(idle.reading, "0 W");
    assert_eq!(partial.reading, idle.reading);
    assert_eq!(partial.note, "Subtotal · 1 missing");
    assert_eq!(missing.reading, "Unavailable");
    assert_eq!(missing.note, "2 missing");
    assert_eq!(refused.reading, "Unavailable");
    assert_eq!(refused.note, "2 refused");
}

#[test]
fn the_energy_page_reads_no_power_of_the_apps_at_a_newest_second_after_a_missed_tick() {
    // Goal: the Energy page's Process power card reads nothing where the Apps hold no energy of
    // the second the readouts read, and not the power of an older second, since the first tick
    // after a missed tick has no rate (TASK-224.6 scenario 7; review, testing finding 9).
    // Method: append ticks 0 to 3 and 5, Steady and Surge spending energy in each but tick 5, and
    // read the last four seconds a second after tick 5, whose readouts read tick 5.
    let path = recording_of_apps_after_a_missed_tick("the_energy_page_reads_no_power_of_the_apps");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "energy",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(
        chart
            .summary
            .as_ref()
            .map(|summary| &summary[APPS_POWER_KEY]),
        Some(&json!(null))
    );
}

macro_rules! top_apps_cases {
    ($($name:ident, $route:literal, $metric:expr, $reading:expr, [$steady:expr, $surge:expr],
        [$steady_ranked:expr, $surge_ranked:expr];)*) => {$(
        #[test]
        fn $name() {
            // Goal: the page's Top apps card ranks from the files the Apps of the newest second,
            // highest first, each with what it read and how many of its processes the files
            // measured, in the card's units (TASK-224.6 scenario 8).
            // Method: append ticks 0 to 5, Steady's process at one reading each tick and Surge's
            // at four times it in ticks 4 and 5 alone, and read the last four seconds a second
            // after the newest, whose newest second ranks Surge above Steady.
            let path = recording_of_apps((stringify!($name), 6), $reading, [$steady, $surge]);
            let mut chart = FilesChart::new(path);
            let now = wall_second(MORNING + 6);

            chart.read($route, Laid::Newest(Range::Last(4)), now, &app_chosen(None)).unwrap();

            let (surge_amount, surge_rate) = $surge_ranked;
            let (steady_amount, steady_rate) = $steady_ranked;
            assert_eq!(
                ranking_entries(&chart, $metric),
                Some(&vec![
                    measured_entry((SURGE, "Surge"), surge_amount, surge_rate),
                    measured_entry((STEADY, "Steady"), steady_amount, steady_rate),
                ])
            );
        }
    )*};
}

top_apps_cases! {
    the_cpu_page_ranks_its_top_apps_from_the_files, "cpu", Metric::Cpu, USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS], [(SECOND_NS / 2, Some(50.0)), (2 * SECOND_NS, Some(200.0))];
    the_storage_page_ranks_its_top_apps_from_the_files, "storage", Metric::Disk,
        DISK_READ_BYTES, [500_000, 2_000_000],
        [(500_000, Some(500_000.0)), (2_000_000, Some(2_000_000.0))];
    the_energy_page_ranks_its_top_apps_from_the_files, "energy", Metric::Power, ENERGY_NJ,
        [500_000_000, 2_000_000_000], [(500_000_000, Some(0.5)), (2_000_000_000, Some(2.0))];
    the_memory_page_ranks_its_top_apps_from_the_files, "memory", Metric::Resident,
        RESIDENT_BYTES, [1 << 29, 1 << 31], [(1 << 29, None), (1 << 31, None)];
    the_overview_ranks_its_cpu_top_apps_from_the_files, "overview", Metric::Cpu, USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS], [(SECOND_NS / 2, Some(50.0)), (2 * SECOND_NS, Some(200.0))];
    the_overview_ranks_its_disk_top_apps_from_the_files, "overview", Metric::Disk,
        DISK_READ_BYTES, [500_000, 2_000_000],
        [(500_000, Some(500_000.0)), (2_000_000, Some(2_000_000.0))];
    the_overview_ranks_its_power_top_apps_from_the_files, "overview", Metric::Power, ENERGY_NJ,
        [500_000_000, 2_000_000_000], [(500_000_000, Some(0.5)), (2_000_000_000, Some(2.0))];
    the_overview_ranks_its_memory_top_apps_from_the_files, "overview", Metric::Resident,
        RESIDENT_BYTES, [1 << 29, 1 << 31], [(1 << 29, None), (1 << 31, None)];
}

macro_rules! top_apps_read_cases {
    ($($name:ident, $ticks:literal, $range:expr, $plot_pixels:expr, $shown:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the CPU page's Top apps card ranks from the files the Apps of the newest
            // second, whatever the charts read (TASK-224.6 scenario 8).
            // Method: append `$ticks` ticks, Steady's process at half a core each second and
            // Surge's at two cores in the last two, and read the page with the charts `$shown`
            // names in view, or every chart where it names none, on a plot `$plot_pixels` wide
            // over `$range` a second after the newest.
            let values = [SECOND_NS / 2, 2 * SECOND_NS];
            let path = recording_of_apps((stringify!($name), $ticks), USER_NS, values);
            let mut chart = FilesChart::new(path);
            chart.window.plot_pixels = $plot_pixels;
            let shown: Option<&[&str]> = $shown;
            chart.window.shown = shown.map(|ids| DrawnCharts {
                route: "cpu",
                ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            });

            let now = wall_second(MORNING + $ticks);
            chart.read("cpu", Laid::Newest($range), now, &app_chosen(None)).unwrap();

            assert_eq!(
                ranking_entries(&chart, Metric::Cpu),
                Some(&vec![
                    measured_entry((SURGE, "Surge"), 2 * SECOND_NS, Some(200.0)),
                    measured_entry((STEADY, "Steady"), SECOND_NS / 2, Some(50.0)),
                ])
            );
        }
    )*};
}

top_apps_read_cases! {
    // Ninety pixels draw 15 minutes in ten-second spans, of which 30 ticks fill three.
    the_cpu_page_ranks_its_top_apps_where_its_charts_read_spans, 30, Range::History, 90, None;
    the_cpu_page_ranks_its_top_apps_with_its_chart_by_app_out_of_view, 6, Range::Last(4),
        OVERVIEW_PLOT_PIXELS, Some(&["live-cpu"]);
}

#[test]
fn the_top_apps_count_the_processes_of_no_app_apart_from_the_apps() {
    // Goal: the Top apps cards of a page the files draw count the processes whose program the
    // collector could not read apart, as ungrouped processes, and rank no App of them, as the
    // cards of the live Mac do (TASK-224.6 scenario 8).
    // Method: append ticks 0 to 5, each with Steady's process and one process of no program,
    // each at half a core, and read the CPU page's last four seconds a second after the newest.
    let processes = [
        (100, 0, SECOND_NS / 2, Attribution::App),
        (101, PROGRAM_UNREAD, SECOND_NS / 2, Attribution::App),
    ];
    let path = recording_of_processes("the_top_apps_count_the_processes_of_no_app", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let top = chart.rankings.as_ref().map(|apps| &apps.top);
    assert_eq!(
        top.map(|top| (
            top.app_count,
            top.ungrouped_members,
            &top.metrics[0].entries
        )),
        Some((
            1,
            1,
            &vec![measured_entry(
                (STEADY, "Steady"),
                SECOND_NS / 2,
                Some(50.0)
            )]
        ))
    );
}

#[test]
fn the_top_apps_rank_no_app_by_gpu_time() {
    // Goal: the Top apps a page the files draw reads rank no App by GPU time, which the files
    // keep for no App, while they rank the Apps by CPU (TASK-224 AC #12; TASK-224.6 scenario 12).
    // Method: append ticks 0 to 5 of Steady's process at half a core, read the Overview's last
    // four seconds a second after the newest, and count the Apps its CPU and GPU cards rank.
    let processes = [(100, 0, SECOND_NS / 2, Attribution::App)];
    let path = recording_of_processes("the_top_apps_rank_no_app_by_gpu_time", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "overview",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let top = chart.rankings.as_ref().map(|apps| &apps.top);
    let ranked = |metric: Metric| {
        let ranking = top?
            .metrics
            .iter()
            .find(|ranking| ranking.metric == metric)?;
        Some(ranking.entries.len())
    };
    assert_eq!(
        (ranked(Metric::Cpu), ranked(Metric::Gpu)),
        (Some(1), Some(0))
    );
}

#[test]
fn the_top_apps_count_apart_the_apps_and_processes_the_files_could_not_measure() {
    // Goal: a Top apps card of a page the files draw ranks no App whose processes all went
    // unmeasured, counting it unavailable, since an unknown reading is not an idle App, and
    // counts the unmeasured processes of the Apps it ranks, as the live Mac's cards do
    // (TASK-224.6 scenario 8).
    // Method: append ticks 0 to 5, each with Steady's process at half a core, two of Surge's at
    // two cores and one core, the second of which exec'd so the collector withheld its CPU time,
    // and one of Quiet's, withheld too, and read the CPU page's last four seconds a second after
    // the newest.
    let processes = [
        (100, 0, SECOND_NS / 2, Attribution::App),
        (101, 1, 2 * SECOND_NS, Attribution::App),
        (102, 1, SECOND_NS, Attribution::WithheldAcrossExec),
        (103, 2, SECOND_NS, Attribution::WithheldAcrossExec),
    ];
    let path = recording_of_processes("the_top_apps_count_apart_the_apps", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "cpu",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let mut surge = measured_entry((SURGE, "Surge"), 2 * SECOND_NS, Some(200.0));
    surge.evidence.missing = 1;
    assert_eq!(
        chart.rankings.as_ref().map(|apps| &apps.top.metrics[0]),
        Some(&Ranking {
            metric: Metric::Cpu,
            entries: vec![
                surge,
                measured_entry((STEADY, "Steady"), SECOND_NS / 2, Some(50.0))
            ],
            unavailable: 1,
            overflowed: 0,
            partial: 1,
            evidence: recording_files::read::Evidence {
                measured: 2,
                missing: 2,
                ..Default::default()
            },
        })
    );
}

#[gpui::test]
fn a_files_page_s_top_apps_open_an_app_at_the_newest_reading(cx: &mut TestAppContext) {
    // Goal: an App picked on a Top apps card of a page the files draw opens at the reading the
    // files ranked it at, named as the files name it, so a second another run read too opens at
    // that reading (TASK-224.6 scenario 8; GLOSSARY Hold).
    // Method: append six ticks of one minute file ending a second before the page's clock, open
    // the CPU page over the files, tick it, and read what its cards rank and the reading they
    // name.
    let recording = recording_of_apps_from(
        ("a_files_page_s_top_apps_open_an_app", 6),
        MORNING,
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let page = page_from_files_on(cx, "cpu", recording, MORNING + 6);

    super::tests::tick_and_read(cx, &page);

    let reading = page.read_with(cx, |page, _| {
        page.ranking_reading()
            .map(|(top, target)| (top.metrics[0].entries.len(), target))
    });
    assert_eq!(
        reading,
        Ok((
            2,
            Target::of_name(ReadingName {
                wall_second: MORNING + 5,
                run: [1; 16],
                part: 0,
                tick: 5,
            })
        ))
    );
}

#[test]
fn overview_and_memory_both_name_resident_memory_in_the_chart_title() {
    // Keep the memory measure explicit even where Overview shortens other titles.
    // Method: append six ticks of Steady and Surge, read the Overview and each page that owns a
    // chart by App, and read the title of each chart by App they draw.
    let path = recording_of_apps(("overview_titles_its_charts_by_app", 6), USER_NS, [1, 1]);
    let mut chart = FilesChart::new(path);
    let now = wall_second(MORNING + 6);
    let charts_by_app = [
        "live-cpu-apps",
        "live-memory-app-resident",
        "live-disk-apps",
        "live-power-apps",
    ];

    let mut titles = Vec::new();
    for route in ["overview", "cpu", "memory", "storage", "energy"] {
        chart
            .read(route, Laid::Newest(Range::Last(4)), now, &app_chosen(None))
            .unwrap();
        let by_app = chart.panels.iter();
        let by_app = by_app.filter(|panel| charts_by_app.contains(&panel.id.as_str()));
        titles.extend(by_app.map(|panel| (route, panel.title.clone())));
    }

    let expected = [
        ("overview", "CPU by app"),
        ("overview", "Resident memory by app"),
        ("overview", "Disk by app"),
        ("overview", "Energy by app"),
        ("cpu", "CPU by app"),
        ("memory", "Resident memory by app"),
        ("storage", "Disk I/O by app"),
        ("energy", "Process power by app"),
    ];
    let expected = expected.map(|(route, title)| (route, title.to_owned()));
    assert_eq!(titles, expected);
}

#[gpui::test]
fn overview_s_chart_by_app_draws_the_apps_that_led_the_range_picked(cx: &mut TestAppContext) {
    // Goal: Overview's CPU chart by App draws on a line of its own an App that ran only in the
    // older part of the hour once the reader picks the hour, though the newest fifteen minutes
    // leave it out, so the charts by App follow the range the reader picks.
    // Method: append 1,000 ticks of one run, Steady's process at half a core each tick and
    // Surge's at two cores in ticks 0 and 1 alone, open Overview over the files a second after
    // the newest, tick it, and read the CPU chart by App's lines before and after picking the
    // hour.
    let recording = recording_of_apps_surging(
        ("overview_draws_the_apps_that_led_the_range_picked", 1_000),
        MORNING,
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
        0..2,
    );
    let page = page_from_files_on(cx, "overview", recording, MORNING + 1_000);
    super::tests::tick_and_read(cx, &page);
    let fifteen_minutes = cpu_by_app_line_names(cx, &page);

    page.update(cx, |page, cx| page.set_range(Range::Last(3_600), cx));
    cx.run_until_parked();

    let hour = cpu_by_app_line_names(cx, &page);
    assert_eq!(fifteen_minutes, ["Other", "Steady", "All CPU"]);
    assert_eq!(hour, ["Other", "Steady", "Surge", "All CPU"]);
}

/// The names of the lines of `page`'s CPU chart by App, in the order it draws them.
fn cpu_by_app_line_names(cx: &mut TestAppContext, page: &Entity<LiveDashboard>) -> Vec<String> {
    page.read_with(cx, |page, _| {
        let chart = page.panels.iter().find(|panel| panel.id == "live-cpu-apps");
        let lines = chart.expect("the CPU chart by App").lines.iter();
        lines.map(|line| line.name.clone()).collect()
    })
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from `MORNING`, as
/// `recording_of_apps_from` appends them.
pub(super) fn recording_of_apps(
    label_and_ticks: (&str, u64),
    reading: usize,
    values: [u64; 2],
) -> PathBuf {
    recording_of_apps_from(label_and_ticks, MORNING, reading, values)
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from wall second `first`, as
/// `recording_of_apps_surging` appends them with Surge in the last two ticks alone.
fn recording_of_apps_from(
    label_and_ticks: (&str, u64),
    first: u64,
    reading: usize,
    values: [u64; 2],
) -> PathBuf {
    let ticks = label_and_ticks.1;
    recording_of_apps_surging(label_and_ticks, first, reading, values, ticks - 2..ticks)
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from wall second `first`, each
/// reading the Mac's power, two CPUs at 50% and 25% busy and one disk reading 1 MB and writing
/// 2 MB, in which Steady's process reads `steady` in process reading `reading` each tick, and
/// Surge's reads `surge` in ticks `surging` alone.
fn recording_of_apps_surging(
    (label, ticks): (&str, u64),
    first: u64,
    reading: usize,
    [steady, surge]: [u64; 2],
    surging: std::ops::Range<u64>,
) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..ticks {
        tick_at(&mut second, first + tick, tick);
        second.machine.push(files_value("power_watts", 0, 17.5));
        second.machine.extend(whole_mac_busy_and_disk());
        let surge = surging.contains(&tick).then_some(surge);
        apps_processes_push(&mut second, reading, [Some(steady), surge]);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// Adds to `second` Steady's process reading `values[0]` in process reading `reading`, and
/// Surge's reading `values[1]`, leaving out the process of a value of none.
fn apps_processes_push(second: &mut Second, reading: usize, values: [Option<u64>; 2]) {
    for (program, value) in (0_u32..).zip(values) {
        let Some(value) = value else {
            continue;
        };
        let mut readings = [0; PROCESS_READINGS];
        readings[reading] = i64::try_from(value).unwrap();
        second.processes.push(app_process(program, readings));
    }
}

/// The one process of program `program`, attributed to its App, which read `values`.
pub(super) fn app_process(program: u32, values: [i64; PROCESS_READINGS]) -> SecondProcess {
    SecondProcess {
        identity: ProcessIdentity {
            pid: 100 + i32::try_from(program).unwrap(),
            unique_id: 100 + u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// A recording of ticks 0 to 3 and 5 of one run, a second apart from `MORNING`, tick 4 missed,
/// each reading the Mac's power, in which Steady's process spends half a joule and Surge's two
/// joules each tick but tick 5, the first after the missed tick, whose energy neither has.
fn recording_of_apps_after_a_missed_tick(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in [0, 1, 2, 3, 5] {
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(files_value("power_watts", 0, 17.5));
        apps_processes_push(
            &mut second,
            ENERGY_NJ,
            [Some(500_000_000), Some(2_000_000_000)],
        );
        if tick == 5 {
            second.tick.elapsed_ns = None;
            for process in &mut second.processes {
                process.usage.withhold(ENERGY_NJ, Absence::NoBaseline);
            }
        }
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// The readings of a second of two CPUs at 50% and 25% busy and one disk, of a complete scan,
/// reading 1 MB and writing 2 MB.
fn whole_mac_busy_and_disk() -> Vec<MachineValue> {
    let mut machine = Vec::new();
    for (cpu, busy) in [(0, 50.0), (1, 25.0)] {
        machine.push(files_value("cpu_user_ticks", cpu, busy));
        machine.push(files_value("cpu_system_ticks", cpu, 0.0));
        machine.push(files_value("cpu_nice_ticks", cpu, 0.0));
        machine.push(files_value("cpu_idle_ticks", cpu, 100.0 - busy));
    }
    machine.extend([
        files_value("disks_scan_state", 0, 0.0),
        files_value("disk_failed", 0, 0.0),
        files_value("disk_read_bytes", 0, 1_000_000.0),
        files_value("disk_written_bytes", 0, 2_000_000.0),
    ]);
    machine
}

/// Program 0 runs from Steady's bundle and program 1 from Surge's.
pub(super) fn two_apps(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The name and values of each dashed line of `chart`'s chart `id`, none where it drew no such
/// chart.
fn dashed_lines(chart: &FilesChart, id: &str) -> Option<Vec<(String, Vec<Option<f32>>)>> {
    let panel = chart.panels.iter().find(|panel| panel.id == id)?;
    let lines = panel.lines.iter().filter(|line| line.dashed == Some(true));
    Some(
        lines
            .map(|line| (line.name.clone(), line.values.clone()))
            .collect(),
    )
}

/// The name and values of each line of `chart`'s chart `id` but its dashed reference, none where
/// it drew no such chart.
pub(super) fn app_lines(chart: &FilesChart, id: &str) -> Option<Vec<(String, Vec<Option<f32>>)>> {
    let panel = chart.panels.iter().find(|panel| panel.id == id)?;
    let lines = panel.lines.iter().filter(|line| line.dashed != Some(true));
    Some(
        lines
            .map(|line| (line.name.clone(), line.values.clone()))
            .collect(),
    )
}

/// A recording of ticks 0 to 5 of one run, a second apart from `MORNING`, each with `processes`,
/// each its pid, its program, as `three_apps` names them, the CPU time it took in user mode, and
/// how the collector attributed it.
pub(super) fn recording_of_processes(
    label: &str,
    processes: &[(i32, u32, u64, Attribution)],
) -> PathBuf {
    let usages: Vec<_> = processes
        .iter()
        .map(|&(pid, program, user_ns, attribution)| {
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = i64::try_from(user_ns).unwrap();
            (pid, program, Usage::read(values), attribution)
        })
        .collect();
    recording_of_usages(label, &usages)
}

/// A recording of ticks 0 to 5 of one run, a second apart from `MORNING`, each with `processes`,
/// each its pid, its program, as `three_apps` names them, its readings, and how the collector
/// attributed it.
pub(super) fn recording_of_usages(
    label: &str,
    processes: &[(i32, u32, Usage<PROCESS_READINGS>, Attribution)],
) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..6 {
        tick_at(&mut second, MORNING + tick, tick);
        for &(pid, program, usage, attribution) in processes {
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid,
                    unique_id: u64::try_from(pid).unwrap(),
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program,
                usage,
                attribution,
            });
        }
        assert_eq!(appender.append(&second, three_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// Program 0 runs from Steady's bundle, program 1 from Surge's and program 2 from Quiet's.
fn three_apps(program: u32) -> Program<'static> {
    if program == 2 {
        return Program {
            executable_name: b"quiet",
            app_path: Some(b"/Applications/Quiet.app"),
        };
    }
    two_apps(program)
}

/// The Apps the Top apps card of `metric` ranked from what `chart` read, none where it ranked
/// none.
fn ranking_entries(chart: &FilesChart, metric: Metric) -> Option<&Vec<Entry>> {
    let top = &chart.rankings.as_ref()?.top;
    let ranking = top
        .metrics
        .iter()
        .find(|ranking| ranking.metric == metric)?;
    Some(&ranking.entries)
}

/// The Top apps entry of the bundle at `path` named `name`, of one measured process, which read
/// `amount` and `rate`.
fn measured_entry((path, name): (&str, &str), amount: u64, rate: Option<f64>) -> Entry {
    Entry {
        app: Arc::new(App {
            key: AppKey {
                kind: "bundle".into(),
                bytes_hex: app_key_bytes_hex(path.as_bytes()),
            },
            name: name.into(),
        }),
        amount,
        rate,
        evidence: recording_files::read::Evidence {
            measured: 1,
            ..Default::default()
        },
    }
}
