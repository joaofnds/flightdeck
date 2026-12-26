//! What macOS moves the charts with: layers beneath the window's own drawing, each showing one of
//! a chart's pictures and going its way by itself. Call only on the window's main thread.
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::{Bounds, Pixels, Point, Size, Window, point, px};
use num_traits::ToPrimitive;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSColor, NSView, NSWindowOrderingMode};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGColorSpace, CGImage, kCGColorSpaceSRGB};
use objc2_foundation::{NSArray, NSNumber, NSString};
use objc2_quartz_core::{
    CAAnimation, CAAutoresizingMask, CABasicAnimation, CACurrentMediaTime, CAKeyframeAnimation,
    CALayer, CAMediaTiming, CAMediaTimingFunction, CATransaction, kCAAnimationDiscrete,
    kCAMediaTimingFunctionEaseInEaseOut,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::time::Way;
use super::{Area, Measure, Sprite, Studio};
use crate::charts::Scale;
use crate::charts::picture::{LayerPicture, Spaces};
use crate::live_board::{MODULE_RADIUS, ink};

/// What shows the charts of a page under the window's drawing.
pub(crate) trait Stage {
    /// Shows the charts of `scene` and no others, all from the same instant on.
    fn present(&mut self, scene: &Scene<'_>);

    /// How far right of its plot's left edge the picture of chart `key` stands on the screen now,
    /// in points. None until macOS shows its newest picture.
    #[cfg(feature = "automation")]
    fn stands(&self, key: &str) -> Option<f64>;
}

/// The charts a frame of the window drew.
pub(crate) struct Scene<'a> {
    pub viewport: Size<Pixels>,
    /// The screen's pixels a point takes.
    pub scale: f32,
    pub actors: Vec<Actor<'a>>,
}

pub(crate) struct Actor<'a> {
    pub key: &'a str,
    /// The module it stands in, none for a small plot.
    pub card: Option<Bounds<Pixels>>,
    /// The part of the window its page leaves in view.
    pub mask: Bounds<Pixels>,
    pub plot: Bounds<Pixels>,
    /// What its plot shows, none while the chart has no readings.
    pub plotted: Option<Plotted<'a>>,
}

pub(crate) struct Plotted<'a> {
    pub sprites: &'a [Sprite<LayerPicture>],
    /// Tells its pictures from those before them.
    pub version: u64,
    pub measure: Measure,
    pub way: &'a Rc<Way>,
    pub easing: Option<Easing>,
}

/// How long a chart takes to go from one value scale to the next.
const EASE_SECONDS: f64 = 0.25;
/// How many times as tall as it was drawn a picture may stand on its way from one scale to the
/// next. A taller one is a blur, such as that of the traffic before a download, which would fill
/// the plot.
const EASE_GROWS_MAX: f64 = 2.5;

/// A chart on its way from one value scale to another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Easing {
    from: Scale,
    to: Scale,
    began: Instant,
}

impl Easing {
    /// The way of a chart from the scale `from` to `to`, which begins `now`. One still on its way,
    /// `last`, goes on from where it is. None where the chart shows the next scale at once.
    pub(crate) fn between(
        last: Option<Self>,
        (from, to): (Scale, Scale),
        now: Instant,
    ) -> Option<Self> {
        let last = last.filter(|last| !last.over(now));
        let limits = |scale: Scale| (scale.minimum.to_bits(), scale.maximum.to_bits());
        if limits(from) == limits(to) {
            return last;
        }
        let easing = Self {
            from: last.map_or(from, |last| last.scale(now)),
            to,
            began: now,
        };
        let (grows, _) = easing.begins();
        (grows <= EASE_GROWS_MAX).then_some(easing)
    }

    fn progress(self, now: Instant) -> f64 {
        now.saturating_duration_since(self.began).as_secs_f64() / EASE_SECONDS
    }

    fn over(self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }

    /// The scale the chart shows at `now`.
    fn scale(self, now: Instant) -> Scale {
        let progress = self.progress(now).to_f32().unwrap_or(1.0);
        self.from.toward(self.to, progress)
    }

    /// How much taller a picture drawn on the last scale stands to look as on the first one,
    /// and how far lower it begins, as a share of its height.
    fn begins(self) -> (f64, f64) {
        let range = |scale: Scale| f64::from(scale.maximum - scale.minimum);
        let above = f64::from(self.to.maximum - self.from.minimum);
        let grows = range(self.to) / range(self.from);
        (grows, 1.0 - above / range(self.from))
    }

    /// The same at `now`, none once the picture stands as it was drawn.
    pub(crate) fn stretch(self, now: Instant) -> Option<(f64, f64)> {
        if self.over(now) {
            return None;
        }
        let passed = self.progress(now);
        // The ease of `kCAMediaTimingFunctionEaseInEaseOut` within a hundredth.
        let left = 1.0 - passed * passed * (3.0 - 2.0 * passed);
        let (grows, down) = self.begins();
        Some((1.0 + (grows - 1.0) * left, down * left))
    }
}

/// How long the last step of a chart's way lasts in the animation of it. The chart stays there
/// after it too.
const LAST_STEP_SECONDS: f64 = 0.05;

const ACROSS: &str = "position.x";
const SHOWS: &str = "opacity";

pub(crate) struct Layers {
    /// Holds every chart, and counts down from the window's top.
    ground: Retained<CALayer>,
    viewport: Size<Pixels>,
    props: BTreeMap<String, Prop>,
    main_thread: MainThreadMarker,
}

/// The layers of one chart.
struct Prop {
    /// Clips the chart to the part of its page in view.
    window: Retained<CALayer>,
    card: Retained<CALayer>,
    plot: Clip,
    labels: Clip,
    place: Option<Placing>,
    /// The version of the pictures it shows and the way they go.
    goes: Option<(u64, Rc<Way>)>,
    eased: Option<Instant>,
}

/// Where a chart's layers lie.
#[derive(Clone, Copy, PartialEq)]
struct Placing {
    clip: Bounds<Pixels>,
    card: Option<Bounds<Pixels>>,
    plot: Bounds<Pixels>,
    scale: f32,
}

/// A part of a chart its pictures move in.
struct Clip {
    layer: Retained<CALayer>,
    /// Holds the pictures, and stretches them while the value scale changes.
    stretched: Retained<CALayer>,
    pictures: Vec<Retained<CALayer>>,
}

/// Has the charts of `window` drawn on layers under what the window draws, which leaves them in
/// view wherever it draws nothing. Under both lies the window's ground, in `ink`.
pub(crate) fn install(window: &Window, ink: u32) -> Result<Studio, String> {
    let main_thread = MainThreadMarker::new().ok_or("a chart moves on the main thread")?;
    let view = window_view(window)?;
    clear(window, &view, ink)?;
    let beneath = beneath(&view, main_thread)?;
    studio(&view, &beneath, main_thread)
}

/// Has a chart drawn on layers in `view`, which draws nothing itself, such as one in the menu bar.
pub(crate) fn within(view: &NSView) -> Result<Studio, String> {
    let main_thread = MainThreadMarker::new().ok_or("a chart moves on the main thread")?;
    let layer = view.layer().ok_or("macOS gave a view no layer")?;
    studio(view, &layer, main_thread)
}

/// What draws on layers in `beneath` for the screen that shows `view`.
fn studio(
    view: &NSView,
    beneath: &CALayer,
    main_thread: MainThreadMarker,
) -> Result<Studio, String> {
    // SAFETY: Core Graphics exports the name for the life of the process.
    let colors = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .ok_or("macOS has no sRGB color space")?;
    let screen = view.window().and_then(|window| window.colorSpace());
    let screen = screen.and_then(|space| space.CGColorSpace());
    // A screen whose colors macOS cannot convert has its layers in sRGB, at the cost of having
    // macOS convert each of those.
    let spaces = screen
        .and_then(|screen| Spaces::new(colors.clone(), screen.into()))
        .or_else(|| Spaces::new(colors.clone(), colors))
        .ok_or("macOS cannot convert a picture's colors")?;
    let layers = Layers {
        ground: transaction(|| ground(beneath)),
        viewport: Size::default(),
        props: BTreeMap::new(),
        main_thread,
    };
    Ok(Studio {
        stage: Some(Box::new(layers)),
        spaces,
    })
}

impl Stage for Layers {
    fn present(&mut self, scene: &Scene<'_>) {
        assert_eq!(MainThreadMarker::new(), Some(self.main_thread));
        // The layers' clock at the instant every way is counted from.
        let clock = (Instant::now(), CACurrentMediaTime());
        transaction(|| {
            if self.viewport != scene.viewport {
                self.viewport = scene.viewport;
                self.ground
                    .setFrame(rect(Bounds::new(Point::default(), scene.viewport)));
            }
            let shown = |key: &String| scene.actors.iter().any(|actor| actor.key == key);
            for (_, prop) in self.props.extract_if(.., |key, _| !shown(key)) {
                prop.window.removeFromSuperlayer();
            }
            for actor in &scene.actors {
                if !self.props.contains_key(actor.key) {
                    let prop = Prop::new(&self.ground);
                    self.props.insert(actor.key.to_owned(), prop);
                }
                if let Some(prop) = self.props.get_mut(actor.key) {
                    prop.show(actor, scene.scale, clock);
                }
            }
        });
    }

    #[cfg(feature = "automation")]
    fn stands(&self, key: &str) -> Option<f64> {
        let picture = self.props.get(key)?.plot.pictures.first()?;
        // SAFETY: The layer is read at once and never changed.
        let shown = unsafe { picture.presentationLayer() }?;
        // Until macOS shows the newest picture, the layer stands where the one before it did.
        // SAFETY: The contents are compared at once and never read.
        let pictures = unsafe { [shown.contents()?, picture.contents()?] };
        std::ptr::eq(&raw const *pictures[0], &raw const *pictures[1]).then(|| shown.position().x)
    }
}

impl Drop for Layers {
    fn drop(&mut self) {
        transaction(|| self.ground.removeFromSuperlayer());
    }
}

impl Prop {
    fn new(ground: &CALayer) -> Self {
        let window = layer(ground);
        window.setMasksToBounds(true);
        let card = layer(&window);
        card.setBackgroundColor(Some(&color(ink::MODULE)));
        card.setCornerRadius(CGFloat::from(MODULE_RADIUS));
        Self {
            plot: Clip::new(&window),
            labels: Clip::new(&window),
            window,
            card,
            place: None,
            goes: None,
            eased: None,
        }
    }

    fn show(&mut self, actor: &Actor<'_>, scale: f32, clock: (Instant, f64)) {
        let whole = |bounds| whole_pixels(bounds, scale);
        let place = Placing {
            clip: whole(actor.card.unwrap_or(actor.plot).intersect(&actor.mask)),
            card: actor.card.map(whole),
            plot: whole(actor.plot),
            scale,
        };
        let moved = self.place != Some(place);
        if moved {
            self.place(place);
        }

        let Some(plotted) = &actor.plotted else {
            self.goes = None;
            for clip in [&mut self.plot, &mut self.labels] {
                clip.show(&[], scale);
            }
            return;
        };
        let goes = self.goes.as_ref();
        let same = goes.is_some_and(|(version, _)| *version == plotted.version);
        let stays = goes.is_some_and(|(_, way)| Rc::ptr_eq(way, plotted.way));
        for (clip, area) in [
            (&mut self.plot, Area::Plot),
            (&mut self.labels, Area::Labels),
        ] {
            let sprites = plotted.sprites.iter().filter(|sprite| sprite.area == area);
            let sprites: Vec<_> = sprites.collect();
            if !same {
                clip.show(&sprites, scale);
            }
            if !same || !stays || moved {
                clip.carry(&sprites, plotted, (scale, clock));
            }
        }
        self.goes = Some((plotted.version, Rc::clone(plotted.way)));
        self.ease(plotted.easing, clock);
    }

    fn place(&mut self, place: Placing) {
        let within = |bounds: Bounds<Pixels>| {
            rect(Bounds::new(bounds.origin - place.clip.origin, bounds.size))
        };
        self.window.setFrame(rect(place.clip));
        self.card.setHidden(place.card.is_none());
        if let Some(card) = place.card {
            self.card.setFrame(within(card));
        }
        self.plot.place(within(place.plot));
        let labels = whole_pixels(Area::Labels.bounds(place.plot), place.scale);
        self.labels.place(within(labels));
        self.place = Some(place);
    }

    /// Stretches the curves from the scale they had to the one they were drawn on.
    fn ease(&mut self, easing: Option<Easing>, (now, media): (Instant, f64)) {
        let easing = easing.filter(|easing| !easing.over(now));
        let began = easing.map(|easing| easing.began);
        if began == self.eased {
            return;
        }
        self.eased = began;
        let stretched = &self.plot.stretched;
        let Some(easing) = easing else {
            // A scale that comes at once ends the way to the one before it.
            for path in [GROWS, DOWN] {
                stretched.removeAnimationForKey(&NSString::from_str(path));
            }
            return;
        };

        let (grows, down) = easing.begins();
        let down = down * stretched.bounds().size.height;
        let passed = now.saturating_duration_since(easing.began).as_secs_f64();
        for (path, from, to) in [(GROWS, grows, 1.0), (DOWN, down, 0.0)] {
            let motion = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(path)));
            // SAFETY: Both key paths name a number, and so do the values. QuartzCore exports the
            // function's name for the life of the process.
            unsafe {
                motion.setFromValue(Some(&number(from)));
                motion.setToValue(Some(&number(to)));
                let pace = kCAMediaTimingFunctionEaseInEaseOut;
                motion.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(pace)));
            }
            motion.setDuration(EASE_SECONDS);
            motion.setBeginTime(media - passed);
            stretched.addAnimation_forKey(&motion, Some(&NSString::from_str(path)));
        }
    }
}

const GROWS: &str = "transform.scale.y";
const DOWN: &str = "position.y";

impl Clip {
    fn new(window: &CALayer) -> Self {
        let clip = layer(window);
        clip.setMasksToBounds(true);
        Self {
            stretched: layer(&clip),
            layer: clip,
            pictures: Vec::new(),
        }
    }

    fn place(&self, frame: CGRect) {
        self.layer.setFrame(frame);
        self.stretched
            .setFrame(CGRect::new(CGPoint::new(0.0, 0.0), frame.size));
    }

    /// Shows the pictures of `sprites`, on the layers it has as far as they go.
    fn show(&mut self, sprites: &[&Sprite<LayerPicture>], scale: f32) {
        for picture in self
            .pictures
            .drain(sprites.len().min(self.pictures.len())..)
        {
            picture.removeFromSuperlayer();
        }
        while self.pictures.len() < sprites.len() {
            self.pictures.push(layer(&self.stretched));
        }

        for (layer, sprite) in self.pictures.iter().zip(sprites) {
            let side = |pixels: usize| {
                let Some(pixels) = pixels.to_f64() else {
                    unreachable!("a picture's sides are within its limit");
                };
                pixels / f64::from(scale)
            };
            let sides = CGSize::new(side(sprite.width), side(sprite.height));
            layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), sides));
            let contents: *const CGImage = &raw const *sprite.picture;
            // SAFETY: A layer takes a CGImage as its contents, and retains it.
            unsafe { layer.setContents(Some(&*contents.cast::<AnyObject>())) };
        }
    }

    /// Has the pictures go the way of their chart, each step at its own time. Without the
    /// animation they stand where the way ends, so a chart whose next reading is late stops there.
    fn carry(
        &self,
        sprites: &[&Sprite<LayerPicture>],
        plotted: &Plotted<'_>,
        (screen, (now, media)): (f32, (Instant, f64)),
    ) {
        let scale = f64::from(screen);
        let way = plotted.way;
        let passed = now.saturating_duration_since(way.from).as_secs_f64();
        for (layer, sprite) in self.pictures.iter().zip(sprites) {
            let reach = f64::from(f32::from(sprite.area.reach()));
            let stands = |right: f64| {
                let left = plotted.measure.left(right);
                sprite.stands(left, (plotted.measure.width, screen))
            };
            let across = |right: f64| reach + stands(right).0 / scale;
            let shows = |right: f64| stands(right).1;
            let end = way.reach().end;
            let top = (f64::from(f32::from(sprite.top)) * scale).round() / scale;
            layer.setPosition(CGPoint::new(across(end), top));
            layer.setOpacity(shows(end).to_f32().unwrap_or(1.0));
            let moves = way.steps.len() > 1;
            let mut steps = way.steps.iter();
            let fades = steps.any(|(_, right)| shows(*right).total_cmp(&shows(end)).is_ne());
            let step = |part: &str, changes: bool, value: &dyn Fn(f64) -> f64| {
                let part = NSString::from_str(part);
                if !changes {
                    layer.removeAnimationForKey(&part);
                    return;
                }
                let motion = stepped(way, &part, value);
                motion.setBeginTime(media - passed);
                layer.addAnimation_forKey(&motion, Some(&part));
            };
            step(ACROSS, moves, &across);
            step(SHOWS, fades, &shows);
        }
    }
}

/// An animation that steps the `part` of a layer to its `value` at each place `way` steps to, at
/// its time.
fn stepped(way: &Way, part: &NSString, value: &dyn Fn(f64) -> CGFloat) -> Retained<CAAnimation> {
    let last = way.steps[way.steps.len() - 1].0;
    let seconds = last + LAST_STEP_SECONDS;
    let steps = way.steps.iter();
    let values: Vec<_> = steps
        .clone()
        .map(|(_, right)| number(value(*right)))
        .collect();
    // Each value lasts until the time of the next, and one time more ends the last.
    let ends = std::iter::once(1.0);
    let times = steps.map(|(at, _)| at / seconds).chain(ends);
    let times: Vec<_> = times.map(NSNumber::new_f64).collect();
    assert_eq!(times.len(), values.len() + 1);

    let motion = CAKeyframeAnimation::animationWithKeyPath(Some(part));
    // SAFETY: The key path names a number, and so does each value. QuartzCore exports the mode's
    // name for the life of the process.
    unsafe {
        motion.setValues(Some(NSArray::from_retained_slice(&values).cast_unchecked()));
        motion.setCalculationMode(kCAAnimationDiscrete);
    }
    motion.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
    motion.setDuration(seconds);
    Retained::into_super(Retained::into_super(motion))
}

fn number(value: f64) -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(Retained::into_super(
        NSNumber::new_f64(value),
    )))
}

/// A layer in `parent`, in front of those it has, placed by its upper left corner.
fn layer(parent: &CALayer) -> Retained<CALayer> {
    let layer = CALayer::new();
    layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
    parent.addSublayer(&layer);
    layer
}

/// The layer that holds the charts in `beneath`, whose places are counted down from its top.
fn ground(beneath: &CALayer) -> Retained<CALayer> {
    let ground = layer(beneath);
    ground.setGeometryFlipped(true);
    // macOS counts a layer's place up from the bottom, so the room there grows with the window.
    ground.setAutoresizingMask(CAAutoresizingMask::LayerMinYMargin);
    ground
}

/// The layer of a view beneath `view`, as large as it.
fn beneath(view: &NSView, main_thread: MainThreadMarker) -> Result<Retained<CALayer>, String> {
    // SAFETY: The window owns the view and the one it stands in.
    let content = unsafe { view.superview() }.ok_or("the window's view stands in no other")?;
    let beneath = NSView::initWithFrame(NSView::alloc(main_thread), view.frame());
    let grows =
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    beneath.setAutoresizingMask(grows);
    beneath.setWantsLayer(true);
    let order = NSWindowOrderingMode::Below;
    content.addSubview_positioned_relativeTo(&beneath, order, Some(view));
    beneath
        .layer()
        .ok_or_else(|| "macOS gave a view no layer".into())
}

/// Has macOS put the window's drawing over what lies beneath it, on a ground of `ink`. The window
/// stays opaque, so nothing behind it is drawn.
fn clear(window: &Window, view: &NSView, ink: u32) -> Result<(), String> {
    window.set_background_appearance(gpui::WindowBackgroundAppearance::Transparent);
    let shown = view.window().ok_or("the view stands in no window")?;
    shown.setOpaque(true);
    let ink = gpui::rgb(ink);
    let [red, green, blue] = [ink.r, ink.g, ink.b].map(CGFloat::from);
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0);
    shown.setBackgroundColor(Some(&color));
    Ok(())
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

/// Changes layers at once, without the fade macOS gives a changed layer.
pub(crate) fn transaction<T>(change: impl FnOnce() -> T) -> T {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let result = change();
    CATransaction::commit();
    result
}

pub(crate) fn color(ink: u32) -> CFRetained<CGColor> {
    let ink = gpui::rgb(ink);
    CGColor::new_srgb(ink.r.into(), ink.g.into(), ink.b.into(), 1.0)
}

/// `bounds` with its sides moved to the nearest whole pixels, where the window draws them too.
fn whole_pixels(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let whole = |length: Pixels| px((f32::from(length) * scale).round() / scale);
    let corner = |corner: Point<Pixels>| point(whole(corner.x), whole(corner.y));
    Bounds::from_corners(corner(bounds.origin), corner(bounds.bottom_right()))
}

fn rect(bounds: Bounds<Pixels>) -> CGRect {
    let length = |pixels: Pixels| CGFloat::from(f32::from(pixels));
    CGRect::new(
        CGPoint::new(length(bounds.left()), length(bounds.top())),
        CGSize::new(
            length(bounds.size.width.max(Pixels::ZERO)),
            length(bounds.size.height.max(Pixels::ZERO)),
        ),
    )
}
