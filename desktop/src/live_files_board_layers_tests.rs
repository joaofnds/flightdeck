use std::ops::Range;

use recording_files::apps::KeyKind;

use super::{AppKeyed, Layers, Size, Sizes};

/// Two ranges of a minute, the second a second later.
const MINUTE: Range<u64> = 1_000..1_060;
const LATER: Range<u64> = 1_001..1_061;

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
        &(1_002..1_062),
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

    layers.follow(&both, &(0..60), (8, 0));

    assert_eq!(names(&layers), ["Large", "Small"]);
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
fn a_full_graph_gives_up_what_nobody_would_miss() {
    // Goal: a graph with as many layers as it may have repaints one that is seen only for an App
    // that stands far over it.
    // Method: fill a graph of two, and offer it a third App while both are seen, while it stands
    // far over the lower one, and while one can't be seen.
    let filled = || {
        let mut layers = Layers::default();
        layers.follow(
            &sizes(&[("One", 50.0, 5.0), ("Two", 20.0, 2.0)]),
            &MINUTE,
            (2, 0),
        );
        layers
    };
    let offered = |one: f64, two: f64, three: f64| {
        let mut layers = filled();
        let apps = [
            ("One", 50.0, one),
            ("Two", 20.0, two),
            ("Three", 30.0, three),
        ];
        layers.follow(&sizes(&apps), &LATER, (2, 0));
        names(&layers).join(" ")
    };

    assert_eq!(offered(5.0, 2.0, 8.0), "One Two");
    assert_eq!(offered(5.0, 2.0, 8.1), "One Three");
    assert_eq!(offered(0.5, 2.0, 1.1), "Two Three");
}
