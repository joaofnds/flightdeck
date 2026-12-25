use super::{Grip, Strip, StripDrag, grip_at, range_place};
use crate::chart_axes::TimeWindow;

const STRIP: TimeWindow = window(1_000, 1_000);
const SHOWN: TimeWindow = window(1_400, 100);

const fn window(first: u64, span: u64) -> TimeWindow {
    TimeWindow { first, span }
}

fn strip(readings: &[(u64, Option<f32>)], end: u64, span_seconds: u64) -> Option<Strip> {
    Strip::of(readings.iter().copied(), end, span_seconds)
}

fn dragged(grip: Grip, from: f64, to: f64) -> TimeWindow {
    let drag = StripDrag {
        grip,
        strip: STRIP,
        shown: SHOWN,
        from,
        to,
        moved: true,
    };
    drag.stretch()
}

#[test]
fn a_strip_starts_at_the_oldest_tick() {
    // Goal: the strip shows the recording from its first tick, which gives no rate, so a page knows
    // when a recording began a second after it did.
    // Method: give spans of which the first holds no reading, and one alone without a reading.
    let read = [(110, None), (120, Some(5.0)), (130, Some(7.0))];
    let strip_of_three = strip(&read, 138, 10).unwrap();
    assert_eq!(strip_of_three.seconds, window(110, 28));
    assert_eq!(strip_of_three.counts(), (2, 1));

    let strip_of_one = strip(&[(100, None)], 110, 10).unwrap();
    assert_eq!(strip_of_one.seconds, window(100, 10));
    assert_eq!(strip_of_one.counts(), (0, 1));
}

#[test]
fn a_recording_without_a_tick_has_no_strip() {
    // Goal: an empty recording has nothing to draw. Method: give no span.
    assert_eq!(strip(&[], 110, 10), None);
}

#[test]
fn a_part_of_the_strip_draws_the_mean_of_its_readings() {
    // Goal: a day drawn in some hundred points hides no share of its work.
    // Method: draw four spans in two parts.
    let read = [(0, 10.0), (10, 20.0), (20, 40.0), (30, 80.0)];
    let strip = strip(&read.map(|(second, value)| (second, Some(value))), 40, 10).unwrap();

    assert_eq!(strip.columns(2), [Some(15.0), Some(60.0)]);
}

#[test]
fn a_part_without_a_reading_draws_none_and_not_zero() {
    // Goal: time the recording missed never looks like an idle Mac.
    // Method: leave out the third and fourth of five spans, and read a measured zero in the last.
    let read = [(0, Some(10.0)), (10, Some(20.0)), (40, Some(0.0))];
    let strip = strip(&read, 50, 10).unwrap();

    assert_eq!(
        strip.columns(5),
        [Some(10.0), Some(20.0), None, None, Some(0.0)]
    );
    assert_eq!(strip.counts(), (3, 2));
}

#[test]
fn a_strip_with_more_room_than_readings_repeats_each() {
    // Goal: a young recording fills its strip. Method: draw two seconds in four parts.
    let strip = strip(&[(0, Some(1.0)), (1, Some(3.0))], 2, 1).unwrap();

    assert_eq!(
        strip.columns(4),
        [Some(1.0), Some(1.0), Some(3.0), Some(3.0)]
    );
}

#[test]
fn time_after_the_newest_reading_draws_none() {
    // Goal: a recorder that stopped leaves its strip empty since.
    // Method: end the strip ten seconds after its last reading.
    let strip = strip(&[(0, Some(1.0))], 20, 10).unwrap();

    assert_eq!(strip.columns(2), [Some(1.0), None]);
}

#[test]
fn a_young_strip_is_read_often_and_an_old_one_every_five_minutes() {
    // Goal: the newest end lags by a 240th of the strip at most, about five points of the default
    // window, and a strip of days, whose every read decodes all of it, is seldom read.
    // Method: ask strips of five minutes, two hours, ten hours and a day.
    let refresh = |span| strip(&[(0, Some(1.0))], span, 1).unwrap().refresh_seconds();

    assert_eq!(refresh(300), 2);
    assert_eq!(refresh(7_200), 30);
    assert_eq!(refresh(36_000), 150);
    assert_eq!(refresh(86_400), 300);
}

#[test]
fn a_range_stands_where_its_seconds_do_and_never_too_narrow_to_hold() {
    // Goal: a minute in a day can still be seen and held, inside the strip.
    // Method: place a tenth of the strip, then one second at each of its ends.
    assert_eq!(range_place(STRIP, SHOWN, 500.0), (200.0, 50.0));
    assert_eq!(range_place(STRIP, window(1_000, 1), 500.0), (0.0, 8.0));
    assert_eq!(range_place(STRIP, window(1_999, 1), 500.0), (492.0, 8.0));
}

#[test]
fn a_range_past_the_strip_s_end_stands_at_its_end() {
    // Goal: a followed range keeps its place while the strip waits to be read again.
    // Method: place a range that ends thirty seconds after the strip.
    assert_eq!(range_place(STRIP, window(1_900, 130), 500.0), (450.0, 50.0));
}

#[test]
fn a_press_takes_hold_of_the_nearest_part_of_the_range() {
    // Goal: the ends resize, the inside moves and the rest picks.
    // Method: press at, inside and beside a range drawn from 200 to 250.
    let grip = |x| grip_at(STRIP, SHOWN, 500.0, x);

    assert_eq!(grip(100.0), Grip::Strip);
    assert_eq!(grip(196.0), Grip::Start);
    assert_eq!(grip(203.0), Grip::Start);
    assert_eq!(grip(225.0), Grip::Range);
    assert_eq!(grip(248.0), Grip::End);
    assert_eq!(grip(254.0), Grip::End);
    assert_eq!(grip(260.0), Grip::Strip);
}

#[test]
fn the_narrowest_range_can_still_be_moved() {
    // Goal: the middle of a range drawn at its narrowest moves it.
    // Method: press the middle of one second.
    assert_eq!(grip_at(STRIP, window(1_500, 1), 500.0, 254.0), Grip::Range);
}

#[test]
fn a_press_inside_the_whole_recording_picks_another_range() {
    // Goal: a range as long as the strip cannot move, and must not take every press.
    // Method: press the middle and the end of a strip shown whole.
    assert_eq!(grip_at(STRIP, STRIP, 500.0, 250.0), Grip::Strip);
    assert_eq!(grip_at(STRIP, STRIP, 500.0, 499.0), Grip::End);
}

#[test]
fn a_moved_range_keeps_its_length_and_stops_at_the_ends() {
    // Goal: dragging the range pans it. Method: move it back by 50 seconds, and past both ends.
    assert_eq!(dragged(Grip::Range, 450.0, 400.0), window(1_350, 100));
    assert_eq!(dragged(Grip::Range, 450.0, -900.0), window(1_000, 100));
    assert_eq!(dragged(Grip::Range, 450.0, 5_000.0), window(1_900, 100));
}

#[test]
fn a_dragged_end_moves_alone_and_leaves_five_seconds() {
    // Goal: each end resizes the range and neither passes the other.
    // Method: drag each end outwards, then through the other.
    assert_eq!(dragged(Grip::Start, 400.0, 300.0), window(1_300, 200));
    assert_eq!(dragged(Grip::Start, 400.0, 900.0), window(1_495, 5));
    assert_eq!(dragged(Grip::End, 500.0, 600.0), window(1_400, 200));
    assert_eq!(dragged(Grip::End, 500.0, 0.0), window(1_400, 5));
}

#[test]
fn a_picked_stretch_runs_between_the_two_places_either_way() {
    // Goal: a drag beside the range picks what it covers. Method: drag forwards, back, and over
    // less than five seconds at the end.
    assert_eq!(dragged(Grip::Strip, 100.0, 300.0), window(1_100, 200));
    assert_eq!(dragged(Grip::Strip, 300.0, 100.0), window(1_100, 200));
    assert_eq!(dragged(Grip::Strip, 999.0, 1_000.0), window(1_995, 5));
}

#[test]
fn a_press_beside_the_range_brings_it_there() {
    // Goal: a click jumps to another time at the length shown.
    // Method: release a press at 700 seconds and one at the start without moving.
    let pressed = |from| {
        let drag = StripDrag {
            grip: Grip::Strip,
            strip: STRIP,
            shown: SHOWN,
            from,
            to: from,
            moved: false,
        };
        drag.stretch()
    };

    assert_eq!(pressed(700.0), window(1_650, 100));
    assert_eq!(pressed(0.0), window(1_000, 100));
}

#[test]
fn a_stretch_that_ends_with_the_strip_reaches_the_newest_second() {
    // Goal: a range dragged to the newest end goes on following it.
    // Method: move the range to the end of the strip and one second before it.
    let reaches = |to| {
        let drag = StripDrag {
            grip: Grip::Range,
            strip: STRIP,
            shown: SHOWN,
            from: 0.0,
            to,
            moved: true,
        };
        drag.reaches_newest()
    };

    assert!(reaches(500.0));
    assert!(!reaches(499.0));
}
