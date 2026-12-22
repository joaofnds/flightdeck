//! What a press, a key and the pointer do on the Simple page.
use std::path::PathBuf;

use gpui::{Modifiers, TestAppContext};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;

use super::super::apps_tests::two_apps;
use super::super::everything_tests::process;
use super::super::tests::{SECOND_NS, window_from_files_on};
use super::{Board, MORNING};
use crate::live_board::Column;
use crate::live_board_ids as id;
use crate::live_presentation::clock;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_simple::{Part, SIMPLE_ROUTE};

/// The six seconds from `MORNING`, the fourth missed, of a Mac whose two cores are busy, one and
/// a half of them with Steady's work.
fn busy_recording(label: &str) -> PathBuf {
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
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

impl Board {
    /// The Simple page over the busy Mac's six seconds.
    fn open_simple(cx: &mut TestAppContext, label: &str) -> Self {
        let path = busy_recording(label);
        let (page, mut context) = window_from_files_on(cx, SIMPLE_ROUTE, path, MORNING + 6);
        page.update(&mut context, |page, cx| {
            page.set_range(crate::time_range::Range::Last(6), cx);
        });
        context.run_until_parked();
        Self { page, context }
    }

    fn part(&self) -> Part {
        self.page
            .read_with(&self.context, |page, _| page.board.part)
    }

    /// What the page says over its chart.
    fn said(&self) -> String {
        self.page.read_with(&self.context, |page, _| {
            page.simple_spoken().unwrap().headline
        })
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
fn pointing_reads_the_second_and_leaves_the_words_alone(cx: &mut TestAppContext) {
    // Goal: the sentence doesn't change under a reader's eyes, while the list gives the second
    // under the pointer. Method: rest the pointer on the missed second.
    let mut board = Board::open_simple(cx, "simple-point");
    let said = board.said();
    assert!(board.shows("simple-part:Processor:2.0 cores"));

    board.point_at("board-cpu-plot", MORNING + 3);

    assert!(board.shows("simple-part:Processor:–"));
    assert_eq!(board.said(), said);
    board.close();
}

#[gpui::test]
fn picking_a_second_makes_the_page_speak_of_it(cx: &mut TestAppContext) {
    // Goal: a click asks what happened then. Method: click a second that was read, then one that
    // was missed.
    let mut board = Board::open_simple(cx, "simple-second");
    let mut said_at = |second| {
        let place = board.at("board-cpu-plot", second);
        board.context.simulate_click(place, Modifiers::none());
        board.context.run_until_parked();
        board.said()
    };

    let read = said_at(MORNING + 1);
    let missed = said_at(MORNING + 3);

    let time = clock(MORNING + 1, true);
    assert_eq!(
        read,
        format!("Steady did 75% of the processor's work at {time}")
    );
    let time = clock(MORNING + 3, true);
    assert_eq!(missed, format!("Nothing was recorded at {time}"));
    board.close();
}

#[gpui::test]
fn the_split_names_where_the_work_went_and_opens_every_app(cx: &mut TestAppContext) {
    // Goal: the page shows who used what, and one press leads to all of them in that order.
    // Method: read the split of the processor's work, pick the memory so the table is to be
    // sorted by it, and press through.
    let mut board = Board::open_simple(cx, "simple-split");
    assert!(board.shows("simple-flow:Steady:1.5 cores"));
    assert!(board.shows("simple-flow:No app:0.5 cores"));
    board.press("simple-part:Memory:–");

    board.press("simple-see-all");

    assert!(board.shows("board-app:Steady"));
    board.page.read_with(&board.context, |page, _| {
        assert_eq!(page.board.sort.column, Column::Memory);
    });
    board.close();
}

#[gpui::test]
fn every_part_draws_small_beside_the_large_chart_of_one(cx: &mut TestAppContext) {
    // Goal: the page needs the readings of all its charts and of no other, since each costs a
    // read. Method: ask which charts it drew, then pick the temperature, whose words tell of the
    // fans too.
    let mut board = Board::open_simple(cx, "simple-drawn");
    let drawn = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            let charts: Vec<_> = page.plots.drawn_ids().into_iter().collect();
            (charts, page.simple_charts_behind())
        })
    };
    let mut charts = Part::ALL.map(|part| part.chart().to_owned()).to_vec();
    charts.sort();
    assert_eq!(drawn(&board), (charts.clone(), None));

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Temperature, cx);
    });
    board.context.run_until_parked();

    assert_eq!(drawn(&board), (charts, Some(id::FANS.to_owned())));
    board.close();
}
