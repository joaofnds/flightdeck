//! Goal: every reading has a symbol to stand beside it, and a number keeps the room it is given.
//! Method: each test asks the Mac it runs on for its own symbols and letters.
use super::*;
use crate::menu_bar_choice::Reading;
use crate::menu_bar_layout::{SYMBOL_ALONE, SYMBOL_HEIGHT};

#[test]
fn macos_has_the_symbol_of_every_reading() {
    let names = Reading::ALL.iter().map(|reading| reading.symbol());
    let names = names.chain([SYMBOL_ALONE]);

    let missing: Vec<_> = names
        .filter(|name| symbol(name, SYMBOL_HEIGHT).is_none())
        .collect();

    assert_eq!(missing, Vec::<&str>::new());
}

#[test]
fn every_digit_is_as_wide() {
    let width = |text: &str| ScreenRuler.number(text, 13.0, Text::Bold);

    assert_eq!(width("11.1").to_bits(), width("88.8").to_bits());
}
