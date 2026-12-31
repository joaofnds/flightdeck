//! The keys in the data of a graph while the rows under them change.
use gpui::TestAppContext;

use super::{Board, MORNING, held};

/// Opens the data of the processor's graph, and leads the keys to its second App.
const TO_THE_SECOND_APP: &str = "tab tab tab";

#[gpui::test]
fn the_keys_stay_on_a_row_whose_app_changes_places(cx: &mut TestAppContext) {
    // Goal: Enter holds the reading of the row the keys were led to, whichever Apps passed it
    // since. Method: lead the keys to Surge, which comes second, go on for six seconds in which
    // Surge works more than Steady in all but the first, and press Enter.
    let (mut board, appender) = Board::open_before_surge(cx, "data-keys-passed");
    board.press("board-title:board-cpu");
    board.keys(TO_THE_SECOND_APP);

    board.goes_on(appender, |second| second > 6);
    board.keys("enter");

    assert_eq!(held(&board), Some(MORNING + 7));
    board.close();
}

#[gpui::test]
fn the_keys_stay_in_the_data_whose_row_goes_away(cx: &mut TestAppContext) {
    // Goal: Escape closes the data in front, however many of its rows left under the keys. Method:
    // lead the keys to Surge, show two seconds from before it started, and press Escape.
    let mut board = Board::open(cx, "data-keys-gone");
    board.press("board-title:board-cpu");
    board.keys(TO_THE_SECOND_APP);

    board.show_at_once(MORNING, 2);
    board.context.run_until_parked();
    assert!(!board.shows("chart-data-line:Surge"));
    board.keys("escape");

    assert!(!board.shows("chart-data-close"));
    board.close();
}
