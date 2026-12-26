//! Goal: a picture of the menu bar's item shows the colors the item has.
//! Method: each test gives one pixel as Core Graphics draws it and compares what is saved.
use image::Rgba;

use super::unmultiplied;

#[test]
fn a_white_layer_the_wallpaper_shows_through_stays_white() {
    assert_eq!(
        unmultiplied(Rgba([46, 46, 46, 46])),
        Rgba([255, 255, 255, 46])
    );
}

#[test]
fn a_color_nothing_shows_through_stays_as_it_is() {
    assert_eq!(
        unmultiplied(Rgba([18, 171, 239, 255])),
        Rgba([18, 171, 239, 255])
    );
}

#[test]
fn a_place_nothing_was_drawn_stays_empty() {
    assert_eq!(unmultiplied(Rgba([0, 0, 0, 0])), Rgba([0, 0, 0, 0]));
}
