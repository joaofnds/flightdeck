//! What the card of a button of the bar says, and that the key it names does what the button does.
use gpui::{TestAppContext, point, px, size};

use super::{Board, MORNING, paused};
use crate::time_range::Range;

/// What a press of a button or a key of the bar can change: the range, whether the page is paused,
/// and whether the list of ranges, an edit and Settings are open.
type State = ((u64, u64, bool), bool, [bool; 3]);

fn state(board: &mut Board) -> State {
    let open = ["board-ranges", "edit-drawer", "settings-page"];
    let open = open.map(|part| board.shows(part));
    (board.window(), paused(board), open)
}

/// Checks that the card of the button `control` names `key`, after `prepare`, and that `keystroke`
/// does what a press on the button does.
fn key_does_what_the_button_does(
    cx: &mut TestAppContext,
    control: &'static str,
    (key, keystroke): (&'static str, &str),
    prepare: impl Fn(&mut Board),
) {
    cx.update(crate::application_menus::install);
    let [mut clicked, mut struck] = ["clicked", "struck"].map(|by| {
        let mut board = Board::open_at_three(cx, &format!("bar-key-{control}-{by}"));
        board.context.simulate_resize(size(px(1320.0), px(900.0)));
        board.context.run_until_parked();
        prepare(&mut board);
        board
    });
    let before = state(&mut clicked);

    clicked.press(control);
    struck.rest_on(control);
    let named = struck.shows(key);
    struck.strike(keystroke);

    let after = state(&mut clicked);
    assert!(named);
    assert_ne!(after, before);
    assert_eq!(state(&mut struck), after);
    clicked.close();
    struck.close();
}

#[gpui::test]
fn e_begins_an_edit(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`.
    key_does_what_the_button_does(cx, "board-edit", ("purpose-key:E", "e"), |_| ());
}

#[gpui::test]
fn e_ends_an_edit(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`, in an edit.
    let edit = |board: &mut Board| board.press("board-edit");
    key_does_what_the_button_does(cx, "board-edit-done", ("purpose-key:E", "e"), edit);
}

#[gpui::test]
fn space_pauses(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`.
    key_does_what_the_button_does(cx, "board-follow", ("purpose-key:Space", "space"), |_| ());
}

#[gpui::test]
fn t_opens_the_ranges(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`.
    key_does_what_the_button_does(cx, "time-range", ("purpose-key:T", "t"), |_| ());
}

#[gpui::test]
fn command_z_goes_back(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`, after another range.
    let range = |board: &mut Board| board.choose(Range::Last(2));
    key_does_what_the_button_does(cx, "board-back", ("purpose-key:⌘Z", "cmd-z"), range);
}

#[gpui::test]
fn shift_command_z_goes_forward(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`, back from another range.
    let back = |board: &mut Board| {
        board.choose(Range::Last(2));
        board.keys("cmd-z");
    };
    let key = ("purpose-key:⇧⌘Z", "shift-cmd-z");
    key_does_what_the_button_does(cx, "board-forward", key, back);
}

#[gpui::test]
fn left_leads_to_the_time_before(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`.
    key_does_what_the_button_does(cx, "board-earlier", ("purpose-key:←", "left"), |_| ());
}

#[gpui::test]
fn right_leads_to_the_time_after(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`, from the time before.
    let earlier = |board: &mut Board| board.keys("left");
    key_does_what_the_button_does(cx, "board-later", ("purpose-key:→", "right"), earlier);
}

#[gpui::test]
fn minus_zooms_out(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`.
    key_does_what_the_button_does(cx, "board-widen", ("purpose-key:−", "-"), |_| ());
}

#[gpui::test]
fn command_comma_opens_settings(cx: &mut TestAppContext) {
    // Goal and method: as `key_does_what_the_button_does`.
    key_does_what_the_button_does(cx, "board-settings", ("purpose-key:⌘,", "cmd-,"), |_| ());
}

#[gpui::test]
fn resting_on_a_button_of_the_bar_names_it_and_its_key(cx: &mut TestAppContext) {
    // Goal: a button that is a shape alone says what it does, and which key does the same.
    // Method: rest on the arrow that leads to the time before.
    let mut board = Board::open(cx, "bar-card");

    board.rest_on("board-earlier");

    assert!(board.shows("purpose:Earlier"));
    assert!(board.shows("purpose-key:←"));
    board.close();
}

#[gpui::test]
fn a_button_of_the_bar_names_no_key_that_does_something_else(cx: &mut TestAppContext) {
    // Goal: no card promises what a key would not do. Method: pick a second, from which the arrow
    // keys step on, and rest on the arrow that leads to the time before.
    let mut board = Board::open(cx, "bar-card-held");
    let place = board.at("board-cpu-plot", MORNING + 1);
    board.press_at(place);

    board.rest_on("board-earlier");

    assert!(board.shows("purpose:Earlier"));
    assert!(!board.shows("purpose-key:←"));
    board.close();
}

#[gpui::test]
fn the_card_of_a_button_says_what_a_press_would_do_now(cx: &mut TestAppContext) {
    // Goal: a card never says what a button did before. Method: rest on the button that pauses,
    // pause with the key it names, and move as little as a hand does.
    let mut board = Board::open(cx, "bar-card-paused");
    board.rest_on("board-follow");
    let before = board.shows("purpose:Pause");
    let place = board.context.debug_bounds("board-follow").unwrap().center();

    board.strike("space");
    board.move_to(place + point(px(1.0), px(0.0)));
    board.wait();

    assert!(before);
    assert!(board.shows("purpose:Go to latest reading"));
    board.close();
}

#[gpui::test]
fn a_press_on_a_button_of_the_bar_keeps_its_card_from_coming(cx: &mut TestAppContext) {
    // Goal: no card comes over the graphs a press of a button moves. Method: press the button that
    // pauses, and move as little as a hand does.
    let mut board = Board::open(cx, "bar-card-press");
    let place = board.context.debug_bounds("board-follow").unwrap().center();
    board.move_to(place);

    board.press_at(place);
    board.move_to(place + point(px(1.0), px(0.0)));
    board.wait();

    assert!(!board.shows("purpose:Go to latest reading"));
    board.close();
}

#[gpui::test]
fn a_button_names_no_key_while_the_user_types(cx: &mut TestAppContext) {
    // Goal: no card promises a key that would write a letter. Method: press the field that finds
    // an App and rest on the button that pauses.
    let mut board = Board::open(cx, "bar-card-typed");
    board.press("board-find");

    board.rest_on("board-follow");

    assert!(board.shows("purpose:Pause"));
    assert!(!board.shows("purpose-key:Space"));
    board.close();
}

#[gpui::test]
fn a_button_names_no_space_that_would_press_another(cx: &mut TestAppContext) {
    // Goal: no card promises a key a control takes for itself. Method: have Tab lead to a control
    // and rest on the button that pauses.
    let mut board = Board::open(cx, "bar-card-tab");
    board.keys("tab");

    board.rest_on("board-follow");

    assert!(board.shows("purpose:Pause"));
    assert!(!board.shows("purpose-key:Space"));
    board.close();
}

#[gpui::test]
fn a_press_that_closes_the_ranges_keeps_the_card_from_coming(cx: &mut TestAppContext) {
    // Goal: the card stays away after a second press on the button as after the first. Method:
    // open the list of ranges and close it, moving as little as a hand does after each press.
    let mut board = Board::open(cx, "bar-card-closed");
    let place = board.context.debug_bounds("time-range").unwrap().center();
    board.move_to(place);
    board.press_at(place);
    board.move_to(place + point(px(1.0), px(0.0)));

    board.press_at(place);
    board.move_to(place + point(px(1.0), px(0.0)));
    board.wait();

    assert!(!board.shows("board-ranges"));
    assert!(!board.shows("purpose:Time range"));
    board.close();
}
