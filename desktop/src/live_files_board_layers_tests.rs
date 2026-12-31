use std::ops::Range;

use recording_files::apps::KeyKind;

use super::super::pace::{PacedRange, RangePace};
use super::{AppKeyed, Layers, Size, Sizes};

/// Two ranges of a minute, the second a second later.
const MINUTE: PacedRange = newest(1_000..1_060);
const LATER: PacedRange = newest(1_001..1_061);

/// `range` with nothing left to move it.
fn still(range: &PacedRange) -> PacedRange {
    PacedRange {
        pace: RangePace::Still,
        ..range.clone()
    }
}

/// A range that came to `seconds` as it followed the newest second.
const fn newest(seconds: Range<u64>) -> PacedRange {
    PacedRange {
        first_read: seconds.start,
        seconds,
        pace: RangePace::Newest,
    }
}

fn app(name: &str) -> AppKeyed {
    (KeyKind::Bundle, name.as_bytes().to_vec())
}

/// The sizes of Apps in a graph 250 high, whose least layer is one high, each with its sum and its
/// height.
fn sizes(apps: &[(&str, f64, f64)]) -> Sizes {
    let apps = apps
        .iter()
        .map(|&(name, sum, height)| (app(name), Size { sum, height }));
    Sizes {
        owners: apps.collect(),
        height: 250.0,
        share_min: 1.0 / 250.0,
    }
}

fn names(layers: &Layers) -> Vec<&str> {
    let owners = layers.owners().iter();
    owners
        .map(|(_, name)| str::from_utf8(name).unwrap())
        .collect()
}

#[test]
fn a_layer_stays_until_its_last_second_has_left() {
    // Goal: no second in view goes gray or moves to another layer as the range slides.
    // Method: let the App of the lowest layer sink too low to be seen, and then out of view.
    let mut layers = Layers::default();
    layers.follow(
        &sizes(&[("Low", 90.0, 9.0), ("Next", 50.0, 5.0)]),
        &MINUTE,
        (8, 0),
    );
    assert_eq!(names(&layers), ["Low", "Next"]);

    layers.follow(
        &sizes(&[("Low", 0.1, 0.1), ("Next", 50.0, 5.0)]),
        &LATER,
        (8, 0),
    );
    assert_eq!(names(&layers), ["Low", "Next"]);

    layers.follow(
        &sizes(&[("Low", 0.0, 0.0), ("Next", 50.0, 5.0)]),
        &newest(1_002..1_062),
        (8, 0),
    );
    assert_eq!(names(&layers), ["Next"]);
}

#[test]
fn a_newcomer_draws_over_everyone_however_much_it_reads() {
    // Goal: an App that starts moves no layer already drawn.
    // Method: let one that reads more than all the others start while the range slides.
    let mut layers = Layers::default();
    let first = [("Some", 20.0, 2.0), ("Most", 30.0, 3.0)];
    layers.follow(&sizes(&first), &MINUTE, (8, 0));
    assert_eq!(names(&layers), ["Most", "Some"]);

    let next = [
        ("Some", 20.0, 2.0),
        ("Most", 30.0, 3.0),
        ("New", 900.0, 90.0),
    ];
    layers.follow(&sizes(&next), &LATER, (8, 0));

    assert_eq!(names(&layers), ["Most", "Some", "New"]);
}

#[test]
fn another_range_draws_the_owner_of_most_at_the_bottom() {
    // Goal: a range the user picks reads from its largest App up, whatever the last one drew.
    // Method: let a small App draw first, and pick a range an hour earlier.
    let mut layers = Layers::default();
    layers.follow(&sizes(&[("Small", 20.0, 2.0)]), &MINUTE, (8, 0));
    let both = sizes(&[("Small", 20.0, 2.0), ("Large", 30.0, 3.0)]);
    layers.follow(&both, &LATER, (8, 0));
    assert_eq!(names(&layers), ["Small", "Large"]);

    layers.follow(&both, &newest(0..60), (8, 0));

    assert_eq!(names(&layers), ["Large", "Small"]);
}

#[test]
fn a_range_picked_over_part_of_the_last_draws_the_owner_of_most_at_the_bottom() {
    // Goal: a range the user picks looks the same whichever range they came from.
    // Method: let a small App draw first, and pick the minute that begins ten seconds earlier.
    let both = sizes(&[("Small", 20.0, 2.0), ("Large", 30.0, 3.0)]);
    let mut layers = Layers::default();
    layers.follow(&sizes(&[("Small", 20.0, 2.0)]), &MINUTE, (8, 0));

    layers.follow(&both, &still(&newest(990..1_050)), (8, 0));

    assert_eq!(names(&layers), ["Large", "Small"]);
}

#[test]
fn a_second_held_or_a_range_let_go_moves_no_layer() {
    // Goal: a graph keeps its look as the user holds a second of it or lets go of its range.
    // Method: let a small App draw first, then hold the minute it draws a second later, and drag
    // it half a minute on and let go there.
    let both = sizes(&[("Small", 20.0, 2.0), ("Large", 30.0, 3.0)]);
    let mut layers = Layers::default();
    layers.follow(&sizes(&[("Small", 20.0, 2.0)]), &MINUTE, (8, 0));

    layers.follow(&both, &still(&LATER), (8, 0));
    assert_eq!(names(&layers), ["Small", "Large"]);

    let dragged = PacedRange {
        pace: RangePace::Dragged,
        ..newest(1_030..1_090)
    };
    layers.follow(&both, &dragged, (8, 0));
    layers.follow(&both, &still(&dragged), (8, 0));
    assert_eq!(names(&layers), ["Small", "Large"]);
}

#[test]
fn one_too_low_to_be_seen_has_no_layer() {
    // Goal: the hundreds of tools of a build that did next to nothing cost no drawing.
    // Method: ask for one App just under the least height and one just over it.
    let mut layers = Layers::default();

    layers.follow(
        &sizes(&[("Under", 90.0, 1.0), ("Over", 1.0, 1.1)]),
        &MINUTE,
        (8, 0),
    );

    assert_eq!(names(&layers), ["Over"]);
}

#[test]
fn those_a_key_names_have_layers_however_low() {
    // Goal: the key of a graph names someone on a Mac that rests too.
    // Method: ask for two names among three Apps that are all too low to be seen.
    let mut layers = Layers::default();
    let resting = [
        ("Least", 1.0, 0.1),
        ("Most", 3.0, 0.3),
        ("More", 2.0, 0.2),
        ("None", 0.0, 0.0),
    ];

    layers.follow(&sizes(&resting), &MINUTE, (8, 2));

    assert_eq!(names(&layers), ["Most", "More"]);
}

#[test]
fn a_full_graph_repaints_none_it_draws() {
    // Goal: a graph with as many layers as it may have changes no color on the screen.
    // Method: fill a graph of two, let one of them sink too low to be seen, and offer it a third
    // App that stands far over both.
    let mut layers = Layers::default();
    layers.follow(
        &sizes(&[("One", 50.0, 5.0), ("Two", 20.0, 2.0)]),
        &MINUTE,
        (2, 0),
    );
    let next = [
        ("One", 50.0, 5.0),
        ("Two", 20.0, 0.5),
        ("Three", 900.0, 90.0),
    ];

    layers.follow(&sizes(&next), &LATER, (2, 0));

    assert_eq!(names(&layers), ["One", "Two"]);
}
