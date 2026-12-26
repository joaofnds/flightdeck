//! Goal: a bar shows how much was read and whose it was, and asks for attention only when it is
//! due.
//! Method: each test paints one reading and compares what fills its bar.
use super::*;
use crate::menu_bar_choice::Reading;

const FIRST_APP: u32 = 0x005b_9bff;
const SECOND_APP: u32 = 0x00ff_b552;

fn showing(share: Option<f64>, level: Level) -> Showing {
    Showing {
        reading: Reading::Processor,
        share,
        cores: Vec::new(),
        level,
        number: Vec::new(),
        says: String::new(),
    }
}

fn half(level: Level, paint: Paint, ink: Ink) -> Vec<Slice> {
    slices(&showing(Some(0.5), level), paint, ink, None)
}

/// A slice from the foot up to half of the bar.
fn whole(color: u32) -> Vec<Slice> {
    vec![Slice {
        color,
        from: 0.0,
        to: 0.5,
    }]
}

#[test]
fn a_bar_in_ink_follows_the_menu_bar() {
    assert_eq!(
        half(Level::High, Paint::Ink, Ink::Light),
        whole(0x00ff_ffff)
    );
    assert_eq!(half(Level::High, Paint::Ink, Ink::Dark), whole(0));
}

#[test]
fn a_bar_of_the_users_own_color_keeps_it() {
    let own = Paint::Fixed(0x0012_abef);

    assert_eq!(half(Level::Critical, own, Ink::Dark), whole(0x0012_abef));
}

#[test]
fn a_bar_by_level_is_in_ink_as_long_as_nothing_is_wrong() {
    assert_eq!(half(Level::Usual, Paint::Level, Ink::Dark), whole(0));
}

#[test]
fn a_bar_by_level_changes_once_the_reading_is_high() {
    let high = half(Level::High, Paint::Level, Ink::Dark);

    assert_eq!(high, whole(HIGH_ON_LIGHT));
}

#[test]
fn a_reading_nobody_read_fills_nothing() {
    let missing = showing(None, Level::Usual);

    assert_eq!(slices(&missing, Paint::Ink, Ink::Light, None), []);
}

#[test]
fn a_change_too_small_to_see_is_none() {
    // A bar 18 points tall has 36 steps of half a point.
    let slice = |to: f64| Slice {
        color: 0,
        from: 0.0,
        to,
    };

    assert_eq!(slice(0.500).stepped(36.0), slice(0.505).stepped(36.0));
    assert_ne!(slice(0.500).stepped(36.0), slice(0.520).stepped(36.0));
}

mod by_app {
    use super::*;

    /// What fills half a bar of which each of two Apps had `shares`.
    fn filled(shares: [f64; 2]) -> Vec<(u32, f64)> {
        let [first, second] = shares;
        let apps = [
            AppShare {
                color: FIRST_APP,
                share: first,
            },
            AppShare {
                color: SECOND_APP,
                share: second,
            },
        ];
        let half = showing(Some(0.5), Level::Usual);
        let slices = slices(&half, Paint::Apps, Ink::Light, Some(&apps));
        slices.iter().map(|slice| (slice.color, slice.to)).collect()
    }

    #[test]
    fn each_app_fills_what_it_had_and_the_rest_is_gray() {
        assert_eq!(
            filled([0.5, 0.25]),
            [(FIRST_APP, 0.25), (SECOND_APP, 0.375), (OTHERS, 0.5)]
        );
    }

    #[test]
    fn an_app_too_small_to_see_joins_the_rest() {
        assert_eq!(filled([0.75, 0.05]), [(FIRST_APP, 0.375), (OTHERS, 0.5)]);
    }

    #[test]
    fn a_bar_is_gray_before_any_app_was_read() {
        let half = showing(Some(0.5), Level::Usual);

        assert_eq!(slices(&half, Paint::Apps, Ink::Light, None), whole(OTHERS));
    }
}
