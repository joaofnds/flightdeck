//! What the strip of the whole recording shows, and where a drag on it leaves the charts.
use gpui::{Modifiers, MouseButton, TestAppContext};

use super::{Board, MORNING};
use crate::live_dashboard::files_chart::tests::open_file_damage;
use crate::time_range::Range;

/// The newest second of the recording the board opens.
const NEWEST: u64 = MORNING + 5;

impl Board {
    /// The board over the newest `seconds` of its six, once its strip has been read.
    fn open_with_strip(cx: &mut TestAppContext, label: &str, seconds: u64) -> Self {
        let mut board = Self::open(cx, label);
        board.tick();
        board.show(Range::Last(seconds));
        board
    }

    fn show(&mut self, range: Range) {
        self.page
            .update(&mut self.context, |page, cx| page.set_range(range, cx));
        self.context.run_until_parked();
    }

    fn tick(&mut self) {
        self.page.update(
            &mut self.context,
            crate::live_dashboard::LiveDashboard::tick,
        );
        self.context.run_until_parked();
    }

    /// Presses the strip `from` seconds after its first and lets go `to` seconds after it. It
    /// starts at the recording's first tick, which knows no rate yet.
    fn drag_strip(&mut self, from: f32, to: f32) {
        let (left, keys) = (MouseButton::Left, Modifiers::none());
        let (from, to) = (self.strip_at(from), self.strip_at(to));
        self.context.simulate_mouse_down(from, left, keys);
        self.context.run_until_parked();
        self.context.simulate_mouse_move(to, Some(left), keys);
        self.context.run_until_parked();
        self.context.simulate_mouse_up(to, left, keys);
        self.context.run_until_parked();
    }

    fn strip_at(&mut self, seconds: f32) -> gpui::Point<gpui::Pixels> {
        let band = self.context.debug_bounds("board-strip-band").unwrap();
        gpui::point(
            band.left() + band.size.width * (seconds / 6.0),
            band.top() + gpui::px(10.0),
        )
    }

    fn stands(&self) -> (u64, u64, bool) {
        self.page.read_with(&self.context, |page, _| {
            let window = page.view_window().unwrap();
            let last = window.first + window.span - 1;
            (window.first - MORNING, last - MORNING, !page.holds_second())
        })
    }
}

#[gpui::test]
fn the_strip_covers_the_recording_from_its_first_tick(cx: &mut TestAppContext) {
    // Goal: the whole recording means what was recorded and not all it may keep.
    // Method: read the strip of six ticks in a recording that keeps a day, the first of which knows
    // no rate and one of which was missed, and ask for the whole recording.
    let mut board = Board::open_with_strip(cx, "strip-whole", 2);

    board.page.update(&mut board.context, |page, cx| {
        assert_eq!(page.strip_counts(), Some((4, 2)));
        page.follow_everything(cx);
    });
    board.context.run_until_parked();

    assert_eq!(board.stands(), (0, NEWEST - MORNING, true));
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
fn escape_lets_go_of_the_strip(cx: &mut TestAppContext) {
    // Goal: a drag begun by mistake changes nothing.
    // Method: press the range, move it, press Escape, then let go.
    let mut board = Board::open_with_strip(cx, "strip-escape", 2);
    let (left, keys) = (MouseButton::Left, Modifiers::none());
    let (from, to) = (board.strip_at(5.0), board.strip_at(2.0));

    board.context.simulate_mouse_down(from, left, keys);
    board.context.run_until_parked();
    board.context.simulate_mouse_move(to, Some(left), keys);
    board.context.run_until_parked();
    board.context.simulate_keystrokes("escape");
    board.context.run_until_parked();
    board.context.simulate_mouse_up(to, left, keys);
    board.context.run_until_parked();

    assert_eq!(board.stands(), (4, 5, true));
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
    let whole = "Full recording".to_owned();
    assert_eq!(said, (whole.clone(), refused, whole));
    board.close();
}
