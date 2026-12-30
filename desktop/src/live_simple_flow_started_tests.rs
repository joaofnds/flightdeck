//! Where it went by who started it, on a Mac of two cores where Terminal starts a tool that does
//! twice its work, a program nobody is said to have started works beside them, and in the fifth
//! second a builder does more than all of them.
use std::path::PathBuf;

use gpui::TestAppContext;
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{PROGRAM_UNREAD, Second};

use super::super::everything_tests::process;
use super::super::tests::SECOND_NS;
use super::{Board, MORNING};
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_simple::flow::FlowBy;

const STARTER: &str = "flow-by:By who started it";
const PROGRAM: &str = "flow-by:By program";

const TERMINAL: u32 = 0;
const TOOL: u32 = 1;
const STRAY: u32 = 2;
const BUILDER: u32 = 3;

pub(super) fn started_programs(program: u32) -> Program<'static> {
    let (executable_name, app_path): (&[u8], Option<&[u8]>) = match program {
        TERMINAL => (b"terminal", Some(b"/Applications/Terminal.app")),
        TOOL => (b"tool", None),
        STRAY => (b"stray", None),
        _ => (b"builder", Some(b"/Applications/Builder.app")),
    };
    Program {
        executable_name,
        app_path,
    }
}

/// The six seconds from `MORNING`, each with what started its programs where the recording `says`.
fn started_recording(label: &str, says: bool) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..6 {
        let mut second = started_second(tick, tick == 4);
        if !says {
            second.starters.clear();
        }
        assert_eq!(appender.append(&second, started_programs), Outcome::Written);
    }
    appender.close();
    path
}

/// Tick `tick` of the recording, in which the builder works where it `builds`.
pub(super) fn started_second(tick: u64, builds: bool) -> Second {
    let mut second = Second::new();
    tick_at(&mut second, MORNING + tick, tick);
    for cpu in [0, 1] {
        second.machine.extend([
            files_value("cpu_user_ticks", cpu, 100.0),
            files_value("cpu_system_ticks", cpu, 0.0),
            files_value("cpu_nice_ticks", cpu, 0.0),
            files_value("cpu_idle_ticks", cpu, 0.0),
        ]);
    }
    let disk = ["disk_failed", "disk_read_bytes", "disk_written_bytes"];
    let idle = ["disks_scan_state"].into_iter().chain(disk);
    let idle = idle.map(|name| files_value(name, 0, 0.0));
    second.machine.extend(idle);
    let fifth = SECOND_NS / 5;
    let mut ran = vec![
        (TERMINAL, fifth, TERMINAL),
        (TOOL, 2 * fifth, TERMINAL),
        (STRAY, fifth, PROGRAM_UNREAD),
    ];
    ran.extend(builds.then_some((BUILDER, SECOND_NS, BUILDER)));
    for (program, cpu_ns, starter) in ran {
        second.processes.push(process(program, cpu_ns, 1 << 30));
        second.starters.push(starter);
    }
    second
}

fn open(cx: &mut TestAppContext, label: &str) -> Board {
    Board::open_simple_on(cx, started_recording(label, true))
}

#[gpui::test]
fn the_work_of_a_tool_counts_for_the_app_that_started_it(cx: &mut TestAppContext) {
    // Goal: a user who sees tools they never opened learns which App they belong to.
    // Method: ask who started what ran, and then for the programs again.
    let mut board = open(cx, "flow-started");
    assert!(board.shows("flow:tool:20%"));

    board.press(STARTER);

    assert!(board.shows("flow:Terminal:30%"));
    assert!(board.shows("flow:tool:20%"));
    assert!(board.shows("flow:Terminal:10%"));
    assert!(board.shows("flow:Builder:10%"));
    assert!(board.shows("flow:Not recorded:10%"));
    assert!(!board.shows("flow:stray:10%"));

    board.press(PROGRAM);
    assert!(board.shows("flow:stray:10%"));
    assert!(!board.shows("flow:Terminal:30%"));
    board.close();
}

#[gpui::test]
fn a_held_second_says_who_started_the_most_then(cx: &mut TestAppContext) {
    // Goal: a spike leads to the App that caused it, and stays while the pointer looks elsewhere.
    // Method: hold the second the builder ran in, and point at another.
    let mut board = open(cx, "flow-started-held");
    board.press(STARTER);

    board.pick(MORNING + 4);

    assert!(board.shows("flow:Builder:50%"));
    assert!(board.shows("flow:Terminal:30%"));
    assert!(!board.shows("flow:tool:20%"));
    board.point_at("board-cpu-plot", MORNING + 2);
    assert!(board.shows("flow:Builder:50%"));
    board.close();
}

#[gpui::test]
fn the_choice_changes_the_bands_in_one_step(cx: &mut TestAppContext) {
    // Goal: the bands never go away while the files are read for the other choice.
    // Method: make the choice where a frame has no time to wait for a read, read what the page
    // draws, let the read end, and make it once more where the frame has the time.
    let mut board = open(cx, "flow-started-frame");
    let pick = |board: &mut Board, by| {
        board.page.update(&mut board.context, |page, cx| {
            page.flow_by_pick(by, cx);
        });
    };
    board.context.executor().set_block_on_ticks(0..=0);

    pick(&mut board, FlowBy::Starter);
    assert!(board.shows("flow:stray:10%"));
    board.context.run_until_parked();
    assert!(board.shows("flow:Terminal:30%"));

    pick(&mut board, FlowBy::Program);
    let reads = |board: &Board| {
        let page = &board.page;
        page.read_with(&board.context, |page, _| page.files_loading())
    };
    assert!(board.shows("flow:stray:10%"));
    assert!(!reads(&board), "the page holds the programs");
    board.context.run_until_parked();
    board.context.executor().set_block_on_ticks(1_000..=1_000);
    pick(&mut board, FlowBy::Starter);
    assert!(board.shows("flow:Terminal:30%"));
    board.close();
}

#[gpui::test]
fn an_app_singled_out_shows_what_it_started_alone(cx: &mut TestAppContext) {
    // Goal: a press on an App that is not the largest opens it into what it started, and one that
    // started nothing leaves all of them. Method: single out Terminal in the second the builder
    // led, and then the tool, by the names on their bands.
    let mut board = open(cx, "flow-started-single");
    board.press("board-tab-apps-dashboard");
    board.press(STARTER);

    board.press("flow:Terminal:30%");

    assert!(board.shows("flow:tool:20%"));
    assert!(!board.shows("flow:Builder:10%"));
    board.press("flow:tool:20%");
    assert!(board.shows("flow:Builder:10%"));
    board.close();
}

#[gpui::test]
fn a_part_nothing_used_draws_no_band(cx: &mut TestAppContext) {
    // Goal: a Mac that leaves its disk alone has nobody to name. Method: ask who started what used
    // the disk of a recording whose programs read and wrote nothing.
    let mut board = open(cx, "flow-started-unused");
    board.press("board-tab-apps-dashboard");
    board.press(STARTER);
    assert!(board.shows("flow:Terminal:30%"));

    board.press("flow-part:Disk");

    assert!(board.shows("flow-part:Disk"));
    assert!(!board.shows("flow:Terminal:30%"));
    assert!(!board.shows("flow:Not recorded:0%"));
    board.close();
}

#[gpui::test]
fn a_recording_that_says_no_starter_names_nobody(cx: &mut TestAppContext) {
    // Goal: hours an earlier Flightdeck recorded never have an App count for another.
    // Method: ask who started what ran of a recording without it.
    let recording = started_recording("flow-started-earlier", false);
    let mut board = Board::open_simple_on(cx, recording);

    board.press(STARTER);

    assert!(board.shows("flow:Not recorded:50%"));
    assert!(board.shows("flow:Rest of the Mac:50%"));
    assert!(!board.shows("flow:Terminal:10%"));
    board.close();
}
