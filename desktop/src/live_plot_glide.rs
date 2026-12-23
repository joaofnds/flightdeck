//! Carries a line chart between two readings without the window drawing. A plot draws its curves
//! into a picture once a reading and hands it to a layer macOS moves, so the cost no longer
//! follows how many steps a second takes. A layer covers everything the window draws, so it shows
//! the pointer's line itself and leaves a gap where the tooltip lies, and the window draws the
//! curves whenever something else may lie over a chart.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{App, Bounds, Pixels, Size, Window};
use num_traits::ToPrimitive;

use crate::chart_axes::TimeWindow;
use crate::charts::picture::{Canvas, Content, Subject};
use crate::live_plot::{Frame, Look};

#[path = "live_plot_glide_layer.rs"]
mod layer;
pub(crate) use layer::NativeLayer;
#[cfg(feature = "automation")]
pub(crate) use layer::window_view;

/// How many times a second a moving chart steps at most. Each step has macOS put the window
/// together again, whose cost grows with the steps: about 4% of a core at 20, and 6% at 30.
const STEPS_PER_SECOND_MAX: f32 = 20.0;

/// How far a picture may lag behind its chart, in the screen's pixels, before it is drawn again.
/// Drawing fifteen charts of an hour each second, to move them a tenth of a pixel, took 3% of a
/// core.
const LAG_PIXELS_MAX: f32 = 0.5;

/// The part of the window a layer covers, and where the chart lies in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub plot: Bounds<Pixels>,
    /// The part of the window a scrolled page leaves in view.
    pub mask: Bounds<Pixels>,
    pub viewport: Size<Pixels>,
}

/// What the pointer shows over the charts, which a layer would cover were it not told.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Overlay {
    /// Where the line at the pointer stands in the window.
    pub cursor: Option<Pixels>,
    /// The tooltip, which the window draws and the layer leaves room for.
    pub tooltip: Option<Bounds<Pixels>>,
}

/// Where a picture stands for one step of its way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Step {
    /// How far right of its rest the picture stands.
    pub distance: Pixels,
    /// How much of the plot's right end shows no curve yet.
    pub covered: Pixels,
}

/// The way a picture has left to go, in even steps the last of which ends at rest, and the
/// seconds it takes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Travel {
    pub steps: Vec<Step>,
    pub seconds: f32,
}

/// A chart's picture and the time labels beneath it.
pub(crate) struct Scene<'a> {
    pub subject: Subject<'a>,
    pub canvas: Canvas,
    pub labels: Vec<(f32, String)>,
}

/// What the picture on a layer shows, and of which plot at which time.
struct Drawn {
    content: Content,
    size: Size<Pixels>,
    scale: f32,
    time: TimeWindow,
}

impl Drawn {
    /// Whether a picture of `next` would look the same as this one, but for a move too small to
    /// see.
    fn still_shows(&self, next: &Self) -> bool {
        let (Some(seconds), Some(span)) = (
            self.time.first.abs_diff(next.time.first).to_f32(),
            next.time.span.to_f32(),
        ) else {
            unreachable!("a chart's seconds fit in f32");
        };
        let lag = f32::from(next.size.width) * next.scale * seconds / span;

        lag < LAG_PIXELS_MAX
            && self.time.span == next.time.span
            && self.size == next.size
            && self.scale.to_bits() == next.scale.to_bits()
            && self.content == next.content
    }
}

pub(crate) trait Layer {
    fn place(&self, place: Place, lead: Pixels);
    /// Shows `scene` and sets it moving. False where macOS gave no picture.
    fn start(&self, scene: &Scene<'_>, travel: &Travel) -> bool;
    fn hide(&self);
    /// Shows what `overlay` holds over a chart that lies at `place`.
    fn overlay(&self, overlay: Overlay, place: Place);
    /// How far the picture on screen has left to travel now.
    #[cfg(feature = "automation")]
    fn remaining(&self) -> Option<f32>;
}

/// Makes the layer of a chart in a window, or says why there is none.
pub(crate) type Layers = Rc<dyn Fn(&Window) -> Result<Box<dyn Layer>, String>>;

/// The layer of one chart, made at its first glide and kept while the page draws the chart.
pub(crate) struct Glide {
    layers: Layers,
    layer: RefCell<Option<Box<dyn Layer>>>,
    /// Set once macOS refuses a layer or a picture, so the chart stays with the window.
    refused: Cell<bool>,
    lead: Cell<Pixels>,
    showing: Cell<bool>,
    place: Cell<Option<Place>>,
    /// The overlay the layer shows, and where its chart lay then.
    overlaid: Cell<Option<(Overlay, Place)>>,
    /// None where the picture's points name no second.
    drawn: RefCell<Option<Drawn>>,
}

impl Glide {
    pub(crate) fn new(layers: Layers) -> Self {
        Self {
            layers,
            layer: RefCell::default(),
            refused: Cell::new(false),
            lead: Cell::new(Pixels::ZERO),
            showing: Cell::new(false),
            place: Cell::new(None),
            overlaid: Cell::new(None),
            drawn: RefCell::default(),
        }
    }

    pub(crate) fn available(&self) -> bool {
        !self.refused.get()
    }

    pub(crate) fn showing(&self) -> bool {
        self.showing.get()
    }

    fn still_shows(&self, next: Option<&Drawn>) -> bool {
        let drawn = self.drawn.borrow();
        self.showing.get()
            && drawn
                .as_ref()
                .zip(next)
                .is_some_and(|(drawn, next)| drawn.still_shows(next))
    }

    /// Moves the layer with its chart, where the page scrolled or was laid out again.
    fn place(&self, place: Place) {
        self.place.set(Some(place));
        if let Some(layer) = &*self.layer.borrow() {
            layer.place(place, self.lead.get());
        }
    }

    /// Puts `scene` on the layer and sets it moving. False where the window has to draw it.
    fn start(&self, scene: &Scene<'_>, place: Place, travel: &Travel, window: &Window) -> bool {
        let mut slot = self.layer.borrow_mut();
        if slot.is_none() {
            match (self.layers)(window) {
                Ok(layer) => *slot = Some(layer),
                Err(error) => {
                    eprintln!("chart layer: {error}");
                    self.refused.set(true);
                    return false;
                }
            }
        }
        let Some(layer) = slot.as_deref() else {
            unreachable!("a chart without a layer has just made one");
        };

        self.place.set(Some(place));
        layer.place(place, scene.canvas.lead);
        self.lead.set(scene.canvas.lead);
        let started = layer.start(scene, travel);
        if !started {
            eprintln!("chart layer: macOS drew no picture");
            self.refused.set(true);
            layer.hide();
        }
        self.showing.set(started);
        started
    }

    /// Shows what `overlay` holds over the chart, once the frame has placed everything it draws.
    pub(crate) fn overlay(&self, overlay: Overlay) {
        if !self.showing.get() {
            return;
        }
        let Some(place) = self.place.get() else {
            unreachable!("a layer that shows a chart has a place");
        };
        let last = self.overlaid.replace(Some((overlay, place)));
        let bare = last.is_none_or(|(last, _)| last == Overlay::default());
        if last == Some((overlay, place)) || (bare && overlay == Overlay::default()) {
            return;
        }

        if let Some(layer) = &*self.layer.borrow() {
            layer.overlay(overlay, place);
        }
    }

    /// Takes the chart off its layer once the window has drawn the frame under way, which shows
    /// the chart itself. A layer that left sooner would leave the chart empty until then.
    pub(crate) fn hide(self: &Rc<Self>, cx: &mut App) {
        if !self.showing.replace(false) {
            return;
        }

        let glide = Rc::clone(self);
        cx.defer(move |_| {
            if !glide.showing.get()
                && let Some(layer) = &*glide.layer.borrow()
            {
                layer.hide();
            }
        });
    }

    #[cfg(feature = "automation")]
    pub(crate) fn remaining(&self) -> Option<f32> {
        if !self.showing.get() {
            return None;
        }

        self.layer.borrow().as_ref()?.remaining()
    }
}

/// One plot's turn on its chart's layer, which starts at the plot's first paint and is only
/// moved by the paints after it.
pub(crate) struct Turn {
    glide: Rc<Glide>,
    frame: Frame,
    time: TimeWindow,
    look: Look,
    started: Cell<Option<(Size<Pixels>, f32)>>,
}

impl Turn {
    pub(crate) fn new(glide: Rc<Glide>, frame: Frame, (time, look): (TimeWindow, Look)) -> Self {
        Self {
            glide,
            frame,
            time,
            look,
            started: Cell::new(None),
        }
    }

    /// Shows the plot in `plot` on the layer. False where the window has to draw it.
    pub(crate) fn paint(
        &self,
        plot: Bounds<Pixels>,
        subject: &Subject<'_>,
        window: &Window,
    ) -> bool {
        let scale = window.scale_factor();
        let place = Place {
            plot,
            mask: window.content_mask().bounds,
            viewport: window.viewport_size(),
        };
        if self.started.get() == Some((plot.size, scale)) {
            self.glide.place(place);
            return self.glide.showing();
        }

        let width = plot.size.width;
        let travel = self
            .frame
            .travel(subject.panel, width, scale, STEPS_PER_SECOND_MAX);
        let Some(travel) = travel else {
            return false;
        };

        let ticks = if self.look == Look::Mini {
            Vec::new()
        } else {
            crate::chart_axes::time_ticks(self.time, f32::from(width))
        };
        let scene = Scene {
            labels: crate::chart_axes::time_labels(&ticks, f32::from(width)),
            subject: Subject {
                grid: &ticks,
                ..*subject
            },
            canvas: Canvas {
                plot: plot.size,
                lead: self.frame.offset(width),
                scale,
            },
        };
        let drawn = Content::of(&scene.subject, scene.canvas).map(|content| Drawn {
            content,
            size: plot.size,
            scale,
            time: self.time,
        });
        if self.glide.still_shows(drawn.as_ref()) {
            self.glide.place(place);
            self.started.set(Some((plot.size, scale)));
            return true;
        }

        let started = self.glide.start(&scene, place, &travel, window);
        self.glide.drawn.replace(drawn);
        self.started.set(started.then_some((plot.size, scale)));
        started
    }
}

/// How many things the window draws over its page now.
#[derive(Default)]
struct Covers(Rc<Cell<u32>>);

impl gpui::Global for Covers {}

/// Held by a thing the window draws over its page, such as a help box, so no chart's layer
/// covers it. The charts go back to their layers at the first reading after it is dropped.
pub(crate) struct Cover(Rc<Cell<u32>>);

impl Cover {
    #[cfg(any(test, feature = "automation"))]
    pub(crate) fn raise(cx: &mut App) -> Self {
        let count = Rc::clone(&cx.default_global::<Covers>().0);
        count.set(count.get() + 1);
        cx.refresh_windows();

        Self(count)
    }

    pub(crate) fn raised(cx: &App) -> bool {
        cx.try_global::<Covers>()
            .is_some_and(|covers| covers.0.get() > 0)
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        assert!(self.0.get() > 0);
        self.0.set(self.0.get() - 1);
    }
}

#[cfg(test)]
#[path = "live_plot_glide_tests.rs"]
mod tests;
