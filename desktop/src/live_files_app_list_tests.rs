use std::path::PathBuf;

use gpui::{Entity, TestAppContext};
use num_traits::ToPrimitive;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FOOTPRINT_BYTES, PROCESS_READINGS,
    PROGRAM_UNREAD, RESIDENT_BYTES, Second, USER_NS,
};
use serde_json::{Value, json};

use super::apps_tests::{
    STEADY, SURGE, app_process, recording_of_apps, recording_of_processes, two_apps,
};
use super::tests::{
    MORNING, SECOND_NS, app_chosen, wall_second, window_from_files_after, window_from_files_on,
};
use super::watch::tests::signal_channel;
use super::{FilesChart, Laid};
use crate::live_dashboard::{LiveDashboard, Picker};
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};
use crate::live_request::{AppKey, app_key_bytes_hex};
use crate::time_range::Range;

/// What an App's one process read each second.
struct Readings {
    user_ns: i64,
    energy_nj: i64,
    disk_read_bytes: i64,
    disk_written_bytes: i64,
    resident_bytes: i64,
    footprint_bytes: i64,
}

/// Half a core, half a watt, half a megabyte of disk a second, and less than a gigabyte of
/// memory.
const STEADY_READINGS: Readings = Readings {
    user_ns: 500_000_000,
    energy_nj: 500_000_000,
    disk_read_bytes: 300_000,
    disk_written_bytes: 200_000,
    resident_bytes: 1 << 29,
    footprint_bytes: 1 << 28,
};

/// Two cores, two watts, two megabytes of disk a second, and gigabytes of memory.
const SURGE_READINGS: Readings = Readings {
    user_ns: 2_000_000_000,
    energy_nj: 2_000_000_000,
    disk_read_bytes: 1_500_000,
    disk_written_bytes: 500_000,
    resident_bytes: 1 << 31,
    footprint_bytes: 1 << 30,
};

#[test]
fn the_apps_page_lists_the_apps_of_the_newest_second_from_the_files() {
    // Goal: the Apps page lists from the files the Apps of the newest second, highest CPU first,
    // each with its readings in the shape the page reads (TASK-224.6 scenario 9).
    // Method: append ticks 0 to 5, each with Steady's process, then Surge's, which reads more of
    // everything, and read the Apps page's last four seconds a second after the newest.
    let path = recording_of_two_apps("the_apps_page_lists_the_apps_of_the_newest_second");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(
        chart.app_list.as_ref().map(|list| &list.listed),
        Some(&json!({
            "apps": [
                app_row(0, (SURGE, "Surge.app"), &SURGE_READINGS),
                app_row(1, (STEADY, "Steady.app"), &STEADY_READINGS),
            ],
            "app_count": 2,
            "ungrouped_members": 0,
        }))
    );
}

#[test]
fn the_apps_page_lists_its_apps_where_its_charts_read_spans() {
    // Goal: the Apps page lists the Apps of the newest second from the files where its charts
    // read spans rather than seconds, as over the 15 minutes of history (TASK-224.6 scenario 9).
    // Method: append 30 ticks, Steady's process at half a core each second and Surge's at two
    // cores in the last two, and read the Apps page over its 15 minutes of history on a plot 90
    // pixels wide, which draws ten-second spans, a second after the newest.
    let path = recording_of_apps(
        (
            "the_apps_page_lists_its_apps_where_its_charts_read_spans",
            30,
        ),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;

    chart
        .read(
            "apps",
            Laid::Newest(Range::History),
            wall_second(MORNING + 30),
            &app_chosen(None),
        )
        .unwrap();

    let list = &chart.app_list.as_ref().unwrap().listed;
    let names: Vec<&Value> = list["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|app| &app["display_name"])
        .collect();
    assert_eq!(names, [&json!("Surge.app"), &json!("Steady.app")]);
}

#[test]
fn the_apps_page_s_charts_open_each_file_once_where_it_chose_no_app() {
    // Goal: where the Apps page chose no App, its charts, which draw the process groups of the
    // first App the newest second lists, read each file once, and only the newest file opens
    // again, to list that second's Apps first (TASK-224 AC #5; TASK-224.6 review, spec finding
    // F4).
    // Method: append five minutes of one run, one tick each minute with Steady's and Surge's
    // processes, read the Apps page over the last 15 minutes a second after the newest tick, as
    // while following the Mac, with no App chosen, and count the files the charts' reader and the
    // seconds' reader opened.
    let path = recording_of_two_apps_each_minute("the_apps_page_opens_each_file_once");
    let mut chart = FilesChart::new(path);

    let read = chart.read(
        "apps",
        Laid::Newest(Range::History),
        wall_second(MORNING + 4 * 60 + 1),
        &app_chosen(None),
    );

    let opened = (chart.reader.files_read(), chart.seconds_reader.files_read());
    assert_eq!((read, opened), (Ok(true), (5, 1)));
}

#[test]
fn choosing_and_listing_apps_rank_each_column_once() {
    // Goal: a first visit to Apps prepares the same rows just once.
    // Method: count columns while the latest tick selects Surge and displays both Apps.
    let path = recording_of_two_apps("one_app_list");
    let mut chart = FilesChart::new(path);
    super::app_list::COLUMNS.set(0);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(
        super::app_list::COLUMNS.get(),
        crate::live_projection::APP_LIST_MEASURES.len()
    );
    let list = chart.app_list.as_ref().unwrap();
    assert_eq!(list_names(&list.listed), ["Surge.app", "Steady.app"]);
}

#[test]
fn a_tick_landing_after_the_charts_read_changes_the_list_only_on_the_next_read() {
    // Goal: the list and the charts agree even where a second holds two readings.
    // Method: read Steady's charts, then append a tick of Steady alone in the same wall
    // second. List the reading the charts took, then let the page follow the new tick.
    let path = recording_of_two_apps("apps_two_ticks_in_one_second");
    let mut chart = FilesChart::new(path.clone());
    let steady = bundle_key(STEADY);
    let read = |chart: &mut FilesChart| {
        chart
            .read(
                "apps",
                Laid::Newest(Range::Last(4)),
                wall_second(MORNING + 5),
                &app_chosen(Some(&steady)),
            )
            .unwrap();
    };
    read(&mut chart);
    assert_eq!(chart.shown().unwrap().run, [1; 16]);

    append_steady_alone(&path);

    let list = chart.app_list_read(None).unwrap();
    assert_eq!(list_names(&list.listed), ["Surge.app", "Steady.app"]);
    read(&mut chart);
    assert_eq!(chart.shown().unwrap().run, [2; 16]);
    assert_eq!(
        list_names(&chart.app_list.as_ref().unwrap().listed),
        ["Steady.app"]
    );
}

#[test]
fn an_earlier_ranking_cannot_change_the_next_ticks_list_in_the_same_second() {
    // Goal: a ranking belongs only to the tick it came from.
    // Method: choose from the two Apps, append a tick of Steady alone in the same second
    // and compare the list given the older ranking with a fresh list.
    let path = recording_of_two_apps("apps_rankings_for_one_tick");
    let mut chart = FilesChart::new(path.clone());
    let earlier = chart.read_groups_app(MORNING + 5).unwrap();
    assert_eq!(earlier.key.unwrap().1, SURGE.as_bytes());
    assert!(earlier.ranked.is_some());
    append_steady_alone(&path);
    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 5),
            &app_chosen(None),
        )
        .unwrap();

    let list = chart.app_list_read(earlier.ranked).unwrap();
    assert_eq!(list_names(&list.listed), ["Steady.app"]);
    assert_eq!(list, chart.app_list_read(None).unwrap());
}

fn append_steady_alone(path: &std::path::Path) {
    let recording = Recording::open(path).unwrap();
    let mut appender = appender_start(&recording, [2; 16]);
    let mut second = Second::new();
    tick_at(&mut second, MORNING + 5, 1);
    second
        .processes
        .push(app_process(0, process_values(&STEADY_READINGS)));
    assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    appender.close();
}

#[test]
fn the_apps_page_counts_the_processes_of_no_app_apart_from_its_apps() {
    // Goal: the Apps page lists no App of the processes whose program the collector could not read,
    // and counts them apart (TASK-224.6 scenario 9).
    // Method: append ticks 0 to 5, each with Steady's process and one process of no program,
    // each at half a core, and read the Apps page's last four seconds a second after the newest.
    let processes = [
        (100, 0, 500_000_000, Attribution::App),
        (101, PROGRAM_UNREAD, 500_000_000, Attribution::App),
    ];
    let path = recording_of_processes("the_apps_page_counts_the_processes_of_no_app", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let list = &chart.app_list.as_ref().unwrap().listed;
    assert_eq!(
        (
            list_names(list),
            &list["app_count"],
            &list["ungrouped_members"]
        ),
        (vec!["Steady.app"], &json!(1), &json!(1))
    );
}

#[test]
fn the_apps_page_counts_the_processes_whose_cpu_time_the_files_did_not_know() {
    // Goal: an App of the Apps page reads the CPU time of the processes the files knew it of,
    // and counts apart those they did not, and an App none of whose processes they knew reads
    // no CPU time, since an unknown reading is not an idle App (TASK-224.6 scenario 9).
    // Method: append ticks 0 to 5, each with Surge's processes at two cores and at one core, the
    // second of which exec'd so the collector withheld its CPU time, and Quiet's process,
    // withheld too, and read the Apps page's last four seconds a second after the newest.
    let processes = [
        (101, 1, 2_000_000_000, Attribution::App),
        (102, 1, 1_000_000_000, Attribution::WithheldAcrossExec),
        (103, 2, 1_000_000_000, Attribution::WithheldAcrossExec),
    ];
    let path = recording_of_processes("the_apps_page_counts_the_processes_whose_cpu", &processes);
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let list = &chart.app_list.as_ref().unwrap().listed;
    let cpu = |row: &Value| {
        (
            row["display_name"].clone(),
            row["members"].clone(),
            row["cpu_ns"].clone(),
            row["cpu_percent_one_core"].clone(),
        )
    };
    assert_eq!(
        list["apps"]
            .as_array()
            .unwrap()
            .iter()
            .map(cpu)
            .collect::<Vec<_>>(),
        vec![
            (
                json!("Surge.app"),
                json!(2),
                json!({"known": 2_000_000_000, "measured_members": 1,
                    "unavailable_members": 1, "overflowed": false,
                    "evidence": {"measured": 1, "missing": 1, "refused": 0, "dropped": 0}}),
                json!(200.0)
            ),
            (
                json!("Quiet.app"),
                json!(1),
                json!({"known": null, "measured_members": 0,
                    "unavailable_members": 1, "overflowed": false,
                    "evidence": {"measured": 0, "missing": 1, "refused": 0, "dropped": 0}}),
                Value::Null
            ),
        ]
    );
}

#[test]
fn the_apps_page_reads_no_line_of_the_whole_mac() {
    // Goal: the Apps page reads of the files only what it shows, its Apps, and no reading of the
    // whole Mac, since it shows none (TASK-224, reading only what is on screen).
    // Method: append ticks 0 to 5 of two Apps, read the Apps page's last four seconds a second
    // after the newest, and list the lines the read took.
    let path = recording_of_two_apps("the_apps_page_reads_no_line_of_the_whole_mac");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    assert_eq!(chart.points.lines(), &[]);
}

#[test]
fn the_apps_page_draws_the_chosen_app_s_totals_from_the_files() {
    // Goal: the Apps page's totals charts draw from the files the chosen App alone under each
    // measure, one line in each chart's unit, whichever App led the range (TASK-224.6 scenario 9).
    // Method: append ticks 0 to 5 of Steady and of Surge, which reads more of everything, choose
    // Steady, and read the Apps page's last four seconds a second after the newest.
    let path = recording_of_two_apps("the_apps_page_draws_the_chosen_app_s_totals");
    let mut chart = FilesChart::new(path);
    let steady = bundle_key(STEADY);

    let read = chart.read(
        "apps",
        Laid::Newest(Range::Last(4)),
        wall_second(MORNING + 6),
        &app_chosen(Some(&steady)),
    );

    assert_eq!(read, Ok(true));
    assert_eq!(
        app_totals(&chart),
        [
            ("live-app-cpu", "Steady", 50.0),
            ("live-app-resident", "Steady", 0.5),
            ("live-app-disk", "Steady", 0.5),
            ("live-app-power", "Steady", 0.5),
        ]
        .map(|(id, name, value)| (id.to_owned(), vec![(name.to_owned(), vec![Some(value); 4])]))
    );
}

#[test]
fn the_apps_page_draws_the_totals_of_the_first_app_the_files_list_where_none_was_chosen() {
    // Goal: where the page chose no App, the Apps page's totals charts draw from the files the
    // first App they list, the one of highest CPU at the newest second, which the page then
    // keeps as its choice (TASK-224.6 scenario 9).
    // Method: append ticks 0 to 5 of Steady and of Surge, which takes more CPU, and read the
    // Apps page's last four seconds a second after the newest with no App chosen.
    let path = recording_of_two_apps("the_apps_page_draws_the_totals_of_the_first_app");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let cpu = app_totals(&chart).into_iter().next();
    let expected = vec![("Surge".to_owned(), vec![Some(200.0); 4])];
    assert_eq!(cpu, Some(("live-app-cpu".to_owned(), expected)));
}

#[test]
fn the_apps_page_draws_the_chosen_app_s_totals_where_its_charts_read_spans() {
    // Goal: the Apps page's totals charts draw from the files the chosen App's mean over each
    // span where the charts read spans rather than seconds, so an App that took CPU in the newest
    // seconds alone draws in the newest span alone (TASK-224.6 review, testing finding 2).
    // Method: append 30 ticks, Steady's process at half a core each second and Surge's at two
    // cores in the last two, choose Surge, and read the Apps page over its 15 minutes of history
    // on a plot 90 pixels wide, which draws ten-second spans, a second after the newest.
    let path = recording_of_apps(
        (
            "the_apps_page_draws_the_chosen_app_s_totals_where_its_charts_read_spans",
            30,
        ),
        USER_NS,
        [SECOND_NS / 2, 2 * SECOND_NS],
    );
    let mut chart = FilesChart::new(path);
    chart.window.plot_pixels = 90;

    chart
        .read(
            "apps",
            Laid::Newest(Range::History),
            wall_second(MORNING + 30),
            &app_chosen(Some(&bundle_key(SURGE))),
        )
        .unwrap();

    let cpu = app_totals(&chart).into_iter().next();
    let expected = vec![("Surge".to_owned(), vec![None, None, Some(40.0)])];
    assert_eq!(cpu, Some(("live-app-cpu".to_owned(), expected)));
}

#[test]
fn the_apps_page_draws_the_first_app_the_files_list_where_the_collector_stopped() {
    // Goal: where the page chose no App and the files' newest second trails the clock by more
    // than a tick takes to land, as once the collector stopped, so that the seconds the page lists
    // first hold no App, the Apps page's totals still draw the first App the newest second lists
    // (TASK-224.6 review, spec finding F4).
    // Method: append ticks 0 to 5 of Steady and of Surge, which takes more CPU, and read the Apps
    // page's 15 minutes of history, which end at the newest second, a minute after it with no App
    // chosen.
    let path =
        recording_of_two_apps("the_apps_page_draws_the_first_app_where_the_collector_stopped");
    let mut chart = FilesChart::new(path);

    chart
        .read(
            "apps",
            Laid::Newest(Range::History),
            wall_second(MORNING + 66),
            &app_chosen(None),
        )
        .unwrap();

    let cpu = app_totals(&chart).into_iter().next();
    // Tick 0 has no time since the tick before, so no rate.
    let mut values = vec![Some(200.0); 6];
    values[0] = None;
    let expected = vec![("Surge".to_owned(), values)];
    assert_eq!(cpu, Some(("live-app-cpu".to_owned(), expected)));
}

#[gpui::test]
fn the_apps_page_s_totals_draw_the_app_the_user_picks_before_another_second_lands(
    cx: &mut TestAppContext,
) {
    // Goal: picking an App in the Apps page's picker redraws its totals charts from the files at
    // the page's next tick, even where the files gain no second, as when the collector stopped
    // (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files with a wake, as the app opens it, in a window tall enough to show its
    // totals below its process groups, and tick it, which draws Surge, the first App, and begins
    // a watch that follows the files. Pick Steady's row in the picker, tick the page once with no
    // new second, and read the CPU totals chart's distinct readings.
    let recording = recording_of_two_apps_from("the_apps_page_s_totals_draw_the_app", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    page_shown_whole(&page, &mut context);
    let (signal, _signaled) = signal_channel();
    page.update(&mut context, |page, _| page.files_chart_wake_with(signal));
    page.update(&mut context, LiveDashboard::files_chart_tick);
    context.run_until_parked();
    let follows = page.read_with(&context, |page, _| {
        page.files_chart
            .as_ref()
            .is_some_and(|chart| chart.watch_follows())
    });
    assert!(follows);
    page.update(&mut context, |page, cx| {
        page.picker = Some(Picker::App);
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();
    let steady_row = format!(
        "app-disk:bundle:{}:500 kB/s",
        app_key_bytes_hex(STEADY.as_bytes())
    );
    let bounds = context.debug_bounds(steady_row.leak()).unwrap();
    context.simulate_click(bounds.center(), gpui::Modifiers::none());
    context.run_until_parked();

    page.update(&mut context, LiveDashboard::files_chart_tick);
    context.run_until_parked();

    let mut cpu: Vec<f32> = page.read_with(&context, |page, _| {
        let chart = page.files_chart.as_ref().unwrap();
        let totals = app_totals(chart).into_iter().next().unwrap();
        totals
            .1
            .into_iter()
            .flat_map(|(_, values)| values)
            .flatten()
            .collect()
    });
    cpu.dedup();
    assert_eq!(cpu, vec![50.0]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_apps_page_keeps_the_app_the_files_drew_where_its_choice_returns_to_none(
    cx: &mut TestAppContext,
) {
    // Goal: where the page's choice of App returns to none while the files draw the totals of
    // the first App they list, the page takes that App as its choice again at its next tick, so
    // the page and the charts name one App (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files with a wake and tick it, which draws and chooses Surge, the first App,
    // clear the page's choice, and tick it again.
    let recording =
        recording_of_two_apps_from("the_apps_page_keeps_the_app_the_files_drew", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    let (signal, _signaled) = signal_channel();
    page.update(&mut context, |page, _| page.files_chart_wake_with(signal));
    page.update(&mut context, LiveDashboard::files_chart_tick);
    context.run_until_parked();
    page.update(&mut context, |page, _| page.request.app = None);

    page.update(&mut context, LiveDashboard::files_chart_tick);
    context.run_until_parked();

    let chosen = page.read_with(&context, |page, _| page.request.app.clone());
    assert_eq!(chosen, Some(bundle_key(SURGE)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_preview_of_one_app_never_becomes_the_whole_picker(cx: &mut TestAppContext) {
    // Hover an earlier second, then open the picker before its check.
    // Reveal the full list even when Steady is the only App at that tick.
    for (label, second, count) in [
        ("files-app-preview-pair", MORNING + 4, 2),
        ("files-app-preview-alone", MORNING + 3, 1),
    ] {
        let path = recording_of_apps((label, 6), USER_NS, [SECOND_NS / 2, 2 * SECOND_NS]);
        let (page, mut context) = window_from_files_after(cx, "apps", path, MORNING + 6, |page| {
            page.request.app = Some(bundle_key(STEADY));
            page.files_chart_wake_with(std::sync::Arc::new(|| {}));
        });

        page.update(&mut context, |page, cx| {
            page.hover_reading_target(
                "live-app-cpu-plot".into(),
                crate::live_hover::Target::of_second(second),
                std::time::Instant::now(),
                cx,
            );
        });
        context.run_until_parked();
        page.update(&mut context, |page, cx| {
            assert_eq!(page.shown_second(), Some(second));
            assert_eq!(page.current_app().unwrap()["cpu_percent_one_core"], 50.0);
            page.picker = Some(Picker::App);
            page.rebuild();
            cx.notify();
            assert!(page.app_choice_indices().is_empty());
        });
        context
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        context.run_until_parked();

        page.read_with(&context, |page, _| {
            assert_eq!(page.shown_second(), Some(second));
            assert_eq!(page.app_choice_indices().len(), count);
        });
        crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
    }
}

#[gpui::test]
fn the_apps_page_s_picker_lists_the_apps_the_files_hold(cx: &mut TestAppContext) {
    // Goal: the Apps page's picker lists the Apps the files hold at their newest second, so a
    // window lists them from the files alone (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files, open its picker, and look for
    // each App's disk reading among the picker's rows.
    let recording = recording_of_two_apps_from("the_apps_page_s_picker_lists", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    page.update(&mut context, |page, cx| {
        page.picker = Some(Picker::App);
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();

    let listed = [(SURGE, "2 MB/s"), (STEADY, "500 kB/s")].map(|(path, disk)| {
        let hex = app_key_bytes_hex(path.as_bytes());
        let selector = format!("app-disk:bundle:{hex}:{disk}").leak();
        context.debug_bounds(selector).is_some()
    });
    assert_eq!(listed, [true, true]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_quiet_process_keeps_its_small_cpu_share_and_energy_in_the_apps_table(cx: &mut TestAppContext) {
    // Record a single process spending 200 microseconds and one nanojoule each second.
    // Neither the App nor its only group should round measured work to zero.
    use recording_files::second::Usage;

    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = 200_000;
    values[ENERGY_NJ] = 1;
    let processes = [(101, 1, Usage::read(values), Attribution::App)];
    let recording = super::apps_tests::recording_of_usages("quiet-app", &processes);

    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    let (app, group) = page.read_with(&context, |page, _| {
        let app = page.app_row_text(0).unwrap();
        (app.texts, page.reading_executables()[0].metrics())
    });

    assert_eq!(app[2], "0.02%");
    assert_eq!(group[0], "0.02%");
    assert_eq!(app[5], "1 nW");
    assert_eq!(group[4], "1 nW");
    assert_eq!(app[6], "1 nJ");
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_trace_of_cpu_time_stays_visible_beside_the_process_count(cx: &mut TestAppContext) {
    // Record a nanosecond of work per second and check that both rows show a compact
    // upper bound that leaves room for the preceding column.
    let processes = [(101, 1, 1, Attribution::App)];
    let recording = recording_of_processes("trace-of-cpu", &processes);

    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    let (app, group) = page.read_with(&context, |page, _| {
        let app = page.app_row_text(0).unwrap();
        (app.texts, page.reading_executables()[0].metrics())
    });

    assert_eq!(app[2], "<0.001%");
    assert_eq!(group[0], "<0.001%");
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_picker_and_group_show_partial_zero_and_explain_an_absent_rate(cx: &mut TestAppContext) {
    // Goal: a refused rate reads differently from a measured zero with incomplete coverage.
    // Method: open the App picker with an App missing both energy readings and one CPU
    // reading, and look at the App and executable cells.
    let recording = app_with_refusals("app-picker-refusals");
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    page.update(&mut context, |page, cx| {
        page.picker = Some(Picker::App);
        page.rebuild();
        cx.notify();
    });

    page_shown_whole(&page, &mut context);

    assert!(context.debug_bounds("0% *").is_some());
    assert!(context.debug_bounds("Refused").is_some());
    let cell = context.debug_bounds("0% *").unwrap();
    context.simulate_mouse_move(cell.center(), None, gpui::Modifiers::none());
    context.run_until_parked();
    context
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    context.run_until_parked();
    let help = "* subtotal\nCPU % · 1 measured · 1 refused\nPower · 0 measured · 2 refused\n\
        Energy · 0 measured · 2 refused";
    assert!(context.debug_bounds(help).is_some());
    let readings = page.read_with(&context, |page, _| page.reading_executables()[0].metrics());
    assert_eq!(readings[0], "0.0% *");
    assert_eq!(readings[4], "Refused");
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[test]
fn the_process_power_card_counts_sweep_refusals_even_without_a_process_row() {
    // Goal: a refused PID leaves the measured process power as a subtotal.
    // Method: record one idle process and a refused PID with no row. Read Process power.
    use recording_files::machine::code;
    use recording_files::second::{MachineValue, Series};

    let path = recording_path("app-power-refused-pid");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..6 {
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("processes_refused"),
                instance: 0,
            },
            value: 1,
        });
        second.processes.push(app_process(0, [0; PROCESS_READINGS]));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    let mut chart = FilesChart::new(path);
    chart
        .read(
            "energy",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let summary = chart.summary.as_ref().unwrap();
    let cards = crate::live_views::summary::cards_of_summary("energy", summary);
    let power = cards
        .iter()
        .find(|card| card.label == "Process power")
        .unwrap();
    assert_eq!(power.reading, "0 W");
    assert_eq!(power.note, "Subtotal · 1 refused");
}

#[test]
fn a_dropped_process_marks_subtotals_without_becoming_a_member_of_every_app() {
    // Goal: a dropped row affects the completeness of both Apps and their ranking once.
    // Method: read two single-process Apps with three dropped rows. Check the list, the
    // selected App's group and the Top Apps card at the same tick.
    let path = recording_with_drops("apps-with-dropped-rows");
    let mut chart = FilesChart::new(path);
    let read = |chart: &mut FilesChart, route| {
        chart
            .read(
                route,
                Laid::Newest(Range::Last(4)),
                wall_second(MORNING + 6),
                &app_chosen(Some(&bundle_key(STEADY))),
            )
            .unwrap();
    };

    read(&mut chart, "apps");
    let list = &chart.app_list.as_ref().unwrap().listed;
    for app in list["apps"].as_array().unwrap() {
        assert_eq!(app["members"], 1);
        assert_eq!(app["cpu_ns"]["evidence"]["dropped"], 3);
    }
    let group = &chart.executables[0];
    assert_eq!(group.instances, Some(1));
    assert_eq!(group.metrics()[0], "50.0% *");

    read(&mut chart, "cpu");
    let ranking = &chart.rankings.as_ref().unwrap().top.metrics[0];
    assert_eq!(ranking.entries.len(), 2);
    assert_eq!(ranking.partial, 2);
    assert_eq!(ranking.evidence.dropped, 3);
    assert_eq!(ranking.evidence.measured, 2);
}

#[gpui::test]
fn the_app_disk_legend_does_not_assign_dropped_processes_to_the_app(cx: &mut TestAppContext) {
    // Goal: a dropped row makes the disk reading partial without inflating the App's members.
    // Method: show the busiest of two Apps with three dropped rows. Inspect its disk legend.
    let recording = recording_with_drops("apps-with-dropped-rows-chart");
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    super::hold_tests::show_every_chart(&mut context);

    let legend = "chart-legend:live-app-disk:Surge:2 MB/s · known subtotal";
    assert!(context.debug_bounds(legend).is_some());
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

fn recording_with_drops(label: &str) -> PathBuf {
    use recording_files::machine::code;
    use recording_files::second::{MachineValue, Series};

    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..6 {
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("process_rows_left_out"),
                instance: 0,
            },
            value: 3,
        });
        second
            .processes
            .push(app_process(0, process_values(&STEADY_READINGS)));
        second
            .processes
            .push(app_process(1, process_values(&SURGE_READINGS)));
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

fn app_with_refusals(label: &str) -> PathBuf {
    use recording_files::second::{Absence, Usage};

    let mut first = Usage::read([0; PROCESS_READINGS]);
    first.withhold(ENERGY_NJ, Absence::Refused);
    let mut second = first;
    second.withhold(USER_NS, Absence::Refused);
    let processes = [
        (101, 1, first, Attribution::App),
        (102, 1, second, Attribution::App),
    ];
    super::apps_tests::recording_of_usages(label, &processes)
}

#[test]
fn the_selected_app_explains_a_refused_measure_and_a_partial_zero() {
    // Goal: a refused reading has no value and a partial zero only covers measured members.
    // Method: read an App whose two processes lack energy and one lacks CPU usage, then
    // inspect the cards the selected App would display.
    let path = app_with_refusals("app-refused-counts");
    let mut chart = FilesChart::new(path);
    chart
        .read(
            "apps",
            Laid::Newest(Range::Last(4)),
            wall_second(MORNING + 6),
            &app_chosen(None),
        )
        .unwrap();

    let list = &chart.app_list.as_ref().unwrap().listed;
    let app = &list["apps"][0];
    let cards = crate::live_app_views::app_cards(Some(app));

    assert_eq!(cards[0].reading, "0%");
    assert_eq!(cards[0].note, "Subtotal · 1 refused");
    assert_eq!(cards[3].reading, "Unavailable");
    assert_eq!(cards[3].note, "2 refused");
    assert!(app["energy_nj"]["known"].is_null());
}

#[gpui::test]
fn the_apps_page_s_cards_read_the_chosen_app_from_the_files(cx: &mut TestAppContext) {
    // Goal: the Apps page's cards read the App the user chose at the newest second the files hold
    // (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files, choose Steady, the App of lower CPU, and read the cards' readings.
    let recording = recording_of_two_apps_from("the_apps_page_s_cards_read", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    page.update(&mut context, |page, cx| {
        page.request.app = Some(bundle_key(STEADY));
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();

    let readings = card_readings(&page, &context);
    assert_eq!(readings, ["50%", "512 MiB", "500 kB/s", "500 mW"]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_app_label_changes_with_its_charts(cx: &mut TestAppContext) {
    let recording = recording_of_two_apps_from("the_app_label_changes_with_its_charts", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    let label = page.read_with(&context, |page, _| page.app_selector_label());
    page.update(&mut context, |page, cx| {
        page.app_open(bundle_key(STEADY));
        page.files_chart_read(cx);
        assert!(page.files_loading());
        assert_eq!(page.app_selector_label(), label);
    });
    context.run_until_parked();
    page.read_with(&context, |page, _| {
        assert_ne!(page.app_selector_label(), label);
        assert_eq!(page.displayed_app(), Some(&bundle_key(STEADY)));
    });
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_apps_page_s_cards_read_the_files_while_the_worker_owes_its_first_answer(
    cx: &mut TestAppContext,
) {
    // Goal: the Apps page's cards read the chosen App from the files as soon as the files hold
    // them, rather than saying they are loading, since the files already hold the readings
    // (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files, choose Steady, clear the page's error, and read the cards' readings.
    let recording =
        recording_of_two_apps_from("the_apps_page_s_cards_read_the_files_while", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    page.update(&mut context, |page, _| {
        page.request.app = Some(bundle_key(STEADY));
        page.error = None;
    });

    page.update(&mut context, |page, _| page.rebuild());

    let readings = card_readings(&page, &context);
    assert_eq!(readings, ["50%", "512 MiB", "500 kB/s", "500 mW"]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_apps_page_s_cards_read_nothing_of_a_chosen_app_the_newest_second_lacks(
    cx: &mut TestAppContext,
) {
    // Goal: where the App the user chose ran in no process of the newest second the files hold,
    // the Apps page's cards read no reading, rather than another App's (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files, choose an App neither is, and read the cards' readings.
    let recording = recording_of_two_apps_from("the_apps_page_s_cards_read_nothing", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    page.update(&mut context, |page, cx| {
        page.request.app = Some(bundle_key("/Applications/Gone.app"));
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();

    let readings = card_readings(&page, &context);
    assert_eq!(readings, ["Unavailable"; 4]);
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_apps_page_chooses_the_first_app_the_files_list_where_none_was_chosen(
    cx: &mut TestAppContext,
) {
    // Goal: where the user chose no App, the Apps page chooses the first the files list, the
    // App of highest CPU, and keeps its key, so the chosen App stays as the Apps reorder, as the
    // worker chooses it (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files, and read the App the page asks for.
    let recording = recording_of_two_apps_from("the_apps_page_chooses_the_first", MORNING);

    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    let chosen = page.read_with(&context, |page, _| page.request.app.clone());
    assert_eq!(chosen, Some(bundle_key(SURGE)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_apps_page_keeps_the_app_the_user_chose_over_the_first_the_files_list(
    cx: &mut TestAppContext,
) {
    // Goal: the App the user chose stays chosen when the files list another App first
    // (TASK-224.6 scenario 9).
    // Method: append six ticks of two Apps ending a second before the page's clock, open the Apps
    // page over the files, having chosen Steady, the App of lower CPU, before the files are read,
    // and read the App the page asks for.
    let recording = recording_of_two_apps_from("the_apps_page_keeps_the_app", MORNING);

    let (page, mut context) = window_from_files_after(cx, "apps", recording, MORNING + 6, |page| {
        page.request.app = Some(bundle_key(STEADY));
    });

    let chosen = page.read_with(&context, |page, _| page.request.app.clone());
    assert_eq!(chosen, Some(bundle_key(STEADY)));
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_apps_page_s_note_on_process_grouping_counts_the_chosen_app_s_processes_from_the_files(
    cx: &mut TestAppContext,
) {
    // Goal: the note under the Apps page's process group table counts the chosen App's processes
    // as the files hold them at the newest second, and claims no live members or membership the
    // files do not record (TASK-224.6 review, Arch-desktop 2).
    // Method: append six ticks of two Apps of one process each, open the Apps page over the files,
    // choose Steady, and read the note.
    let recording = recording_of_two_apps_from("the_apps_page_s_note_on_process_grouping", MORNING);
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);

    page.update(&mut context, |page, cx| {
        page.request.app = Some(bundle_key(STEADY));
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();

    let note = page.read_with(&context, |page, _| page.process_grouping_help());
    assert_eq!(
        note,
        "Process groups gather the selected App's processes by executable name, so a row may \
        stand for several processes and is not a PID. * marks a subtotal when readings \
        are incomplete. At this second the recording holds 1 process of the App, of which the \
        table covers 1."
    );
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
}

/// The readings of the cards of `page`, in their order.
fn card_readings(page: &Entity<LiveDashboard>, context: &gpui::VisualTestContext) -> Vec<String> {
    page.read_with(context, |page, _| {
        let cards = page.summary_cards();
        cards.into_iter().map(|card| card.reading).collect()
    })
}

/// Makes the window of `page` tall enough to show the Apps page whole, its picker and its totals
/// below its process groups, and lets a frame draw it, so its reads take the totals' measures.
fn page_shown_whole(page: &Entity<LiveDashboard>, context: &mut gpui::VisualTestContext) {
    context.simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(4000.0)));
    context.run_until_parked();
    page.update(context, |_, cx| cx.notify());
    context.run_until_parked();
}

/// The id of each totals chart of the Apps page `chart` drew, with the name and values of each
/// of its lines.
type Totals = Vec<(String, Vec<(String, Vec<Option<f32>>)>)>;
fn app_totals(chart: &FilesChart) -> Totals {
    let totals = chart
        .panels
        .iter()
        .filter(|panel| panel.id.starts_with("live-app-"));
    totals
        .map(|panel| {
            let lines = panel
                .lines
                .iter()
                .map(|line| (line.name.clone(), line.values.clone()));
            (panel.id.clone(), lines.collect())
        })
        .collect()
}

/// The key of the App of the bundle at `path`.
pub(super) fn bundle_key(path: &str) -> AppKey {
    AppKey {
        kind: "bundle".into(),
        bytes_hex: app_key_bytes_hex(path.as_bytes()),
    }
}

/// A recording of ticks 0 to 5 of one run, a second apart from `MORNING`, as
/// `recording_of_two_apps_from` appends them.
fn recording_of_two_apps(label: &str) -> PathBuf {
    recording_of_two_apps_from(label, MORNING)
}

/// A recording of ticks 0 to 5 of one run, a second apart from wall second `first`, each with
/// Steady's process, reading `STEADY_READINGS`, and Surge's, reading `SURGE_READINGS`.
fn recording_of_two_apps_from(label: &str, first: u64) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..6 {
        tick_at(&mut second, first + tick, tick);
        two_apps_processes(&mut second);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// A recording of five minutes of one run from `MORNING`, one tick each minute, each with Steady's
/// process, reading `STEADY_READINGS`, and Surge's, reading `SURGE_READINGS`.
fn recording_of_two_apps_each_minute(label: &str) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for minute in 0..5 {
        tick_at(&mut second, MORNING + minute * 60, minute);
        second.tick.elapsed_ns = (minute > 0).then_some(60 * SECOND_NS);
        two_apps_processes(&mut second);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// Adds to `second` Steady's process, reading `STEADY_READINGS`, and Surge's, reading
/// `SURGE_READINGS`.
fn two_apps_processes(second: &mut Second) {
    for (program, readings) in [(0, &STEADY_READINGS), (1, &SURGE_READINGS)] {
        second
            .processes
            .push(app_process(program, process_values(readings)));
    }
}

/// `readings` in the places of a process's readings.
fn process_values(readings: &Readings) -> [i64; PROCESS_READINGS] {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = readings.user_ns;
    values[ENERGY_NJ] = readings.energy_nj;
    values[DISK_READ_BYTES] = readings.disk_read_bytes;
    values[DISK_WRITTEN_BYTES] = readings.disk_written_bytes;
    values[RESIDENT_BYTES] = readings.resident_bytes;
    values[FOOTPRINT_BYTES] = readings.footprint_bytes;
    values
}

/// The row the Apps page lists at `index` for the bundle at `path` named `name`, of one measured
/// process that read `readings` over a second.
fn app_row(index: usize, (path, name): (&str, &str), readings: &Readings) -> Value {
    let disk_io_bytes = readings.disk_read_bytes + readings.disk_written_bytes;
    json!({
        "app_index": index,
        "display_name": name,
        "key": {"kind": "bundle", "bytes_hex": app_key_bytes_hex(path.as_bytes()), "display": path},
        "members": 1,
        "members_refused": false,
        "cpu_ns": measured(readings.user_ns),
        "energy_nj": measured(readings.energy_nj),
        "disk_io_bytes": measured(disk_io_bytes),
        "resident_bytes": measured(readings.resident_bytes),
        "footprint_bytes": measured(readings.footprint_bytes),
        "cpu_percent_one_core": float(readings.user_ns) / 1e7,
        "energy_joules": float(readings.energy_nj) / 1e9,
        "energy_watts": float(readings.energy_nj) / 1e9,
        "disk_io_bps": float(disk_io_bytes),
    })
}

/// A measure the Apps page lists of `known`, read of one process.
fn measured(known: i64) -> Value {
    json!({"known": known, "measured_members": 1, "unavailable_members": 0, "overflowed": false})
}

/// `value` as a float, which every value of these tests is exactly.
fn float(value: i64) -> f64 {
    value.to_f64().unwrap()
}

/// The names of the Apps `list` lists, in its order.
fn list_names(list: &Value) -> Vec<&str> {
    let apps = list["apps"].as_array().unwrap();
    apps.iter()
        .map(|app| app["display_name"].as_str().unwrap())
        .collect()
}
