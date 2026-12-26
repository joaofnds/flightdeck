//! Goal: the menu bar's item takes no more room than what it shows, which never moves as its
//! numbers change.
//! Method: each test lays a choice out with letters and symbols of a known width.
use super::*;
use crate::menu_bar_choice::reading::Figure;

const MAC: Mac = Mac {
    cores: 18,
    memory_gigabytes: 48,
};

/// Every character is as wide as half the size of its text, and a symbol as it is tall.
struct Squares;

impl Ruler for Squares {
    fn number(&self, text: &str, size: f64, _weight: Text) -> f64 {
        let characters = u32::try_from(text.chars().count()).unwrap();
        f64::from(characters) * size / 2.0
    }

    fn symbol(&self, _name: &str, height: f64) -> f64 {
        height
    }
}

/// A choice that shows `shows` alone.
fn choice(shows: &[(Reading, Form)]) -> Choice {
    let mut choice = Choice::of_kept(&serde_json::json!({"readings": []}));
    for (reading, form) in shows {
        choice.of_mut(*reading).toggle(*form);
    }
    choice
}

fn laid(choice: &Choice) -> Layout {
    Layout::of(choice, MAC, false, &Squares)
}

/// Where each part of `layout` begins and how wide it is.
fn spans(layout: &Layout) -> Vec<(f64, f64)> {
    let pieces = layout.pieces.iter();
    pieces.map(|piece| (piece.left, piece.width)).collect()
}

#[test]
fn each_reading_stands_after_its_name_and_apart_from_the_next() {
    let layout = laid(&choice(&[
        (Reading::Memory, Form::Bar),
        (Reading::Graphics, Form::Bar),
    ]));

    assert_eq!(
        spans(&layout),
        [(6.0, 6.0), (16.0, 8.0), (32.0, 6.0), (42.0, 8.0)]
    );
    assert!((layout.width - 56.0).abs() < f64::EPSILON);
}

#[test]
fn bars_without_names_stand_close() {
    let mut choice = choice(&[
        (Reading::Processor, Form::Bar),
        (Reading::Memory, Form::Bar),
        (Reading::Graphics, Form::Bar),
    ]);
    choice.names = Names::None;

    assert_eq!(
        spans(&laid(&choice)),
        [(6.0, 7.0), (16.0, 7.0), (26.0, 7.0)]
    );
}

#[test]
fn compact_bars_stand_closer_still() {
    let mut choice = choice(&[(Reading::Memory, Form::Bar), (Reading::Graphics, Form::Bar)]);
    choice.names = Names::None;

    choice.spacing = Spacing::Compact;

    assert_eq!(spans(&laid(&choice)), [(6.0, 7.0), (15.0, 7.0)]);
}

#[test]
fn a_number_keeps_the_room_of_its_widest() {
    // "8.8 GB" has six characters of 6.5 points.
    let layout = laid(&choice(&[(Reading::Memory, Form::Number)]));

    assert_eq!(spans(&layout), [(6.0, 6.0), (16.0, 39.0)]);
}

#[test]
fn a_small_number_takes_less_room() {
    let mut choice = choice(&[(Reading::Memory, Form::Number)]);

    choice.text_size = TextSize::Small;

    // "8.8 GB" has six characters of 5.5 points.
    assert_eq!(spans(&laid(&choice)), [(6.0, 6.0), (16.0, 33.0)]);
}

#[test]
fn a_bar_for_each_core_takes_two_points_and_one_between() {
    let layout = laid(&choice(&[(Reading::Processor, Form::Cores)]));

    assert_eq!(spans(&layout), [(6.0, 6.0), (16.0, 53.0)]);
}

#[test]
fn a_room_holds_as_many_cores_as_it_was_laid_out_for() {
    assert_eq!(cores_within(cores_width(18)), 18);
}

#[test]
fn two_ways_stand_one_over_the_other() {
    // "↓ 888 MB/s" has ten characters of 4.5 points.
    let layout = laid(&choice(&[(Reading::Network, Form::Number)]));

    assert_eq!(spans(&layout), [(6.0, 6.0), (16.0, 45.0)]);
}

#[test]
fn both_ways_together_stand_on_one_line() {
    // "888 MB/s" has eight characters of 6.5 points.
    let mut choice = choice(&[(Reading::Network, Form::Number)]);
    choice.of_mut(Reading::Network).figure = Figure::Total;

    assert_eq!(spans(&laid(&choice)), [(6.0, 6.0), (16.0, 52.0)]);
}

#[test]
fn a_warning_moves_all_of_it_over() {
    let choice = choice(&[(Reading::Memory, Form::Bar)]);

    let layout = Layout::of(&choice, MAC, true, &Squares);

    assert_eq!(spans(&layout), [(28.0, 6.0), (38.0, 8.0)]);
    assert!((layout.width - laid(&choice).width - 22.0).abs() < f64::EPSILON);
}

#[test]
fn a_choice_of_nothing_leaves_a_symbol_to_click() {
    let layout = laid(&choice(&[]));

    let parts: Vec<_> = layout.pieces.iter().map(|piece| &piece.part).collect();
    assert_eq!(parts, [&Part::SymbolAlone]);
}
