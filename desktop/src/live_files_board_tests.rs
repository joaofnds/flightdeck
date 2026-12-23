use super::{BoardColors, COLORS, KeyKind, colors_assign};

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
    colors_assign(&mut colors.apps, &names, COLORS.len());
    let late = app("late");
    let mut next = names[1..].to_vec();
    next.push(late.clone());

    colors_assign(&mut colors.apps, &next, COLORS.len());

    assert_eq!(colors.color((late.0, &late.1)), Some(COLORS[0]));
    assert_eq!(colors.color((names[1].0, &names[1].1)), Some(COLORS[1]));
    assert_eq!(colors.color((names[0].0, &names[0].1)), None);
}
