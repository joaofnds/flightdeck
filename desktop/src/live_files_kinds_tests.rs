//! The graphs of the two kinds of core, over a Mac of one Super and one Performance core.
use std::path::PathBuf;

use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{Absence, FASTEST_NS, Second};
use serde_json::{Value, json};

use super::recordings::{app_process, cpu, two_apps, whole_mac_busy_and_disk};
use super::tests::{MORNING, window_from_files_on};
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};

const KINDS: [&str; 2] = ["board-fastest", "board-slower"];
const TICKS: u64 = 6;
/// Half a core of the time Steady used each second.
const STEADY_NS: i64 = 500_000_000;

/// A recording in which the Performance core, which macOS numbers first, is 50% busy and the Super
/// core 25%, and Steady uses `STEADY_NS` each second, `fastest_ns` of it on the Super core. None is
/// what an older Flightdeck recorded, which didn't ask which kind of core ran it.
fn recording_of_kinds(label: &str, fastest_ns: Option<i64>) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..TICKS {
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.extend(whole_mac_busy_and_disk());
        let mut readings = cpu(STEADY_NS);
        readings[FASTEST_NS] = fastest_ns.unwrap_or(0);
        let mut steady = app_process(0, readings);
        if fastest_ns.is_none() {
            steady.usage.withhold(FASTEST_NS, Absence::NoBaseline);
        }
        second.processes.push(steady);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// What the graphs of the two kinds say of the last second of `recording`: the title, the reading
/// beside it, the names below, what is said in place of what the recording lacks, and what the
/// line the layers add up to is called.
fn kinds_said(cx: &mut TestAppContext, recording: PathBuf) -> [Value; 2] {
    let (page, mut context) =
        window_from_files_on(cx, EVERYTHING_ROUTE, recording, MORNING + TICKS);
    page.update(&mut context, |page, cx| {
        page.pin_second(MORNING + TICKS - 1, cx);
    });
    context.run_until_parked();

    let (report, totals) = page.read_with(&context, |page, _| {
        let total = |id| {
            let panel = page.panels.iter().find(|panel| panel.id == id).unwrap();
            panel.lines.last().unwrap().name.clone()
        };
        (page.board_report(), KINDS.map(total))
    });
    close_dashboard_window(&mut context, &page);
    let charts = report["charts"].as_array().unwrap();
    [0, 1].map(|kind| {
        let mut charts = charts.iter();
        let chart = charts.find(|chart| chart["id"] == KINDS[kind]).unwrap();
        json!([
            chart["title"],
            chart["reading"],
            chart["lines"],
            chart["kept"],
            totals[kind]
        ])
    })
}

#[gpui::test]
fn each_kind_of_core_shows_what_part_of_it_an_app_used(cx: &mut TestAppContext) {
    // Goal: an App's reading on a kind of core is a part of the cores of that kind alone, and the
    // rest of what that kind did stands beside it, under a total named after the kind and not the
    // whole Mac. Method: record Steady using half a core, 20% of the Super core and so 30% of the
    // Performance core.
    let recording = recording_of_kinds("kinds-of-core", Some(200_000_000));

    let said = kinds_said(cx, recording);

    let lines = |steady, rest| {
        json!([
            {"name": "Steady", "reading": steady},
            {"name": "Other apps", "reading": "0%"},
            {"name": "Rest of the Mac", "reading": rest},
        ])
    };
    let [fastest, slower] = [lines("20%", "5.0%"), lines("30%", "20%")];
    assert_eq!(
        said,
        [
            json!(["Super cores", "25%", fastest, null, "Super cores"]),
            json!([
                "Performance cores",
                "50%",
                slower,
                null,
                "Performance cores"
            ]),
        ]
    );
}

#[gpui::test]
fn a_recording_without_the_kinds_says_so_and_names_no_app(cx: &mut TestAppContext) {
    // Goal: minutes an older Flightdeck recorded still show how busy each kind was, and say that
    // they don't hold which App ran there rather than name layers the plot doesn't draw.
    // Method: record Steady without the reading of the kind of core.
    let recording = recording_of_kinds("kinds-unrecorded", None);

    let said = kinds_said(cx, recording);

    let unsaid = "Apps not recorded";
    assert_eq!(
        said,
        [
            json!(["Super cores", "25%", [], unsaid, "Super cores"]),
            json!(["Performance cores", "50%", [], unsaid, "Performance cores"]),
        ]
    );
}

/// What the card of Steady's process says of its time on the Super core.
fn card_said(cx: &mut TestAppContext, recording: PathBuf) -> Value {
    let (page, mut context) =
        window_from_files_on(cx, EVERYTHING_ROUTE, recording, MORNING + TICKS);
    context.update(|window, cx| {
        page.update(cx, |page, cx| page.find_every_process(None, window, cx));
    });
    context.run_until_parked();
    context.update(|window, cx| {
        page.update(cx, |page, cx| page.process_open(0, window, cx));
    });
    context.run_until_parked();

    let report = page.read_with(&context, |page, _| page.process_report());
    close_dashboard_window(&mut context, &page);
    report["detail"]["on_fastest"].clone()
}

#[gpui::test]
fn a_card_says_how_much_of_its_time_a_process_spent_on_the_fastest_cores(cx: &mut TestAppContext) {
    // Goal: the card of a process tells the part of its own time the Super core ran, and nothing
    // where the recording holds no such reading, rather than none of its time.
    // Method: open the card of Steady, 40% of whose time the Super core ran, and then the one of
    // a recording that doesn't say.
    let read = recording_of_kinds("kinds-card", Some(200_000_000));
    let unread = recording_of_kinds("kinds-card-unrecorded", None);

    let said = [read, unread].map(|recording| card_said(cx, recording));

    assert_eq!(said, [json!("40% of its CPU time"), Value::Null]);
}
