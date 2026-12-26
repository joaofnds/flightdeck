//! A thin bar for each core of the processor. All of them are one path on one layer, since each
//! layer that changes costs as much as the next.
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGMutablePath, CGPath};
use objc2_foundation::{NSArray, NSNumber, NSString};
use objc2_quartz_core::{CABasicAnimation, CALayer, CAShapeLayer, CATransaction};

use super::gauge::{DASH, GROUND_ALPHA, OUTLINE_ALPHA, faded, shape_layer};
use crate::live_plot::stage::color;
use crate::menu_bar_choice::Track;
use crate::menu_bar_layout::{CORE_WIDTH, core_left, cores_within};
use crate::menu_bar_paint::Ink;

/// The least a core fills, so that one at rest does not look like one nobody read.
const FOOT: f64 = 1.0;
/// How many steps a point of a bar has, since a change of less than half a point shows on no
/// screen.
const STEPS: f64 = 2.0;
/// What names the glide of the bars among the animations of their layer.
const GLIDE: &str = "path";

pub(super) struct CoreBars {
    /// How far each core that was read could reach.
    ground: Retained<CAShapeLayer>,
    /// A dashed line in the place of each core nobody read.
    unread: Retained<CAShapeLayer>,
    fill: Retained<CAShapeLayer>,
    /// How tall the bar of each core is, none for one nobody read.
    heights: Vec<Option<f64>>,
    color: Option<u32>,
    tracked: Option<(Track, Ink)>,
    holder: Retained<CALayer>,
    room: CGSize,
}

impl CoreBars {
    /// Those of a processor nobody read yet, which fill `room`.
    pub(super) fn new(parent: &CALayer, room: CGRect) -> Self {
        let holder = CALayer::new();
        holder.setFrame(room);
        parent.addSublayer(&holder);
        let ground = shape_layer(&holder);
        let unread = shape_layer(&holder);
        unread.setLineWidth(1.0);
        unread.setLineDashPattern(Some(&NSArray::from_retained_slice(&[
            NSNumber::new_f64(DASH),
            NSNumber::new_f64(DASH),
        ])));
        let bars = Self {
            fill: shape_layer(&holder),
            ground,
            unread,
            heights: vec![None; cores_within(room.size.width)],
            color: None,
            tracked: None,
            holder,
            room: room.size,
        };
        bars.place_unread();
        bars
    }

    /// Shows how busy each of `cores` was, in `color`. A core it lacks was not read.
    pub(super) fn fill(&mut self, cores: &[Option<f64>], paint: u32) {
        if self.color != Some(paint) {
            self.color = Some(paint);
            self.fill.setFillColor(Some(&color(paint)));
        }
        let heights = heights(cores, self.heights.len(), self.room.height);
        if self.heights == heights {
            return;
        }

        let read = |heights: &[Option<f64>]| heights.iter().map(Option::is_some).collect();
        let [before, now]: [Vec<bool>; 2] = [read(&self.heights), read(&heights)];
        self.heights = heights;
        if before != now {
            self.place_unread();
        }
        self.glide_to(&columns(
            self.heights.iter().map(|height| height.unwrap_or(0.0)),
        ));
    }

    /// Has the bars grow and shrink to `path`, where the change under way takes any time. macOS
    /// moves a path only where it is told to, unlike a frame.
    fn glide_to(&self, path: &CGPath) {
        if !CATransaction::disableActions() {
            let key = NSString::from_str(GLIDE);
            let glide = CABasicAnimation::animationWithKeyPath(Some(&key));
            let from = self.fill.path();
            // SAFETY: The path of a shape layer animates from a path.
            unsafe { glide.setFromValue(from.as_deref().map(AsRef::as_ref)) };
            self.fill.addAnimation_forKey(&glide, Some(&key));
        }
        self.fill.setPath(Some(path));
    }

    /// Puts the ground under each core that was read, and a dashed line where one was not.
    fn place_unread(&self) {
        let whole = self.room.height;
        let grounds = self
            .heights
            .iter()
            .map(|height| height.map_or(0.0, |_| whole));
        self.ground.setPath(Some(&columns(grounds)));

        let lines = CGMutablePath::new();
        for (core, height) in self.heights.iter().enumerate() {
            if height.is_none() {
                let middle = core_left(core) + CORE_WIDTH / 2.0;
                // SAFETY: Nothing moves the path, which outlives the calls.
                unsafe {
                    CGMutablePath::move_to_point(Some(&lines), std::ptr::null(), middle, 0.0);
                    CGMutablePath::add_line_to_point(Some(&lines), std::ptr::null(), middle, whole);
                }
            }
        }
        self.unread.setPath(Some(&lines));
    }

    /// Shows how far each core could reach in `ink`. An outline around so thin a bar would fill it,
    /// so it has the ground in its place.
    pub(super) fn track(&mut self, track: Track, ink: Ink) {
        if self.tracked == Some((track, ink)) {
            return;
        }
        self.tracked = Some((track, ink));
        self.ground.setHidden(track == Track::None);
        self.ground.setFillColor(Some(&faded(ink, GROUND_ALPHA)));
        self.unread.setStrokeColor(Some(&faded(ink, OUTLINE_ALPHA)));
    }

    pub(super) fn remove(self) {
        self.holder.removeFromSuperlayer();
    }

    pub(super) fn scale(&self, scale: CGFloat) {
        for layer in [&self.ground, &self.unread, &self.fill] {
            layer.setContentsScale(scale);
        }
    }
}

/// How tall the bar of each of `count` cores is of `whole`, to half a point, none for a core that
/// `cores` lacks.
fn heights(cores: &[Option<f64>], count: usize, whole: f64) -> Vec<Option<f64>> {
    let height = |core: usize| {
        let share = cores.get(core).copied().flatten()?;
        Some(((share * whole * STEPS).round() / STEPS).max(FOOT))
    };
    (0..count).map(height).collect()
}

/// A column for each of `heights`, one beside the other.
fn columns(heights: impl Iterator<Item = f64>) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    for (core, height) in heights.enumerate() {
        let column = CGRect::new(
            CGPoint::new(core_left(core), 0.0),
            CGSize::new(CORE_WIDTH, height),
        );
        // SAFETY: Nothing moves the path, which outlives the call.
        unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), column) };
    }
    path
}

#[cfg(test)]
#[path = "menu_bar_core_bars_tests.rs"]
mod tests;
