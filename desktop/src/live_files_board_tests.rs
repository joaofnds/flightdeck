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
    colors.apps.give(&names, COLORS.len(), true);
    let late = app("late");
    let mut next = names[1..].to_vec();
    next.push(late.clone());

    colors.apps.give(&next, COLORS.len(), true);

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
    colors.apps.give(&names, COLORS.len(), true);
    let late = app("late");
    let color = |colors: &BoardColors, app: &AppKeyed| colors.color((app.0, &app.1));

    colors.single_out(Some(late.clone()));
    colors
        .apps
        .give(std::slice::from_ref(&late), COLORS.len(), true);

    assert!(color(&colors, &late).is_some());
    assert!(names.iter().all(|app| color(&colors, app).is_none()));

    colors.single_out(None);
    colors.apps.give(&names, COLORS.len(), true);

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
    colors.apps.give(&names, COLORS.len(), true);
    let without_second: Vec<_> = [&names[..1], &names[2..]].concat();
    colors.apps.give(&without_second, COLORS.len(), true);
    let late = app("late");
    let next = [&names[2..], std::slice::from_ref(&late)].concat();

    colors.apps.give(&next, COLORS.len(), true);

    assert_eq!(colors.color((names[0].0, &names[0].1)), Some(COLORS[0]));
    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[1]));
}

#[test]
fn a_look_at_another_range_leaves_every_app_its_color() {
    // Goal: the Apps of a range have the colors they had once the user comes back to it.
    // Method: fill every color, show another range whose Apps take most of them, and come back.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    colors.apps.give(&names, COLORS.len(), true);
    let others: Vec<_> = (0..COLORS.len() - 1)
        .map(|index| app(&format!("other {index}")))
        .collect();
    let elsewhere = [&names[3..4], others.as_slice()].concat();
    colors.apps.give(&elsewhere, COLORS.len(), false);
    assert_eq!(colors.color((names[0].0, &names[0].1)), None);

    let back: Vec<_> = names.iter().rev().cloned().collect();
    colors.apps.give(&back, COLORS.len(), false);

    let held: Vec<_> = names
        .iter()
        .map(|app| colors.color((app.0, &app.1)))
        .collect();
    assert_eq!(held, COLORS.map(Some));
}

#[test]
fn an_app_has_its_own_color_again_after_two_other_ranges() {
    // Goal: the way through other ranges back to one doesn't recolor it, though an App took
    // another's color in one of them.
    // Method: fill every color, give the second App's to a late one in the next range, draw both
    // without the first in the one after, and come back.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    let late = app("late");
    let with_late = |from: usize| [&names[from..], std::slice::from_ref(&late)].concat();
    let without_second = [&names[..1], &with_late(2)[..]].concat();
    let held = |colors: &BoardColors| -> Vec<_> {
        let held = names.iter().map(|app| colors.color((app.0, &app.1)));
        held.collect()
    };
    colors.apps.give(&names, COLORS.len(), false);

    colors.apps.give(&without_second, COLORS.len(), false);
    colors.apps.give(&with_late(1), COLORS.len(), false);
    assert_eq!(held(&colors)[1], Some(COLORS[0]));
    colors.apps.give(&names, COLORS.len(), false);

    assert_eq!(held(&colors), COLORS.map(Some));
}

#[test]
fn an_app_keeps_a_color_that_is_not_its_own_while_the_range_slides() {
    // Goal: nothing the reader follows is repainted as the graph moves on.
    // Method: give the first App's color to a late one, then a color to the first App again, and
    // let the late one go.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    let late = app("late");
    colors.apps.give(&names, COLORS.len(), true);
    let without_first = [&names[1..], std::slice::from_ref(&late)].concat();
    colors.apps.give(&without_first, COLORS.len(), true);
    let without_second = [&names[..1], &names[2..], std::slice::from_ref(&late)].concat();
    colors.apps.give(&without_second, COLORS.len(), true);
    let first = |colors: &BoardColors| colors.color((names[0].0, &names[0].1));
    assert_eq!(first(&colors), Some(COLORS[1]));

    let without_late = [&names[..1], &names[2..]].concat();
    colors.apps.give(&without_late, COLORS.len(), true);

    assert_eq!(first(&colors), Some(COLORS[1]));
}

#[test]
fn a_returning_app_leaves_a_color_that_is_drawn() {
    // Goal: an App never takes its old color from one a chart draws at the same time.
    // Method: fill every color, let another App take the first, and ask for both.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    colors.apps.give(&names, COLORS.len(), true);
    let late = app("late");
    let without_first = [&names[1..], std::slice::from_ref(&late)].concat();
    colors.apps.give(&without_first, COLORS.len(), true);

    let both = [names[0].clone(), late.clone()];
    colors.apps.give(&both, COLORS.len(), true);

    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[0]));
    assert_eq!(colors.color((names[0].0, &names[0].1)), Some(COLORS[1]));
}
