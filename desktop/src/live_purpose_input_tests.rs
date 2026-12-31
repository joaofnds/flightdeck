//! What a page says a program is, in its words and under the pointer.
use std::path::PathBuf;
use std::time::Duration;

use gpui::TestAppContext;
use model::programs::Program;

use super::super::recordings::steady_groups;
use super::simple::{busy_recording_by, busy_recording_of, programs_recording_of};
use super::{Board, MORNING};
#[cfg(feature = "automation")]
use crate::live_purpose::view::card_shown;

/// Longer than the pointer rests on a name before its card comes.
const REST: Duration = Duration::from_millis(600);

/// Program 0 is `node` and program 1 the App Editor.
fn node(program: u32) -> Program<'static> {
    if program == 1 {
        return Program {
            executable_name: b"Editor",
            app_path: Some(b"/Applications/Editor.app"),
        };
    }
    Program {
        executable_name: b"node",
        app_path: None,
    }
}

/// Programs 0 and 1 are `node`, and program 2 is `git`.
fn tools(program: u32) -> Program<'static> {
    Program {
        executable_name: if program == 2 { b"git" } else { b"node" },
        app_path: None,
    }
}

/// The six seconds from `MORNING` of a Mac most of whose work `node` does, which Editor started.
fn node_started(label: &str) -> PathBuf {
    busy_recording_by(label, node, Some(1))
}

/// The six seconds from `MORNING` of a Mac most of whose work `node` does.
fn node_recording(label: &str) -> PathBuf {
    busy_recording_of(label, node)
}

impl Board {
    pub(super) fn rest_on(&mut self, selector: &'static str) {
        let place = self.context.debug_bounds(selector).unwrap().center();
        self.move_to(place);
        self.wait();
    }

    fn press_at(&mut self, place: gpui::Point<gpui::Pixels>) {
        let modifiers = gpui::Modifiers::none();
        self.context.simulate_click(place, modifiers);
    }

    /// Waits as long as a card takes to come.
    fn wait(&mut self) {
        self.context.executor().advance_clock(REST);
        self.context.run_until_parked();
    }
}

#[gpui::test]
fn the_simple_page_says_what_the_program_it_names_is(cx: &mut TestAppContext) {
    // Goal: a strange name is explained beside it. Method: a Mac on which node leads.
    let board = Board::open_simple_on(cx, node_recording("purpose-simple"));

    let spoken = board.spoken();

    assert_eq!(
        spoken.headline,
        "node did 75% of the processor's work in the last 6 seconds"
    );
    assert_eq!(
        spoken.lines[0],
        [
            "It runs programs written in JavaScript.",
            "What started it is not known."
        ]
    );
    board.close();
}

#[gpui::test]
fn the_simple_page_says_what_started_the_program_it_names(cx: &mut TestAppContext) {
    // Goal: the first frame that names a program says which App it runs for. Method: a Mac on
    // which node leads, which Editor started.
    let board = Board::open_simple_on(cx, node_started("purpose-simple-started"));

    let spoken = board.spoken();

    assert_eq!(
        spoken.lines[0],
        [
            "It runs programs written in JavaScript.",
            "Editor started it."
        ]
    );
    board.close();
}

#[gpui::test]
fn resting_on_a_name_says_what_the_program_is(cx: &mut TestAppContext) {
    // Goal: a name in the list leads to what it is once the pointer stays on it, and not as it
    // passes. Method: pass over the row, rest on it, and leave it.
    let mut board = Board::open_on(cx, node_recording("purpose-row"));

    let row = board.context.debug_bounds("board-app:node").unwrap();
    board.move_to(row.center());
    assert!(!board.shows("purpose:node"));

    board.rest_on("board-app:node");
    assert!(board.shows("purpose:node"));

    board.move_to(gpui::point(gpui::px(1.0), gpui::px(1.0)));
    assert!(!board.shows("purpose:node"));
    board.close();
}

#[gpui::test]
fn resting_on_a_reading_under_a_graph_says_what_it_is(cx: &mut TestAppContext) {
    // Goal: a reader who does not know what swap is learns it where they read it.
    // Method: rest on the name under the graph of memory, then leave it.
    let mut board = Board::open_on(cx, node_recording("purpose-reading"));

    board.rest_on("board-fact:Swap:–");
    assert!(board.shows("purpose:Swap"));

    board.move_to(gpui::point(gpui::px(1.0), gpui::px(1.0)));
    assert!(!board.shows("purpose:Swap"));
    board.close();
}

#[gpui::test]
fn a_press_on_a_name_keeps_its_card_from_coming(cx: &mut TestAppContext) {
    // Goal: no card comes over what a press on a name leads to, whether the press came before its
    // card or took it away, and one comes again once the pointer is back.
    // Method: press a row before its card is due and rest there, leave it and come back, then press
    // it with its card up, stay still for longer than a card takes, move as little as a hand does,
    // and rest there.
    let mut board = Board::open_on(cx, node_recording("purpose-press"));
    let row = board.context.debug_bounds("board-app:node").unwrap();
    let place = row.center();
    board.move_to(place);
    board.context.executor().advance_clock(REST / 3);
    board.press_at(place);
    board.wait();
    let pressed_early = board.shows("purpose:node");

    board.move_to(gpui::point(gpui::px(1.0), gpui::px(1.0)));
    board.rest_on("board-app:node");
    let returned = board.shows("purpose:node");

    board.press_at(place);
    board.wait();
    board.wait();
    board.move_to(place + gpui::point(gpui::px(1.0), gpui::px(0.0)));
    board.wait();

    assert!(!pressed_early);
    assert!(returned);
    assert!(!board.shows("purpose:node"));
    board.close();
}

#[gpui::test]
fn a_press_on_one_name_leaves_the_card_of_the_next(cx: &mut TestAppContext) {
    // Goal: only the name pressed goes without its card. Method: press one row and go straight on
    // to rest on another.
    let mut board = Board::open_on(cx, programs_recording_of("purpose-press-next", tools));
    let pressed = board.context.debug_bounds("board-app:node").unwrap();
    board.move_to(pressed.center());
    board.press_at(pressed.center());

    board.rest_on("board-app:git");

    assert!(board.shows("purpose:git"));
    board.close();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_command_reads_the_card_while_it_shows(cx: &mut TestAppContext) {
    // Goal: a check reads what the card says, and never what one said that is gone. Method: ask
    // for it while the pointer rests on a name, and once it left.
    let mut board = Board::open_on(cx, node_started("purpose-command"));

    board.rest_on("board-app:node");
    let shown = board.context.update(|_, cx| card_shown(cx));
    board.move_to(gpui::point(gpui::px(1.0), gpui::px(1.0)));
    let left = board.context.update(|_, cx| card_shown(cx));

    let says = [
        "node",
        "Runs programs written in JavaScript.",
        "Editor started it.",
    ];
    assert_eq!((shown, left), (Some(says.map(str::to_owned).into()), None));
    board.close();
}

#[gpui::test]
fn resting_on_a_name_of_the_simple_page_says_what_the_program_is(cx: &mut TestAppContext) {
    // Goal: the page people open first explains the names it splits the work into, though a press
    // on one does nothing there. Method: rest on the name beside its band.
    let mut board = Board::open_simple_on(cx, node_recording("purpose-flow"));

    board.rest_on("flow:node:75%");

    assert!(board.shows("purpose:node"));
    board.close();
}

/// The programs of the tests' Mac, Steady's second one `node`.
fn node_inside(program: u32) -> Program<'static> {
    let mut run = steady_groups(program);
    if program == 1 {
        run.executable_name = b"node";
    }
    run
}

#[gpui::test]
fn resting_on_a_program_inside_an_app_says_what_the_program_is(cx: &mut TestAppContext) {
    // Goal: the App that leads is split into programs whose names say little, so each of those is
    // explained as well. Method: rest on `node` where it did most of Steady's work.
    let path = programs_recording_of("purpose-inside", node_inside);
    let mut board = Board::open_simple_on(cx, path);

    board.rest_on("flow:node:20%");

    assert!(board.shows("purpose:node"));
    board.close();
}

#[gpui::test]
fn resting_on_a_program_nobody_described_shows_no_card(cx: &mut TestAppContext) {
    // Goal: no empty card covers the list. Method: rest on an App of the user's own.
    let mut board = Board::open(cx, "purpose-unknown");

    board.rest_on("board-app:Steady");

    assert!(!board.shows("purpose:Steady"));
    board.close();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn resting_on_a_program_nobody_described_says_what_started_it(cx: &mut TestAppContext) {
    // Goal: a name this app cannot explain still leads to the App it runs for. Method: rest on a
    // tool of the user's own that Editor started.
    fn tool(program: u32) -> Program<'static> {
        let mut run = node(program);
        if program == 0 {
            run.executable_name = b"frobnicate";
        }
        run
    }
    let path = busy_recording_by("purpose-tool", tool, Some(1));
    let mut board = Board::open_on(cx, path);

    board.rest_on("board-app:frobnicate");

    let shown = board.context.update(|_, cx| card_shown(cx));
    let says = ["frobnicate", "Editor started it."].map(str::to_owned);
    assert_eq!(shown, Some(says.into()));
    board.close();
}

#[gpui::test]
fn resting_on_a_button_of_the_bar_names_it_and_its_key(cx: &mut TestAppContext) {
    // Goal: a button that is a shape alone says what it does, and which key does the same.
    // Method: rest on the arrow that leads to the time before.
    let mut board = Board::open(cx, "purpose-bar");

    board.rest_on("board-earlier");

    assert!(board.shows("purpose:Earlier"));
    assert!(board.shows("purpose-key:←"));
    board.close();
}

#[gpui::test]
fn a_button_of_the_bar_names_no_key_that_does_something_else(cx: &mut TestAppContext) {
    // Goal: no card promises what a key would not do. Method: pick a second, from which the arrow
    // keys step on, and rest on the arrow that leads to the time before.
    let mut board = Board::open(cx, "purpose-bar-held");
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
    let mut board = Board::open(cx, "purpose-bar-paused");
    board.rest_on("board-follow");
    let before = board.shows("purpose:Pause");
    let place = board.context.debug_bounds("board-follow").unwrap().center();

    board.strike("space");
    board.move_to(place + gpui::point(gpui::px(1.0), gpui::px(0.0)));
    board.wait();

    assert!(before);
    assert!(board.shows("purpose:Go to latest reading"));
    board.close();
}

#[gpui::test]
fn a_press_on_a_button_of_the_bar_keeps_its_card_from_coming(cx: &mut TestAppContext) {
    // Goal: no card comes over the graphs a press of a button moves. Method: press the button that
    // pauses, and move as little as a hand does.
    let mut board = Board::open(cx, "purpose-bar-press");
    let place = board.context.debug_bounds("board-follow").unwrap().center();
    board.move_to(place);

    board.press_at(place);
    board.move_to(place + gpui::point(gpui::px(1.0), gpui::px(0.0)));
    board.wait();

    assert!(!board.shows("purpose:Go to latest reading"));
    board.close();
}
