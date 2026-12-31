//! What a press, a key and the pointer do on the Simple page.
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Modifiers, TestAppContext, px, size};
use model::programs::Program;
use num_traits::ToPrimitive;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;

use super::super::everything_tests::process;
use super::super::recordings::steady_groups;
use super::super::recordings::two_apps;
use super::super::tests::{SECOND_NS, window_from_files_on};
use super::{Board, MORNING, paused};
use crate::chart_axes::{clock, other_day};
use crate::live_board::{Column, WINDOW_SIZE_MIN};
use crate::live_board_bar::today_or;
use crate::live_board_ids as id;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_simple::{Part, SIMPLE_ROUTE, Spoken};

/// The six seconds from `MORNING`, the fourth missed, of a Mac whose two cores are busy, one and
/// a half of them with Steady's work.
fn busy_recording(label: &str) -> PathBuf {
    busy_recording_of(label, two_apps)
}

/// The same with Steady's work done by program 0 of `programs`.
pub(super) fn busy_recording_of(label: &str, programs: fn(u32) -> Program<'static>) -> PathBuf {
    busy_recording_by(label, programs, None)
}

/// The same with what program `starter` started, where the recording says it.
pub(super) fn busy_recording_by(
    label: &str,
    programs: fn(u32) -> Program<'static>,
    starter: Option<u32>,
) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in [0, 1, 2, 4, 5] {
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
        second
            .processes
            .push(process(0, SECOND_NS + SECOND_NS / 2, 1 << 30));
        second.starters.extend(starter);
        assert_eq!(appender.append(&second, programs), Outcome::Written);
    }
    appender.close();
    path
}

/// The six seconds from `MORNING` of a Mac whose two cores are busy with Steady's two programs, one
/// with twice the work of the other, and in the fifth with Surge, whose one program did more.
fn programs_recording(label: &str) -> PathBuf {
    programs_recording_of(label, steady_groups)
}

/// The same with programs 0, 1 and 2 of `programs`.
pub(super) fn programs_recording_of(label: &str, programs: fn(u32) -> Program<'static>) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..6 {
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
        let mut works = vec![(0, SECOND_NS / 5), (1, SECOND_NS / 5 * 2)];
        works.extend((tick == 4).then_some((2, SECOND_NS)));
        for (program, cpu_ns) in works {
            second.processes.push(process(program, cpu_ns, 1 << 30));
        }
        assert_eq!(appender.append(&second, programs), Outcome::Written);
    }
    appender.close();
    path
}

/// The six seconds from `MORNING` of a Mac at 60 °C whose one fan turns at each of `speeds`.
fn fans_recording(label: &str, speeds: [f64; 6]) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for (tick, speed) in (0..).zip(speeds) {
        let mut second = Second::new();
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.extend([
            files_value("cpu_celsius", 0, 60.0),
            files_value("fan_rpm", 0, speed),
        ]);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

impl Board {
    /// The Simple page over the six seconds of Steady's two programs.
    pub(super) fn open_programs(cx: &mut TestAppContext, label: &str) -> Self {
        Self::open_simple_on(cx, programs_recording(label))
    }

    /// The programs the page has for its split, each with its part of the App in percent.
    fn programs(&self) -> Option<(String, Vec<(String, u32)>)> {
        self.page.read_with(&self.context, |page, _| {
            let programs = page.board_programs()?;
            let percent = |part: f32| (part * 100.0).round().to_u32().unwrap();
            let parts = programs.parts.iter();
            let parts = parts.map(|(name, part)| (name.clone(), percent(*part)));
            Some((programs.app_name()?, parts.collect()))
        })
    }

    pub(super) fn pick(&mut self, second: u64) {
        let place = self.at("board-cpu-plot", second);
        self.context.simulate_click(place, Modifiers::none());
        self.context.run_until_parked();
    }

    /// The Simple page over the busy Mac's six seconds.
    fn open_simple(cx: &mut TestAppContext, label: &str) -> Self {
        Self::open_simple_on(cx, busy_recording(label))
    }

    pub(super) fn open_simple_on(cx: &mut TestAppContext, path: PathBuf) -> Self {
        let (page, mut context) = window_from_files_on(cx, SIMPLE_ROUTE, path, MORNING + 6);
        page.update(&mut context, |page, cx| {
            page.set_range(crate::time_range::Range::Last(6), cx);
        });
        context.run_until_parked();
        Self { page, context }
    }

    pub(super) fn part(&self) -> Part {
        self.page
            .read_with(&self.context, |page, _| page.board.part)
    }

    /// What the page gives beside the names of the processor and the network.
    fn parts_read(&self) -> [String; 2] {
        self.page.read_with(&self.context, |page, _| {
            [Part::Processor, Part::Network].map(|part| page.simple_part_text(part))
        })
    }

    /// What the page says over its chart.
    fn said(&self) -> String {
        self.spoken().headline
    }

    pub(super) fn spoken(&self) -> Spoken {
        self.page
            .read_with(&self.context, |page, _| page.simple_spoken().unwrap())
    }

    fn navigate(&mut self, route: &str) {
        self.page
            .update(&mut self.context, |page, cx| page.navigate(route, cx));
        self.context.run_until_parked();
    }
}

#[gpui::test]
fn the_first_tab_opens_it_from_another_page(cx: &mut TestAppContext) {
    // Goal: the page is a press away from the board and back. Method: press its tab on Everything,
    // then Everything's.
    let mut board = Board::open(cx, "simple-tab");
    assert!(!board.shows("board-module:simple-parts-module"));

    board.press("board-tab-simple");
    assert!(board.shows("board-module:simple-parts-module"));
    assert!(!board.shows("board-app:Steady"));

    board.press("board-tab-everything");
    assert!(board.shows("board-app:Steady"));
    board.close();
}

#[gpui::test]
fn its_first_frame_shows_what_the_files_say(cx: &mut TestAppContext) {
    // Goal: a page the user moves to appears once, with its readings, and not empty first. Method:
    // move to it from one without its chart, and read it before anything else runs.
    let mut board = Board::open(cx, "simple-first-frame");
    board.navigate("memory-dashboard");

    board.context.executor().set_block_on_ticks(1_000..=1_000);
    board.page.update(&mut board.context, |page, cx| {
        page.navigate(SIMPLE_ROUTE, cx);
    });
    let first = board
        .page
        .read_with(&board.context, |page, _| page.simple_spoken());
    board.context.run_until_parked();

    let spoken = board.spoken();
    assert_eq!(
        spoken.headline,
        "Steady used the processor most in the last 6 seconds"
    );
    assert_eq!(first, Some(spoken));
    board.close();
}

#[gpui::test]
fn the_first_frame_of_a_page_shows_the_graphs_that_ask_for_themselves(cx: &mut TestAppContext) {
    // Goal: a page never appears with a hole where such a graph draws a moment later. Method: move
    // to the Memory page, whose Threads graph ranks its own Apps, and read whether it still waits
    // in the very next frame.
    let mut board = Board::open(cx, "threads-first-frame");
    board.context.executor().set_block_on_ticks(1_000..=1_000);
    board.page.update(&mut board.context, |page, _| {
        page.files_chart_wake_with(Arc::new(|| {}));
    });

    board.page.update(&mut board.context, |page, cx| {
        page.navigate("memory-dashboard", cx);
    });
    let awaits = board
        .page
        .read_with(&board.context, |page, _| page.board_awaits("board-threads"));

    assert!(!awaits);
    board.close();
}

#[gpui::test]
fn it_says_nothing_of_a_part_the_files_are_still_read_for(cx: &mut TestAppContext) {
    // Goal: a long read never looks like a stretch without readings. Method: move to the page from
    // one without its chart while the files take longer than a frame waits, and read it before and
    // after they were read.
    let mut board = Board::open(cx, "simple-slow");
    board.navigate("memory-dashboard");
    board.context.executor().set_block_on_ticks(0..=0);

    board.page.update(&mut board.context, |page, cx| {
        page.navigate(SIMPLE_ROUTE, cx);
    });
    let meanwhile = board.page.read_with(&board.context, |page, _| {
        (page.files_loading(), page.simple_spoken())
    });
    board.context.run_until_parked();

    assert_eq!(meanwhile, (true, None));
    assert_eq!(
        board.said(),
        "Steady used the processor most in the last 6 seconds"
    );
    board.close();
}

#[gpui::test]
fn it_opens_on_the_processor_and_the_app_behind_its_work(cx: &mut TestAppContext) {
    // Goal: before a press, the page says who kept the Mac busy. Method: open it on a Mac whose
    // Steady did three quarters of the work.
    let mut board = Board::open_simple(cx, "simple-opens");

    assert_eq!(board.part(), Part::Processor);
    assert!(board.shows("board-cpu-plot"));
    assert_eq!(
        board.said(),
        "Steady did 75% of the processor's work in the last 6 seconds"
    );
    board.close();
}

#[gpui::test]
fn picking_a_part_shows_its_chart_and_speaks_of_it(cx: &mut TestAppContext) {
    // Goal: the list, the chart and the words are always of one part. Method: press the memory,
    // which this recording has no reading of, so its reading is a dash and not a zero.
    let mut board = Board::open_simple(cx, "simple-pick");

    board.press("simple-part:Memory:–");

    assert_eq!(board.part(), Part::Memory);
    assert!(board.shows("board-memory-plot"));
    assert!(!board.shows("board-cpu-plot"));
    assert_eq!(board.said(), "Nothing was recorded in the last 6 seconds");
    board.close();
}

#[gpui::test]
fn picking_a_part_in_a_short_window_moves_no_part(cx: &mut TestAppContext) {
    // Goal: the list stands still under the pointer that picks, and a graph with nothing under it
    // needs no scroll. Method: in a window too short for a graph over where its work went, read
    // where the last part stands, pick a part without that, and read it and its graph's foot.
    const HEIGHT: f32 = 600.0;
    const LAST: &str = "simple-part:Temperature:–";
    let mut board = Board::open_simple(cx, "simple-short");
    board.context.simulate_resize(size(px(900.0), px(HEIGHT)));
    board.context.run_until_parked();
    let last = board.context.debug_bounds(LAST).unwrap();

    board.press("simple-part:Network:–");

    let graph = board.context.debug_bounds("board-network-plot").unwrap();
    assert_eq!(board.context.debug_bounds(LAST).unwrap(), last);
    assert!(last.bottom() < px(HEIGHT));
    assert!(graph.bottom() < px(HEIGHT));
    board.close();
}

#[gpui::test]
fn the_smallest_window_draws_each_part_small(cx: &mut TestAppContext) {
    // Goal: the list shows how each part went at every size a window can have. Method: open the
    // smallest window, whose parts are all as tall, and look for the small graph of one.
    let mut board = Board::open_simple(cx, "simple-smallest");

    board.context.simulate_resize(WINDOW_SIZE_MIN);
    board.context.run_until_parked();

    assert!(board.shows("mini-plot:board-temperature"));
    board.close();
}

#[gpui::test]
fn the_graph_of_a_small_window_says_what_its_points_stand_for(cx: &mut TestAppContext) {
    // Goal: a reading averaged over a minute is not taken for one second's in a small window
    // either. Method: open the smallest one and look for the words at the end of the heading.
    let mut board = Board::open_simple(cx, "simple-points");

    board.context.simulate_resize(WINDOW_SIZE_MIN);
    board.context.run_until_parked();

    assert!(board.shows("board-points:board-cpu"));
    board.close();
}

#[gpui::test]
fn the_up_and_down_keys_pick_the_part_beside(cx: &mut TestAppContext) {
    // Goal: the list works without a pointer. Method: step down twice from the memory, then up.
    let mut board = Board::open_simple(cx, "simple-keys");
    board.press("simple-part:Memory:–");

    board.keys("down down");
    assert_eq!(board.part(), Part::Disk);

    board.keys("up");
    assert_eq!(board.part(), Part::Power);
    board.close();
}

#[gpui::test]
fn a_space_after_a_click_on_a_part_pauses(cx: &mut TestAppContext) {
    // Goal: a part keeps the keys that step through the list, and leaves the page its Space, as
    // the card of the button that pauses says. Method: press the memory, rest on that button, and
    // press Space.
    let mut board = Board::open_simple(cx, "simple-space");
    board.press("simple-part:Memory:–");
    board.rest_on("board-follow");
    let named = board.shows("purpose-key:Space");

    board.strike("space");

    assert!(named);
    assert!(paused(&board));
    board.close();
}

#[gpui::test]
fn pointing_reads_the_second_and_leaves_the_words_alone(cx: &mut TestAppContext) {
    // Goal: the sentence doesn't change under a reader's eyes, while the list gives the second
    // under the pointer. Method: rest the pointer on the missed second.
    let mut board = Board::open_simple(cx, "simple-point");
    let said = board.said();
    assert!(board.shows("simple-part:Processor:100%"));

    board.point_at("board-cpu-plot", MORNING + 3);

    assert!(board.shows("simple-part:Processor:–"));
    assert_eq!(board.said(), said);
    board.close();
}

#[gpui::test]
fn a_part_yet_to_be_read_has_no_reading_rather_than_a_dash(cx: &mut TestAppContext) {
    // Goal: opening the page never says that the Mac gave no reading of what is still being read.
    // Method: open Apps, which draws the processor and not the network, move to Simple, and read
    // both parts before the files are read for it and after.
    let mut board = Board::open_simple(cx, "simple-unread");
    let mut route = |route: &str| {
        board.page.update(&mut board.context, |page, cx| {
            page.switch_route(route);
            cx.notify();
        });
        let parts = board.parts_read();
        board.context.run_until_parked();
        (parts, board.parts_read())
    };
    route("apps-dashboard");

    let (before, after) = route(SIMPLE_ROUTE);

    assert_eq!(before, ["100%", ""]);
    assert_eq!(after, ["100%", "–"]);
    board.close();
}

#[gpui::test]
fn picking_a_second_makes_the_page_speak_of_it(cx: &mut TestAppContext) {
    // Goal: a click asks what happened then, on a day the page names where it is over. Method:
    // click a second that was read, then one that was missed.
    let mut board = Board::open_simple(cx, "simple-second");
    let mut said_at = |second| {
        let place = board.at("board-cpu-plot", second);
        board.context.simulate_click(place, Modifiers::none());
        board.context.run_until_parked();
        board.said()
    };

    let read = said_at(MORNING + 1);
    let missed = said_at(MORNING + 3);

    let day = other_day(MORNING, today_or(MORNING)).unwrap();
    let time = clock(MORNING + 1, true);
    assert_eq!(
        read,
        format!("Steady did 75% of the processor's work at {time} on {day}")
    );
    let time = clock(MORNING + 3, true);
    assert_eq!(missed, format!("Nothing was recorded at {time} on {day}"));
    board.close();
}

#[gpui::test]
fn the_split_names_where_the_work_went_and_opens_every_app(cx: &mut TestAppContext) {
    // Goal: the page shows who used what, and one press leads to all of them in that order.
    // Method: read the split of the processor's work, pick the memory so the table is to be
    // sorted by it, and press through.
    let mut board = Board::open_simple(cx, "simple-split");
    assert!(board.shows("flow:Steady:75%"));
    assert!(board.shows("flow:Rest of the Mac:25%"));
    board.press("simple-part:Memory:–");

    board.press("simple-see-all");

    assert!(board.shows("board-app:Steady"));
    board.page.read_with(&board.context, |page, _| {
        assert_eq!(page.board.sort.column, Column::Memory);
        assert_eq!(page.flow_part(), Some(Part::Memory));
    });
    board.close();
}

#[gpui::test]
fn a_dashboard_splits_a_part_it_has_no_chart_of(cx: &mut TestAppContext) {
    // Goal: where the work went stands on a dashboard of its own, though the chart it splits does
    // not. Method: turn to Apps, which has no chart of the processor, and then split the memory.
    let mut board = Board::open_programs(cx, "flow-dashboard");
    board.press("board-tab-apps-dashboard");

    assert!(board.shows("flow:steady helper:20%"));
    assert!(!board.shows("board-module:board-cpu"));

    board.press("flow-part:Memory");
    assert!(!board.shows("flow:steady helper:20%"));
    let halves = [("steady", 50), ("steady helper", 50)];
    assert_eq!(board.programs(), Some(programs("Steady", &halves)));
    board.close();
}

#[gpui::test]
fn a_dashboard_without_the_split_reads_no_programs(cx: &mut TestAppContext) {
    // Goal: a page pays for the programs only where it shows them. Method: turn from the Simple
    // page, which splits the busiest App, to Everything, which does not.
    let mut board = Board::open_programs(cx, "flow-absent");
    assert!(board.programs().is_some());

    board.press("board-tab-everything");

    assert_eq!(board.programs(), None);
    board.close();
}

#[gpui::test]
fn every_part_draws_small_beside_the_large_chart_of_one(cx: &mut TestAppContext) {
    // Goal: the page needs the readings of all its charts, and of the fans, which the words about
    // the temperature tell of, and of no other, since each costs a read. Method: ask which charts
    // it drew, then pick the temperature and ask again after one frame, before anything else runs.
    let mut board = Board::open_simple(cx, "simple-drawn");
    let drawn = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let charts: Vec<_> = page.plots.drawn_ids().into_iter().collect();
            (charts, page.board_charts_behind())
        })
    };
    let mut charts = Part::ALL.map(|part| part.chart().to_owned()).to_vec();
    charts.sort();
    let fans = BTreeSet::from([id::FANS.to_owned()]);
    assert_eq!(drawn(&board), (charts.clone(), fans.clone()));

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Temperature, cx);
    });

    assert_eq!(drawn(&board), (charts, fans));
    board.context.run_until_parked();
    board.close();
}

/// What `Board::programs` answers of an App and its programs' parts.
fn programs(app: &str, parts: &[(&str, u32)]) -> (String, Vec<(String, u32)>) {
    let parts = parts.iter();
    let parts = parts.map(|(name, part)| ((*name).to_owned(), *part));
    (app.to_owned(), parts.collect())
}

const STEADY_PARTS: [(&str, u32); 2] = [("steady helper", 67), ("steady", 33)];

#[gpui::test]
fn the_busiest_app_splits_into_its_programs(cx: &mut TestAppContext) {
    // Goal: the page goes one step past the App, to what within it did the work. Method: open it
    // on a Mac whose Steady ran two programs, and read the split and the words.
    let mut board = Board::open_programs(cx, "simple-programs");

    assert_eq!(board.programs(), Some(programs("Steady", &STEADY_PARTS)));
    assert!(board.shows("flow:steady helper:20%"));
    assert!(board.shows("flow:steady:10%"));
    let lines = board.page.read_with(&board.context, |page, _| {
        page.simple_spoken().unwrap().lines
    });
    let program = "Its steady helper program did 67% of that.";
    assert_eq!(lines[0].last().map(String::as_str), Some(program));
    board.close();
}

#[gpui::test]
fn a_held_second_splits_the_app_that_led_then(cx: &mut TestAppContext) {
    // Goal: a spike names its own App's programs, whichever App led the range, and they stay while
    // the pointer looks elsewhere. Method: hold the second Surge led, point at another, then hold
    // one that Steady led.
    let mut board = Board::open_programs(cx, "simple-programs-held");

    board.pick(MORNING + 4);
    let surge = Some(programs("Surge", &[("surge", 100)]));
    assert_eq!(board.programs(), surge);
    assert!(!board.shows("flow:surge:50%"));
    board.point_at("board-cpu-plot", MORNING + 2);
    assert_eq!(board.programs(), surge);

    board.pick(MORNING + 2);
    assert_eq!(board.programs(), Some(programs("Steady", &STEADY_PARTS)));
    board.close();
}

#[gpui::test]
fn the_first_frame_of_a_part_splits_its_app(cx: &mut TestAppContext) {
    // Goal: the flow never flashes an App whole before it splits it, since the two lie otherwise.
    // Method: pick a part, and read the split after one frame, before anything else runs, where the
    // files are read within the frame's wait and where they take longer.
    let mut board = Board::open_programs(cx, "simple-programs-frame");
    let halves = Some(programs("Steady", &[("steady", 50), ("steady helper", 50)]));
    let pick = |board: &mut Board, part| {
        board.page.update(&mut board.context, |page, cx| {
            page.simple_pick(part, cx);
        });
        board.programs()
    };

    board.context.executor().set_block_on_ticks(1_000..=1_000);
    assert_eq!(pick(&mut board, Part::Memory), halves);
    board.context.executor().set_block_on_ticks(0..=0);
    assert_eq!(pick(&mut board, Part::Processor), None);
    board.context.run_until_parked();
    assert_eq!(board.programs(), Some(programs("Steady", &STEADY_PARTS)));
    board.close();
}

#[gpui::test]
fn the_first_frame_of_a_second_splits_the_app_that_led_it(cx: &mut TestAppContext) {
    // Goal: stepping along the graph never flashes the flow, and costs no read where the graph
    // holds the programs. Method: hold a second Steady led, whose programs the graph holds since it
    // led the range, and one Surge led, whose programs the files give, and read the split after one
    // frame each, first where a frame has no time to wait for a read.
    let mut board = Board::open_programs(cx, "simple-programs-second");
    let hold = |board: &mut Board, second| {
        board.page.update(&mut board.context, |page, cx| {
            page.pin_second(MORNING + second, cx);
        });
        board.programs()
    };
    let steady = Some(programs("Steady", &STEADY_PARTS));
    let surge = Some(programs("Surge", &[("surge", 100)]));

    board.context.executor().set_block_on_ticks(0..=0);
    assert_eq!(hold(&mut board, 2), steady);
    assert_eq!(hold(&mut board, 4), None);
    board.context.run_until_parked();
    assert_eq!(board.programs(), surge);
    assert_eq!(hold(&mut board, 3), steady);
    board.context.run_until_parked();

    board.context.executor().set_block_on_ticks(1_000..=1_000);
    assert_eq!(hold(&mut board, 4), surge);
    board.close();
}

#[gpui::test]
fn picking_another_part_splits_what_leads_it(cx: &mut TestAppContext) {
    // Goal: the programs are of the part in view. Method: pick the memory, of which each program
    // holds as much, and then the temperature, which the recording has for the whole Mac alone.
    let mut board = Board::open_programs(cx, "simple-programs-part");

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Memory, cx);
    });
    board.context.run_until_parked();
    let halves = [("steady", 50), ("steady helper", 50)];
    assert_eq!(board.programs(), Some(programs("Steady", &halves)));

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Temperature, cx);
    });
    board.context.run_until_parked();
    assert_eq!(board.programs(), None);
    board.close();
}

#[gpui::test]
fn the_temperature_counts_the_seconds_the_fans_were_fast(cx: &mut TestAppContext) {
    // Goal: fans at rest are not told as fans at work. Method: six seconds of fans that never stop,
    // two of which reach the speed that counts as fast.
    let path = fans_recording(
        "simple-fans",
        [1350.0, 1350.0, 2500.0, 2600.0, 2499.0, 1350.0],
    );
    let mut board = Board::open_simple_on(cx, path);

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Temperature, cx);
    });
    board.context.run_until_parked();

    assert_eq!(
        board.spoken().lines[0][0],
        "The fans were fast for 2 seconds of that time."
    );
    board.close();
}

#[gpui::test]
fn the_large_temperature_graph_says_when_its_readings_are_of(cx: &mut TestAppContext) {
    // Goal: the large graph of a page always says when it was read, one whose readings stand in its
    // key too. Method: pick the temperature on a Mac whose fans were read for six seconds.
    let path = fans_recording("simple-temperature-when", [1350.0; 6]);
    let mut board = Board::open_simple_on(cx, path);

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Temperature, cx);
    });
    board.context.run_until_parked();

    assert!(board.shows("board-reading:board-temperature:now"));
    board.close();
}

#[gpui::test]
fn a_large_graph_of_nothing_read_says_no_time(cx: &mut TestAppContext) {
    // Goal: no graph says "now" over a plot that says it has no readings. Method: pick the
    // temperature on a Mac that read none.
    let mut board = Board::open_programs(cx, "simple-temperature-unread");

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Temperature, cx);
    });
    board.context.run_until_parked();

    let notice = board.page.read_with(&board.context, |page, _| {
        let mut panels = page.panels.iter();
        let panel = panels.find(|panel| panel.id == "board-temperature");
        page.board_chart_notice(panel.unwrap()).map(str::to_owned)
    });
    assert_eq!(notice.as_deref(), Some("No readings"));
    assert!(!board.shows("board-reading:board-temperature:now"));
    board.close();
}
