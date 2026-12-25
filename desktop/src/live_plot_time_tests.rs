use std::time::{Duration, Instant};

use super::{Asked, Axis, Course, Pace, Way};

const WALL: f64 = 1_766_600_000.0;

fn asked(end: f64) -> Asked {
    Asked {
        trail_seconds: 2.5,
        end,
        first: 0.0,
    }
}

fn after(start: Instant, seconds: f64) -> (Instant, f64) {
    (start + Duration::from_secs_f64(seconds), WALL + seconds)
}

/// Follows the clock from `start` as a page does: at `reads`, seconds after the start, each time
/// with a reading that lets the edge go on to its end.
fn followed(start: Instant, reads: &[(f64, f64)]) -> Vec<(Instant, Course)> {
    let mut courses: Vec<(Instant, Course)> = Vec::new();
    for &(seconds, end) in reads {
        let now = after(start, seconds);
        let asked = (60, asked(WALL + end));
        let next = match courses.last() {
            Some((_, last)) => last.follow(now, asked),
            None => Course::from(None, now, asked),
        };
        courses.push((now.0, next));
    }
    courses
}

/// Where the edge stands every hundredth of a second between the first of `courses` and `until`
/// seconds after `start`.
fn stood(start: Instant, courses: &[(Instant, Course)], until: f64) -> Vec<f64> {
    let mut edges = Vec::new();
    let mut at = courses[0].0;
    while at < start + Duration::from_secs_f64(until) {
        let current = courses.iter().rev().find(|(from, _)| *from <= at).unwrap();
        edges.push(current.1.right(at) - WALL);
        at += Duration::from_millis(10);
    }
    edges
}

#[test]
fn the_edge_moves_with_the_clock_whatever_instant_a_reading_comes_at() {
    // Goal: a reading that comes early or late, within what the trail allows, moves nothing.
    // Method: follow readings that come up to four tenths of a second off their beat and compare
    // the edge at every hundredth of a second with the clock less its trail.
    let start = Instant::now();
    let reads = [(0.5, 0.0), (1.9, 1.0), (2.3, 2.0), (3.6, 3.0), (4.4, 4.0)];
    let courses = followed(start, &reads);

    let edges = stood(start, &courses, 5.0);

    for (index, edge) in edges.iter().enumerate() {
        let seconds = 0.5 + num_traits::ToPrimitive::to_f64(&index).unwrap() * 0.01;
        assert!((edge - (seconds - 2.5)).abs() < 1e-3, "{seconds}: {edge}");
    }
}

#[test]
fn the_edge_goes_on_with_the_clock_past_a_reading_that_comes_late() {
    // Goal: no graph stops or rushes for a reading that comes seconds late. Method: leave out four
    // seconds, so that the edge passes the last reading there is by two of them, and compare it
    // at every hundredth of a second with the clock less its trail.
    let start = Instant::now();
    let courses = followed(start, &[(0.5, 0.0), (1.5, 1.0), (5.5, 5.0), (6.5, 6.0)]);

    let edges = stood(start, &courses, 7.0);

    for (index, edge) in edges.iter().enumerate() {
        let seconds = 0.5 + num_traits::ToPrimitive::to_f64(&index).unwrap() * 0.01;
        assert!((edge - (seconds - 2.5)).abs() < 1e-3, "{seconds}: {edge}");
    }
}

#[test]
fn the_edge_stops_once_the_readings_have_and_goes_on_from_there() {
    // Goal: a collector that stopped leaves its last readings in view, and the graphs go on from
    // where they stand once it runs again. Method: leave out nine seconds, and check that the
    // edge waits five past the last reading, never runs back, never leaps, and ends on its line.
    let start = Instant::now();
    let courses = followed(start, &[(0.5, 0.0), (1.5, 1.0), (10.5, 10.0), (11.5, 11.0)]);

    let edges = stood(start, &courses, 12.0);

    let waiting = 950; // Ten seconds after the start, past the 8.5 at which the edge stops.
    assert!((edges[waiting] - 6.0).abs() < 1e-9);
    for pair in edges.windows(2) {
        assert!(pair[1] >= pair[0], "{pair:?}");
        assert!(pair[1] - pair[0] < 0.12, "{pair:?}");
    }
    assert!((edges[edges.len() - 1] - 9.49).abs() < 0.02);
}

#[test]
fn an_edge_let_go_slides_only_over_readings_the_chart_has() {
    // Goal: letting go of a pause moves the charts on to the present from where they stood, and
    // where the page no longer has the readings around that place, it draws the present at once.
    // Method: let go six seconds behind the clock, once with every reading and once with none
    // before the last sixty seconds.
    let start = Instant::now();
    let now = after(start, 0.0);
    let behind = WALL - 8.5;

    let course = Course::from(Some(behind), now, (60, asked(WALL + 10.0)));
    let bare = Asked {
        first: WALL - 64.0,
        ..asked(WALL + 10.0)
    };
    let barred = Course::from(Some(behind), now, (60, bare));

    assert!((course.right(start) - behind).abs() < 1e-6);
    let later = start + Duration::from_secs(1);
    assert!((course.right(later) - (WALL + 1.0 - 2.5)).abs() < 1e-6);
    assert!((barred.right(start) - (WALL - 2.5)).abs() < 1e-6);
    assert!((barred.right(later) - (WALL + 1.0 - 2.5)).abs() < 1e-6);
}

#[test]
fn an_edge_never_stands_ahead_of_the_clock() {
    // Goal: a graph of a range longer than its readings leaves their time blank, since an edge
    // moved on to fill the plot would show a time that has not come.
    // Method: show a minute of readings that begin forty seconds ago, and of ones that begin only
    // after the edge.
    let start = Instant::now();
    let now = after(start, 0.0);
    let later = start + Duration::from_secs(3);
    for first in [WALL - 40.0, WALL + 40.0] {
        let read = Asked {
            first,
            ..asked(WALL + 10.0)
        };

        let course = Course::from(None, now, (60, read));

        assert!((course.right(start) - (WALL - 2.5)).abs() < 1e-6, "{first}");
        assert!((course.right(later) - (WALL + 0.5)).abs() < 1e-6, "{first}");
    }
}

#[test]
fn a_clock_set_back_a_little_slows_the_edge_and_never_turns_it() {
    // Goal: macOS corrects the clock by small amounts, and no chart may run backwards for it.
    // Method: set the wall clock back by three tenths of a second.
    let start = Instant::now();
    let now = after(start, 0.5);
    let first = Course::from(None, now, (60, asked(WALL + 100.0)));
    let (later, wall) = after(start, 1.5);
    let second = first.follow((later, wall - 0.3), (60, asked(WALL + 100.0)));

    let edges = stood(start, &[(now.0, first), (later, second)], 4.0);

    for pair in edges.windows(2) {
        assert!(pair[1] > pair[0], "{pair:?}");
    }
    assert!((edges[edges.len() - 1] - (3.99 - 2.5 - 0.3)).abs() < 0.02);
}

#[test]
fn a_way_steps_whole_pixels_at_even_times() {
    // Goal: a chart moves the same whole number of pixels at each step, so its picture is never
    // blurred between two pixels and its speed never changes. Method: walk a plot of 80 pixels a
    // second for two seconds and look at the steps.
    let start = Instant::now();
    let course = Course::from(None, (start, WALL), (60, asked(WALL - 0.5)));
    let pace = Pace::of(80.0);

    let way = Way::of(&course, pace, start);

    let pixels: Vec<f64> = way.steps.iter().map(|(_, right)| right * 80.0).collect();
    for pair in pixels.windows(2) {
        assert!((pair[1] - pair[0] - 3.0).abs() < 1e-3, "{pair:?}");
    }
    let times: Vec<f64> = way.steps.iter().map(|(seconds, _)| *seconds).collect();
    for pair in times[1..].windows(2) {
        assert!((pair[1] - pair[0] - 3.0 / 80.0).abs() < 1e-3, "{pair:?}");
    }
    assert!(way.steps.len() > 50);
}

#[test]
fn two_ways_of_one_course_agree_at_every_instant() {
    // Goal: a chart whose way is worked out again while it moves does not shift. Method: work it
    // out at a start and again part way, and compare them from there on.
    let start = Instant::now();
    let course = Course::from(None, (start, WALL), (60, asked(WALL)));
    let pace = Pace::of(17.3);
    let first = Way::of(&course, pace, start);
    let again = Way::of(&course, pace, start + Duration::from_millis(730));

    for hundredth in 73_u64..240 {
        let at = start + Duration::from_millis(hundredth * 10);
        assert!((first.at(at) - again.at(at)).abs() < 1e-9, "{hundredth}");
    }
}

#[test]
fn a_second_is_found_where_the_chart_draws_it_while_it_moves() {
    // Goal: the pointer reads the second under it at any instant. Method: ask an axis that stands
    // within a second for each second's place and for the second at that place.
    let axis = Axis {
        right: 1000.4,
        span: 60,
    };

    for second in 940..=1000 {
        let fraction = axis.fraction_of(second).unwrap();
        assert_eq!(axis.second_at(fraction), Some(second));
    }
    assert_eq!(axis.fraction_of(939), None);
    assert_eq!(axis.fraction_of(1001), None);
    assert_eq!(axis.second_at(1.0), Some(1000));
    assert!((axis.until_next(1.0) - 0.6).abs() < 1e-6);
}

#[test]
fn a_mark_the_chart_is_yet_to_reach_stands_at_its_right_edge() {
    // Goal: every chart marks the second held, those that trail the others by a point too.
    // Method: ask an axis for its marks in view, past its right edge and before its left one.
    let axis = Axis {
        right: 1000.4,
        span: 60,
    };

    assert_eq!(axis.mark_of(980), axis.fraction_of(980));
    assert_eq!(axis.mark_of(1000), axis.fraction_of(1000));
    assert_eq!(axis.mark_of(1001), Some(1.0));
    assert_eq!(axis.mark_at(1015.0), Some(1.0));
    assert_eq!(axis.mark_of(939), None);
    assert_eq!(axis.mark_at(940.0), None);
}
