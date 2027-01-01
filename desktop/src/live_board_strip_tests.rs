//! What the strip of the whole recording shows, and where a drag on it leaves the charts.
use gpui::{Modifiers, MouseButton, TestAppContext};

use super::{Board, MORNING};
use crate::chart_axes::TimeWindow;
use crate::live_dashboard::files_chart::tests::wall_second;
use crate::live_dashboard::{LiveDashboard, Move};
use crate::live_projection::files_projection::tests::open_file_damage;
use crate::time_range::Range;

/// The newest second of the recording the board opens.
const NEWEST: u64 = MORNING + 5;

impl Board {
    /// The board over the newest `seconds` of its six, once its strip has been read.
    pub(super) fn open_with_strip(cx: &mut TestAppContext, label: &str, seconds: u64) -> Self {
        let mut board = Self::open(cx, label);
        board.tick();
        board.show(Range::Last(seconds));
        board
    }

    pub(super) fn show(&mut self, range: Range) {
        self.page
            .update(&mut self.context, |page, cx| page.set_range(range, cx));
        self.context.run_until_parked();
    }

    pub(super) fn tick(&mut self) {
        self.page.update(&mut self.context, LiveDashboard::tick);
        self.context.run_until_parked();
    }

    /// Presses the strip `from` seconds after its first and lets go `to` seconds after it. It
    /// starts at the recording's first tick, which knows no rate yet.
    pub(super) fn drag_strip(&mut self, from: f32, to: f32) {
        self.press_strip(from);
        self.pull_strip(to);
        self.release_strip(to);
    }

    pub(super) fn press_strip(&mut self, at: f32) {
        let at = self.strip_at(at);
        self.context
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        self.context.run_until_parked();
    }

    pub(super) fn pull_strip(&mut self, to: f32) {
        let to = self.strip_at(to);
        self.context
            .simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        self.context.run_until_parked();
    }

    pub(super) fn release_strip(&mut self, at: f32) {
        let at = self.strip_at(at);
        self.context
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.context.run_until_parked();
    }

    pub(super) fn strip_at(&mut self, seconds: f32) -> gpui::Point<gpui::Pixels> {
        let band = self.context.debug_bounds("board-strip-band").unwrap();
        gpui::point(
            band.left() + band.size.width * (seconds / 6.0),
            band.top() + gpui::px(10.0),
        )
    }

    fn shown(&self) -> TimeWindow {
        let shown = self
            .page
            .read_with(&self.context, |page, _| page.view_window());
        shown.unwrap()
    }

    fn two_minutes_pass(&mut self) {
        self.page.update(&mut self.context, |page, _| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(|| wall_second(NEWEST + 121));
        });
        self.tick();
    }

    pub(super) fn stands(&self) -> (u64, u64, bool) {
        self.page.read_with(&self.context, |page, _| {
            let window = page.view_window().unwrap();
            let last = window.first + window.span - 1;
            (window.first - MORNING, last - MORNING, !page.holds_second())
        })
    }
}

#[gpui::test]
fn the_strip_covers_the_recording_from_its_first_tick(cx: &mut TestAppContext) {
    // Goal: the whole recording means what was recorded and not all it may keep, with room for what
    // comes while it goes on.
    // Method: read the strip of six ticks in a recording that keeps a day, the first of which knows
    // no rate and one of which was missed, ask for the whole recording, and ask again two minutes
    // later.
    let mut board = Board::open_with_strip(cx, "strip-whole", 2);

    board.page.update(&mut board.context, |page, cx| {
        assert_eq!(page.strip_counts(), Some((4, 2)));
        page.follow_everything(cx);
    });
    board.context.run_until_parked();
    let first = board.shown();
    board.two_minutes_pass();

    let filled = TimeWindow {
        first: NEWEST - 14,
        span: 15,
    };
    assert_eq!(first, filled);
    assert_eq!(board.shown().span, 180);
    board.close();
}

#[gpui::test]
fn letting_go_of_a_zoom_into_the_whole_recording_goes_on_growing(cx: &mut TestAppContext) {
    // Goal: a look at a stretch ends in what the user watched, which was the whole recording.
    // Method: ask for the whole recording, zoom, go to the latest reading, and read the charts two
    // minutes later.
    let mut board = Board::open_with_strip(cx, "strip-whole-zoom", 2);
    let stretch = Range::Between {
        first: NEWEST - 2,
        last: NEWEST - 1,
    };
    board.page.update(&mut board.context, |page, cx| {
        page.follow_everything(cx);
        page.select_range(stretch, cx);
    });
    board.context.run_until_parked();
    assert_eq!(board.shown().span, 2);

    board.page.update(&mut board.context, LiveDashboard::pause);
    board.two_minutes_pass();

    assert_eq!(board.shown().span, 180);
    board.close();
}

#[gpui::test]
fn the_strip_reads_on_from_what_the_page_decoded(cx: &mut TestAppContext) {
    // Goal: the strip never decodes the open minute again, which on a young recording took a third
    // of the app's processor use.
    // Method: read the page, damage the middle of its open file, which a read from the file's
    // start stops at, and then read the strip.
    let mut board = Board::open(cx, "strip-decoded");
    board.page.read_with(&board.context, |page, _| {
        assert_eq!(page.strip_counts(), None);
        open_file_damage(page.files_shown_recording().unwrap());
    });

    board.tick();

    let counts = (board.page).read_with(&board.context, |page, _| page.strip_counts());
    assert_eq!(counts, Some((4, 2)));
    board.close();
}

#[gpui::test]
fn dragging_the_range_on_the_strip_moves_it(cx: &mut TestAppContext) {
    // Goal: the strip pans the charts at the length shown, and to the newest second they follow.
    // Method: drag the newest two seconds back by three, then to the end again.
    let mut board = Board::open_with_strip(cx, "strip-move", 2);

    board.drag_strip(5.0, 2.0);
    assert_eq!(board.stands(), (1, 2, false));

    board.drag_strip(2.0, 6.0);
    assert_eq!(board.stands(), (4, 5, true));
    board.close();
}

#[gpui::test]
fn dragging_an_end_of_the_range_resizes_it(cx: &mut TestAppContext) {
    // Goal: the range grows from either end while the other stays, and goes on following where its
    // end stays the newest second. Method: drag the start of the newest two seconds back by two.
    let mut board = Board::open_with_strip(cx, "strip-resize", 2);

    board.drag_strip(4.0, 2.0);

    assert_eq!(board.stands(), (2, 5, true));
    board.close();
}

#[gpui::test]
fn pressing_beside_the_range_brings_it_there(cx: &mut TestAppContext) {
    // Goal: a click jumps the charts to another time. Method: click early in the strip.
    let mut board = Board::open_with_strip(cx, "strip-click", 2);

    board.drag_strip(2.5, 2.5);

    assert_eq!(board.stands(), (1, 2, false));
    board.close();
}

#[gpui::test]
fn a_drag_on_the_strip_is_one_step_back(cx: &mut TestAppContext) {
    // Goal: a drag never fills the ranges back returns to with the places it passed.
    // Method: drag the range back, then go back once.
    let mut board = Board::open_with_strip(cx, "strip-back", 2);

    board.drag_strip(5.0, 2.0);
    board.context.simulate_keystrokes("cmd-z");
    board.context.run_until_parked();

    assert_eq!(board.stands(), (4, 5, true));
    board.close();
}

#[gpui::test]
fn the_charts_follow_a_drag_on_the_strip(cx: &mut TestAppContext) {
    // Goal: the user sees what they drag past, and finds a time by its charts.
    // Method: hold the range of the newest two seconds, pull it to two places and read the seconds
    // the charts show at each, before the pointer lets go.
    let mut board = Board::open_with_strip(cx, "strip-follow", 2);
    let updating =
        |board: &Board| (board.page).read_with(&board.context, |page, _| page.page_updating());

    board.press_strip(5.0);
    assert_eq!(board.stands(), (4, 5, true));

    board.pull_strip(2.0);
    assert_eq!((board.stands(), updating(&board)), ((1, 2, false), false));

    board.pull_strip(1.0);
    assert_eq!((board.stands(), updating(&board)), ((0, 1, false), false));
    board.close();
}

#[gpui::test]
fn escape_lets_go_of_the_strip(cx: &mut TestAppContext) {
    // Goal: a drag begun by mistake changes nothing, back included.
    // Method: press the range, move it, press Escape, then let go.
    let mut board = Board::open_with_strip(cx, "strip-escape", 2);
    let leads_back = |board: &Board| {
        (board.page).read_with(&board.context, |page, _| page.time_move_leads(Move::Back))
    };
    let led_back = leads_back(&board);

    board.press_strip(5.0);
    board.pull_strip(2.0);
    board.context.simulate_keystrokes("escape");
    board.context.run_until_parked();
    board.release_strip(2.0);

    assert_eq!(board.stands(), (4, 5, true));
    assert_eq!(leads_back(&board), led_back);
    board.close();
}

#[gpui::test]
fn the_strip_says_when_the_files_refuse_it(cx: &mut TestAppContext) {
    // Goal: a recording that cannot be read never looks like one without readings, and the strip
    // read before stays. Method: end a read of the strip in an error, then one with nothing to say.
    let mut board = Board::open_with_strip(cx, "strip-refused", 2);

    let said = board.page.update(&mut board.context, |page, cx| {
        let before = page.strip_seconds_label();
        page.strip_ready(Err("damaged".into()), cx);
        let refused = (page.strip_seconds_label(), page.strip_counts());
        page.strip_ready(Ok(None), cx);
        (before, refused, page.strip_seconds_label())
    });

    let refused = ("Cannot be read".to_owned(), Some((4, 2)));
    let whole = "Whole recording".to_owned();
    assert_eq!(said, (whole.clone(), refused, whole));
    board.close();
}
