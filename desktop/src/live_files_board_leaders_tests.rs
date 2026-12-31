use recording_files::apps::KeyKind;

use super::super::pace::{PacedRange, RangePace};
use super::{Leaders, Sums};

/// How many a graph names here.
const COUNT: usize = 3;
const HOUR_SECONDS: u64 = 3_600;

/// An hour that begins at wall second `start`, which `pace` took there.
fn hour(start: u64, pace: RangePace) -> PacedRange {
    PacedRange {
        seconds: start..start + HOUR_SECONDS,
        pace,
    }
}

/// What the Apps of a range read, each in every second of an hour.
fn sums(apps: &[(&str, f64)]) -> Sums {
    let mut owners: Vec<_> = apps
        .iter()
        .map(|&(name, read)| ((KeyKind::Bundle, name.as_bytes().to_vec()), read * 3_600.0))
        .collect();
    owners.sort_by(|(_, left), (_, right)| right.total_cmp(left));
    Sums {
        all: owners.iter().map(|(_, sum)| sum).sum(),
        owners,
    }
}

fn names(leaders: &Leaders) -> Vec<&str> {
    let named = leaders.named().iter();
    named
        .map(|(_, name)| str::from_utf8(name).unwrap())
        .collect()
}

/// Leaders that named First, Second and Third in an hour that ended with the newest second.
fn followed() -> Leaders {
    let mut leaders = Leaders::default();
    let read = sums(&[("First", 5.0), ("Second", 4.0), ("Third", 3.0)]);
    leaders.follow(&read, &hour(10_000, RangePace::Newest), COUNT);
    assert_eq!(names(&leaders), ["First", "Second", "Third"]);
    leaders
}

#[test]
fn a_name_climbs_past_those_it_clearly_outdid_for_long() {
    // Goal: the key of a window left open reads from the App that does most, not from the one that
    // did when the window opened.
    // Method: the last of three reads ten times what the first does, over a quarter of an hour in
    // which the range follows the newest second a minute at a time.
    let mut leaders = followed();
    let read = sums(&[("First", 5.0), ("Second", 4.0), ("Third", 50.0)]);

    for minute in 1..=15 {
        let range = hour(10_000 + 60 * minute, RangePace::Newest);
        leaders.follow(&read, &range, COUNT);
    }

    assert_eq!(names(&leaders), ["Third", "First", "Second"]);
}

#[test]
fn names_of_apps_that_read_about_alike_keep_their_places() {
    // Goal: two names never trade places each second while the reader looks at them.
    // Method: for two hours the second of three reads a fifth more than the first.
    let mut leaders = followed();
    let read = sums(&[("First", 5.0), ("Second", 6.0), ("Third", 3.0)]);

    for minute in 1..=120 {
        let range = hour(10_000 + 60 * minute, RangePace::Newest);
        leaders.follow(&read, &range, COUNT);
    }

    assert_eq!(names(&leaders), ["First", "Second", "Third"]);
}

#[test]
fn a_range_the_pointer_let_go_names_those_that_did_most_in_it() {
    // Goal: the key of a range at rest reads as the table beside it does, whatever the pointer
    // passed on the way there.
    // Method: drag an hour back by ten minutes to one in which a fourth App did a little more than
    // the third, too little to take its place while the range moves, and let it go there.
    let mut leaders = followed();
    let read = sums(&[
        ("First", 4.0),
        ("Second", 4.4),
        ("Third", 3.0),
        ("Fourth", 3.3),
    ]);
    leaders.follow(&read, &hour(9_400, RangePace::Dragged), COUNT);
    assert_eq!(names(&leaders), ["First", "Second", "Third"]);

    leaders.follow(&read, &hour(9_400, RangePace::Still), COUNT);

    assert_eq!(names(&leaders), ["Second", "First", "Fourth"]);
}

#[test]
fn a_second_held_in_the_newest_range_moves_no_name() {
    // Goal: a click on a graph leaves the names under it where the reader saw them.
    // Method: hold a second a tick after a read in which the first two traded places by a little.
    let mut leaders = followed();
    let read = sums(&[("First", 4.0), ("Second", 4.4), ("Third", 3.0)]);

    leaders.follow(&read, &hour(10_001, RangePace::Still), COUNT);

    assert_eq!(names(&leaders), ["First", "Second", "Third"]);
}

#[test]
fn a_range_moved_a_little_names_those_that_did_most_in_it() {
    // Goal: a range moved by a key names its Apps in the order of the table beside it.
    // Method: move an hour at rest by a minute, to one in which the first two traded places.
    let mut leaders = Leaders::default();
    let read = sums(&[("First", 5.0), ("Second", 4.0)]);
    leaders.follow(&read, &hour(10_000, RangePace::Still), COUNT);
    assert_eq!(names(&leaders), ["First", "Second"]);

    let read = sums(&[("First", 4.0), ("Second", 4.4)]);
    leaders.follow(&read, &hour(10_060, RangePace::Still), COUNT);

    assert_eq!(names(&leaders), ["Second", "First"]);
}
