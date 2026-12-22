use std::path::{Path, PathBuf};

use gpui::TestAppContext;
use recording_files::apps::KeyKind;
use recording_files::level::Level;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::machine::code;
use recording_files::minute::ids;
use recording_files::read::{Evidence, Points, Reader};
use recording_files::second::{
    COALITION_CPU_NS, COALITION_READINGS, MachineValue, PROCESS_READINGS, Second, SecondCoalition,
    Series, USER_NS, Usage,
};

use super::app_list_tests::bundle_key;
use super::apps_tests::{STEADY, SURGE, app_process, recording_of_apps, two_apps};
use super::executables::{readout_group_measures, second_executables};
use super::hold_tests::{column_damaged, minute_file, process_started};
use super::rankings::second_apps;
use super::tests::{MORNING, window_from_files_on};
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};
use crate::live_projection::measure_index;
use crate::live_rankings::Metric;

const STEADY_PROGRAM: u32 = 0;
const SURGE_PROGRAM: u32 = 1;

/// A recording of six ticks with an idle process of each of `read` and a coalition of `program`
/// none of whose processes macOS let a tick read, which used one core. macOS refused eight
/// processes.
fn recording_of_coalition(label: &str, read: &[u32], program: u32) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    let mut totals = [0; COALITION_READINGS];
    totals[COALITION_CPU_NS] = 1_000_000_000;
    for tick in 0..6 {
        tick_at(&mut second, MORNING + tick, tick);
        for &program in read {
            second
                .processes
                .push(app_process(program, [0; PROCESS_READINGS]));
        }
        second.coalitions.push(SecondCoalition {
            coalition: 9,
            program,
            usage: Usage::read(totals),
        });
        second.machine.push(MachineValue {
            series: Series {
                reading: code("processes_refused"),
                instance: 0,
            },
            value: 8,
        });
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// What the Apps page of a recording reads of the App it is open on.
struct AppPage {
    /// The App's row in the picker.
    row: [String; 8],
    cards: Vec<String>,
    instances: String,
    group: [String; 7],
    note: String,
}

/// The page of the bundle `app` of `recording`, which has one process group.
fn app_page(cx: &mut TestAppContext, recording: PathBuf, app: &str) -> AppPage {
    let (page, mut context) = window_from_files_on(cx, "apps", recording, MORNING + 6);
    page.update(&mut context, |page, cx| {
        page.request.app = Some(bundle_key(app));
        page.rebuild();
        cx.notify();
    });
    context.run_until_parked();

    let read = page.read_with(&context, |page, _| {
        let mut rows = (0..2).flat_map(|index| page.app_row_text(index));
        let row = rows.find(|row| row.selected).unwrap();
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
    let recording = recording_of_coalition("unread-app", &[STEADY_PROGRAM], SURGE_PROGRAM);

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
fn an_app_macos_let_flightdeck_read_whole_carries_no_mark(cx: &mut TestAppContext) {
    // Goal: the processes of other Apps macOS refuses mark no reading of an App it does not.
    // Method: record Steady's idle process beside a coalition of Surge, and open Steady.
    let recording = recording_of_coalition("read-beside-unread", &[STEADY_PROGRAM], SURGE_PROGRAM);

    let page = app_page(cx, recording, STEADY);

    assert_eq!(page.row[..5], ["Steady", "1", "0%", "0 B", "0 B"]);
    assert_eq!(page.cards[..2], ["0%", "0 B"]);
    assert_eq!(page.group[..3], ["0.0%", "0 B", "0 B"]);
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
        let column = ids::group_seconds(measure_index(measure));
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
    // Goal: an App with a daemon macOS refuses keeps its other process's readings and count, and
    // marks its memory, which misses the daemon's, and not its CPU, which holds it.
    // Method: record Steady's idle process beside a coalition of Steady at one core.
    let recording = recording_of_coalition("half-read-app", &[STEADY_PROGRAM], STEADY_PROGRAM);

    let page = app_page(cx, recording, STEADY);

    assert_eq!(page.row[..5], ["Steady", "1", "100%", "0 B *", "0 B *"]);
    assert_eq!(page.cards[..2], ["100%", "0 B *"]);
    assert_eq!(page.instances, "1");
    assert_eq!(page.group[..3], ["100.0%", "0 B *", "0 B *"]);
    assert!(
        page.note
            .contains("the recording holds 1 process of the App, of which the table covers 1."),
        "{}",
        page.note
    );
}

#[test]
fn a_top_apps_card_marks_the_app_that_misses_a_coalition_s_memory_alone() {
    // Goal: an App in the memory card says that a daemon's memory is missing from it, no other App
    // says so, and no App of the CPU card does.
    // Method: rank the last tick of idle Steady and Surge beside a coalition of Steady.
    let recording = recording_of_coalition(
        "half-read-top",
        &[STEADY_PROGRAM, SURGE_PROGRAM],
        STEADY_PROGRAM,
    );
    let measures = ["cpu_ns", "resident_bytes"].map(measure_index);
    let seconds = six_ticks(&recording, Points::with_apps(&[], &measures));

    let top = second_apps(&seconds, Some(seconds.place(5).name()));
    let top = top.unwrap().unwrap().top;

    let listed = |metric| {
        let ranking = top.metrics.iter().find(|ranking| ranking.metric == metric);
        let ranking = ranking.unwrap();
        let apps = ranking.entries.iter();
        let apps = apps.map(|entry| (entry.app.name.clone(), entry.evidence));
        (apps.collect::<Vec<_>>(), ranking.partial)
    };
    let steady = |evidence| (String::from("Steady"), evidence);
    let surge = (String::from("Surge"), members(1, 0));
    assert_eq!(
        listed(Metric::Cpu),
        (vec![steady(members(2, 0)), surge.clone()], 0)
    );
    assert_eq!(
        listed(Metric::Resident),
        (vec![steady(members(1, 1)), surge], 1)
    );
}

#[gpui::test]
fn an_app_says_macos_refused_it_where_the_tick_read_no_process_at_all(cx: &mut TestAppContext) {
    // Goal: the count of every refused process on the Mac never stands for a lost measure.
    // Method: record a coalition of Surge and no process, so no App has a memory reading.
    let recording = recording_of_coalition("unread-alone", &[], SURGE_PROGRAM);

    let page = app_page(cx, recording, SURGE);

    assert_eq!(
        page.row[..5],
        ["Surge", "Refused", "100%", "Refused", "Refused"]
    );
}

#[test]
fn a_group_keeps_its_mark_where_the_recording_lost_its_wakeups() {
    // Goal: a lost measure that counts coalitions does not hide the coalition its memory misses.
    // Method: damage the column of wakeups of a sealed minute, the last of those measures.
    assert_eq!(
        resident_after_damage("half-read-wakeups", "idle_wakeups"),
        members(1, 1)
    );
}

#[test]
fn a_group_misses_one_coalition_where_the_recording_lost_its_threads() {
    // Goal: a lost measure that counts processes alone turns none of them into a refusal.
    // Method: damage the column of threads of a sealed minute, the last of those measures.
    assert_eq!(
        resident_after_damage("half-read-threads", "threads"),
        members(1, 1)
    );
}

/// What the process group table counts behind the resident memory of Steady's one group, of an
/// idle process beside a coalition, where the file's column of `measure` fails its checks.
fn resident_after_damage(label: &str, measure: &str) -> Evidence {
    let recording = recording_of_coalition(label, &[STEADY_PROGRAM], STEADY_PROGRAM);
    process_started(&Recording::open(&recording).unwrap(), MORNING + 120);
    let column = ids::group_seconds(measure_index(measure));
    column_damaged(&minute_file(&recording, [1; 16], MORNING), column);
    let steady = (KeyKind::Bundle, STEADY.into());
    let groups = Points::new(&[]).with_groups(steady, &readout_group_measures("apps"));
    let seconds = six_ticks(&recording, groups);

    let groups = second_executables(&seconds, Some(seconds.place(5).name())).unwrap();

    assert_eq!(groups.len(), 1);
    groups[0].resident_bytes.evidence
}

/// `points` of the six ticks of `recording`.
fn six_ticks(recording: &Path, mut points: Points) -> Points {
    Reader::new()
        .read_at(recording, MORNING..MORNING + 6, Level::Second, &mut points)
        .unwrap();
    points
}

fn members(measured: u64, refused: u64) -> Evidence {
    Evidence {
        measured,
        refused,
        ..Evidence::default()
    }
}
