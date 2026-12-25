use super::{AppKeyed, BoardColors, COLORS, FIRSTS_MAX, KeyKind};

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
    // another's color in one of them. The late one is what moves where the two meet.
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
    assert_eq!(held(&colors)[1], Some(COLORS[1]));
    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[0]));
    colors.apps.give(&names, COLORS.len(), false);

    assert_eq!(held(&colors), COLORS.map(Some));
}

#[test]
fn two_apps_of_one_color_trade_it_no_more_once_they_met() {
    // Goal: a range looks the same whichever range the user comes back from.
    // Method: have an earlier run give two Apps one color, draw both, then each alone in another
    // range, and both again after each.
    let kept = ["bundle:kernel", "bundle:tool"].map(|name| (name.to_owned(), COLORS[4].to_owned()));
    let mut colors = BoardColors::of_kept(&kept.into());
    let both = [app("tool"), app("kernel")];
    let drawn = |colors: &mut BoardColors, wanted: &[AppKeyed]| -> Vec<_> {
        colors.apps.give(wanted, COLORS.len(), false);
        let drawn = wanted.iter().map(|app| colors.color((app.0, &app.1)));
        drawn.collect()
    };
    let met = drawn(&mut colors, &both);
    assert_eq!(met[0], Some(COLORS[4]));
    assert_ne!(met[1], Some(COLORS[4]));

    for (alone, app) in both.iter().enumerate() {
        assert_eq!(drawn(&mut colors, std::slice::from_ref(app)), [met[alone]]);
        assert_eq!(drawn(&mut colors, &both), met);
    }
}

#[test]
fn an_app_that_gave_way_on_another_page_keeps_the_color_it_got_there() {
    // Goal: an App has one color, not one for each page and range it is drawn in.
    // Method: have an earlier run give two Apps one color, draw one, add the other over the same
    // seconds as another page does, then draw both in another range and the other alone in a third.
    let kept = ["bundle:kernel", "bundle:tool"].map(|name| (name.to_owned(), COLORS[4].to_owned()));
    let mut colors = BoardColors::of_kept(&kept.into());
    let (kernel, tool) = (app("kernel"), app("tool"));
    let both = [tool.clone(), kernel.clone()];
    let drawn = |colors: &BoardColors, app: &AppKeyed| colors.color((app.0, &app.1));
    let alone = std::slice::from_ref(&kernel);
    colors.apps.give(alone, COLORS.len(), false);
    colors.apps.give(&both, COLORS.len(), true);
    let gave_way = drawn(&colors, &tool);
    assert_eq!(drawn(&colors, &kernel), Some(COLORS[4]));
    assert_ne!(gave_way, Some(COLORS[4]));

    colors.apps.give(&both, COLORS.len(), false);
    assert_eq!(drawn(&colors, &kernel), Some(COLORS[4]));
    assert_eq!(drawn(&colors, &tool), gave_way);

    colors.apps.give(&both[..1], COLORS.len(), false);
    assert_eq!(drawn(&colors, &tool), gave_way);
}

#[test]
fn an_app_known_for_longer_keeps_the_color_another_has_too() {
    // Goal: a tool that ran once doesn't recolor an App the user has seen since the start.
    // Method: fill every color, let a late App take the first's while that one rests, and draw
    // both in another range, the late one leading.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    let late = app("late");
    colors.apps.give(&names, COLORS.len(), true);
    let without_first = [&names[1..], std::slice::from_ref(&late)].concat();
    colors.apps.give(&without_first, COLORS.len(), true);
    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[0]));

    let both = [late.clone(), names[0].clone()];
    colors.apps.give(&both, COLORS.len(), false);

    assert_eq!(colors.color((names[0].0, &names[0].1)), Some(COLORS[0]));
    assert_ne!(colors.color((late.0, &late.1)), Some(COLORS[0]));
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

#[test]
fn an_app_has_its_color_again_in_the_next_run() {
    // Goal: no App changes color because the user quit Flightdeck, whichever leads then.
    // Method: fill every color, keep them, and have the next run draw the Apps in reverse.
    let mut colors = BoardColors::default();
    let names: Vec<_> = (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect();
    colors.apps.give(&names, COLORS.len(), false);

    let mut next = BoardColors::of_kept(&colors.kept());
    let reversed: Vec<_> = names.iter().rev().cloned().collect();
    next.apps.give(&reversed, COLORS.len(), false);

    let held: Vec<_> = names
        .iter()
        .map(|app| next.color((app.0, &app.1)))
        .collect();
    assert_eq!(held, COLORS.map(Some));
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

    let mut colors = BoardColors::of_kept(&kept.into());
    colors
        .apps
        .give(&[app("Mail"), app("Safari")], COLORS.len(), false);

    assert_eq!(colors.color((KeyKind::Bundle, b"Safari")), Some(COLORS[3]));
    assert_eq!(colors.color((KeyKind::Bundle, b"Mail")), Some(COLORS[0]));
    assert_eq!(colors.kept().len(), 2);
}

#[test]
fn an_app_drawn_often_outlives_the_many_drawn_once() {
    // Goal: the tools of a build, each with a name of its own, cannot take the color of an App the
    // user sees all day.
    // Method: draw one App in every other turn, and between them more Apps than are remembered.
    let mut colors = BoardColors::default();
    let often = app("often");
    colors
        .apps
        .give(std::slice::from_ref(&often), COLORS.len(), false);
    let first = colors.color((often.0, &often.1));
    for index in 0..=FIRSTS_MAX {
        let once = app(&format!("once {index}"));
        colors.apps.give(&[once, often.clone()], COLORS.len(), true);
    }

    let next = BoardColors::of_kept(&colors.kept());

    assert_eq!(next.apps.firsts.len(), FIRSTS_MAX);
    let place = next.apps.first(&often).map(|place| COLORS[place]);
    assert_eq!(place, first);
}
