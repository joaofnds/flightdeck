//! When a page reads the Mac between two of the recorder's readings.
use std::time::Duration;

use gpui::TestAppContext;

use super::next_turn;
use crate::live_dashboard::files_chart::between_tests::Board;
use crate::live_updates::Updates;
use crate::time_range::Range;

const fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

#[test]
fn two_updates_a_second_read_the_mac_once_between_the_recorders_readings() {
    // Goal: the numbers change at even steps, and the recorder's own reading is one of them.
    // Method: ask for the next turn from the moments of a second the page can ask at.
    for (shown, due) in [(0, 500), (100, 400), (600, 900), (3_100, 400)] {
        assert_eq!(next_turn(Updates::Twice, ms(shown)), Some((0, ms(due))));
    }
}

#[test]
fn four_updates_a_second_read_the_mac_three_times_between() {
    // Goal: each reading counts from the one at the same moment of the second before.
    // Method: follow the turns of a second and past its end.
    for (shown, turn, due) in [(0, 0, 250), (260, 1, 240), (510, 2, 240), (760, 0, 490)] {
        let next = next_turn(Updates::FourTimes, ms(shown));
        assert_eq!(next, Some((turn, ms(due))));
    }
}

#[test]
fn a_turn_whose_timer_ran_early_is_not_read_again() {
    // Goal: no two readings come one right after the other.
    // Method: ask just before the turn that was read is due.
    assert_eq!(next_turn(Updates::Twice, ms(499)), Some((0, ms(1_001))));
    assert_eq!(next_turn(Updates::FourTimes, ms(249)), Some((1, ms(251))));
}

#[test]
fn one_update_a_second_has_no_turn_between() {
    // Goal: nothing but the recorder reads the Mac as Flightdeck ships it.
    // Method: ask for the next turn of one update a second.
    assert_eq!(next_turn(Updates::Once, ms(0)), None);
}

#[gpui::test]
fn a_turn_during_the_read_of_another_range_ends_no_later_one(cx: &mut TestAppContext) {
    // Goal: the page goes on saying what the Mac does once the user picked another range, whose
    // read first lets go of the rows of the charts shown. Method: read the Mac after a range is
    // picked and before it is read, and let more turns come once it is.
    let mut board = Board::open(cx, "between-range-picked");
    board.choose(Updates::Twice);
    let turn = board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(5), cx);
        page.files_between_turn(0).unwrap()
    });

    assert!(turn.take().is_none());
    board.context.run_until_parked();
    board.pass(2);

    assert!(board.open_files() > Some(0));
    board.close();
}
