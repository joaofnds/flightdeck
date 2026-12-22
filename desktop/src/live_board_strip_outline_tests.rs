//! The outline of the strip's gray areas.
use super::{BAND_HEIGHT, BAND_TOP, strip_outlines};

const WIDTH: f32 = 40.0;

#[test]
fn a_quiet_stretch_stands_on_the_bottom_of_the_band() {
    // Goal: an idle Mac draws a thin line at the bottom and nothing under or above it.
    // Method: draw forty idle parts and take the heights between the rounded corners.
    let outlines = strip_outlines(&[Some(0.0); 40], WIDTH);

    assert_eq!(outlines.len(), 1);
    let (along, back) = outlines[0].split_at(42);
    let between = |places: &[[f32; 2]]| -> Vec<f32> {
        (places.iter().filter(|[x, _]| (4.0..=36.0).contains(x)))
            .map(|[_, height]| *height)
            .collect()
    };
    let heights = between(along);
    assert_eq!(heights, vec![1.0; heights.len()]);
    assert_eq!(between(back), [0.0, 0.0]);
}

#[test]
fn a_busy_stretch_at_the_end_keeps_to_the_rounded_corner() {
    // Goal: the area never pokes out of the band's rounded bottom.
    // Method: draw a full last part and take the outline's lowest place at the very end.
    let mut columns = [Some(0.0); 40];
    columns[39] = Some(100.0);

    let outlines = strip_outlines(&columns, WIDTH);

    let ends = outlines[0].iter().filter(|[x, _]| *x == WIDTH);
    let heights: Vec<f32> = ends.map(|[_, height]| *height).collect();
    assert_eq!(heights, [BAND_HEIGHT - BAND_TOP, 4.0]);
}

#[test]
fn a_missing_stretch_draws_nothing() {
    // Goal: time without a reading leaves a gap, which an idle Mac does not.
    // Method: leave the middle twenty of forty parts without a reading.
    let mut columns = [Some(50.0); 40];
    columns[10..30].fill(None);

    let outlines = strip_outlines(&columns, WIDTH);

    assert_eq!(outlines.len(), 2);
    assert!(outlines[0].iter().all(|[x, _]| *x <= 10.0));
    assert!(outlines[1].iter().all(|[x, _]| *x >= 30.0));
}
