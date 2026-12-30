//! What a page says before the recorder has written what it shows.
use gpui::TestAppContext;

use super::super::everything_tests::recording;
use super::super::tests::{MORNING, window_from_files_on};
use super::Board;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::REPEATS_ROUTE;
use crate::live_projection::files_projection::tests::recording_path;

#[gpui::test]
fn a_graph_without_a_reading_yet_gives_its_name(cx: &mut TestAppContext) {
    // Goal: the first window of a new recording says what each graph will show, rather than stand
    // as empty boxes until the recorder's second reading, and changes no title once it knows what
    // the Mac calls its cores. Method: open Everything where no recorder has begun a recording.
    let mut board = Board::open_on(cx, recording_path("begun-names"));

    assert!(board.shows("board-title:board-cpu"));
    assert!(board.shows("board-title:board-memory"));
    assert!(!board.shows("board-title:board-fastest"));
    board.close();
}

#[gpui::test]
fn what_keeps_coming_back_waits_for_a_whole_minute(cx: &mut TestAppContext) {
    // Goal: the page does not say that nothing was recorded while every graph is live. Method: open
    // it over the first six seconds of a recording, let it count, and read what it says.
    let path = recording("begun-minute");
    let (page, context) = window_from_files_on(cx, REPEATS_ROUTE, path, MORNING + 6);
    let mut board = Board { page, context };
    for _ in 0..3 {
        board.page.update(&mut board.context, LiveDashboard::tick);
        board.context.run_until_parked();
    }

    let said = board
        .page
        .read_with(&board.context, |page, _| page.repeats_notice());

    assert_eq!(
        said,
        Some("Nothing to count until a whole minute is recorded")
    );
    board.close();
}
