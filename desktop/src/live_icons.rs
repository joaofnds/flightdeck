//! The stroked icons of the window's controls.
use gpui::{AnyElement, PathBuilder, Pixels, Point, canvas, point, prelude::*, px};

const ICON_SIZE: f32 = 16.0;

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Back,
    Check,
    Chevron,
    Close,
    Earlier,
    Follow,
    Forward,
    Later,
    Pause,
    Settings,
    Warning,
    ZoomOut,
}

/// Draws `shape` in 16 pixels in the color of the text around it, its path given on a grid of 24
/// units.
pub(crate) fn icon(shape: Icon) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let unit = bounds.size.width / 24.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut path = PathBuilder::stroke(px(1.5));
            match shape {
                Icon::Back => icon_turn(&mut path, at, unit),
                Icon::Forward => icon_turn(&mut path, |x, y| at(24.0 - x, y), -unit),
                Icon::Earlier => {
                    icon_line(&mut path, [at(14.5, 6.5), at(9.0, 12.0), at(14.5, 17.5)]);
                }
                Icon::Check => icon_line(&mut path, [at(6.0, 12.5), at(10.5, 17.0), at(18.0, 7.5)]),
                Icon::Chevron => {
                    icon_line(&mut path, [at(6.5, 9.5), at(12.0, 15.0), at(17.5, 9.5)]);
                }
                Icon::Close => {
                    for (start, end) in [(6.5, 17.5), (17.5, 6.5)] {
                        path.move_to(at(start, 6.5));
                        path.line_to(at(end, 17.5));
                    }
                }
                Icon::Later => icon_line(&mut path, [at(9.5, 6.5), at(15.0, 12.0), at(9.5, 17.5)]),
                Icon::Follow => {
                    path.add_polygon(&[at(8.0, 5.0), at(19.0, 12.0), at(8.0, 19.0)], true);
                }
                Icon::Pause => {
                    for x in [9.0, 15.0] {
                        path.move_to(at(x, 6.0));
                        path.line_to(at(x, 18.0));
                    }
                }
                Icon::Settings => icon_settings(&mut path, at, unit),
                Icon::Warning => {
                    path.add_polygon(&[at(12.0, 3.5), at(21.5, 20.0), at(2.5, 20.0)], true);
                    for (start, end) in [(9.5, 14.0), (16.0, 17.5)] {
                        path.move_to(at(12.0, start));
                        path.line_to(at(12.0, end));
                    }
                }
                Icon::ZoomOut => icon_zoom_out(&mut path, at, unit),
            }
            match path.build() {
                Ok(path) => window.paint_path(path, window.text_style().color),
                Err(error) => eprintln!("icon path: {error}"),
            }
        },
    )
    .size(px(ICON_SIZE))
    .flex_shrink_0()
    .into_any_element()
}

fn icon_line(path: &mut PathBuilder, points: [Point<Pixels>; 3]) {
    path.move_to(points[0]);
    path.line_to(points[1]);
    path.line_to(points[2]);
}

/// An arrow that turns back to the left, or to the right where `unit` is negative and `at`
/// mirrors.
fn icon_turn(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    icon_line(path, [at(9.0, 4.5), at(4.5, 9.0), at(9.0, 13.5)]);
    path.move_to(at(5.0, 9.0));
    path.line_to(at(15.0, 9.0));
    let radii = point(unit.abs() * 4.5, unit.abs() * 4.5);
    path.arc_to(radii, px(0.0), false, unit > px(0.0), at(15.0, 18.0));
    path.line_to(at(10.5, 18.0));
}

/// Two sliders, the knob of the upper at its right and of the lower at its left.
fn icon_settings(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    let radii = point(unit * 2.5, unit * 2.5);
    for (row, knob) in [(8.0, 15.5), (16.0, 8.5)] {
        path.move_to(at(3.5, row));
        path.line_to(at(knob - 2.5, row));
        path.arc_to(radii, px(0.0), false, true, at(knob + 2.5, row));
        path.arc_to(radii, px(0.0), false, true, at(knob - 2.5, row));
        path.move_to(at(knob + 2.5, row));
        path.line_to(at(20.5, row));
    }
}

/// A magnifying glass of radius 7 holding a minus.
fn icon_zoom_out(path: &mut PathBuilder, at: impl Fn(f32, f32) -> Point<Pixels>, unit: Pixels) {
    let radii = gpui::point(unit * 7.0, unit * 7.0);
    path.move_to(at(3.0, 10.0));
    path.arc_to(radii, px(0.0), false, true, at(17.0, 10.0));
    path.arc_to(radii, px(0.0), false, true, at(3.0, 10.0));
    for (start, end) in [((15.0, 15.0), (21.0, 21.0)), ((7.0, 10.0), (13.0, 10.0))] {
        path.move_to(at(start.0, start.1));
        path.line_to(at(end.0, end.1));
    }
}
