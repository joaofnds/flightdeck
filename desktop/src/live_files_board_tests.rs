use super::{AppKeyed, BoardColors, COLORS, KeyKind, Layer, SizesKept};
use crate::charts;
use crate::contrast_tests::{GRAPHIC_RATIO, contrast};
use crate::live_board::ink;

fn app(name: &str) -> AppKeyed {
    (KeyKind::Bundle, name.as_bytes().to_vec())
}

/// As many Apps as there are colors.
fn apps() -> Vec<AppKeyed> {
    (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect()
}

/// A stack of `apps`, each as large as the next.
fn stack(apps: &[AppKeyed]) -> Vec<Layer> {
    let layers = apps.iter().map(|app| Layer {
        share: 0.01,
        ..Layer::alone(app)
    });
    layers.collect()
}

fn colors_of(colors: &BoardColors, apps: &[AppKeyed]) -> Vec<Option<&'static str>> {
    let apps = apps.iter();
    apps.map(|(kind, key)| colors.color((*kind, key))).collect()
}

/// How far apart two colors look, as the distance between them in Oklab, where the darkest and the
/// lightest are 1 apart.
fn distance(first: u32, second: u32) -> f64 {
    let place = |color: u32| {
        let [_, red, green, blue] = color.to_be_bytes().map(|channel| {
            let level = f64::from(channel) / 255.0;
            if level <= 0.040_45 {
                level / 12.92
            } else {
                ((level + 0.055) / 1.055).powf(2.4)
            }
        });
        let long = (0.4122 * red + 0.5363 * green + 0.0514 * blue).cbrt();
        let middle = (0.2119 * red + 0.6807 * green + 0.1074 * blue).cbrt();
        let short = (0.0883 * red + 0.2817 * green + 0.6300 * blue).cbrt();
        [
            0.2105 * long + 0.7936 * middle - 0.0041 * short,
            1.9780 * long - 2.4286 * middle + 0.4506 * short,
            0.0259 * long + 0.7828 * middle - 0.8087 * short,
        ]
    };
    let squares = place(first).into_iter().zip(place(second));
    let squares = squares.map(|(first, second)| (first - second).powi(2));
    squares.sum::<f64>().sqrt()
}

#[test]
fn every_app_s_color_is_found_on_a_board_and_told_from_the_others() {
    // Goal: a reader finds an App in a graph and in its key, whichever color it was given.
    // Method: compare each color with the module it is drawn on, and with each of the others. Two
    // of the set before this one were 0.072 apart.
    let colors = COLORS.map(charts::color);

    for (index, color) in colors.into_iter().enumerate() {
        assert!(contrast(color, ink::MODULE) >= GRAPHIC_RATIO, "{color:06x}");
        for other in &colors[..index] {
            let apart = distance(color, *other);
            assert!(apart >= 0.075, "{color:06x} and {other:06x}: {apart}");
        }
    }
}

#[test]
fn the_apps_have_their_colors_again_once_the_one_singled_out_is_let_go() {
    // Goal: singling out an App no chart drew leaves every App with the color it had.
    // Method: fill every color, single out one more App, and let it go.
    let mut colors = BoardColors::default();
    let names = apps();
    colors.apps.give(&[stack(&names)]);
    let late = app("late");

    colors.single_out(Some(late.clone()));
    colors.apps.give(&[stack(std::slice::from_ref(&late))]);

    assert!(colors.color((late.0, &late.1)).is_some());
    assert!(colors_of(&colors, &names).iter().all(Option::is_none));

    colors.single_out(None);

    assert_eq!(colors_of(&colors, &names), COLORS.map(Some));
}

#[test]
fn an_app_has_its_color_again_in_the_next_run() {
    // Goal: no App changes color because the user quit Flightdeck, whichever leads then.
    // Method: fill every color, keep them, and have the next run draw the Apps in reverse.
    let colors = BoardColors::default();
    let names = apps();
    colors.apps.give(&[stack(&names)]);

    let next = BoardColors::of_kept(&colors.kept(), &colors.kept_sizes());
    let reversed: Vec<_> = names.iter().rev().cloned().collect();
    next.apps.give(&[stack(&reversed)]);

    assert_eq!(colors_of(&next, &names), COLORS.map(Some));
}

#[test]
fn a_color_only_a_later_flightdeck_has_is_given_anew() {
    // Goal: going back to an older Flightdeck draws every App, each in one of its own colors.
    // Method: read a file with a kind of App, a color and a name this build does not know.
    let kept = [
        ("site:example.com", COLORS[1]),
        ("executable:node", "#123456"),
        ("rustc", COLORS[2]),
        ("bundle:Safari", COLORS[3]),
    ];
    let kept = kept.map(|(name, color)| (name.to_owned(), color.to_owned()));

    let colors = BoardColors::of_kept(&kept.into(), &SizesKept::new());
    colors.apps.give(&[stack(&[app("Mail"), app("Safari")])]);

    assert_eq!(colors.color((KeyKind::Bundle, b"Safari")), Some(COLORS[3]));
    assert_eq!(colors.color((KeyKind::Bundle, b"Mail")), Some(COLORS[0]));
    assert_eq!(colors.kept().len(), 2);
}

#[test]
fn an_app_first_drawn_in_one_place_has_that_color_in_the_other() {
    // Goal: the menu bar and the window never show one App in two colors, whichever draws it first.
    // Method: have the board beside the window's draw an App, then have the window draw another
    // before it, which would have taken the first color.
    let window = BoardColors::default();
    let beside = window.elsewhere();
    let (node, rustc) = (app("node"), app("rustc"));

    beside.apps.give(&[stack(std::slice::from_ref(&node))]);
    window.apps.give(&[stack(&[rustc.clone(), node.clone()])]);

    let both = [node, rustc];
    assert_eq!(
        colors_of(&window, &both),
        [Some(COLORS[0]), Some(COLORS[1])]
    );
    assert_eq!(colors_of(&beside, &both), colors_of(&window, &both));
}
