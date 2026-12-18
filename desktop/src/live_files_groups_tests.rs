use std::path::PathBuf;

use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FOOTPRINT_BYTES, IDLE_WAKEUPS, PAGEINS,
    PROCESS_READINGS, RESIDENT_BYTES, Second, THREADS, USER_NS,
};

use super::app_list_tests::bundle_key;
use super::apps_tests::{STEADY, SURGE, app_lines, app_process};
use super::tests::{MORNING, app_chosen, wall_second};
use super::{Chosen, DrawnCharts, FilesChart, Laid};
use crate::chart_axes::TimeWindow;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};
use crate::live_request::{AppKey, app_key_bytes_hex};
use crate::time_range::Range;

#[test]
fn the_apps_page_draws_the_chosen_app_s_process_groups_from_the_files() {
    // Goal: the Apps page's charts by process group draw from the files each group of the chosen
    // App on a line of its own, named by its executable, and no other App's (TASK-224.6 scenario
    // 10).
    // Method: append ticks 0 to 5 of Steady's main process at half a core and its helper at a
    // quarter, and Surge's at two cores, choose Steady, read the Apps page's last four seconds a
    // second after the newest, and read the CPU chart's lines.
    let path = recording_of_groups(
        "the_apps_page_draws_the_chosen_app_s_process_groups",
        &[(0, 500_000_000), (1, 250_000_000), (2, 2_000_000_000)],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let expected = [("steady", 50.0), ("steady helper", 25.0)]
        .map(|(name, value)| (name.to_owned(), vec![Some(value); 4]));
    assert_eq!(
        app_lines(&chart, "live-process-groups-cpu"),
        Some(expected.into())
    );
}

#[test]
fn the_apps_page_s_chart_of_process_groups_says_its_points_are_the_group_s_means() {
    // Goal: the help of a chart of the chosen App's process groups says each point is the group's
    // mean over the seconds it covers, so a reader does not take a point for a peak.
    // Method: append ticks 0 to 5 of Steady's two process groups, choose Steady, read the Apps
    // page's last four seconds, and read the CPU chart's help.
    let path = recording_of_groups(
        "the_apps_page_s_chart_of_process_groups_says_its_points_are_means",
        &[(0, 500_000_000), (1, 250_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let chosen = bundle_key(STEADY);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&chosen)),
        )
        .unwrap();

    let panel = chart
        .panels
        .iter()
        .find(|panel| panel.id == "live-process-groups-cpu");
    let help = panel.and_then(|panel| panel.help.clone()).unwrap();
    assert!(
        help.contains("Each point is the group's mean over the seconds it covers."),
        "{help}"
    );
}

#[test]
fn the_apps_page_ranks_the_process_groups_over_the_range_it_shows() {
    // Goal: the Apps page's charts by process group draw the groups that led the range they show,
    // though the read takes in the second before it too (TASK-224.6 review, spec finding F1).
    // Method: append ticks 0 to 5 of Steady's main process at half a core each tick and its
    // helper at two cores in ticks 0 and 1 alone, choose Steady, read the Apps page's last four
    // seconds, ticks 2 to 5, within the newest tick's second, where the read takes in tick 1, and
    // read the CPU chart's lines.
    let path = recording_of_programs_running(
        "the_apps_page_ranks_the_process_groups_over_the_range_it_shows",
        steady_groups,
        &[(0, cpu(500_000_000), 0..6), (1, cpu(2_000_000_000), 0..2)],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 5),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    assert_eq!(
        app_lines(&chart, "live-process-groups-cpu"),
        Some(vec![("steady".to_owned(), vec![Some(50.0); 4])])
    );
}

#[test]
fn the_apps_page_ranks_only_the_spans_its_process_group_charts_draw() {
    // Goal: where the charts read spans, the Apps page's charts by process group rank the groups
    // over the whole spans they draw, so a group whose CPU lies only in the span the range's start
    // cuts, which the charts draw nothing of, draws no line of its own (TASK-224.7, spec F6).
    // Method: append 30 ticks of Steady's main process at half a core each second and its helper
    // at two cores in ticks 5 to 7 alone, choose Steady, read the Apps page over the 15 minutes
    // from tick 5 on a plot 90 pixels wide, which draws ten-second spans from tick 10, and read
    // the CPU chart's line names.
    let path = recording_of_programs_running(
        "the_apps_page_ranks_only_the_spans_its_process_group_charts_draw",
        steady_groups,
        &[(0, cpu(500_000_000), 0..30), (1, cpu(2_000_000_000), 5..8)],
    );
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;
    let window = TimeWindow {
        first: MORNING + 5,
        span: 900,
    };

    chart
        .read(
            "apps",
            Laid::Held(window),
            wall_second(MORNING + 30),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let names = app_lines(&chart, "live-process-groups-cpu")
        .map(|lines| lines.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
    assert_eq!(names, Some(vec!["steady".to_owned()]));
}

#[test]
fn the_apps_page_reads_its_charts_and_its_list_once_each_once_it_keeps_its_app() {
    // Goal: once the Apps page keeps as its choice the App it drew where it chose none, the charts
    // of that App and its process groups come of one read, so a refresh opens each file once for
    // them, and once more for the list, which ranks every App at the newest seconds apart from
    // the charts (TASK-224 AC #5; TASK-224.6 review, spec finding F4).
    // Method: append ticks 0 to 5 of Steady's processes and Surge's, all in the open file, read
    // the Apps page with no App chosen, read it again with the App it drew chosen, as the page
    // keeps it, and count the files the charts' reader and the seconds' reader opened in the
    // second read.
    let path = recording_of_groups(
        "the_apps_page_reads_its_charts_and_its_list_once_each_once_it_keeps_its_app",
        &[(0, 500_000_000), (1, 250_000_000), (2, 2_000_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let now = wall_second(MORNING + 6);
    chart
        .read("apps", Laid::Newest(Range::Last(4)), now, &app_chosen(None))
        .unwrap();
    let drawn = chart.app.clone().unwrap();
    let before = (chart.reader.files_read(), chart.seconds_reader.files_read());

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            now,
            &app_chosen(Some(&drawn)),
        )
        .unwrap();

    let opened = (
        chart.reader.files_read() - before.0,
        chart.seconds_reader.files_read() - before.1,
    );
    assert_eq!(opened, (1, 1));
}

#[test]
fn a_named_process_group_draws_its_own_charts_in_place_of_every_group_s() {
    // Goal: where the Apps page names one process group of the chosen App, the files draw that
    // group's charts in place of the charts of every group (TASK-224.6 scenario 12).
    // Method: append ticks 0 to 5 of Steady's main process and its helper, choose Steady, name
    // the helper's group, read the Apps page's last four seconds, and list the charts by process
    // group the files drew.
    let path = recording_of_groups(
        "a_named_process_group_draws_its_own_charts",
        &[(0, 500_000_000), (1, 250_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let app = bundle_key(STEADY);
    let helper = executable_filter(b"steady helper");

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &group_chosen(&app, &helper),
        )
        .unwrap();

    let suffixes = [
        "cpu",
        "resident",
        "footprint",
        "disk",
        "power",
        "wakeups",
        "pageins",
        "threads",
    ];
    assert_eq!(
        group_chart_ids(&chart),
        suffixes.map(|suffix| format!("live-process-group-{suffix}"))
    );
}

#[test]
fn a_named_process_group_s_chart_draws_that_group_alone_by_its_name() {
    // Goal: a named group's chart draws the group's own readings on one line named by the group
    // (TASK-224.6 scenario 12).
    // Method: append ticks 0 to 5 of Steady's main process at half a core and its helper at a
    // quarter, choose Steady, name the helper's group, read the Apps page's last four seconds,
    // and read the named group's CPU chart's lines.
    let path = recording_of_groups(
        "a_named_process_group_s_chart_draws_that_group_alone",
        &[(0, 500_000_000), (1, 250_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let app = bundle_key(STEADY);
    let helper = executable_filter(b"steady helper");

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &group_chosen(&app, &helper),
        )
        .unwrap();

    let expected = vec![("steady helper".to_owned(), vec![Some(25.0); 4])];
    assert_eq!(app_lines(&chart, "live-process-group-cpu"), Some(expected));
}

#[test]
fn a_named_process_group_the_files_keep_under_no_name_draws_no_chart_by_process_group() {
    // Goal: where the page names a group whose executable's identity was unavailable, the files
    // draw no chart by process group (TASK-224.6 scenario 13).
    // Method: append ticks 0 to 5 of Steady's main process, choose Steady, name the group by the
    // filter of an unavailable executable, read the Apps page's last four seconds, and list the
    // charts by process group the files drew.
    let path = recording_of_groups(
        "a_named_process_group_the_files_keep_under_no_name",
        &[(0, 500_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let app = bundle_key(STEADY);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &group_chosen(&app, "unavailable"),
        )
        .unwrap();

    assert_eq!(group_chart_ids(&chart), Vec::<String>::new());
}

#[test]
fn a_read_of_every_group_is_not_the_read_for_a_frame_that_names_one() {
    // Goal: the page reads the files again once it names a process group, so the named group's
    // charts take the place of every group's at the next frame (TASK-224.6 scenario 14).
    // Method: read the Apps page with Steady chosen and no group named, then ask whether that
    // read was for a frame that names the helper's group.
    let path = recording_of_groups("a_read_of_every_group_is_not_the_read", &[(0, 500_000_000)]);
    let mut chart = FilesChart::new(path);
    let app = bundle_key(STEADY);
    let helper = executable_filter(b"steady helper");

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&app)),
        )
        .unwrap();

    assert!(!chart.read_for_frame(&group_chosen(&app, &helper)));
}

macro_rules! group_chart_cases {
    ($($name:ident, $reading:expr, $value:expr, $id:literal, $drawn:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: each chart by process group draws its measure in its own unit (TASK-224.6
            // scenario 10).
            // Method: append ticks 0 to 5 of Steady's main process reading `$value` in process
            // reading `$reading` each second, choose Steady, and read chart `$id`'s lines over the
            // last four seconds.
            let mut readings = [0; PROCESS_READINGS];
            readings[$reading] = $value;
            let path = recording_of_programs(stringify!($name), steady_groups, &[(0, readings)]);
            let mut chart = FilesChart::new(path);
            let steady = bundle_key(STEADY);

            let now = wall_second(MORNING + 6);
            chart
                .read("apps", Laid::Newest(Range::Last(4)), now, &app_chosen(Some(&steady)))
                .unwrap();

            let expected = vec![("steady".to_owned(), vec![Some($drawn); 4])];
            assert_eq!(app_lines(&chart, $id), Some(expected));
        }
    )*};
}

group_chart_cases! {
    the_resident_memory_chart_by_process_group_draws_gibibytes, RESIDENT_BYTES, 1 << 30,
        "live-process-groups-resident", 1.0;
    the_footprint_chart_by_process_group_draws_gibibytes, FOOTPRINT_BYTES, 1 << 31,
        "live-process-groups-footprint", 2.0;
    the_power_chart_by_process_group_draws_watts, ENERGY_NJ, 1_500_000_000,
        "live-process-groups-power", 1.5;
    the_idle_wakeups_chart_by_process_group_draws_wakeups_a_second, IDLE_WAKEUPS, 40,
        "live-process-groups-wakeups", 40.0;
    the_page_ins_chart_by_process_group_draws_pages_a_second, PAGEINS, 12,
        "live-process-groups-pageins", 12.0;
    the_threads_chart_by_process_group_draws_threads, THREADS, 9,
        "live-process-groups-threads", 9.0;
}

#[test]
fn the_seven_groups_of_highest_mean_cpu_draw_by_name_and_other_adds_up_the_rest() {
    // Goal: an App of more than seven process groups draws the seven of highest mean CPU over the
    // range on lines of their own, by name, and the rest together as Other, last (TASK-224.6
    // scenario 10).
    // Method: append ticks 0 to 5 of nine processes of Steady, each its own executable, program
    // `i` taking `i + 1` hundredths of a core, named in no order of their CPU, choose Steady, and
    // read the CPU chart's lines over the last four seconds.
    let processes: Vec<(u32, Readings)> = (0..9)
        .map(|program| (program, cpu(10_000_000 * (i64::from(program) + 1))))
        .collect();
    let path = recording_of_programs(
        "the_seven_groups_of_highest_mean_cpu_draw_by_name",
        nine_groups,
        &processes,
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let expected = [
        ("alpha", 3.0),
        ("bravo", 7.0),
        ("charlie", 5.0),
        ("echo", 9.0),
        ("foxtrot", 6.0),
        ("hotel", 8.0),
        ("india", 4.0),
        ("Other", 3.0),
    ]
    .map(|(name, value)| (name.to_owned(), vec![Some(value); 4]));
    assert_eq!(
        app_lines(&chart, "live-process-groups-cpu"),
        Some(expected.into())
    );
}

#[test]
fn a_group_named_as_another_line_draws_under_its_name_numbered() {
    // Goal: a process group named Other draws apart from the Other line that adds up the rest, so
    // the chart, which tells its lines apart by name, hides and reads each alone.
    // Method: name the group of highest CPU of nine Other, choose Steady, and read the CPU chart's
    // lines over the last four seconds.
    let processes: Vec<(u32, Readings)> = (0..9)
        .map(|program| (program, cpu(10_000_000 * (i64::from(program) + 1))))
        .collect();
    let path = recording_of_programs(
        "a_group_named_as_another_line_draws_under_its_name_numbered",
        nine_groups_one_named_other,
        &processes,
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let expected = [
        ("alpha", 3.0),
        ("bravo", 7.0),
        ("charlie", 5.0),
        ("foxtrot", 6.0),
        ("hotel", 8.0),
        ("india", 4.0),
        ("Other (2)", 9.0),
        ("Other", 3.0),
    ]
    .map(|(name, value)| (name.to_owned(), vec![Some(value); 4]));
    assert_eq!(
        app_lines(&chart, "live-process-groups-cpu"),
        Some(expected.into())
    );
}

#[test]
fn the_seven_groups_of_highest_memory_draw_on_the_memory_chart_whatever_their_cpu() {
    // Goal: the resident memory chart by process group draws the seven groups of highest resident
    // memory over the range, though others took more CPU, since each chart ranks the groups under
    // its own measure, a gauge by its highest reading (TASK-224 AC #8; TASK-224.6 review, spec
    // finding F2).
    // Method: append ticks 0 to 5 of nine processes of Steady, each its own executable, program
    // `i` taking `i + 1` hundredths of a core and holding `9 - i` GiB, choose Steady, and read
    // the resident memory chart's lines over the last four seconds.
    let processes: Vec<(u32, Readings)> = (0..9)
        .map(|program| {
            let mut values = cpu(10_000_000 * (i64::from(program) + 1));
            values[RESIDENT_BYTES] = (9 - i64::from(program)) << 30;
            (program, values)
        })
        .collect();
    let path = recording_of_programs(
        "the_seven_groups_of_highest_memory_draw",
        nine_groups,
        &processes,
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let expected = [
        ("alpha", 7.0),
        ("bravo", 3.0),
        ("charlie", 5.0),
        ("delta", 9.0),
        ("foxtrot", 4.0),
        ("golf", 8.0),
        ("india", 6.0),
        ("Other", 3.0),
    ]
    .map(|(name, value)| (name.to_owned(), vec![Some(value); 4]));
    assert_eq!(
        app_lines(&chart, "live-process-groups-resident"),
        Some(expected.into())
    );
}

#[test]
fn the_disk_chart_by_process_group_draws_reads_above_the_axis_and_writes_below() {
    // Goal: the disk chart by process group draws each group's reads and its writes on lines of
    // their own, the writes below the axis (TASK-224.6 scenario 10).
    // Method: append ticks 0 to 5 of Steady's main process reading 2 MB and writing 1 MB a
    // second and its helper reading half a megabyte, choose Steady, and read the disk chart's
    // lines over the last four seconds.
    let path = recording_of_programs(
        "the_disk_chart_by_process_group_draws_reads_above",
        steady_groups,
        &[(0, disk(2_000_000, 1_000_000)), (1, disk(500_000, 0))],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let panel = chart
        .panels
        .iter()
        .find(|panel| panel.id == "live-process-groups-disk");
    let lines = panel.map(|panel| {
        let lines = panel.lines.iter();
        lines
            .map(|line| (line.name.as_str(), line.negative, line.values.clone()))
            .collect::<Vec<_>>()
    });
    let expected = [
        ("steady read", Some(false), 2.0),
        ("steady helper read", Some(false), 0.5),
        ("steady written", Some(true), 1.0),
        ("steady helper written", Some(true), 0.0),
    ]
    .map(|(name, negative, value)| (name, negative, vec![Some(value); 4]));
    assert_eq!(lines, Some(expected.into()));
}

#[test]
fn the_apps_page_draws_the_groups_of_the_first_app_it_lists_where_none_was_chosen() {
    // Goal: where the page chose no App, the Apps page's charts by process group draw the groups
    // of the App it lists first, the one of highest CPU, whose totals it draws, from a page's
    // first read, before it drew any App (TASK-224.6 scenario 10).
    // Method: append ticks 0 to 5 of Steady's two processes and Surge's, which takes the most
    // CPU, and read the Apps page's last four seconds a second after the newest with no App
    // chosen.
    let path = recording_of_groups(
        "the_apps_page_draws_the_groups_of_the_first_app_it_lists",
        &[(0, 500_000_000), (1, 250_000_000), (2, 2_000_000_000)],
    );
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let expected = vec![("surge".to_owned(), vec![Some(200.0); 4])];
    assert_eq!(app_lines(&chart, "live-process-groups-cpu"), Some(expected));
}

#[test]
fn the_apps_page_draws_the_groups_of_an_app_chosen_after_it_drew_another_s() {
    // Goal: choosing an App draws its process groups in place of those of the App the page drew
    // before, rather than keeping the groups the last read took (TASK-224.6 scenario 10).
    // Method: append ticks 0 to 5 of Steady's two processes and Surge's, read the Apps page's
    // last four seconds a second after the newest with no App chosen, which draws Surge's, then
    // read them again with Steady chosen.
    let path = recording_of_groups(
        "the_apps_page_draws_the_groups_of_an_app_chosen_after",
        &[(0, 500_000_000), (1, 250_000_000), (2, 2_000_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let now = wall_second(MORNING + 6);
    chart
        .read("apps", Laid::Newest(Range::Last(4)), now, &app_chosen(None))
        .unwrap();

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            now,
            &app_chosen(Some(&bundle_key(STEADY))),
        )
        .unwrap();

    let names = app_lines(&chart, "live-process-groups-cpu")
        .map(|lines| lines.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
    assert_eq!(names, Some(vec!["steady".into(), "steady helper".into()]));
}

#[test]
fn ranked_process_charts_have_their_readings_on_the_first_frame_after_a_scroll() {
    // Goal: a refresh at the top leaves every ranked chart ready for the first frame below it.
    // Method: read with only CPU in view, then expose all the groups without another read.
    // Disk needs both directions, while power and wakeups also appear in the table.
    let mut readings = disk(2_000_000, 1_000_000);
    readings[ENERGY_NJ] = 1_500_000_000;
    readings[IDLE_WAKEUPS] = 40;
    let path = recording_of_programs("ranked_process_charts", steady_groups, &[(0, readings)]);
    let mut chart = FilesChart::new(path);
    let steady = bundle_key(STEADY);
    let chosen = app_chosen(Some(&steady));
    chart.window.shown = Some(DrawnCharts {
        route: "apps",
        ids: ["live-process-groups-cpu".to_owned()].into(),
    });

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &chosen,
        )
        .unwrap();
    chart.window.shown = Some(DrawnCharts {
        route: "apps",
        ids: group_chart_ids(&chart).into_iter().collect(),
    });

    assert_eq!(
        app_lines(&chart, "live-process-groups-disk"),
        Some(vec![
            ("steady read".to_owned(), vec![Some(2.0); 4]),
            ("steady written".to_owned(), vec![Some(1.0); 4]),
        ])
    );
    assert_eq!(
        app_lines(&chart, "live-process-groups-power"),
        Some(vec![("steady".to_owned(), vec![Some(1.5); 4])])
    );
    assert_eq!(
        app_lines(&chart, "live-process-groups-wakeups"),
        Some(vec![("steady".to_owned(), vec![Some(40.0); 4])])
    );
    assert!(chart.read_for_frame(&chosen));
}

#[test]
fn a_held_day_opens_on_the_selected_processes_before_reading_visible_histories() {
    // Open Steady from a held day before Apps has a layout. Check that the exact second
    // already lists both executables and only a frame exposing CPU asks for its history.
    let path = recording_of_groups("held-app-layout", &[(0, 500_000_000), (1, 250_000_000)]);
    let mut chart = FilesChart::new(path);
    chart.wake_with(std::sync::Arc::new(|| {}));
    let steady = bundle_key(STEADY);
    let chosen = Chosen {
        second: Some(MORNING + 3),
        ..app_chosen(Some(&steady))
    };
    let day = Laid::Held(TimeWindow {
        first: MORNING,
        span: 86_400,
    });
    let now = wall_second(MORNING + 6);
    chart.read("apps", day, now, &chosen).unwrap();
    assert_eq!(chart.executables.len(), 2);
    assert_eq!(chart.shown().unwrap().wall_second, MORNING + 3);
    assert!(chart.points.app_measures().is_empty());
    assert!(chart.points.group_measures().is_empty());
    assert!(chart.read_for_frame(&chosen));

    chart
        .window
        .drew("apps", ["live-process-groups-cpu".into()].into());
    assert!(!chart.read_for_frame(&chosen));
    chart.read("apps", day, now, &chosen).unwrap();
    assert!(chart.read_for_frame(&chosen));
    assert_eq!(chart.points.group_measures(), &[0]);
    assert_eq!(
        app_lines(&chart, "live-process-groups-cpu").unwrap(),
        [
            ("steady".to_owned(), vec![Some(50.0)]),
            ("steady helper".to_owned(), vec![Some(25.0)]),
        ]
    );
    assert_eq!(chart.shown().unwrap().wall_second, MORNING + 3);
}

#[test]
fn ranked_process_charts_read_only_visible_spans() {
    // Goal: widening the read for a scroll through seconds leaves summary reads bounded.
    // Method: show CPU over ten-second spans, then ask if the read covered disk too.
    let path = recording_of_groups("ranked_process_charts_read_only_visible_spans", &[(0, 1)]);
    let mut chart = FilesChart::new(path);
    let steady = bundle_key(STEADY);
    let chosen = app_chosen(Some(&steady));
    chart.window.plot_pixels = 90;
    chart.window.shown = Some(DrawnCharts {
        route: "apps",
        ids: ["live-process-groups-cpu".to_owned()].into(),
    });

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(900)),
            wall_second(MORNING + 6),
            &chosen,
        )
        .unwrap();
    chart.window.shown = Some(DrawnCharts {
        route: "apps",
        ids: ["live-process-groups-disk".to_owned()].into(),
    });

    assert!(!chart.read_for_frame(&chosen));
}

#[test]
fn a_named_process_group_s_chart_in_view_draws_the_group() {
    // Goal: a named group's chart in view draws the group's readings, since the read takes the
    // measures of the named group's charts the frame drew (TASK-224.6 scenario 12).
    // Method: append ticks 0 to 5 of Steady's main process at half a core and its helper at a
    // quarter, choose Steady, name the helper's group, read the Apps page with only the named
    // group's CPU chart in view, and read that chart's lines.
    let path = recording_of_groups(
        "a_named_process_group_s_chart_in_view_draws_the_group",
        &[(0, 500_000_000), (1, 250_000_000)],
    );
    let mut chart = FilesChart::new(path);
    let app = bundle_key(STEADY);
    let helper = executable_filter(b"steady helper");
    let cpu = "live-process-group-cpu";
    chart.window.shown = Some(DrawnCharts {
        route: "apps",
        ids: [cpu.to_owned()].into(),
    });

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &group_chosen(&app, &helper),
        )
        .unwrap();

    let expected = vec![("steady helper".to_owned(), vec![Some(25.0); 4])];
    assert_eq!(app_lines(&chart, cpu), Some(expected));
}

/// The page's filter of the process group of executable `name`, as the executable table keys it.
pub(super) fn executable_filter(name: &[u8]) -> String {
    format!("hex:{}", app_key_bytes_hex(name))
}

/// What a page chose that chose App `app` and named the process group of the executable filter
/// `executable` keys.
fn group_chosen<'a>(app: &'a AppKey, executable: &'a str) -> Chosen<'a> {
    Chosen {
        app: Some(app),
        executable: Some(executable),
        second: None,
        name: None,
    }
}

/// The ids of the charts by process group the files drew, of every group or of a named one.
fn group_chart_ids(chart: &FilesChart) -> Vec<String> {
    let ids = chart.panels.iter().map(|panel| panel.id.clone());
    ids.filter(|id| id.starts_with("live-process-group"))
        .collect()
}

/// A recording of processes of the programs `steady_groups` names, as `recording_of_programs`
/// appends them, each of `processes` its program and the CPU time it took in user mode each
/// second.
fn recording_of_groups(label: &str, processes: &[(u32, i64)]) -> PathBuf {
    let processes: Vec<(u32, Readings)> = processes
        .iter()
        .map(|&(program, user_ns)| (program, cpu(user_ns)))
        .collect();
    recording_of_programs(label, steady_groups, &processes)
}

/// What a process read each second, in the places of a process's readings.
pub(super) type Readings = [i64; PROCESS_READINGS];

/// The readings of a process that took `user_ns` of CPU time in user mode.
pub(super) fn cpu(user_ns: i64) -> Readings {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = user_ns;
    values
}

/// The readings of a process that read `read` bytes from disk and wrote `written`.
fn disk(read: i64, written: i64) -> Readings {
    let mut values = [0; PROCESS_READINGS];
    values[DISK_READ_BYTES] = read;
    values[DISK_WRITTEN_BYTES] = written;
    values
}

/// A recording of ticks 0 to 5 of one run, a second apart from `MORNING`, each with a process of
/// each of `processes`, its program, as `programs` names them, and what it read each second.
pub(super) fn recording_of_programs(
    label: &str,
    programs: fn(u32) -> Program<'static>,
    processes: &[(u32, Readings)],
) -> PathBuf {
    let processes: Vec<(u32, Readings, std::ops::Range<u64>)> = processes
        .iter()
        .map(|&(program, values)| (program, values, 0..6))
        .collect();
    recording_of_programs_running(label, programs, &processes)
}

/// A recording of ticks of one run, a second apart from `MORNING`, up to the last tick any of
/// `processes` runs in, with a process of each of them, its program, as `programs` names them,
/// what it read each second and the ticks it ran in.
pub(super) fn recording_of_programs_running(
    label: &str,
    programs: fn(u32) -> Program<'static>,
    processes: &[(u32, Readings, std::ops::Range<u64>)],
) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    let tick_count = processes
        .iter()
        .map(|(_, _, ticks)| ticks.end)
        .max()
        .unwrap();
    assert!(tick_count <= 3_600);
    for tick in 0..tick_count {
        tick_at(&mut second, MORNING + tick, tick);
        let running = processes
            .iter()
            .filter(|(_, _, ticks)| ticks.contains(&tick));
        for &(program, values, _) in running {
            second.processes.push(app_process(program, values));
        }
        assert_eq!(appender.append(&second, programs), Outcome::Written);
    }
    appender.close();
    path
}

/// Programs 0 and 1 run from Steady's bundle, as its main executable and its helper, and program
/// 2 from Surge's.
pub(super) fn steady_groups(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        1 => (b"steady helper".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// Each of programs 0 to 8 runs from Steady's bundle as its own executable, named so that a
/// higher program sorts earlier by name.
fn nine_groups(program: u32) -> Program<'static> {
    // In no order of the programs, so that neither a chart's ranking nor the order of the
    // programs puts the groups in the order of their names.
    const NAMES: [&[u8]; 9] = [
        b"delta", b"golf", b"alpha", b"india", b"charlie", b"foxtrot", b"bravo", b"hotel", b"echo",
    ];
    Program {
        executable_name: NAMES[usize::try_from(program).unwrap()],
        app_path: Some(STEADY.as_bytes()),
    }
}

/// The programs of `nine_groups`, but program 8, of the highest CPU, runs as Other.
fn nine_groups_one_named_other(program: u32) -> Program<'static> {
    if program == 8 {
        Program {
            executable_name: b"Other",
            app_path: Some(STEADY.as_bytes()),
        }
    } else {
        nine_groups(program)
    }
}
