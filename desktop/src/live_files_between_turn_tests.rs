//! When a page reads the Mac between two of the recorder's readings.
use std::time::Duration;

use super::next_turn;
use crate::live_updates::Updates;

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
