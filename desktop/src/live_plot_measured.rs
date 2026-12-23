//! Where a chart's plot lies in the window, and where the curves it carries stand now, which the
//! pointer needs between two drawings of the plot.
use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels};
use num_traits::ToPrimitive;

use super::{Frame, Motion};
use crate::charts;

/// How long past the moment a second reaches the pointer the page asks for it, so rounding never
/// finds the second before it there.
const CROSSED: Duration = Duration::from_millis(1);

/// The bounds a plot was last laid out in, and the slide its curves are on.
#[derive(Default)]
pub(crate) struct Measured {
    rest: Cell<Bounds<Pixels>>,
    slide: Cell<Option<Motion>>,
    carried: Cell<bool>,
}

impl Measured {
    /// Where the plot lies, and its curves come to rest.
    pub(crate) fn rest(&self) -> Bounds<Pixels> {
        self.rest.get()
    }

    /// The bounds in which the curves on screen at `now` would be at rest.
    pub(crate) fn at(&self, now: Instant) -> Bounds<Pixels> {
        let mut bounds = self.rest.get();
        bounds.origin.x += self
            .frame(now)
            .offset(charts::plot_bounds(bounds).size.width);
        bounds
    }

    pub(crate) fn frame(&self, now: Instant) -> Frame {
        self.slide
            .get()
            .map_or(Frame::Still, |motion| motion.frame(now))
    }

    /// How long after `now` the slide brings the next second to `x`, none where it ends first.
    pub(crate) fn crossing(&self, now: Instant, x: Pixels) -> Option<Duration> {
        let Frame::Slide {
            span,
            remaining,
            time_left,
        } = self.frame(now)
        else {
            return None;
        };

        let plot = charts::plot_bounds(self.at(now));
        let second = (x - plot.left()) / plot.size.width * span.to_f32()?;
        let ahead = second.floor() + 1.0 - second;
        (ahead < remaining)
            .then(|| Duration::from_secs_f32(time_left * ahead / remaining) + CROSSED)
    }

    pub(crate) fn lay(&self, bounds: Bounds<Pixels>) {
        self.rest.set(bounds);
    }

    /// Whether a layer shows the plot, and so the line at the pointer over it.
    pub(crate) fn carried(&self) -> bool {
        self.carried.get()
    }

    pub(crate) fn carry(&self, carried: bool) {
        self.carried.set(carried);
    }

    pub(super) fn slide(&self, motion: Option<Motion>) {
        self.slide.set(motion);
    }
}
