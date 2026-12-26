//! A bar and a ring of the menu bar, each on layers macOS moves by itself.
use std::f64::consts::{FRAC_PI_2, TAU};

use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{NSArray, NSNumber};
use objc2_quartz_core::{CALayer, CAShapeLayer};

use crate::live_plot::stage::color;
use crate::menu_bar_choice::Track;
use crate::menu_bar_paint::{Ink, Slice};

const BAR_RADIUS: CGFloat = 2.0;
const RING_WIDTH: CGFloat = 3.0;
/// The least a reading fills, in steps of half a point.
const STEPS_MIN: f64 = 2.0;
/// How much of the menu bar's ink shows how far a reading could reach, on any wallpaper.
pub(super) const GROUND_ALPHA: CGFloat = 0.18;
pub(super) const OUTLINE_ALPHA: CGFloat = 0.55;
/// How long each dash of a missing reading's outline is, and each gap.
pub(super) const DASH: f64 = 2.0;

/// A bar or a ring.
pub(super) struct Gauge {
    shape: Shape,
    /// How far it could reach.
    ground: Retained<CAShapeLayer>,
    /// Its edge, dashed where nobody read it.
    outline: Retained<CAShapeLayer>,
    fills: Vec<(Retained<CAShapeLayer>, Slice)>,
    holder: Retained<CALayer>,
    /// What `track` last gave the ground and the outline.
    tracked: Option<(Track, Ink, bool)>,
    room: CGSize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Bar,
    Ring,
}

impl Gauge {
    /// An empty one that fills `room`.
    pub(super) fn new(parent: &CALayer, shape: Shape, room: CGRect) -> Self {
        let holder = CALayer::new();
        holder.setFrame(room);
        parent.addSublayer(&holder);
        if shape == Shape::Bar {
            holder.setCornerRadius(BAR_RADIUS);
            holder.setMasksToBounds(true);
        }
        let ground = shape_layer(&holder);
        let outline = shape_layer(&holder);
        outline.setLineWidth(1.0);
        match shape {
            Shape::Bar => {
                ground.setPath(Some(&rounded(room.size, 0.0)));
                outline.setPath(Some(&rounded(room.size, 0.5)));
            }
            Shape::Ring => {
                ground.setPath(Some(&circle(room.size)));
                ground.setLineWidth(RING_WIDTH);
                outline.setPath(Some(&circle(room.size)));
            }
        }
        Self {
            shape,
            ground,
            outline,
            fills: Vec::new(),
            holder,
            tracked: None,
            room: room.size,
        }
    }

    /// Fills it with `slices`, none where nobody read it. Each change of a layer has macOS move it,
    /// so a layer that would look the same stays as it is.
    pub(super) fn fill(&mut self, slices: &[Slice]) {
        for (fill, _) in self.fills.drain(slices.len().min(self.fills.len())..) {
            fill.removeFromSuperlayer();
        }
        let steps = self.steps();
        let last = slices.len().saturating_sub(1);
        for (index, slice) in slices.iter().enumerate() {
            let mut slice = slice.stepped(steps);
            if index == last {
                // A Mac at rest does not look like one nobody read.
                slice.to = slice.to.max(slice.from + STEPS_MIN / steps);
            }
            match self.fills.get_mut(index) {
                Some((_, shown)) if *shown == slice => continue,
                Some((_, shown)) => *shown = slice,
                None => self.fills.push((self.fill_layer(), slice)),
            }
            self.fill_with(&self.fills[index].0, slice);
        }
    }

    /// How many steps of half a point it is long.
    fn steps(&self) -> f64 {
        let length = match self.shape {
            Shape::Bar => self.room.height,
            Shape::Ring => TAU * radius(self.room),
        };
        (length * 2.0).round()
    }

    fn fill_layer(&self) -> Retained<CAShapeLayer> {
        let fill = shape_layer(&self.holder);
        fill.setContentsScale(self.ground.contentsScale());
        if self.shape == Shape::Ring {
            fill.setPath(Some(&circle(self.room)));
            fill.setLineWidth(RING_WIDTH);
        }
        fill
    }

    fn fill_with(&self, fill: &CAShapeLayer, slice: Slice) {
        let paint = color(slice.color);
        match self.shape {
            Shape::Bar => {
                let [from, to] = [slice.from, slice.to].map(|end| end * self.room.height);
                fill.setBackgroundColor(Some(&paint));
                fill.setFrame(CGRect::new(
                    CGPoint::new(0.0, from),
                    CGSize::new(self.room.width, to - from),
                ));
            }
            Shape::Ring => {
                fill.setStrokeColor(Some(&paint));
                fill.setStrokeStart(slice.from);
                fill.setStrokeEnd(slice.to);
            }
        }
    }

    /// Shows how far it could reach as `track` says, in `ink`. One nobody read is a dashed outline
    /// alone, which no reading looks like.
    pub(super) fn track(&mut self, track: Track, ink: Ink, missing: bool) {
        if self.tracked == Some((track, ink, missing)) {
            return;
        }
        self.tracked = Some((track, ink, missing));
        self.ground.setHidden(missing || track != Track::Filled);
        let shade = faded(ink, GROUND_ALPHA);
        match self.shape {
            Shape::Bar => self.ground.setFillColor(Some(&shade)),
            Shape::Ring => self.ground.setStrokeColor(Some(&shade)),
        }
        self.outline.setHidden(!missing && track != Track::Outlined);
        self.outline
            .setStrokeColor(Some(&faded(ink, OUTLINE_ALPHA)));
        let dashes = missing.then(|| {
            NSArray::from_retained_slice(&[NSNumber::new_f64(DASH), NSNumber::new_f64(DASH)])
        });
        self.outline.setLineDashPattern(dashes.as_deref());
    }

    pub(super) fn remove(self) {
        self.holder.removeFromSuperlayer();
    }

    pub(super) fn scale(&self, scale: CGFloat) {
        let fills = self.fills.iter().map(|(fill, _)| fill);
        for layer in [&self.ground, &self.outline].into_iter().chain(fills) {
            layer.setContentsScale(scale);
        }
    }
}

/// `ink`, of which the wallpaper shows through all but `alpha`.
pub(super) fn faded(ink: Ink, alpha: CGFloat) -> CFRetained<CGColor> {
    let paint = color(ink.color());
    CGColor::new_copy_with_alpha(Some(&paint), alpha).unwrap_or(paint)
}

/// A layer in `parent` that fills nothing by itself.
pub(super) fn shape_layer(parent: &CALayer) -> Retained<CAShapeLayer> {
    let layer = CAShapeLayer::new();
    layer.setFillColor(None);
    parent.addSublayer(&layer);
    layer
}

/// The edge of a bar `size` large, `inset` within it.
fn rounded(size: CGSize, inset: CGFloat) -> CFRetained<CGPath> {
    let bounds = CGRect::new(
        CGPoint::new(inset, inset),
        CGSize::new(size.width - 2.0 * inset, size.height - 2.0 * inset),
    );
    // SAFETY: The corners are less than half as large as the sides, and nothing moves the path.
    unsafe { CGPath::with_rounded_rect(bounds, BAR_RADIUS, BAR_RADIUS, std::ptr::null()) }
}

/// The middle of the ring in a square `size` large, from its top on as a clock's hands go.
fn circle(size: CGSize) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    let middle = size.width / 2.0;
    // SAFETY: Nothing moves the path, which outlives the call.
    unsafe {
        CGMutablePath::add_arc(
            Some(&path),
            std::ptr::null(),
            middle,
            size.height / 2.0,
            radius(size),
            FRAC_PI_2,
            FRAC_PI_2 - TAU,
            true,
        );
    }
    path
}

/// How far the middle of the ring in a square `size` large is from its own middle.
fn radius(size: CGSize) -> CGFloat {
    (size.width - RING_WIDTH) / 2.0
}
