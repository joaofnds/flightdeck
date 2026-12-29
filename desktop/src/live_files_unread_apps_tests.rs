use std::path::PathBuf;

use gpui::TestAppContext;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::machine::code;
use recording_files::minute::ids;
use recording_files::second::{
    COALITION_CPU_NS, COALITION_FOOTPRINT_BYTES, COALITION_READINGS, FOOTPRINT_BYTES, MachineValue,
    PROCESS_READINGS, Second, SecondCoalition, Series, USER_NS, Usage,
};
use recording_files::summary::MEASURES;

use super::hold_tests::{column_damaged, minute_file, process_started};
use super::recordings::{app_process, recording_of_apps, two_apps};
use super::tests::{MORNING, window_from_files_on};
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::BoardApp;
use crate::live_projection::files_projection::tests::{appender_start, recording_path, tick_at};

const STEADY_PROGRAM: u32 = 0;
const SURGE_PROGRAM: u32 = 1;
/// The memory each idle process holds, since macOS charges every running process for some.
const IDLE_BYTES: i32 = 1 << 20;
/// The memory listed for the coalition's processes.
const LISTED_BYTES: i32 = 1 << 24;

/// A recording of six ticks with an idle process of each of `read` and a coalition of `program`
/// none of whose processes macOS let a tick read, which used one core and was listed with
/// `LISTED_BYTES`. macOS refused eight processes.
fn recording_of_coalition(label: &str, read: &[u32], program: u32) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    let mut totals = [0; COALITION_READINGS];
    totals[COALITION_CPU_NS] = 1_000_000_000;
    totals[COALITION_FOOTPRINT_BYTES] = i64::from(LISTED_BYTES);
    let mut idle = [0; PROCESS_READINGS];
    idle[FOOTPRINT_BYTES] = i64::from(IDLE_BYTES);
    for tick in 0..6 {
        tick_at(&mut second, MORNING + tick, tick);
        for &program in read {
            second.processes.push(app_process(program, idle));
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

/// The rows the table of the Apps lists of the last tick of `recording`.
fn apps_listed(cx: &mut TestAppContext, recording: PathBuf) -> Vec<BoardApp> {
    let (page, mut context) = window_from_files_on(cx, "apps-dashboard", recording, MORNING + 6);
    page.update(&mut context, |page, cx| page.pin_second(MORNING + 5, cx));
    context.run_until_parked();

    let listed = page.read_with(&context, |page, _| {
        page.files_board_table().unwrap().apps.clone()
    });
    close_dashboard_window(&mut context, &page);
    listed
}

/// The part of the processor in percent, the memory and the processes that the App `name` of
/// `listed` reads.
fn read_of(listed: &[BoardApp], name: &str) -> [Option<f64>; 3] {
    let app = listed.iter().find(|app| app.name == name).unwrap();
    [app.processor_percent, app.memory_bytes, app.processes]
}

#[gpui::test]
fn an_app_macos_refuses_every_process_of_has_its_cpu_and_memory_and_no_count(
    cx: &mut TestAppContext,
) {
    // Goal: an App macOS gives only the totals of has their CPU and the memory its processes were
    // listed with, and its count of processes, which nothing gives, reads neither zero nor one.
    // Method: record only the coalition of Surge, at one core, beside Steady's idle process.
    let recording = recording_of_coalition("unread-app", &[STEADY_PROGRAM], SURGE_PROGRAM);

    let listed = apps_listed(cx, recording);

    let listed_bytes = f64::from(LISTED_BYTES);
    assert_eq!(
        read_of(&listed, "Surge"),
        [Some(50.0), Some(listed_bytes), None]
    );
}

#[gpui::test]
fn an_app_macos_let_flightdeck_read_whole_keeps_its_zeros(cx: &mut TestAppContext) {
    // Goal: the processes of other Apps macOS refuses take no reading from an App it does not.
    // Method: record Steady's idle process beside a coalition of Surge.
    let recording = recording_of_coalition("read-beside-unread", &[STEADY_PROGRAM], SURGE_PROGRAM);

    let listed = apps_listed(cx, recording);

    assert_eq!(
        read_of(&listed, "Steady"),
        [Some(0.0), Some(f64::from(IDLE_BYTES)), Some(1.0)]
    );
}

#[gpui::test]
fn an_app_adds_its_coalition_s_memory_and_counts_only_the_process_a_tick_read(
    cx: &mut TestAppContext,
) {
    // Goal: an App with a daemon macOS refuses keeps its other process's count, and its CPU and
    // its memory hold the daemon's.
    // Method: record Steady's idle process beside a coalition of Steady at one core.
    let recording = recording_of_coalition("half-read-app", &[STEADY_PROGRAM], STEADY_PROGRAM);

    let listed = apps_listed(cx, recording);

    assert_eq!(
        read_of(&listed, "Steady"),
        [
            Some(50.0),
            Some(f64::from(IDLE_BYTES + LISTED_BYTES)),
            Some(1.0)
        ]
    );
}

#[gpui::test]
fn an_app_macos_refuses_is_listed_where_the_tick_read_no_process_at_all(cx: &mut TestAppContext) {
    // Goal: an App with no process read stands in the table by its totals alone.
    // Method: record a coalition of Surge and no process.
    let recording = recording_of_coalition("unread-alone", &[], SURGE_PROGRAM);

    let listed = apps_listed(cx, recording);

    let listed_bytes = f64::from(LISTED_BYTES);
    assert_eq!(
        read_of(&listed, "Surge"),
        [Some(50.0), Some(listed_bytes), None]
    );
}

#[gpui::test]
fn an_app_whose_recording_lost_its_memory_reads_none_and_keeps_its_cpu(cx: &mut TestAppContext) {
    // Goal: a damaged column takes the reading it held and no other, and never reads zero.
    // Method: seal Steady and Surge, then damage the column of the footprint of each App.
    let recording = recording_of_apps(("apps-damaged-memory", 6), USER_NS, [1_000_000_000, 0]);
    process_started(&Recording::open(&recording).unwrap(), MORNING + 120);
    let measure = MEASURES
        .iter()
        .position(|measure| measure.name == "footprint_bytes")
        .unwrap();
    let minute = minute_file(&recording, [1; 16], MORNING);
    column_damaged(&minute, ids::group_sums(measure));

    let listed = apps_listed(cx, recording);

    let [used, memory_bytes, _] = read_of(&listed, "Steady");
    assert_eq!([used, memory_bytes], [Some(50.0), None]);
}
