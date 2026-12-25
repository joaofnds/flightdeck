//! Goal: no frame reaches the screen with the charts apart from the text around them, whichever of
//! the window's drawing and the layers macOS shows first.
//! Method: each test gives the page's layout frame by frame, and compares the surface each frame
//! draws the charts on.
use gpui::{Bounds, point, px, size};

use super::{Layout, Lying, Settling, Surface};

fn page(top: f32) -> Layout {
    page_of(top, 1)
}

fn page_of(top: f32, began: u64) -> Layout {
    let bounds = Bounds::new(point(px(10.0), px(top)), size(px(300.0), px(120.0)));
    Layout {
        viewport: size(px(1000.0), px(800.0)),
        scale: 2.0,
        charts: vec![Lying {
            key: "cpu".into(),
            card: Some(bounds),
            mask: bounds,
            plot: Some(bounds),
            began: Some(began),
            edge_began: Some(1),
        }],
    }
}

fn surfaces(settling: &mut Settling, tops: &[f32]) -> Vec<Surface> {
    tops.iter()
        .map(|top| settling.next(Some(page(*top))))
        .collect()
}

#[test]
fn a_page_that_stands_still_goes_to_the_layers_once_they_lie_under_it() {
    use Surface::{Both, Layers, Window};
    let mut settling = Settling::default();

    let drawn = surfaces(&mut settling, &[5.0; 8]);

    assert_eq!(
        drawn,
        [Window, Window, Window, Both, Both, Both, Layers, Layers]
    );
}

#[test]
fn a_page_that_scrolls_is_the_windows_from_its_first_frame_on() {
    let mut settling = Settling::default();
    surfaces(&mut settling, &[5.0; 8]);

    let drawn = surfaces(&mut settling, &[4.0, 3.0, 2.0, 1.0, 0.0]);

    assert_eq!(drawn, [Surface::Window; 5]);
}

#[test]
fn a_chart_that_shows_something_else_is_the_windows_from_that_frame_on() {
    let mut settling = Settling::default();
    surfaces(&mut settling, &[5.0; 8]);

    let drawn = [1, 2, 2].map(|began| settling.next(Some(page_of(5.0, began))));

    assert_eq!(drawn, [Surface::Layers, Surface::Window, Surface::Window]);
}

#[test]
fn a_page_no_layer_may_show_starts_over_when_one_may() {
    let mut settling = Settling::default();
    surfaces(&mut settling, &[5.0; 8]);

    let hidden = settling.next(None);
    let shown = settling.next(Some(page(5.0)));

    assert_eq!(hidden, Surface::Window);
    assert_eq!(shown, Surface::Window);
}
