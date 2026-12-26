use recording_files::apps::KeyKind;

use super::{AppKeyed, Layer, OWNERS_MAX, Palette};

const COLORS: [&str; 4] = ["#111111", "#222222", "#333333", "#444444"];

fn app(name: &str) -> AppKeyed {
    (KeyKind::Bundle, name.as_bytes().to_vec())
}

/// The layer of an App that has `share` of the graph's height and whose readings add up to `sum`.
fn layer(name: &str, (share, sum): (f64, f64)) -> Layer {
    Layer {
        owner: app(name),
        share,
        sum,
    }
}

/// A stack of Apps from the lowest layer up, each with its share of the graph, as steady as the
/// next.
fn stack(layers: &[(&str, f64)]) -> Vec<Layer> {
    let layers = layers.iter();
    layers
        .map(|&(name, share)| layer(name, (share, share)))
        .collect()
}

fn color(palette: &Palette, name: &str) -> &'static str {
    palette.color((KeyKind::Bundle, name.as_bytes())).unwrap()
}

/// A palette whose every color an App of its own drew at `share`.
fn filled(share: f64) -> Palette {
    let mut palette = Palette::of(&COLORS);
    palette.give(&[stack(&[
        ("one", share),
        ("two", share),
        ("three", share),
        ("four", share),
    ])]);
    palette
}

#[test]
fn the_lowest_layer_of_each_graph_has_its_color_first() {
    // Goal: the App that leads each graph of the page has a color nobody shares.
    // Method: draw two graphs whose first layers differ, with an App in both.
    let mut palette = Palette::of(&COLORS);

    palette.give(&[
        stack(&[("cpu", 0.5), ("both", 0.1)]),
        stack(&[("memory", 0.5), ("both", 0.1)]),
    ]);

    let given = ["cpu", "memory", "both"].map(|name| color(&palette, name));
    assert_eq!(given, ["#111111", "#222222", "#333333"]);
}

#[test]
fn an_app_keeps_its_color_whoever_comes_and_goes() {
    // Goal: nothing the reader follows is ever repainted.
    // Method: draw more Apps than there are colors, none of the first, and then all of them.
    let mut palette = filled(0.2);
    let first = ["one", "two", "three", "four"];
    let given = first.map(|name| color(&palette, name));
    assert_eq!(given, COLORS);

    for others in [["a", "b"], ["c", "d"], ["e", "f"]] {
        palette.give(&[stack(&others.map(|name| (name, 0.9)))]);
        assert_eq!(first.map(|name| color(&palette, name)), given);
    }
    palette.give(&[stack(&["f", "two", "a", "one"].map(|name| (name, 0.1)))]);

    assert_eq!(first.map(|name| color(&palette, name)), given);
}

#[test]
fn a_newcomer_takes_the_color_that_shows_least() {
    // Goal: two large Apps on the page look unlike each other for as long as colors allow.
    // Method: draw an App once each color is taken, two of them out of view, and one of those the
    // larger while it was drawn.
    let mut palette = Palette::of(&COLORS);
    let first = [("large", 0.4), ("small", 0.1), ("gone", 0.3), ("rest", 0.2)];
    palette.give(&[stack(&first)]);

    let next = [("large", 0.4), ("small", 0.1), ("late", 0.2)];
    palette.give(&[stack(&next)]);

    assert_eq!(color(&palette, "late"), color(&palette, "rest"));
}

#[test]
fn a_newcomer_never_takes_the_color_beside_it() {
    // Goal: two layers that touch never look like one.
    // Method: let one start between the smallest App in view and another.
    let mut palette = filled(0.2);

    palette.give(&[stack(&[
        ("one", 0.3),
        ("two", 0.3),
        ("three", 0.02),
        ("late", 0.1),
        ("four", 0.02),
    ])]);

    let late = color(&palette, "late");
    assert!([color(&palette, "one"), color(&palette, "two")].contains(&late));
}

#[test]
fn a_newcomer_keeps_clear_of_a_steady_app_among_tools_that_stand_higher() {
    // Goal: an App that works all day, which the graph's key names first, looks unlike a tool that
    // starts beside it, though the tools of a build each stand far higher for a moment.
    // Method: give each of twelve Apps a color of its own, the steady one lowest and two of the
    // tools the briefest, then start another tool and read whose color it takes.
    let colors: &[&str] = &[
        "#000001", "#000002", "#000003", "#000004", "#000005", "#000006", "#000007", "#000008",
        "#000009", "#00000a", "#00000b", "#00000c",
    ];
    let mut palette = Palette::of(colors);
    let mut layers = vec![layer("steady", (0.03, 60.0))];
    layers.extend(["brief", "briefer"].map(|name| layer(name, (0.5, 1.0))));
    let tools = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    layers.extend(tools.map(|name| layer(name, (0.5, 5.0))));
    palette.give(std::slice::from_ref(&layers));
    layers.push(layer("late", (0.5, 5.0)));

    palette.give(&[layers]);

    let briefest = ["brief", "briefer"].map(|name| color(&palette, name));
    assert!(briefest.contains(&color(&palette, "late")));
}

#[test]
fn every_build_of_a_test_program_has_one_color() {
    // Goal: a program built again looks as it did before.
    // Method: draw two test programs of one name, which cargo ends in another hash each time.
    let build = |name: &str| (KeyKind::Executable, name.as_bytes().to_vec());
    let mut palette = Palette::of(&COLORS);
    let (first, second) = (
        build("suite-f48f1ca735e29302"),
        build("suite-0123456789abcdef"),
    );
    palette.give(&[vec![Layer::alone(&first)]]);

    palette.give(&[vec![Layer::alone(&build("cargo")), Layer::alone(&second)]]);

    let color = |(kind, name): &AppKeyed| palette.color((*kind, name));
    assert_eq!(color(&second), Some(COLORS[0]));
    assert_eq!(color(&second), color(&first));
}

#[test]
fn an_app_drawn_often_outlives_the_many_drawn_once() {
    // Goal: the tools of a build, each with a name of its own, cannot take the color of an App the
    // user sees all day.
    // Method: draw one App in every turn, and beside it more Apps than are remembered.
    let mut palette = Palette::of(&COLORS);
    palette.give(&[stack(&[("often", 0.5)])]);
    let first = color(&palette, "often");

    for index in 0..=OWNERS_MAX {
        let once = format!("once {index}");
        palette.give(&[stack(&[(&once, 0.5), ("often", 0.1)])]);
    }

    assert_eq!(palette.owned().count(), OWNERS_MAX);
    assert_eq!(color(&palette, "often"), first);
}

#[test]
fn a_newcomer_makes_the_palette_forget_the_smallest_app_of_an_earlier_run() {
    // Goal: an App the user knows from an earlier run keeps its color while new ones appear before
    // it is drawn again.
    // Method: remember as many Apps as a palette does, of which the smallest has the name that
    // sorts last, and draw a new one.
    let names: Vec<String> = (2..OWNERS_MAX)
        .map(|index| format!("app {index}"))
        .collect();
    let known = names.iter().map(|name| (name.as_str(), "#222222", 0.1));
    let mut known: Vec<_> = known.collect();
    known.extend([
        ("a large app", "#222222", 0.9),
        ("small app", "#222222", 0.01),
    ]);
    let mut palette = remembered(&known);

    palette.give(&[stack(&[("new", 0.5)])]);

    assert_eq!(color(&palette, "a large app"), "#222222");
    assert_eq!(palette.color((KeyKind::Bundle, b"small app")), None);
}

/// A palette whose Apps `known` have their color and their size from an earlier run.
fn remembered(known: &[(&str, &str, f64)]) -> Palette {
    let mut palette = Palette::of(&COLORS);
    for &(name, color, size) in known {
        palette.own(&app(name), (color, size));
    }
    palette
}

#[test]
fn two_large_apps_of_one_color_part_ways_before_either_is_drawn() {
    // Goal: two Apps that got one color while apart never stand in a graph alike, and the one the
    // user knows better keeps it.
    // Method: remember two of a color, the larger of them small in the graph, and draw both.
    let mut palette = remembered(&[
        ("large", "#222222", 0.9),
        ("other", "#222222", 0.3),
        ("apart", "#333333", 0.1),
    ]);

    palette.give(&[stack(&[("other", 0.5), ("large", 0.2), ("apart", 0.1)])]);

    let given = ["large", "apart", "other"].map(|name| color(&palette, name));
    assert_eq!(given, ["#222222", "#333333", "#111111"]);
}

#[test]
fn an_app_this_run_drew_keeps_its_color_beside_another_of_it() {
    // Goal: no color changes under the reader, even where two Apps then look alike.
    // Method: draw the smaller of two remembered Apps of one color alone, and then both.
    let mut palette = remembered(&[("large", "#222222", 0.9), ("other", "#222222", 0.3)]);
    palette.give(&[stack(&[("other", 0.5)])]);

    palette.give(&[stack(&[("other", 0.5), ("large", 0.2)])]);

    assert_eq!(color(&palette, "other"), "#222222");
    assert_eq!(color(&palette, "large"), "#222222");
}

#[test]
fn a_newcomer_keeps_clear_of_a_large_app_out_of_view() {
    // Goal: an App that starts while a large one rests does not look like it once both work.
    // Method: remember an App of each color but one large, draw a newcomer beside a small one, and
    // read whose color it takes.
    let mut palette = remembered(&[
        ("resting", "#111111", 0.8),
        ("large", "#222222", 0.7),
        ("small", "#333333", 0.0),
        ("larger", "#444444", 0.9),
    ]);

    palette.give(&[stack(&[("small", 0.05), ("late", 0.5)])]);

    assert_eq!(color(&palette, "small"), "#333333");
    assert_eq!(color(&palette, "late"), "#222222");
}

#[test]
fn one_burst_does_not_count_for_good() {
    // Goal: a color taken by a tool that ran once is free again for the Apps that work all day.
    // Method: draw a burst once and a steady App a thousand times, and read their sizes.
    let mut palette = Palette::of(&COLORS);
    palette.give(&[stack(&[("burst", 1.0), ("steady", 0.4)])]);

    for _ in 0..2_000 {
        palette.give(&[stack(&[("steady", 0.4)])]);
    }

    let size = |name: &str| {
        let mut owned = palette.owned();
        let (_, _, size) = owned.find(|(owner, _, _)| **owner == app(name)).unwrap();
        size
    };
    assert!(size("burst") < 0.05);
    assert!(size("steady") > 0.39);
}
