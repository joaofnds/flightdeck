//! Goal: no reader ever meets a part of a word. Method: move a word thirty pixels wide past the
//! ends of a room of a hundred, and read how much of it shows.
use super::*;

const FADE: Fade = Fade {
    over: 10.0,
    ground: 0,
};
const ROOM: Range<f64> = 0.0..100.0;

fn shows_from(start: f64) -> f64 {
    FADE.opacity(&(start..start + 30.0), &ROOM)
}

#[test]
fn a_word_clear_of_both_ends_shows_whole() {
    assert!(
        [10.0, 35.0, 60.0]
            .map(shows_from)
            .iter()
            .all(|shows| *shows >= 1.0)
    );
}

#[test]
fn a_word_an_end_would_cut_shows_not_at_all() {
    assert!(
        [-0.5, -30.0, 70.5, 100.0]
            .map(shows_from)
            .iter()
            .all(|shows| *shows <= 0.0)
    );
}

#[test]
fn a_word_near_an_end_fades_as_a_whole() {
    assert!(
        [5.0, 65.0]
            .map(shows_from)
            .iter()
            .all(|shows| (shows - 0.5).abs() < 1e-9)
    );
}
