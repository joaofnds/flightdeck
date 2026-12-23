use super::{AppKeyed, BoardColors, COLORS, KeyKind};

fn app(name: &str) -> (KeyKind, Vec<u8>) {
    (KeyKind::Bundle, name.as_bytes().to_vec())
}

#[test]
fn an_app_keeps_its_color_until_another_needs_it() {
    // Goal: a color never moves to another App while a chart still draws its owner.
    // Method: fill every color, then ask for one more App in place of the last.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    colors.apps.give(&names, COLORS.len());
    let late = app("late");
    let mut next = names[1..].to_vec();
    next.push(late.clone());

    colors.apps.give(&next, COLORS.len());

    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[0]));
    assert_eq!(colors.color((names[1].0, &names[1].1)), Some(COLORS[1]));
    assert_eq!(colors.color((names[0].0, &names[0].1)), None);
}

#[test]
fn the_apps_have_their_colors_again_once_the_one_singled_out_is_let_go() {
    // Goal: singling out an App no chart drew leaves every App with the color it had.
    // Method: fill every color, single out one more App, and let it go.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    colors.apps.give(&names, COLORS.len());
    let late = app("late");
    let color = |colors: &BoardColors, app: &AppKeyed| colors.color((app.0, &app.1));

    colors.single_out(Some(late.clone()));
    colors.apps.give(std::slice::from_ref(&late), COLORS.len());

    assert!(color(&colors, &late).is_some());
    assert!(names.iter().all(|app| color(&colors, app).is_none()));

    colors.single_out(None);
    colors.apps.give(&names, COLORS.len());

    let held: Vec<_> = names.iter().map(|app| color(&colors, app)).collect();
    assert_eq!(held, COLORS.map(Some));
}

#[test]
fn the_app_gone_for_longest_gives_its_color_up_first() {
    // Goal: an App that stops for a moment, as the tools of a build do, has its color again.
    // Method: fill every color, let the second App rest before the first, and ask for one more.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    colors.apps.give(&names, COLORS.len());
    let without_second: Vec<_> = [&names[..1], &names[2..]].concat();
    colors.apps.give(&without_second, COLORS.len());
    let late = app("late");
    let next = [&names[2..], std::slice::from_ref(&late)].concat();

    colors.apps.give(&next, COLORS.len());

    assert_eq!(colors.color((names[0].0, &names[0].1)), Some(COLORS[0]));
    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[1]));
}
