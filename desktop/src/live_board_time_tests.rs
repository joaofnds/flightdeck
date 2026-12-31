//! What the board's time controls show, and what back and forward return to.
use gpui::{Modifiers, TestAppContext, px, size};

use super::{Board, MORNING};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::board_time::followed_length;
use crate::time_range::Range;

/// The newest second of the recording the board opens.
const NEWEST: u64 = MORNING + 5;

impl Board {
    /// The board over the newest three of its six seconds.
    pub(super) fn open_at_three(cx: &mut TestAppContext, label: &str) -> Self {
        let mut board = Self::open(cx, label);
        board.choose(Range::Last(3));
        board
    }

    pub(super) fn choose(&mut self, range: Range) {
        self.page
            .update(&mut self.context, |page, cx| page.set_range(range, cx));
        self.context.run_until_parked();
    }

    /// Shows the stretch from `first` to `last`, as a drag across a chart does.
    fn select(&mut self, first: u64, last: u64) {
        self.page.update(&mut self.context, |page, cx| {
            page.select_range(Range::Between { first, last }, cx);
        });
        self.context.run_until_parked();
    }

    /// The first and last second the charts show, and whether they follow the newest.
    pub(super) fn window(&self) -> (u64, u64, bool) {
        self.page.read_with(&self.context, |page, _| {
            let window = page.view_window().unwrap();
            let last = window.first + window.span - 1;
            (window.first, last, !page.holds_second())
        })
    }
}

#[test]
fn a_range_moved_to_the_newest_second_keeps_a_length_with_a_name() {
    // Goal: a range dragged to the end reads as minutes and never as 1201 seconds.
    // Method: ask for the length of ranges under two minutes and over.
    for (dragged, followed) in [
        (90, 90),
        (119, 119),
        (120, 120),
        (1_201, 1_200),
        (1_799, 1_800),
    ] {
        assert_eq!(followed_length(dragged), followed);
    }
}

#[gpui::test]
fn back_returns_to_the_range_before_and_forward_to_the_one_after(cx: &mut TestAppContext) {
    // Goal: a range the user left is one press away, whether it followed the newest second or
    // was dragged on a chart.
    // Method: drag over five seconds from a followed range, go back, then forward.
    let mut board = Board::open(cx, "board-time-back");
    board.drag("board-cpu-plot", MORNING, MORNING + 4);
    assert_eq!(board.window(), (MORNING, MORNING + 4, false));

    board.press("board-back");
    assert_eq!(board.window(), (MORNING, NEWEST, true));

    board.press("board-forward");
    assert_eq!(board.window(), (MORNING, MORNING + 4, false));
    board.close();
}

#[gpui::test]
fn a_paused_range_is_not_called_the_last_minutes(cx: &mut TestAppContext) {
    // Goal: a pause an hour old does not say that it shows the last three seconds.
    // Method: read the name of a range that follows, then of the same range paused.
    let mut board = Board::open_at_three(cx, "board-time-paused");
    let name = |board: &Board| {
        board
            .page
            .read_with(&board.context, |page, _| page.range_label())
    };
    assert_eq!(name(&board), "Last 3 seconds");

    board.press("board-follow");
    assert_eq!(name(&board), "3 seconds");
    board.close();
}

#[gpui::test]
fn back_returns_to_the_second_the_user_had_picked(cx: &mut TestAppContext) {
    // Goal: back restores what was on screen, a picked second included.
    // Method: pick a second, choose a shorter range, and go back by its key.
    let mut board = Board::open(cx, "board-time-picked");
    let place = board.at("board-cpu-plot", MORNING + 1);
    board.context.simulate_click(place, Modifiers::none());
    board.context.run_until_parked();
    board.choose(Range::Last(3));
    board.press("board-follow");
    board.choose(Range::Last(2));

    board.keys("cmd-z cmd-z");

    let picked = |board: &Board| {
        board
            .page
            .read_with(&board.context, |page, _| page.pinned_second())
    };
    assert_eq!(board.window(), (MORNING, NEWEST, false));
    assert_eq!(picked(&board), Some(MORNING + 1));

    board.keys("cmd-shift-z cmd-shift-z");
    assert_eq!(board.window(), (NEWEST - 1, NEWEST, true));
    board.close();
}

#[gpui::test]
fn a_range_chosen_after_going_back_leaves_nothing_to_go_forward_to(cx: &mut TestAppContext) {
    // Goal: forward never leads to a range the user did not go back from.
    // Method: go back, choose another range, and press forward.
    let mut board = Board::open_at_three(cx, "board-time-fork");
    board.keys("cmd-z");
    board.choose(Range::Last(2));

    board.keys("cmd-shift-z");

    assert_eq!(board.window(), (NEWEST - 1, NEWEST, true));
    board.close();
}

#[gpui::test]
fn choosing_the_range_shown_adds_nothing_to_go_back_to(cx: &mut TestAppContext) {
    // Goal: every press of back changes what the charts show.
    // Method: choose the range shown twice more, then go back once.
    let mut board = Board::open_at_three(cx, "board-time-same");
    board.choose(Range::Last(3));
    board.choose(Range::Last(3));

    board.keys("cmd-z");

    assert_eq!(board.window(), (MORNING, NEWEST, true));
    board.close();
}

#[gpui::test]
fn earlier_and_later_move_the_range_by_half_its_length(cx: &mut TestAppContext) {
    // Goal: the arrows walk through the recording at the length shown, and walking back to the
    // newest second follows it again.
    // Method: step a range of three seconds two seconds back, then forward past the newest.
    let mut board = Board::open_at_three(cx, "board-time-step");

    board.press("board-earlier");
    assert_eq!(board.window(), (NEWEST - 4, NEWEST - 2, false));

    board.press("board-later");
    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    board.close();
}

#[gpui::test]
fn a_space_after_a_click_on_a_control_goes_on(cx: &mut TestAppContext) {
    // Goal: a click leaves Space to the page, as it does on a Mac.
    // Method: click Earlier, press Space, and read whether the charts follow the newest second.
    let mut board = Board::open_at_three(cx, "board-time-click-space");
    board.press("board-earlier");

    board.strike("space");

    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    board.close();
}

#[gpui::test]
fn an_enter_after_a_click_on_a_control_presses_nothing(cx: &mut TestAppContext) {
    // Goal: only the keyboard's own way to a control has a key press it.
    // Method: click Earlier, press Enter, and read whether the range moved once more.
    let mut board = Board::open_at_three(cx, "board-time-click-enter");
    board.press("board-earlier");

    board.strike("enter");

    assert_eq!(board.window(), (NEWEST - 4, NEWEST - 2, false));
    board.close();
}

#[gpui::test]
fn an_arrow_after_a_click_beside_a_plot_moves_the_range(cx: &mut TestAppContext) {
    // Goal: the arrow keys step through seconds only from a second the user picked.
    // Method: click just above the plot, where a click picks none, and press Left.
    let mut board = Board::open_at_three(cx, "board-time-click-beside");
    let plot = board.context.debug_bounds("board-cpu-plot").unwrap();
    let plot = crate::charts::plot_bounds(plot);
    let above = gpui::point(plot.center().x, plot.top() - gpui::px(4.0));
    let nothing = gpui::Modifiers::none();
    board.context.simulate_click(above, nothing);

    board.keys("left");

    assert_eq!(board.window(), (NEWEST - 4, NEWEST - 2, false));
    board.close();
}

#[gpui::test]
fn zooming_out_of_everything_with_the_key_changes_nothing(cx: &mut TestAppContext) {
    // Goal: the key of a button that leads nowhere leads nowhere too.
    // Method: press minus over the fifteen minutes that hold all six seconds of the recording.
    let mut board = Board::open_with_strip(cx, "board-time-widest", 900);
    let before = board.window();

    board.keys("-");

    assert_eq!(board.window(), before);
    board.close();
}

#[gpui::test]
fn going_later_than_the_newest_with_the_key_changes_nothing(cx: &mut TestAppContext) {
    // Goal: the key of a button that leads nowhere leads nowhere too.
    // Method: press Right over the fifteen minutes that end with the newest second.
    let mut board = Board::open_with_strip(cx, "board-time-latest", 900);
    let before = board.window();

    board.keys("right");

    assert_eq!(board.window(), before);
    board.close();
}

#[gpui::test]
fn a_space_after_a_tab_that_moves_no_focus_goes_on(cx: &mut TestAppContext) {
    // Goal: only a Tab that leads somewhere gives a control its space.
    // Method: click Earlier, press Control-Tab, which moves no focus, and then Space.
    let mut board = Board::open_at_three(cx, "board-time-control-tab");
    board.press("board-earlier");
    board.keys("ctrl-tab");

    board.strike("space");

    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    board.close();
}

#[gpui::test]
fn a_space_on_a_control_tab_led_to_presses_it(cx: &mut TestAppContext) {
    // Goal: the keyboard alone presses every control, also one that was clicked before.
    // Method: click Earlier, leave it by Tab and come back, then press Space and read whether the
    // range moved on.
    let mut board = Board::open_at_three(cx, "board-time-tab-space");
    board.press("board-earlier");
    board.keys("tab shift-tab");

    board.strike("space");

    assert!(board.window().0 < NEWEST - 4);
    board.close();
}

#[gpui::test]
fn going_live_after_a_zoom_shows_the_range_watched_before(cx: &mut TestAppContext) {
    // Goal: letting go of a stretch goes back to what the user watched, and not to a range as odd
    // in length as the stretch was.
    // Method: pick two stretches of the newest three seconds one after the other, and go live.
    let mut board = Board::open_at_three(cx, "board-time-live");
    board.select(NEWEST - 5, NEWEST - 1);
    board.select(NEWEST - 5, NEWEST - 2);

    board.press("board-follow");

    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    board.close();
}

#[gpui::test]
fn the_arrow_keys_step_the_range(cx: &mut TestAppContext) {
    // Goal: the range moves from the keyboard as from the buttons.
    // Method: press Left, then Right, with no chart focused.
    let mut board = Board::open_at_three(cx, "board-time-keys");

    board.keys("left");
    assert_eq!(board.window(), (NEWEST - 4, NEWEST - 2, false));

    board.keys("right");
    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    board.close();
}

#[gpui::test]
fn zooming_out_doubles_a_followed_range_and_goes_on_following(cx: &mut TestAppContext) {
    // Goal: a wider look at the live Mac stays live.
    // Method: zoom out of the newest three seconds with the button, then in with its key.
    let mut board = Board::open_at_three(cx, "board-time-widen");

    board.press("board-widen");
    assert_eq!(board.window(), (NEWEST - 5, NEWEST, true));

    // A range is never narrowed under five seconds.
    board.keys("+");
    assert_eq!(board.window(), (NEWEST - 4, NEWEST, true));
    board.close();
}

#[gpui::test]
fn zooming_out_of_an_older_range_keeps_its_middle(cx: &mut TestAppContext) {
    // Goal: zooming out shows what stands on both sides of what the user studies.
    // Method: step two ranges of two seconds back from the newest, then zoom out by its key.
    let mut board = Board::open(cx, "board-time-widen-old");
    board.choose(Range::Last(2));
    board.keys("left left");
    assert_eq!(board.window(), (NEWEST - 3, NEWEST - 2, false));

    board.keys("-");

    assert_eq!(board.window(), (NEWEST - 4, NEWEST - 1, false));
    board.close();
}

fn typed_shows(board: &mut Board, words: &str, expected: (u64, u64, bool)) {
    board.keys("t");
    board.context.simulate_input(words);
    board.keys("enter");

    assert!(!board.shows("board-ranges"));
    assert_eq!(board.window(), expected);
}

#[gpui::test]
fn a_typed_length_follows_the_newest_second(cx: &mut TestAppContext) {
    // Goal: words name any range the choices do not.
    // Method: open the ranges with T, type four seconds and press Return.
    let mut board = Board::open(cx, "board-time-typed");

    typed_shows(&mut board, "4s", (NEWEST - 3, NEWEST, true));
    board.close();
}

#[gpui::test]
fn typed_times_show_the_seconds_between_them(cx: &mut TestAppContext) {
    // Goal: a stretch the user read elsewhere opens by its clock times.
    // Method: type the times of the first and fourth second, whose end is not part of it.
    let mut board = Board::open(cx, "board-time-between");
    let clock = |second| crate::chart_axes::clock(second, true);
    let words = format!("{} - {}", clock(MORNING), clock(MORNING + 3));

    typed_shows(&mut board, &words, (MORNING, MORNING + 2, false));
    board.close();
}

#[gpui::test]
fn a_typed_time_is_picked_in_a_range_as_long_as_the_one_shown(cx: &mut TestAppContext) {
    // Goal: a moment opens with the seconds around it, and reads itself.
    // Method: type the clock time of the third second while three seconds show.
    let mut board = Board::open_at_three(cx, "board-time-at");
    let words = crate::chart_axes::clock(MORNING + 2, true);

    typed_shows(&mut board, &words, (MORNING + 1, MORNING + 3, false));

    let picked = board
        .page
        .read_with(&board.context, |page, _| page.pinned_second());
    assert_eq!(picked, Some(MORNING + 2));
    board.close();
}

#[gpui::test]
fn words_that_name_no_range_say_so_and_change_nothing(cx: &mut TestAppContext) {
    // Goal: a slip in typing costs a correction, not the range on screen.
    // Method: type words that are no time and press Return.
    let mut board = Board::open_at_three(cx, "board-time-refused");

    board.keys("t");
    board.context.simulate_input("soonish");
    board.keys("enter");

    assert!(board.shows("board-ranges-error"));
    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    board.keys("escape");
    assert!(!board.shows("board-ranges"));
    board.close();
}

#[gpui::test]
fn typing_undoes_no_range(cx: &mut TestAppContext) {
    // Goal: keys meant for the words never move the charts behind them.
    // Method: press the keys of back, earlier and zooming out while the field has the focus.
    let mut board = Board::open_at_three(cx, "board-time-typing");

    board.keys("t");
    board.keys("cmd-z left - t");

    assert_eq!(board.window(), (NEWEST - 2, NEWEST, true));
    assert!(board.shows("board-ranges"));
    board.close();
}

#[gpui::test]
fn a_choice_from_the_list_closes_it(cx: &mut TestAppContext) {
    // Goal: the common ranges take one press.
    // Method: open the ranges by their button and press the past minute.
    let mut board = Board::open(cx, "board-time-choice");

    board.press("time-range");
    board.press("board-range:1m");

    assert!(!board.shows("board-ranges"));
    assert_eq!(board.window(), (NEWEST - 59, NEWEST, true));
    board.close();
}

#[gpui::test]
fn a_picked_range_reads_its_averages(cx: &mut TestAppContext) {
    // Goal: a range that ends in the past has no moment to read, so what stands beside a chart is
    // its average, as in the table, and the row under it keeps its place.
    // Method: choose the last four seconds, one of them missed, in whose last alone Surge used
    // half a core.
    let mut board = Board::open(cx, "board-time-averages");
    assert!(board.shows("board-fact:Load:–"));

    board.select(NEWEST - 3, NEWEST);

    assert!(board.shows("board-key-reading:board-cpu:Surge:8.3%"));
    assert!(board.shows("board-key-reading:board-cpu:Steady:13%"));
    assert!(board.shows("board-fact:Load:–"));
    board.close();
}

#[gpui::test]
fn a_pause_keeps_the_second_it_stopped_at(cx: &mut TestAppContext) {
    // Goal: a pause stops the readings where they stood, and averages nothing.
    // Method: pause the board at the second in which Surge used half a core.
    let mut board = Board::open(cx, "board-time-pause-second");

    board.press("board-follow");

    assert!(board.shows("board-key-reading:board-cpu:Surge:25%"));
    board.close();
}

#[gpui::test]
fn a_pause_moves_no_control_of_the_bar(cx: &mut TestAppContext) {
    // Goal: a second press lands where the first did, and nothing beside it jumps.
    // Method: read where the bar's controls stand in a wide window while the page follows and
    // once it is paused.
    let mut board = Board::open(cx, "board-time-pause-bar");
    board.context.simulate_resize(size(px(1320.0), px(900.0)));
    board.context.run_until_parked();
    let controls = ["board-earlier", "time-range", "board-widen", "board-follow"];
    let stand = |board: &mut Board| controls.map(|name| board.context.debug_bounds(name).unwrap());
    let followed = stand(&mut board);

    board.press("board-follow");

    assert_eq!(stand(&mut board), followed);
    board.close();
}

#[gpui::test]
fn a_young_recording_fills_the_default_range(cx: &mut TestAppContext) {
    // Goal: the first page of a new recording draws its seconds wide enough to read, and says how
    // long a stretch it shows.
    // Method: ask for the default range over a recording of six seconds, and pause.
    let mut board = Board::open(cx, "board-time-young");
    board.page.update(&mut board.context, |page, cx| {
        page.range_restore(Range::History, cx);
    });
    board.page.update(&mut board.context, LiveDashboard::tick);
    board.context.run_until_parked();

    assert_eq!(board.window(), (NEWEST - 14, NEWEST, true));
    board.page.read_with(&board.context, |page, _| {
        assert_eq!(page.range_label(), "Last 15 seconds");
    });

    board.press("board-follow");

    assert_eq!(board.window(), (NEWEST - 14, NEWEST, false));
    board.close();
}
