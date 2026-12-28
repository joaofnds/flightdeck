use gpui::{Bounds, point, px, size};

use super::{CoreLevel, core_at, core_bounds, core_color};
use crate::contrast_tests::{GRAPHIC_RATIO, contrast};
use crate::live_board::ink;

fn levels() -> Vec<CoreLevel> {
    [("Super", 2), ("Performance", 4)]
        .map(|(name, cores)| CoreLevel {
            name: name.into(),
            cores,
        })
        .into()
}

#[test]
fn the_cores_of_a_level_stand_together_and_fill_the_plot() {
    // Goal: a reader finds a level at a glance, and no row leaves the plot.
    // Method: lay six cores of two levels out in a plot with room for the gap between them.
    let plot = Bounds::new(point(px(10.0), px(20.0)), size(px(100.0), px(66.0)));
    let levels = levels();
    let rows: Vec<_> = (0..6)
        .map(|core| core_bounds(plot, &levels, core))
        .collect();

    let step = |upper: usize| rows[upper + 1].top() - rows[upper].top();

    assert_eq!(rows[0].top(), plot.top());
    assert_eq!(step(0), px(10.0));
    assert_eq!(step(1), px(16.0));
    assert_eq!(step(4), px(10.0));
    assert_eq!(rows[5].bottom(), plot.bottom() - px(1.0));
}

#[test]
fn a_height_names_the_core_whose_row_it_is_in() {
    // Goal: the tooltip names the core under the pointer. Method: the middle of each row, the
    // gap between the levels and a height outside the plot.
    let plot = Bounds::new(point(px(0.0), px(20.0)), size(px(100.0), px(66.0)));
    let levels = levels();

    for core in 0..6 {
        let middle = core_bounds(plot, &levels, core).center().y;
        assert_eq!(core_at(plot, &levels, middle), Some(core));
    }
    assert_eq!(core_at(plot, &levels, px(43.0)), None);
    assert_eq!(core_at(plot, &levels, px(10.0)), None);
}

#[test]
fn a_busier_core_goes_from_green_over_yellow_to_red() {
    // Goal: the color alone says how busy a core was. Method: the hue of each tenth, which falls
    // from that of a leaf green to that of a coral red.
    let hues: Vec<_> = (0..=10_u8)
        .map(|tenth| hue(core_color(f32::from(tenth) * 10.0)))
        .collect();

    assert!(hues.is_sorted_by(|calmer, busier| calmer > busier));
    assert!(hues[0] > 110.0);
    assert!((40.0..60.0).contains(&hues[5]));
    assert!(hues[10] < 10.0);
    assert_eq!(core_color(140.0), core_color(100.0));
}

#[test]
fn a_core_at_rest_stands_out_from_one_nobody_read() {
    // Goal: a missing reading never looks like a core at rest. Method: compare the color of a core
    // at rest with the module, which shows where no reading was taken.
    assert!(contrast(core_color(0.0), ink::MODULE) >= GRAPHIC_RATIO);
}

/// The hue of a color that is no gray and in which blue never leads, in degrees from red.
fn hue(color: u32) -> f32 {
    let [_, red, green, blue] = color.to_be_bytes().map(f32::from);
    let spread = red.max(green) - red.min(green).min(blue);
    assert!(blue < red.max(green));
    if red > green {
        60.0 * (green - blue) / spread
    } else {
        120.0 + 60.0 * (blue - red) / spread
    }
}
