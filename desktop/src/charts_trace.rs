//! A single outline supplies both the stroke and the fill. Work is proportional to visible
//! bends, with a fixed limit on the cuts between any two observations.
use super::{CurveLook, CurvePaths, RunPoint, built_path, curve_fill};
use gpui::{Bounds, Path, PathBuilder, Pixels, Point, point, px};

pub(super) const DASH: f32 = 6.0;
pub(super) const GAP: f32 = 4.0;

pub(super) fn curve_paths(
    look: CurveLook,
    points: &[RunPoint],
    plot: Bounds<Pixels>,
    dash_phase: Pixels,
) -> CurvePaths {
    if let [point] = points {
        return CurvePaths {
            dash_phases: std::rc::Rc::default(),
            dot: Some(point.top),
            stroke: None,
            area: None,
        };
    }
    let Outline {
        points: outline,
        phases,
    } = outline(look, points, plot.right(), dash_phase);

    let stroke = if look.dashed {
        // GPUI starts with a full dash. Begin the pattern offscreen by
        // the distance already travelled in the current dash and gap.
        let width = px(look.width);
        let mut dashed = PathBuilder::stroke(width).dash_array(&[px(DASH), px(GAP)]);
        dashed.move_to(outline[0].top - point(dash_phase, Pixels::ZERO));
        if dash_phase > Pixels::ZERO {
            dashed.line_to(outline[0].top);
        }
        for sample in &outline[1..] {
            dashed.line_to(sample.top);
        }
        built_path(dashed)
    } else {
        stroke(&outline, look.width / 2.0)
    };
    let area = if look.dashed || look.opacity <= 0.0 {
        None
    } else {
        fill_between(&outline).map(|path| {
            let fill = curve_fill(look, plot, path.bounds);
            (path, fill)
        })
    };

    CurvePaths {
        dash_phases: phases.into(),
        dot: None,
        stroke,
        area,
    }
}

/// The line and base of one curve, cut finely enough to look smooth, with how far into the
/// dash pattern a dashed line is at each of its readings.
pub(super) struct Outline {
    pub points: Vec<RunPoint>,
    phases: Vec<Pixels>,
}

/// The outline through `points` on a plot whose right edge is at `right`.
pub(super) fn outline(
    look: CurveLook,
    points: &[RunPoint],
    right: Pixels,
    dash_phase: Pixels,
) -> Outline {
    assert!(points.len() > 1);
    let mut outline = Vec::with_capacity(points.len() * 2);
    let mut phases = Vec::new();
    if look.dashed {
        phases.reserve_exact(points.len());
        phases.push(dash_phase);
    }
    outline.push(points[0]);
    for index in 1..points.len() {
        let start = outline.len() - 1;
        outline_extend(&mut outline, points, index, look.layered, right);
        if look.dashed {
            let mut distance = f32::from(phases[index - 1]);
            for pair in outline[start..].windows(2) {
                let step = pair[1].top - pair[0].top;
                distance += f32::from(step.x).hypot(f32::from(step.y));
            }
            phases.push(px(distance % (DASH + GAP)));
        }
    }

    Outline {
        points: outline,
        phases,
    }
}

/// The slope shared by two adjacent intervals. The harmonic mean is at most twice the
/// shallower slope, so the cubic stays between its endpoints. At a reversal the tangent
/// is horizontal. A zero width can occur when two ticks land in the same wall second.
fn tangent(left: Point<Pixels>, middle: Point<Pixels>, right: Point<Pixels>) -> f32 {
    let before = f32::from(middle.x - left.x);
    let after = f32::from(right.x - middle.x);
    let rise = f32::from(middle.y - left.y);
    let next = f32::from(right.y - middle.y);
    if rise * next <= 0.0 || before <= 0.0 || after <= 0.0 {
        return 0.0;
    }

    2.0 * rise * next / (before * next + after * rise)
}

/// A stack's curve strays from a straight line by at most a tenth of its width, so a narrower
/// one stays within half a point of it.
const STACK_CURVE_WIDTH_MIN: f32 = 4.0;

/// A cubic with uniformly spaced horizontal controls, expressed relative to the chord.
/// Stacks use the same easing for both edges of every layer so they cannot cross.
fn outline_extend(
    outline: &mut Vec<RunPoint>,
    points: &[RunPoint],
    index: usize,
    stacked: bool,
    edge: Pixels,
) {
    let left = points[index - 1];
    let right = points[index];
    let width = f32::from(right.top.x - left.top.x);
    let rise = f32::from(right.top.y - left.top.y);
    let base = f32::from(right.bottom.y - left.bottom.y);
    let straight = if stacked {
        width < STACK_CURVE_WIDTH_MIN
    } else {
        width <= 2.0
    };
    if straight || (rise == 0.0 && base == 0.0) {
        outline.push(right);
        return;
    }

    let (leave, arrive) = if stacked {
        (0.0, 0.0)
    } else {
        let leave = if index > 1 {
            width * tangent(points[index - 2].top, left.top, right.top)
        } else {
            rise
        };
        let arrive = match points.get(index + 1) {
            Some(next) => {
                let slope = width * tangent(left.top, right.top, next.top);
                // Only let a new neighbour bend the preceding segment as
                // the stretch to that neighbour comes into view.
                if next.top.x > edge && next.top.x > right.top.x {
                    let shown = ((edge - right.top.x) / (next.top.x - right.top.x)).max(0.0);
                    rise + shown * (slope - rise)
                } else {
                    slope
                }
            }
            None => rise,
        };
        (leave, arrive)
    };
    let pieces = if stacked {
        // Adjacent layers must put their cuts in exactly the same places.
        if width < 9.0 { 4 } else { 8 }
    } else {
        outline_pieces(width, rise, leave, arrive)
    };

    for step in 1..pieces {
        let share = f32::from(step) / f32::from(pieces);
        let rest = 1.0 - share;
        let progress = share * share * (3.0 - 2.0 * share);
        let height = rise * progress + share * rest * (rest * leave - share * arrive);
        let x = left.top.x + px(width * share);
        outline.push(RunPoint {
            top: point(x, left.top.y + px(height)),
            bottom: point(x, left.bottom.y + px(base * progress)),
        });
    }
    outline.push(right);
}

/// Spend vertices on changes of slope. Project the larger endpoint curvature onto the
/// normal of the chord so a narrow, nearly vertical spike costs less than a wide bend.
fn outline_pieces(width: f32, rise: f32, leave: f32, arrive: f32) -> u16 {
    let start = leave - rise;
    let end = arrive - rise;
    let bend = (2.0 * start + end).abs().max((start + 2.0 * end).abs());
    let normal = width / (width * width + rise * rise).sqrt();
    let error = 0.25 * bend * normal;
    if error <= 0.18 {
        return 1;
    }

    num_traits::ToPrimitive::to_u16(&(error / 0.18).sqrt().ceil())
        .map_or(24, |count| count.clamp(3, 24))
}

type Position = Point<Pixels>;

fn triangle(path: &mut Path<Pixels>, corners: (Position, Position, Position)) {
    let whole = point(0.0, 1.0);
    path.push_triangle(corners, (whole, whole, whole));
}

/// Join consecutive perpendicular cross sections into a ribbon. At a tight turn a long
/// miter would add a false peak. Round the outside of that corner through its bisector.
fn stroke(outline: &[RunPoint], radius: f32) -> Option<Path<Pixels>> {
    let mut path = Path::new(outline[0].top);
    path.vertices.reserve_exact(6 * (outline.len() - 1));
    let mut previous = None;
    for pair in outline.windows(2) {
        let left = pair[0].top;
        let right = pair[1].top;
        let Some(normal) = stroke_normal(left, right, radius) else {
            continue;
        };

        if let Some((start, offset, before)) = previous {
            let (end, join) = stroke_join(&mut path, left, before, normal, radius);
            stroke_strip(&mut path, start, offset, left, end);
            previous = Some((left, join, normal));
        } else {
            previous = Some((left, normal, normal));
        }
    }

    if let Some((start, offset, normal)) = previous {
        stroke_strip(&mut path, start, offset, outline.last()?.top, normal);
    }
    (!path.vertices.is_empty()).then_some(path)
}

fn stroke_normal(left: Position, right: Position, radius: f32) -> Option<Position> {
    let across = f32::from(right.x - left.x);
    let down = f32::from(right.y - left.y);
    let length = (across * across + down * down).sqrt();
    if length == 0.0 {
        return None;
    }

    let scale = radius / length;
    Some(point(px(-down * scale), px(across * scale)))
}

fn stroke_join(
    path: &mut Path<Pixels>,
    center: Position,
    before: Position,
    after: Position,
    radius: f32,
) -> (Position, Position) {
    let sum = before + after;
    let squared = f32::from(sum.x).powi(2) + f32::from(sum.y).powi(2);
    if squared >= radius * radius {
        let miter = sum * (2.0 * radius * radius / squared);
        return (miter, miter);
    }

    let turn = f32::from(after.x - before.x).signum();
    let outer = if squared > 0.0 {
        sum * (turn * radius / squared.sqrt())
    } else {
        point(px(0.0), px(turn * radius))
    };
    triangle(path, (center, center + before * turn, center + outer));
    triangle(path, (center, center + outer, center + after * turn));
    (before, after)
}

fn stroke_strip(
    path: &mut Path<Pixels>,
    left: Position,
    start: Position,
    right: Position,
    end: Position,
) {
    triangle(path, (left + start, left - start, right + end));
    triangle(path, (left - start, right - end, right + end));
}

/// Cut through a sign change at zero so neither half of a charge or discharge is
/// double-painted. Start the gradient at the first piece that actually has height.
fn fill_between(outline: &[RunPoint]) -> Option<Path<Pixels>> {
    let mut area = None;
    for pair in outline.windows(2) {
        let [left, right] = [pair[0], pair[1]];
        let start = left.bottom.y - left.top.y;
        let end = right.bottom.y - right.top.y;
        if start == px(0.0) && end == px(0.0) {
            continue;
        }

        let path = area.get_or_insert_with(|| {
            let mut path = Path::new(left.top);
            path.vertices.reserve_exact(6 * (outline.len() - 1));
            path
        });
        if f32::from(start) * f32::from(end) < 0.0 {
            let crossing = left.top + (right.top - left.top) * (start / (start - end));
            triangle(path, (left.top, left.bottom, crossing));
            triangle(path, (right.top, right.bottom, crossing));
        } else {
            triangle(path, (left.top, left.bottom, right.top));
            triangle(path, (left.bottom, right.bottom, right.top));
        }
    }
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(x: f32, top: f32, bottom: f32) -> RunPoint {
        RunPoint {
            top: point(px(x), px(top)),
            bottom: point(px(x), px(bottom)),
        }
    }

    #[test]
    fn a_reversal_does_not_change_the_visible_climb_before_it_enters() {
        // Compare the cuts of a rising segment before and after the next point
        // arrives just outside the plot.
        let points = [
            reading(0.0, 100.0, 100.0),
            reading(5.0, 100.0, 100.0),
            reading(10.0, 0.0, 100.0),
            reading(15.0, 100.0, 100.0),
        ];
        let mut before = Vec::new();
        let mut after = Vec::new();

        outline_extend(&mut before, &points[..3], 2, false, px(10.0));
        outline_extend(&mut after, &points, 2, false, px(10.0));

        assert_eq!(before, after);
    }

    #[test]
    fn bends_follow_uneven_readings_without_adding_extrema() {
        // Cross a sharp change of slope, a repeated time and a reversal.
        let points = [
            reading(0.0, 60.0, 100.0),
            reading(25.0, 55.0, 100.0),
            reading(28.0, 5.0, 100.0),
            reading(28.0, 2.0, 100.0),
            reading(80.0, 90.0, 100.0),
            reading(85.0, 90.0, 100.0),
        ];
        let mut outline = vec![points[0]];
        for index in 1..points.len() {
            let start = outline.len() - 1;
            outline_extend(&mut outline, &points, index, false, px(100.0));

            let end = points[index].top;
            assert_eq!(outline.last().unwrap().top, end);
            let falling = end.y > points[index - 1].top.y;
            for pair in outline[start..].windows(2) {
                let left = pair[0].top;
                let right = pair[1].top;
                assert!(left.x <= right.x);
                assert!(if falling {
                    left.y <= right.y
                } else {
                    left.y >= right.y
                });
            }
        }
        assert!(outline.len() > points.len());
    }

    #[test]
    fn a_stack_of_close_points_draws_straight_between_them() {
        // Goal: five minutes of twelve Apps across the board's widest plot stand 2.3 points
        // apart, and cutting each stretch in four made shapes four times as heavy for a
        // difference under half a point. Method: draw a jump between two points under four
        // apart and between two that are four apart, and count the cuts.
        let cuts = |width: f32| {
            let jump = [reading(0.0, 90.0, 100.0), reading(width, 10.0, 100.0)];
            let mut outline = Vec::new();
            outline_extend(&mut outline, &jump, 1, true, px(100.0));
            outline.len()
        };

        assert_eq!(cuts(3.9), 1);
        assert_eq!(cuts(4.0), 4);
    }

    #[test]
    fn neighbouring_layers_share_the_bend_even_when_one_tapers_to_nothing() {
        // Compare both sides of the same boundary at every cut.
        let lower = [reading(0.0, 90.0, 100.0), reading(40.0, 10.0, 100.0)];
        let upper = [reading(0.0, 5.0, 90.0), reading(40.0, 10.0, 10.0)];
        let mut below = Vec::new();
        let mut above = Vec::new();

        outline_extend(&mut below, &lower, 1, true, px(100.0));
        outline_extend(&mut above, &upper, 1, true, px(100.0));

        assert_eq!(above.len(), below.len());
        assert!(above.len() > 1);
        for (high, low) in above.iter().zip(below) {
            assert_eq!(high.bottom, low.top);
            assert!(high.top.y <= high.bottom.y);
        }
    }
}
