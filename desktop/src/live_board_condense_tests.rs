//! What a person does with the switch of what a graph's points show.
use super::*;
use crate::charts::condense::Condense;

fn way(board: &Board) -> Condense {
    board
        .page
        .read_with(&board.context, |page, _| page.board.condense)
}

/// The ways the graphs drawn were read for.
fn ways_drawn(board: &Board) -> Vec<Condense> {
    board.page.read_with(&board.context, |page, _| {
        let panels = page.panels.iter();
        panels.map(|panel| panel.board.condense).collect()
    })
}

#[gpui::test]
fn picking_a_way_draws_every_graph_by_it(cx: &mut TestAppContext) {
    // Goal: one switch changes every graph, and the page starts on averages.
    // Method: open the list, pick the busiest stretch and read what each graph draws.
    let mut board = Board::open(cx, "board-condense");
    assert_eq!(way(&board), Condense::Average);
    board.press("board-condense");
    assert!(board.shows("board-condense-menu"));

    board.press("board-condense:busiest");

    assert!(!board.shows("board-condense-menu"));
    let drawn = ways_drawn(&board);
    assert!(!drawn.is_empty());
    assert!(drawn.iter().all(|way| *way == Condense::BusiestStretch));
    board.close();
}

#[gpui::test]
fn the_keyboard_picks_a_way(cx: &mut TestAppContext) {
    // Goal: the switch needs no pointer.
    // Method: open the list, step on from the way in use and press the next.
    let mut board = Board::open(cx, "board-condense-keys");
    board.press("board-condense");

    board.keys("tab");
    board.strike("enter");

    assert_eq!(way(&board), Condense::BusiestStretch);
    board.close();
}

#[gpui::test]
fn up_and_down_step_through_the_ways(cx: &mut TestAppContext) {
    // Goal: the list takes the keys that every list of the app does, past its ends too.
    // Method: open the list on the first way, step up to the last and press it.
    let mut board = Board::open(cx, "board-condense-arrows");
    board.press("board-condense");

    board.keys("down up up");
    board.strike("enter");

    assert_eq!(way(&board), Condense::HighestSecond);
    board.close();
}

#[gpui::test]
fn escape_and_the_other_list_close_the_ways(cx: &mut TestAppContext) {
    // Goal: at most one list lies over the graphs, and Escape leaves it with nothing changed.
    // Method: open the ways and press Escape, then open them and open the ranges.
    let mut board = Board::open(cx, "board-condense-escape");
    board.press("board-condense");

    board.keys("escape");

    assert!(!board.shows("board-condense-menu"));
    assert_eq!(way(&board), Condense::Average);

    board.press("board-condense");
    board.press("time-range");

    assert!(board.shows("board-ranges"));
    assert!(!board.shows("board-condense-menu"));
    board.close();
}
