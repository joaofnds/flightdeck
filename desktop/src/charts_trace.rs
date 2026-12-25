//! A single outline supplies both the stroke and the fill. Work is proportional to visible
//! bends, with a fixed limit on the cuts between any two observations.
use super::{CurveLook, RunPoint};
use gpui::{Pixels, Point, point, px};

/// How the curve of a line alone comes into a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bend {
    /// In the direction it leaves it, which the next point decides, so the curve is smooth and
    /// what it draws up to a point waits for the next.
    WithNext,
    /// Straight from the point before, so it never waits. Points of many seconds stand close
    /// enough that the bend between them is hard to see, and waiting for one takes long.
    WithLast,
}

/// The line and base of the curve through `points`, cut finely enough to look smooth.
pub(super) fn outline(look: CurveLook, points: &[RunPoint], bend: Bend) -> Vec<RunPoint> {
    assert!(points.len() > 1);
    let mut outline = Vec::with_capacity(points.len() * 2);
    outline.push(points[0]);
    for index in 1..points.len() {
        outline_extend(&mut outline, points, index, (look.layered, bend));
    }

    outline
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
    (stacked, bend): (bool, Bend),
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
        let next = points.get(index + 1).filter(|_| bend == Bend::WithNext);
        let arrive = next.map_or(rise, |next| width * tangent(left.top, right.top, next.top));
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
    fn a_curve_drawn_without_its_next_point_stays_as_it_is_when_that_one_comes() {
        // Goal: a chart whose points stand for many seconds draws each as soon as it is there, and
        // the next changes nothing the user saw. Method: draw a climb before and after the point
        // that turns it around.
        let points = [
            reading(0.0, 100.0, 100.0),
            reading(5.0, 100.0, 100.0),
            reading(10.0, 0.0, 100.0),
            reading(15.0, 100.0, 100.0),
        ];
        let look = CurveLook {
            tint: 0,
            ink: 0,
            width: 1.0,
            layered: false,
            opacity: 0.0,
        };

        let before = outline(look, &points[..3], Bend::WithLast);
        let after = outline(look, &points, Bend::WithLast);

        assert_eq!(before, after[..before.len()]);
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
            outline_extend(&mut outline, &points, index, (false, Bend::WithNext));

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
            outline_extend(&mut outline, &jump, 1, (true, Bend::WithNext));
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

        outline_extend(&mut below, &lower, 1, (true, Bend::WithNext));
        outline_extend(&mut above, &upper, 1, (true, Bend::WithNext));

        assert_eq!(above.len(), below.len());
        assert!(above.len() > 1);
        for (high, low) in above.iter().zip(below) {
            assert_eq!(high.bottom, low.top);
            assert!(high.top.y <= high.bottom.y);
        }
    }
}
