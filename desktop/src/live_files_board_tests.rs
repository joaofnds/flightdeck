use super::{AppKeyed, BoardColors, COLORS, KeyKind, Layer, SizesKept};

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
