use gpui::{Bounds, point, px, size};

use super::{CoreLevel, core_at, core_bounds, core_color};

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
fn a_busier_core_is_brighter() {
    // Goal: brightness alone orders two stretches, and a core at rest still shows.
    // Method: the color at each tenth, whose channels rise together.
    let colors: Vec<_> = (0..=10_u8)
        .map(|tenth| core_color(f32::from(tenth) * 10.0))
        .collect();

    assert!(colors.is_sorted());
    assert_eq!(colors[0], 0x002c_3039);
    assert_eq!(colors[10], 0x00ae_b5c3);
    assert_eq!(core_color(140.0), colors[10]);
}
