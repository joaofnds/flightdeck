//! Goal: each press in the Menu bar section of Settings changes what the menu bar shows, and
//! nothing else.
//! Method: each test opens Settings, presses its controls and reads the choice they leave.
use gpui::TestAppContext;

use super::InputHarness;
use crate::live_launch::menu_bar_choice;
use crate::menu_bar_choice::reading::Figure;
use crate::menu_bar_choice::{Choice, Form, GraphWidth, Names, NumberColor, Paint, Reading};

/// Settings, tall enough to have every row in view.
fn opened(cx: &mut TestAppContext) -> InputHarness {
    let mut harness = InputHarness::setup(cx);
    let size = gpui::size(gpui::px(1100.0), gpui::px(2400.0));
    harness.driver.context.simulate_resize(size);
    harness.driver.click_settings_control("board-settings");
    harness
}

/// The choice once `presses` were made in Settings, one after the other.
fn chosen(cx: &mut TestAppContext, presses: &[&'static str]) -> Choice {
    let mut harness = opened(cx);
    for press in presses {
        harness.driver.click_settings_control(press);
    }

    let choice = harness.driver.context.read(menu_bar_choice);
    harness.teardown();
    choice
}

/// What a new user has, once `change` changed it.
fn usual(change: impl FnOnce(&mut Choice)) -> Choice {
    let mut choice = Choice::default();
    change(&mut choice);
    choice
}

#[gpui::test]
fn a_check_has_the_menu_bar_show_a_reading(cx: &mut TestAppContext) {
    let choice = chosen(cx, &["menu-bar-Power-Number"]);

    let expected = usual(|choice| choice.of_mut(Reading::Power).toggle(Form::Number));
    assert_eq!(choice, expected);
}

#[gpui::test]
fn a_check_pressed_again_takes_the_reading_away(cx: &mut TestAppContext) {
    let choice = chosen(cx, &["menu-bar-Memory-Bar"]);

    let expected = usual(|choice| choice.of_mut(Reading::Memory).toggle(Form::Bar));
    assert_eq!(choice, expected);
}

#[gpui::test]
fn a_figure_of_an_open_reading_is_its_own(cx: &mut TestAppContext) {
    let choice = chosen(
        cx,
        &[
            "menu-bar-Processor-Number",
            "menu-bar-Processor-look",
            "menu-bar-Processor-number Percent",
        ],
    );

    let expected = usual(|choice| {
        let processor = choice.of_mut(Reading::Processor);
        processor.toggle(Form::Number);
        processor.figure = Figure::Percent;
    });
    assert_eq!(choice, expected);
}

/// Whether an open Network offers what its number counts, once `presses` were made in Settings.
fn network_counts(cx: &mut TestAppContext, presses: &[&'static str]) -> bool {
    let mut harness = opened(cx);
    for press in presses.iter().chain(&["menu-bar-Network-look"]) {
        harness.driver.click_settings_control(press);
    }

    let together = harness
        .driver
        .context
        .debug_bounds("menu-bar-Network-number Together");
    harness.teardown();
    together.is_some()
}

#[gpui::test]
fn a_reading_without_its_number_offers_nothing_to_count(cx: &mut TestAppContext) {
    assert!(!network_counts(cx, &[]));
}

#[gpui::test]
fn a_graph_of_two_ways_offers_to_draw_them_together(cx: &mut TestAppContext) {
    assert!(network_counts(cx, &["menu-bar-Network-Graph"]));
}

#[gpui::test]
fn a_color_of_an_open_reading_is_its_own(cx: &mut TestAppContext) {
    let choice = chosen(cx, &["menu-bar-Memory-look", "menu-bar-Memory-Purple"]);

    let expected = usual(|choice| {
        choice.of_mut(Reading::Memory).paint = Paint::Fixed(0x00b5_8cff);
    });
    assert_eq!(choice, expected);
}

#[gpui::test]
fn a_number_alone_takes_a_color_once_numbers_have_their_readings(cx: &mut TestAppContext) {
    let choice = chosen(
        cx,
        &[
            "menu-bar-Number color-Reading's own",
            "menu-bar-Power-Number",
            "menu-bar-Power-look",
            "menu-bar-Power-Orange",
        ],
    );

    let expected = usual(|choice| {
        choice.number_color = NumberColor::Reading;
        let power = choice.of_mut(Reading::Power);
        power.toggle(Form::Number);
        power.paint = Paint::Fixed(0x00ff_a64d);
    });
    assert_eq!(choice, expected);
}

#[gpui::test]
fn a_reading_changes_places_without_a_drag(cx: &mut TestAppContext) {
    let choice = chosen(cx, &["menu-bar-Memory-look", "menu-bar-Memory-Move left"]);

    let first = choice.readings().first().unwrap().reading;
    assert_eq!(first, Reading::Memory);
}

#[gpui::test]
fn a_row_sets_what_every_reading_shares(cx: &mut TestAppContext) {
    let choice = chosen(cx, &["menu-bar-Names-Symbols", "menu-bar-Graph width-Wide"]);

    let expected = usual(|choice| {
        choice.names = Names::Symbols;
        choice.graph_width = GraphWidth::Wide;
    });
    assert_eq!(choice, expected);
}

#[gpui::test]
fn a_reset_brings_back_what_flightdeck_ships(cx: &mut TestAppContext) {
    let choice = chosen(cx, &["menu-bar-Names-Symbols", "Reset menu bar"]);

    assert_eq!(choice, Choice::default());
}
