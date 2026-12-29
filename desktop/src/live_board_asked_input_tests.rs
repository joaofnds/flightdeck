//! What the memory graph says and marks where programs asked for more memory than the Mac has.
use std::fmt::Write as _;
use std::path::PathBuf;

use gpui::TestAppContext;

use super::super::tests::{MORNING, window_from_files_on};
use super::Board;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::files_projection::tests::recording_path;
use crate::live_simple::{Part, SIMPLE_ROUTE};

const GIBIBYTE: u64 = 1 << 30;

/// Six seconds of a Mac of 48 GB with 40 in use, whose Surge asked for `surge` gigabytes, those of
/// before the last second and those in it, and whose Steady asked for 10.
fn recorded(label: &str, (before, last): (u64, u64)) -> PathBuf {
    let mut stated = format!("memory {}\n", 48 * GIBIBYTE);
    for second in 0..6 {
        let bytes = |gigabytes: u64| gigabytes * GIBIBYTE;
        let surge = if second == 5 { last } else { before };
        write!(
            stated,
            "second {}\n\
             reading memory_total_bytes {}\n\
             reading memory_wired_bytes {}\n\
             reading memory_compressed_bytes {}\n\
             reading memory_anonymous_bytes {}\n\
             reading memory_purgeable_bytes 0\n\
             process 100 surge /Applications/Surge.app\n\
             usage footprint_bytes {}\n\
             process 200 steady /Applications/Steady.app\n\
             usage footprint_bytes {}\n",
            MORNING + second,
            bytes(48),
            bytes(4),
            bytes(14),
            bytes(22),
            bytes(surge),
            bytes(10),
        )
        .unwrap();
    }
    let path = recording_path(label);
    assert_eq!(recording_files::stated::write(&stated, &path), Ok(6));
    path
}

fn open(cx: &mut TestAppContext, route: &str, (label, surge): (&str, (u64, u64))) -> Board {
    let path = recorded(label, surge);
    let (page, mut context) = window_from_files_on(cx, route, path, MORNING + 6);
    page.update(&mut context, |page, cx| {
        page.set_range(crate::time_range::Range::Last(6), cx);
    });
    context.run_until_parked();
    Board { page, context }
}

#[gpui::test]
fn a_mac_asked_for_more_than_it_has_says_so_and_marks_where_it_ends(cx: &mut TestAppContext) {
    // Goal: the reader sees how much was asked for, and how much of it cannot fit. Method: two Apps
    // ask a Mac of 48 GB for 40 and 10.
    let mut board = open(cx, EVERYTHING_ROUTE, ("asked-past", (40, 40)));

    assert!(board.shows("board-reading:board-memory:50 GB asked for, 2 GB more than fits"));
    assert!(board.shows("board-installed:board-memory:All 48 GB"));
    board.close();
}

#[gpui::test]
fn a_mac_with_room_left_says_what_is_in_use_and_marks_nothing(cx: &mut TestAppContext) {
    // Goal: the graph stays as it was on a Mac that has memory left. Method: the Apps ask for 30.
    let mut board = open(cx, EVERYTHING_ROUTE, ("asked-within", (20, 20)));

    assert!(board.shows("board-reading:board-memory:40 of 48 GB"));
    assert!(!board.shows("board-installed:board-memory:All 48 GB"));
    board.close();
}

#[gpui::test]
fn a_mac_whose_programs_gave_back_what_passed_it_says_what_is_in_use(cx: &mut TestAppContext) {
    // Goal: no memory is called asked for that nobody asked for. Method: the Apps ask for 50 and
    // then, in the last second, for 20 of the 40 in use.
    let mut board = open(cx, EVERYTHING_ROUTE, ("asked-before", (40, 10)));

    board.point_at("board-memory-plot", MORNING + 5);

    assert!(board.shows("board-reading:board-memory:40 of 48 GB"));
    assert!(board.shows("chart-tooltip-row:board-memory:Whole Mac:40.0"));
    board.close();
}

#[gpui::test]
fn the_list_of_the_simple_page_gives_what_the_graph_beside_it_ends_at(cx: &mut TestAppContext) {
    // Goal: the number over a small graph is the one the graph shows. Method: read the memory's
    // number while the processor is picked, where no larger graph of it stands, and once it is.
    let mut board = open(cx, SIMPLE_ROUTE, ("asked-simple", (40, 40)));
    let read = |board: &Board| {
        let page = &board.page;
        page.read_with(&board.context, |page, _| {
            page.simple_part_text(Part::Memory)
        })
    };
    let beside_another = read(&board);

    board.page.update(&mut board.context, |page, cx| {
        page.simple_pick(Part::Memory, cx);
    });
    board.context.run_until_parked();

    assert_eq!(
        [beside_another, read(&board)],
        ["50 of 48 GB", "50 of 48 GB"]
    );
    board.close();
}

#[gpui::test]
fn the_card_of_a_mac_asked_for_too_much_ends_at_what_was_asked_for(cx: &mut TestAppContext) {
    // Goal: the rows over the last of the card add up to it, and nothing on it is called the whole
    // Mac that is not. Method: point at a second of the graph.
    let mut board = open(cx, EVERYTHING_ROUTE, ("asked-card", (40, 40)));

    board.point_at("board-memory-plot", MORNING + 3);

    assert!(board.shows("chart-tooltip-row:board-memory:Surge:40.0"));
    assert!(board.shows("chart-tooltip-row:board-memory:Steady:10.0"));
    assert!(board.shows("chart-tooltip-row:board-memory:Asked for:50.0"));
    board.close();
}
