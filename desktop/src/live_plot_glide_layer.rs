//! The macOS layers that carry a chart: one that clips the curves to the plot, and one for the
//! time labels beneath it. Call only on the window's main thread.
use gpui::{Bounds, Pixels, Window, point, px};
use num_traits::ToPrimitive;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColorSpace, CGImage, kCGColorSpaceSRGB};
use objc2_foundation::{NSArray, NSNumber, NSString};
use objc2_quartz_core::{
    CAAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming, CATransaction, kCAAnimationDiscrete,
    kCAFillModeBackwards,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{Layer, Place, Scene, Travel};
use crate::chart_axes::{LABEL_LINE, TIME_LABEL_TOP};
use crate::charts::picture::{self, LABELS_MARGIN, Spaces};

const TRANSLATION: &str = "transform.translation.x";

/// How long a layer stays over a chart the window has drawn again. The drawing reaches the
/// screen a frame or two after the window is done with it, and the chart would blink empty.
const LEAVE_SECONDS: f64 = 0.05;

pub(crate) struct NativeLayer {
    curves: Strip,
    labels: Strip,
    spaces: Spaces,
    _main_thread: MainThreadMarker,
}

/// A clipped part of the window, and what moves inside it.
struct Strip {
    clip: Retained<CALayer>,
    body: Retained<CALayer>,
}

impl NativeLayer {
    pub(crate) fn boxed(window: &Window) -> Result<Box<dyn Layer>, String> {
        let main_thread = MainThreadMarker::new().ok_or("a chart moves on the main thread")?;
        let view = window_view(window)?;
        let host = view.layer().ok_or("the window has no layer")?;
        // macOS reads the colors of the window's own drawing as sRGB, so the picture's are too.
        // SAFETY: Core Graphics exports the name for the life of the process.
        let colors = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
            .ok_or("macOS has no sRGB color space")?;
        let shown = view.window().and_then(|window| window.colorSpace());
        let pixels = shown.and_then(|space| space.CGColorSpace());
        let spaces = Spaces {
            pixels: pixels.map_or_else(|| colors.clone(), Into::into),
            colors,
        };

        let (curves, labels) = transaction(|| (Strip::new(&host), Strip::new(&host)));

        Ok(Box::new(Self {
            curves,
            labels,
            spaces,
            _main_thread: main_thread,
        }))
    }
}

impl Layer for NativeLayer {
    fn place(&self, place: Place, lead: Pixels) {
        let plot = place.plot;
        let top = plot.bottom() + px(TIME_LABEL_TOP);
        let labelled = Bounds::from_corners(
            point(plot.left() - LABELS_MARGIN, top),
            point(plot.right() + LABELS_MARGIN, top + px(LABEL_LINE)),
        );
        let row = Bounds::from_corners(point(labelled.left() - lead, top), labelled.bottom_right());
        let drawn =
            Bounds::from_corners(point(plot.left() - lead, plot.top()), plot.bottom_right());

        transaction(|| {
            self.curves.place(plot, drawn, place);
            self.labels.place(labelled, row, place);
        });
    }

    fn start(&self, scene: &Scene<'_>, travel: &Travel) -> bool {
        let canvas = scene.canvas;
        let look = crate::chart_axes::TimeLook::of(scene.subject.panel);
        let curves = picture::picture(&scene.subject, canvas, &self.spaces);
        let labels = picture::labels_picture((&scene.labels, look), canvas, &self.spaces);
        let (Some(curves), Some(labels)) = (curves, labels) else {
            return false;
        };

        transaction(|| {
            self.curves.show(&curves);
            self.labels.show(&labels);
            for strip in [&self.curves, &self.labels] {
                strip.carry(travel);
                strip.clip.setHidden(false);
            }
            self.curves.uncover(travel);
        });
        true
    }

    fn hide(&self) {
        transaction(|| {
            for strip in [&self.curves, &self.labels] {
                strip.leave();
            }
        });
    }

    #[cfg(feature = "automation")]
    fn remaining(&self) -> Option<f32> {
        // SAFETY: The layer is read at once and never changed.
        let shown = unsafe { self.curves.body.presentationLayer() }?;
        shown.transform().m41.to_f32()
    }
}

impl Drop for NativeLayer {
    fn drop(&mut self) {
        transaction(|| {
            for strip in [&self.curves, &self.labels] {
                strip.clip.removeFromSuperlayer();
            }
        });
    }
}

impl Strip {
    fn new(host: &CALayer) -> Self {
        let clip = CALayer::new();
        clip.setMasksToBounds(true);
        clip.setAnchorPoint(CGPoint::new(0.0, 0.0));
        clip.setHidden(true);
        let body = CALayer::new();
        body.setAnchorPoint(CGPoint::new(0.0, 0.0));
        clip.addSublayer(&body);
        host.addSublayer(&clip);
        Self { clip, body }
    }

    fn show(&self, picture: &CGImage) {
        let contents: *const CGImage = picture;
        // SAFETY: A layer takes a CGImage as its contents, and retains it.
        unsafe { self.body.setContents(Some(&*contents.cast::<AnyObject>())) };
    }

    /// Clips to the part of `clip` in view, and lays the body where `body` is in the window.
    fn place(&self, clip: Bounds<Pixels>, body: Bounds<Pixels>, place: Place) {
        let clip = clip.intersect(&place.mask);
        let up = |bounds: Bounds<Pixels>| place.viewport.height - bounds.bottom();
        self.clip.setFrame(CGRect::new(
            CGPoint::new(length(clip.left()), length(up(clip))),
            CGSize::new(
                length(clip.size.width.max(px(0.0))),
                length(clip.size.height.max(px(0.0))),
            ),
        ));
        self.body.setBounds(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(length(body.size.width), length(body.size.height)),
        ));
        self.body.setPosition(CGPoint::new(
            length(body.left() - clip.left()),
            length(up(body) - up(clip)),
        ));
    }

    /// Hides the strip after `LEAVE_SECONDS`.
    fn leave(&self) {
        let shown = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("hidden")));
        let never: Retained<AnyObject> = Retained::into_super(Retained::into_super(
            Retained::into_super(NSNumber::new_bool(false)),
        ));
        // SAFETY: The key path names a boolean, and so does the value.
        unsafe {
            shown.setValues(Some(
                NSArray::from_retained_slice(&[never.clone(), never]).cast_unchecked(),
            ));
        }
        shown.setDuration(LEAVE_SECONDS);
        self.clip.setHidden(true);
        animate(&self.clip, &shown, "leave");
    }

    /// Steps the body from where the slide stands to rest, which is where it lies without the
    /// animation, so a late reading finds it still.
    fn carry(&self, travel: &Travel) {
        let distances = travel.steps.iter().map(|step| length(step.distance));
        let motion = stepped(TRANSLATION, distances, travel.seconds);
        animate(&self.body, &motion, "glide");
    }

    /// Uncovers the right end of the strip as the body travels, where the travel covers it.
    fn uncover(&self, travel: &Travel) {
        self.clip
            .removeAnimationForKey(&NSString::from_str("uncover"));
        if travel.steps.iter().all(|step| step.covered <= Pixels::ZERO) {
            return;
        }

        let whole = self.clip.bounds().size.width;
        let widths = travel
            .steps
            .iter()
            .map(|step| (whole - length(step.covered)).max(0.0));
        let motion = stepped("bounds.size.width", widths, travel.seconds);
        animate(&self.clip, &motion, "uncover");
    }
}

/// An animation that holds the number at `path` on each of `values` for its share of `seconds`.
fn stepped(
    path: &str,
    values: impl ExactSizeIterator<Item = CGFloat>,
    seconds: f32,
) -> Retained<CAKeyframeAnimation> {
    let steps = values.len();
    let Some(count) = steps.to_f64() else {
        unreachable!("a glide takes at most 256 steps");
    };
    let values: Vec<Retained<AnyObject>> = values
        .map(|value| {
            Retained::into_super(Retained::into_super(Retained::into_super(
                NSNumber::new_f64(value),
            )))
        })
        .collect();
    let times: Vec<Retained<NSNumber>> = (0..=steps)
        .filter_map(|step| step.to_f64())
        .map(|step| NSNumber::new_f64(step / count))
        .collect();

    let motion = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str(path)));
    // SAFETY: The key path names a number, and so does each value. QuartzCore exports the mode's
    // name for the life of the process.
    unsafe {
        motion.setValues(Some(NSArray::from_retained_slice(&values).cast_unchecked()));
        motion.setCalculationMode(kCAAnimationDiscrete);
    }
    motion.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
    motion.setDuration(f64::from(seconds));
    motion
}

/// Starts `animation` on `layer` in place of the one `key` named before.
fn animate(layer: &CALayer, animation: &CAAnimation, key: &str) {
    // macOS starts an animation up to a frame after it is added. The layer shows the
    // animation's first value until then, where it would jump to how it ends for that frame.
    // SAFETY: QuartzCore exports the name for the life of the process.
    animation.setFillMode(unsafe { kCAFillModeBackwards });
    layer.addAnimation_forKey(animation, Some(&NSString::from_str(key)));
}

/// Changes layers at once, without the fade macOS gives a changed layer.
fn transaction<T>(change: impl FnOnce() -> T) -> T {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let result = change();
    CATransaction::commit();
    result
}

pub(crate) fn window_view(window: &Window) -> Result<Retained<NSView>, String> {
    let handle = HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("the window is not an AppKit window".into());
    };

    // SAFETY: GPUI's handle points at the window's live view, which this retains.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
        .ok_or_else(|| "the window has no view".into())
}

fn length(pixels: Pixels) -> CGFloat {
    CGFloat::from(f32::from(pixels))
}
