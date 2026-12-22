use std::path::PathBuf;

use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::minute::ids;
use recording_files::second::{
    COALITION_CPU_NS, COALITION_READINGS, PROCESS_READINGS, Second, SecondCoalition, USER_NS, Usage,
};

use super::app_list_tests::bundle_key;
use super::apps_tests::{STEADY, SURGE, app_process, recording_of_apps, two_apps};
use super::hold_tests::{column_damaged, minute_file, process_started};
use super::tests::{MORNING, window_from_files_on};
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};

const STEADY_PROGRAM: u32 = 0;
const SURGE_PROGRAM: u32 = 1;

/// A recording of six ticks with Steady's process, idle, and a coalition of `program` none of
/// whose processes macOS let a tick read, which used one core.
fn recording_of_coalition(label: &str, program: u32) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    let mut totals = [0; COALITION_READINGS];
    totals[COALITION_CPU_NS] = 1_000_000_000;
    for tick in 0..6 {
        tick_at(&mut second, MORNING + tick, tick);
        second
            .processes
            .push(app_process(STEADY_PROGRAM, [0; PROCESS_READINGS]));
        second.coalitions.push(SecondCoalition {
            coalition: 9,
            program,
            usage: Usage::read(totals),
        });
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// What the Apps page of a recording reads of the App it is open on.
struct AppPage {
    /// The picker's row, which ranks first.
    row: [String; 8],
    cards: Vec<String>,
    instances: String,
    group: [String; 7],
    note: String,
}

/// The page of the bundle `app` of `recording`, which ranks first and has one process group.
fn app_page(cx: &mut TestAppContext, recording: PathBuf, app: &str) -> AppPage {
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    page.update(&mut context, |page, cx| {
        page.request.app = Some(bundle_key(app));
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();

    let read = page.read_with(&context, |page, _| {
        let row = page.app_row_text(0).unwrap();
        assert!(row.selected);
        let groups = page.reading_executables();
        assert_eq!(groups.len(), 1);
        AppPage {
            row: row.texts,
            cards: page
                .summary_cards()
                .into_iter()
                .map(|card| card.reading)
                .collect(),
            instances: groups[0].instances_text(),
            group: groups[0].metrics(),
            note: page.process_grouping_help(),
        }
    });
    crate::live_dashboard::input_tests::close_dashboard_window(&mut context, &page);
    read
}

#[gpui::test]
fn an_app_macos_refuses_every_process_of_has_cpu_and_says_why_it_has_no_memory(
    cx: &mut TestAppContext,
) {
    // Goal: the row, the cards, the process group and the note say what macOS refuses, and none
    // claims the App is one process.
    // Method: record only the coalition of Surge, at one core.
    let recording = recording_of_coalition("unread-app", SURGE_PROGRAM);

    let page = app_page(cx, recording, SURGE);

    assert_eq!(
        page.row[..5],
        ["Surge", "Refused", "100%", "Refused", "Refused"]
    );
    assert_eq!(page.cards[..2], ["100%", "Refused"]);
    assert_eq!(page.instances, "Refused");
    assert_eq!(page.group[..3], ["100.0%", "Refused", "Refused"]);
    assert_eq!(page.group[6], "Refused");
    assert_eq!(
        page.note,
        "Process groups gather the selected App's processes by executable name, so a row may \
        stand for several processes and is not a PID. * marks a subtotal when readings are \
        incomplete. macOS does not let Flightdeck read this App's processes one by one, only \
        the totals of their group, so the App has CPU, disk, power and wakeups but no memory, \
        threads or page-ins."
    );
}

#[gpui::test]
fn an_app_whose_recording_lost_its_memory_does_not_say_macos_refused_it(cx: &mut TestAppContext) {
    // Goal: where a file lost every count of an App's processes, the note blames the recording
    // and not macOS, which let Flightdeck read them.
    // Method: seal Steady and Surge, then damage the columns of the three measures that count an
    // App's processes alone.
    let recording = recording_of_apps(("apps-damaged-memory", 6), USER_NS, [1_000_000_000, 0]);
    process_started(&Recording::open(&recording).unwrap(), MORNING + 120);
    for measure in ["resident_bytes", "footprint_bytes", "threads"] {
        let column = ids::group_seconds(crate::live_projection::measure_index(measure));
        column_damaged(&minute_file(&recording, [1; 16], MORNING), column);
    }

    let page = app_page(cx, recording, STEADY);

    assert_eq!(page.row[1..3], ["Unavailable", "100%"]);
    assert!(
        page.note.ends_with(
            "The recording lost its count of this App's processes at this second, since the \
            readings that hold it are damaged."
        ),
        "{}",
        page.note
    );
}

#[gpui::test]
fn an_app_counts_the_process_macos_let_a_tick_read_and_not_its_coalition(cx: &mut TestAppContext) {
    // Goal: an App with a daemon macOS refuses keeps its other process's readings and count.
    // Method: record Steady's idle process beside a coalition of Steady at one core.
    let recording = recording_of_coalition("half-read-app", STEADY_PROGRAM);

    let page = app_page(cx, recording, STEADY);

    assert_eq!(page.row[..5], ["Steady", "1", "100%", "0 B", "0 B"]);
    assert_eq!(page.instances, "1");
    assert_eq!(page.group[0], "100.0%");
    assert!(
        page.note
            .contains("the recording holds 1 process of the App, of which the table covers 1."),
        "{}",
        page.note
    );
}
