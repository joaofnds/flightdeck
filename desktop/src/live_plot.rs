use num_traits::ToPrimitive;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, Entity, IntoElement, Pixels, Render, StyleRefinement, Window,
    prelude::*,
};

use crate::chart_axes::TimeWindow;
use crate::charts::{self, HeldCurves, Inspection};
use crate::data::Panel;

#[cfg(test)]
#[path = "live_plot_motion_tests.rs"]
mod motion_tests;

/// The most charts whose plots a page holds, well above the charts of every page together.
const PLOTS_MAX: usize = 4096;

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Advance { end: Instant, span: u64, speed: f32 },
    Range { start: Instant },
}

impl Motion {
    fn between(
        before: TimeWindow,
        after: TimeWindow,
        start: Instant,
        previous: Option<Self>,
    ) -> Option<Self> {
        if before.span != after.span {
            return Some(Self::Range { start });
        }

        if after.first.checked_sub(before.first) != Some(1) {
            return None;
        }

        // Keep the original deadline plus one second through a quarter second
        // of delivery jitter. Restarting a one-second timer on every early tick
        // would speed up the plot and then leave it waiting for the next tick.
        let carry = match previous {
            Some(Self::Advance { end, speed, .. }) => end
                .saturating_duration_since(start)
                .mul_f64(f64::from(speed)),
            _ => Duration::ZERO,
        };
        let tick = Duration::from_secs(1);
        let (duration, speed) = if carry <= Duration::from_millis(250) {
            (tick + carry, 1.0)
        } else {
            // Catch up after a burst within one tick, carrying at most one more.
            (tick, 1.0 + carry.min(tick).as_secs_f32())
        };

        Some(Self::Advance {
            end: start + duration,
            span: after.span,
            speed,
        })
    }

    fn frame(self, now: Instant) -> Frame {
        match self {
            Self::Range { start } => {
                let progress = now.duration_since(start).as_secs_f32() / 0.18;
                if progress < 1.0 {
                    Frame::Reveal { progress }
                } else {
                    Frame::Still
                }
            }
            Self::Advance { end, span, speed } => {
                if now >= end {
                    return Frame::Still;
                }

                assert!(span > 0);
                let time_left = end.duration_since(now).as_secs_f32();

                Frame::Slide {
                    span,
                    remaining: speed * time_left,
                    time_left,
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Frame {
    Still,
    Reveal {
        progress: f32,
    },
    Slide {
        span: u64,
        remaining: f32,
        time_left: f32,
    },
}

impl Frame {
    /// Aim at the visible part of a second as it enters from the right.
    #[cfg(feature = "automation")]
    pub(crate) fn hover_fraction(self, axis: TimeWindow, second: u64) -> Option<f32> {
        let middle = axis.fraction_of(second)?;
        let Self::Slide { remaining, .. } = self else {
            return Some(middle);
        };
        let offset = second - axis.first;
        let visible = (axis.span - offset).to_f32()? - remaining;
        if visible <= 0.0 {
            return None;
        }
        if visible > 0.5 {
            return Some(middle);
        }
        Some((offset.to_f32()? + visible * 0.5) / axis.span.to_f32()?)
    }

    /// Spread a tick over its whole second. Aim for half a physical pixel per step,
    /// using quarter pixels for slow plots where that takes at most six steps.
    fn delay(self, panel: &Panel, width: Pixels, scale: f32) -> Option<Duration> {
        match self {
            Self::Still => None,
            Self::Reveal { .. } => Some(Duration::from_millis(16)),
            Self::Slide {
                span, time_left, ..
            } => {
                let whole = Self::Slide {
                    span,
                    remaining: 1.0,
                    time_left: 1.0,
                };
                let extra = charts::incoming_span(panel, width, self)
                    .map_or(Pixels::ZERO, |(extra, _)| extra);
                let distance = f32::from(whole.offset(width) + extra) * scale;
                let slow = (4.0 * distance).min(6.0);
                let steps = (2.0 * distance).max(slow).ceil().clamp(2.0, 40.0);
                let step = (1.0 / f64::from(steps)).min(f64::from(time_left));
                Some(Duration::from_secs_f64(step.max(0.008)))
            }
        }
    }

    pub(crate) fn offset(self, width: Pixels) -> Pixels {
        match self {
            Self::Still | Self::Reveal { .. } => Pixels::ZERO,
            Self::Slide {
                span, remaining, ..
            } => {
                let Some(seconds) = span.to_f32() else {
                    unreachable!("a chart span fits in f32");
                };
                width / seconds * remaining
            }
        }
    }
}

/// What a chart's plot shows. A plot that shows the same as in the last frame keeps the
/// primitives GPUI drew for it then, so a frame that changes nothing a chart shows, such as a
/// frame of the fan animation, draws no chart again.
pub(crate) struct Shown {
    pub(crate) edge: Rc<charts::LeftEdge>,
    panel: Rc<Panel>,
    inspection: Inspection,
    hidden: Rc<Vec<String>>,
    time: Option<TimeWindow>,
}

impl Shown {
    pub(crate) fn new(
        panel: Rc<Panel>,
        inspection: Inspection,
        hidden: Rc<Vec<String>>,
        time: Option<TimeWindow>,
    ) -> Self {
        Self {
            edge: Rc::default(),
            inspection: charts::plot_inspection(&panel, inspection),
            panel,
            hidden,
            time,
        }
    }

    /// Whether the plot of `self` looks as the plot of `other` does. Panels compare by address:
    /// the page builds a new panel for new readings, and `Rc::make_mut` copies a panel a plot
    /// holds rather than changing it in place.
    fn same(&self, other: &Self) -> bool {
        if !Rc::ptr_eq(&self.panel, &other.panel) {
            return false;
        }

        (self.inspection, &self.hidden, self.time) == (other.inspection, &other.hidden, other.time)
    }

    fn transition(&self, previous: &Plot, now: Instant, clock: &PlotClock) -> Option<Motion> {
        let before = previous.shown.time?;
        let after = self.time?;
        if before == after {
            return previous.motion;
        }

        clock.transition(before, after, now)
    }
}

/// The limits of the last paint and of the newly arrived data. A hover
/// can replace the panel many times during one slide without restarting it.
struct ValueAxes {
    target: Rc<charts::Scales>,
    start: Option<(Instant, Rc<charts::Scales>)>,
}

impl ValueAxes {
    fn new(shown: &Shown, previous: Option<&Plot>, now: Instant) -> Self {
        let target = Rc::new(charts::scales(
            &shown.panel,
            shown.inspection,
            &shown.hidden,
            &shown.edge,
        ));
        let start = previous.and_then(|plot| {
            if plot.shown.hidden != shown.hidden {
                return None;
            }
            if plot.axes.target == target {
                return plot.axes.start.clone();
            }
            Some((now, Rc::clone(&plot.rendered_scales)))
        });

        Self { target, start }
    }

    fn at(&self, panel: &Panel, now: Instant) -> Rc<charts::Scales> {
        let Some((start, previous)) = &self.start else {
            return Rc::clone(&self.target);
        };
        let progress = now.saturating_duration_since(*start).as_secs_f32() / 0.36;
        if progress >= 1.0 {
            return Rc::clone(&self.target);
        }

        let mut scales = (*self.target).clone();
        for (axis, scale) in &mut scales {
            if let Some(from) = previous.get(axis) {
                *scale = from.toward(*scale, progress, charts::axis_unit(panel, axis));
            }
        }
        Rc::new(scales)
    }
}

/// One chart's plot, which GPUI draws again only when its view is new or its bounds change.
/// The plot that replaces it keeps its curves, so a chart drawn again for a slide of its window
/// moves the curves it drew rather than building them again.
pub(crate) struct Plot {
    shown: Shown,
    axes: ValueAxes,
    rendered_scales: Rc<charts::Scales>,
    motion: Option<Motion>,
    entering: Option<Instant>,
    #[cfg(any(test, feature = "automation"))]
    rendered: Frame,
    clock: Weak<PlotClock>,
    #[cfg(feature = "automation")]
    motion_frames: Rc<Cell<u64>>,
    measured: Rc<Cell<Bounds<Pixels>>>,
    curves: Rc<HeldCurves>,
    renders: Rc<Cell<u64>>,
}

impl Plot {
    fn scales(&self) -> Rc<charts::Scales> {
        if let Some(Motion::Advance { .. }) = self.motion
            && let Some(clock) = self.clock.upgrade()
        {
            return self.axes.at(&self.shown.panel, clock.now.get());
        }
        Rc::clone(&self.axes.target)
    }
}

impl Render for Plot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let clock = self.clock.upgrade();
        // The dashboard has now laid out all siblings, including any that started
        // a slide after this new plot was created.
        if let (Some(now), Some(clock)) = (self.entering.take(), &clock)
            && let Some((_, window, motion)) = clock.last.get()
            && self.shown.time == Some(window)
            && matches!(motion.frame(now), Frame::Slide { .. })
        {
            self.motion = Some(motion);
        }
        let frame = match (self.motion, &clock) {
            (Some(motion), Some(clock)) if window.is_visible() && !cx.reduce_motion() => {
                motion.frame(clock.now.get())
            }
            _ => Frame::Still,
        };
        // A plot entering mid-slide has no layout yet. Use the viewport for
        // its first timer so a wide line cannot wait half a second to move.
        let bounds = self.measured.get();
        let width = if bounds.size.width == Pixels::ZERO {
            window.viewport_size().width
        } else {
            charts::plot_bounds(bounds).size.width
        };
        #[cfg(any(test, feature = "automation"))]
        {
            self.rendered = frame;
        }
        let scales = if frame == Frame::Still {
            Rc::clone(&self.axes.target)
        } else {
            self.scales()
        };
        self.rendered_scales = Rc::clone(&scales);
        let mut delay = frame.delay(&self.shown.panel, width, window.scale_factor());
        if !Rc::ptr_eq(&scales, &self.axes.target) {
            delay = delay.map(|delay| delay.min(Duration::from_millis(16)));
        }
        if let (Some(clock), Some(delay)) = (clock, delay) {
            #[cfg(feature = "automation")]
            self.motion_frames.set(self.motion_frames.get() + 1);
            clock.request(delay, cx);
        } else {
            self.motion = None;
        }

        let plot = charts::plot_without_cursor(
            Rc::clone(&self.shown.panel),
            self.shown.inspection,
            Rc::clone(&self.shown.hidden),
            Rc::clone(&self.measured),
            self.shown.time,
            (Rc::clone(&self.shown.edge), scales),
            (Rc::clone(&self.curves), frame),
        );
        let opacity = match frame {
            Frame::Reveal { progress } => 0.65 + 0.35 * progress,
            _ => 1.0,
        };
        gpui::div().size_full().opacity(opacity).child(plot)
    }
}

/// The plots of the charts the page drew in the last frame, by panel id. A plot holds its
/// panel's readings, so the page lets go of a plot no frame drew.
pub(crate) struct Plots {
    following: Option<Instant>,
    #[cfg(feature = "automation")]
    motion_frames: Rc<Cell<u64>>,
    clock: Rc<PlotClock>,
    renders: Rc<Cell<u64>>,
    curve_builds: Rc<Cell<u64>>,
}

/// One timer per dashboard. All visible plots draw the same instant, at the cadence
/// the widest moving plot needs. Neither a timer nor a plot keeps the dashboard alive.
struct PlotClock {
    now: Cell<Instant>,
    last: Cell<Option<(TimeWindow, TimeWindow, Motion)>>,
    views: RefCell<BTreeMap<String, Held>>,
    timer: RefCell<Option<(Instant, gpui::Task<()>)>>,
}

impl PlotClock {
    /// Plots entering the viewport share the travel of their neighbors. Replace
    /// the old timer once, so it cannot redraw the new slide almost immediately.
    fn transition(&self, before: TimeWindow, after: TimeWindow, now: Instant) -> Option<Motion> {
        let last = self.last.get();
        if self.now.get() == now
            && let Some((from, to, motion)) = last
            && (from, to) == (before, after)
        {
            return Some(motion);
        }

        let previous = last
            .filter(|(_, to, _)| *to == before)
            .map(|(_, _, motion)| motion);
        let motion = Motion::between(before, after, now, previous)?;
        self.timer.take();
        self.now.set(now);
        self.last.set(Some((before, after, motion)));
        Some(motion)
    }

    fn request(self: &Rc<Self>, delay: Duration, cx: &App) {
        let deadline = self.now.get() + delay;
        let mut pending = self.timer.borrow_mut();
        if pending.as_ref().is_some_and(|(due, _)| *due <= deadline) {
            return;
        }

        let clock = Rc::downgrade(self);
        let executor = cx.background_executor();
        let timer = executor.timer(deadline.saturating_duration_since(executor.now()));
        let task = cx.spawn(async move |cx| {
            timer.await;
            if let Some(clock) = clock.upgrade() {
                cx.update(|cx| clock.advance(cx.background_executor().now(), cx));
            }
        });
        *pending = Some((deadline, task));
    }

    fn advance(&self, now: Instant, cx: &mut App) {
        self.timer.take();
        self.now.set(now);
        for held in self.views.borrow().values() {
            if held.drawn && held.view.read(cx).motion.is_some() {
                cx.notify(held.view.entity_id());
            }
        }
    }
}

struct Held {
    view: Entity<Plot>,
    drawn: bool,
    follows: bool,
}

impl Plots {
    pub(crate) fn new() -> Self {
        Self {
            following: None,
            #[cfg(feature = "automation")]
            motion_frames: Rc::new(Cell::new(0)),
            clock: Rc::new(PlotClock {
                now: Cell::new(Instant::now()),
                last: Cell::new(None),
                views: RefCell::default(),
                timer: RefCell::default(),
            }),
            renders: Rc::new(Cell::new(0)),
            curve_builds: Rc::new(Cell::new(0)),
        }
    }

    /// How many times a plot has rendered, which the page's reports give.
    pub(crate) fn renders(&self) -> u64 {
        self.renders.get()
    }

    #[cfg(feature = "automation")]
    pub(crate) fn motion_frames(&self) -> u64 {
        self.motion_frames.get()
    }

    /// Remaining travel in seconds on each sliding chart's last rendered time axis.
    #[cfg(feature = "automation")]
    pub(crate) fn sliding_seconds(&self, cx: &App) -> BTreeMap<String, f32> {
        let views = self.clock.views.borrow();
        let mut seconds = BTreeMap::new();
        for (id, held) in views.iter().filter(|(_, held)| held.drawn) {
            let plot = held.view.read(cx);
            if let Frame::Slide { remaining, .. } = plot.rendered {
                seconds.insert(id.clone(), remaining);
            }
        }
        seconds
    }

    #[cfg(feature = "automation")]
    pub(crate) fn plot_axes(&self, cx: &App) -> serde_json::Value {
        let mut axes = serde_json::Map::new();
        for (id, held) in self
            .clock
            .views
            .borrow()
            .iter()
            .filter(|(_, held)| held.drawn)
        {
            let plot = held.view.read(cx);
            let measured = plot.measured.get();
            if measured.size.width == Pixels::ZERO {
                continue;
            }
            let bounds = charts::plot_bounds(measured);
            let offset = plot.rendered.offset(bounds.size.width);
            let left = bounds.left() - offset;
            let limits: BTreeMap<_, _> = plot
                .rendered_scales
                .iter()
                .map(|(axis, scale)| (axis, [scale.minimum, scale.maximum]))
                .collect();
            axes.insert(
                id.clone(),
                serde_json::json!({
                    "left": f32::from(left),
                    "right": f32::from(left + bounds.size.width),
                    "limits": limits,
                }),
            );
        }
        serde_json::Value::Object(axes)
    }

    pub(crate) fn stop_motion(&self, cx: &mut App) {
        self.clock.timer.take();
        self.clock.last.set(None);
        for held in self.clock.views.borrow_mut().values_mut() {
            held.follows = false;
            held.view.update(cx, |plot, _| {
                plot.motion = None;
                #[cfg(any(test, feature = "automation"))]
                {
                    plot.rendered = Frame::Still;
                }
            });
        }
    }

    /// How many curves the plots have built, which the page's reports give.
    pub(crate) fn curve_builds(&self) -> u64 {
        self.curve_builds.get()
    }

    /// How many plots the page holds.
    pub(crate) fn held(&self) -> usize {
        self.clock.views.borrow().len()
    }

    /// The width of the widest plot the last frame drew, none where it drew none. Only a test
    /// build's charts drawn from the files read it.
    pub(crate) fn widest(&self, cx: &App) -> Option<Pixels> {
        let views = self.clock.views.borrow();
        let drawn = views.values().filter(|held| held.drawn);
        drawn
            .map(|held| held.view.read(cx).measured.get().size.width)
            .filter(|&width| width > Pixels::ZERO)
            .reduce(Pixels::max)
    }

    /// Dialogs are built before this frame lays out its rows. At that point `begin_frame`
    /// has kept precisely the last frame's plots and cleared their drawn flags.
    pub(crate) fn last_width(&self, id: &str, cx: &App) -> Option<Pixels> {
        let views = self.clock.views.borrow();
        let bounds = views.get(id)?.view.read(cx).measured.get();
        (bounds.size.width > Pixels::ZERO).then(|| charts::plot_bounds(bounds).size.width)
    }

    /// Bounds and time axis from the same frame the pointer will hit.
    #[cfg(feature = "automation")]
    pub(crate) fn measured(
        &self,
        id: &str,
        cx: &App,
    ) -> Option<(Bounds<Pixels>, TimeWindow, Frame)> {
        let views = self.clock.views.borrow();
        let held = views.get(id).filter(|held| held.drawn)?;
        let plot = held.view.read(cx);

        Some((plot.measured.get(), plot.shown.time?, plot.rendered))
    }

    /// The ids of the charts whose plots the last frame drew, those in view. Only the charts
    /// drawn from the files read them.
    pub(crate) fn drawn_ids(&self) -> std::collections::BTreeSet<String> {
        let views = self.clock.views.borrow();
        let drawn = views.iter().filter(|(_, held)| held.drawn);
        drawn.map(|(id, _)| id.clone()).collect()
    }

    /// Lets go of the plots the last frame did not draw, before the page draws the next.
    pub(crate) fn begin_frame(&mut self, following: Option<Instant>) {
        self.following = following;
        if let Some(now) = following {
            // After all moving lines leave the viewport the clock stops ticking.
            if self.clock.timer.borrow().is_none() {
                self.clock.now.set(now.max(self.clock.now.get()));
            }
        } else {
            self.clock.timer.take();
            self.clock.last.set(None);
        }
        let mut views = self.clock.views.borrow_mut();
        views.retain(|_, held| held.drawn);
        for held in views.values_mut() {
            held.drawn = false;
        }
    }

    pub(crate) fn left_edge(&self, shown: &Shown, cx: &App) -> Rc<charts::LeftEdge> {
        let views = self.clock.views.borrow();
        let Some(held) = views.get(&shown.panel.id) else {
            return Rc::default();
        };
        let plot = held.view.read(cx);
        if plot.shown.same(shown) {
            return Rc::clone(&plot.shown.edge);
        }

        if held.follows
            && self.following.is_some()
            && let (Some(before), Some(after)) = (plot.shown.time, shown.time)
            && before.span == after.span
            && matches!(after.first.checked_sub(before.first), Some(0 | 1))
            && plot.shown.hidden == shown.hidden
        {
            return Rc::new(plot.curves.left_edge(&shown.panel, &shown.hidden));
        }

        Rc::default()
    }

    pub(crate) fn scales(&self, id: &str, cx: &App) -> Rc<charts::Scales> {
        self.clock.views.borrow()[id].view.read(cx).scales()
    }

    /// The plot that shows `shown`, and where it was laid out. The plot is the last frame's
    /// when it showed the same, and a new view otherwise, since a view notified while the
    /// window draws is drawn again only in the next frame.
    pub(crate) fn plot(
        &self,
        shown: Shown,
        cx: &mut App,
    ) -> (AnyElement, Rc<Cell<Bounds<Pixels>>>) {
        let mut views = self.clock.views.borrow_mut();
        let follows = self.following.is_some() && charts::slides(&shown.panel);
        let mut entering = None;
        let (measured, curves, motion) = if let Some(held) = views.get_mut(&shown.panel.id) {
            held.drawn = true;
            let plot = held.view.read(cx);
            let motion = self
                .following
                .filter(|_| follows && held.follows)
                .and_then(|now| shown.transition(plot, now, &self.clock));
            if plot.shown.same(&shown) && motion == plot.motion {
                held.follows = follows;
                return (plot_held(held.view.clone()), Rc::clone(&plot.measured));
            }

            (Rc::clone(&plot.measured), Rc::clone(&plot.curves), motion)
        } else {
            if views.len() >= PLOTS_MAX {
                views.clear();
            }

            if follows {
                entering = self.following;
            }
            let curves = HeldCurves::new(Rc::clone(&self.curve_builds));
            (Rc::new(Cell::new(Bounds::default())), Rc::new(curves), None)
        };

        let id = shown.panel.id.clone();
        let previous = views
            .get(&id)
            .filter(|_| matches!(motion, Some(Motion::Advance { .. })))
            .map(|held| held.view.read(cx));
        let axes = ValueAxes::new(&shown, previous, self.clock.now.get());
        let plot = Plot {
            rendered_scales: Rc::clone(&axes.target),
            axes,
            shown,
            motion,
            entering,
            #[cfg(any(test, feature = "automation"))]
            rendered: Frame::Still,
            clock: Rc::downgrade(&self.clock),
            #[cfg(feature = "automation")]
            motion_frames: Rc::clone(&self.motion_frames),
            measured: Rc::clone(&measured),
            curves,
            renders: Rc::clone(&self.renders),
        };
        let view = cx.new(|_| plot);
        let held = Held {
            view: view.clone(),
            drawn: true,
            follows,
        };
        views.insert(id, held);

        (plot_held(view), measured)
    }
}

fn plot_held(view: Entity<Plot>) -> AnyElement {
    view.cached(StyleRefinement::default().size_full())
        .into_any_element()
}
