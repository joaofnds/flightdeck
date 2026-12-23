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
use crate::charts::{self, HeldCurves, Inspection, Scale};
use crate::data::Panel;
use crate::live_plot_glide::{Glide, Layers, Overlay, Step, Travel, Turn};

#[cfg(test)]
#[path = "live_plot_motion_tests.rs"]
mod motion_tests;

#[path = "live_plot_measured.rs"]
mod measured;
pub(crate) use measured::Measured;

/// The most charts whose plots a page holds, well above the charts of every page together.
const PLOTS_MAX: usize = 4096;

#[derive(Clone, Copy, PartialEq)]
enum Motion {
    Advance { end: Instant, span: u64, speed: f32 },
    Range { start: Instant },
}

/// Whether macOS or the app's own setting asks for no motion.
pub(crate) fn motion_reduced(cx: &gpui::App) -> bool {
    let mac = cx.try_global::<MacMotion>();
    cx.reduce_motion() || mac.is_some_and(|mac| (mac.reduced)())
}

/// Reads whether macOS asks for no motion. The launch installs it, so a page drawn without a
/// launch, as in a test, moves the same on every Mac.
pub(crate) struct MacMotion {
    pub(crate) reduced: fn() -> bool,
}

impl gpui::Global for MacMotion {}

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

/// The most steps one slide takes on a layer.
const TRAVEL_STEPS_MAX: f32 = 256.0;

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
                let steps = self.steps_per_second(span, panel, width, scale);
                let step = (1.0 / f64::from(steps)).min(f64::from(time_left));
                Some(Duration::from_secs_f64(step.max(0.008)))
            }
        }
    }

    fn steps_per_second(self, span: u64, panel: &Panel, width: Pixels, scale: f32) -> f32 {
        let whole = Self::Slide {
            span,
            remaining: 1.0,
            time_left: 1.0,
        };
        let extra =
            charts::incoming_span(panel, width, self).map_or(Pixels::ZERO, |(extra, _)| extra);
        let distance = f32::from(whole.offset(width) + extra) * scale;
        let slow = (4.0 * distance).min(6.0);
        (2.0 * distance).max(slow).ceil().clamp(2.0, 40.0)
    }

    /// The whole way a slide has left to go on a plot `width` wide, in steps no closer than
    /// `steps_per_second_max` allows, or none where nothing slides.
    pub(crate) fn travel(
        self,
        panel: &Panel,
        width: Pixels,
        scale: f32,
        steps_per_second_max: f32,
    ) -> Option<Travel> {
        let Self::Slide {
            span,
            remaining,
            time_left,
        } = self
        else {
            return None;
        };

        let pace = self
            .steps_per_second(span, panel, width, scale)
            .min(steps_per_second_max);
        let count = (time_left * pace).ceil().clamp(1.0, TRAVEL_STEPS_MAX);
        let mut steps = Vec::new();
        let mut taken = 0.0;
        while taken < count {
            let left = 1.0 - taken / count;
            let frame = Self::Slide {
                span,
                remaining: remaining * left,
                time_left: time_left * left,
            };
            steps.push(Step {
                distance: frame.offset(width),
                covered: charts::covered(panel, width, frame),
            });
            taken += 1.0;
        }

        Some(Travel {
            steps,
            seconds: time_left,
        })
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

/// How much of a chart its plot draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Look {
    #[default]
    Page,
    /// The curves alone, in a plot too small to read a value off.
    Mini,
    /// With each step of the value axis labelled, where a board's shorter charts label its ends.
    Tall,
}

/// What the key of a small plot starts with, since a page can draw the same chart large too.
const MINI_KEY: &str = "mini:";

/// What a chart's plot shows. A plot that shows the same as in the last frame keeps the
/// primitives GPUI drew for it then, so a frame that changes nothing a chart shows, such as a
/// frame that moves the pointer over another chart, draws no chart again.
pub(crate) struct Shown {
    pub(crate) edge: Rc<charts::LeftEdge>,
    pub(crate) look: Look,
    /// How wide the board draws the plot, whose scale fits the points drawn there.
    width: Pixels,
    panel: Rc<Panel>,
    inspection: Inspection,
    time: Option<TimeWindow>,
}

impl Shown {
    pub(crate) fn new(
        panel: Rc<Panel>,
        inspection: Inspection,
        width: Pixels,
        time: Option<TimeWindow>,
    ) -> Self {
        Self {
            edge: Rc::default(),
            look: Look::Page,
            width,
            inspection: charts::plot_inspection(inspection),
            panel,
            time,
        }
    }

    /// What the page holds the plot under.
    fn key(&self) -> String {
        match self.look {
            Look::Mini => format!("{MINI_KEY}{}", self.panel.id),
            Look::Page | Look::Tall => self.panel.id.clone(),
        }
    }

    /// Whether the plot of `self` looks as the plot of `other` does. Panels compare by address:
    /// the page builds a new panel for new readings, and `Rc::make_mut` copies a panel a plot
    /// holds rather than changing it in place.
    fn same(&self, other: &Self) -> bool {
        if !Rc::ptr_eq(&self.panel, &other.panel) {
            return false;
        }

        (self.width, self.inspection, self.time, self.look)
            == (other.width, other.inspection, other.time, other.look)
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

/// The limits of the last paint and of the newly arrived data, none for a chart of rows. A hover
/// can replace the panel many times during one slide without restarting it.
struct ValueAxis {
    target: Option<Scale>,
    start: Option<(Instant, Scale)>,
}

impl ValueAxis {
    fn new(shown: &Shown, previous: Option<&Plot>, now: Instant) -> Self {
        let mut target =
            charts::plot_scale(&shown.panel, shown.inspection, &shown.edge, shown.width);
        if let (Look::Tall, Some(scale)) = (shown.look, &mut target) {
            shown.panel.board.label_steps(scale);
        }
        let start = previous.and_then(|plot| {
            if plot.axis.target == target {
                return plot.axis.start;
            }
            Some((now, plot.rendered_scale?))
        });

        Self { target, start }
    }

    fn at(&self, now: Instant) -> Option<Scale> {
        let target = self.target?;
        let Some((start, previous)) = self.start else {
            return Some(target);
        };
        let progress = now.saturating_duration_since(start).as_secs_f32() / 0.36;
        Some(previous.toward(target, progress))
    }
}

/// One chart's plot, which GPUI draws again only when its view is new or its bounds change.
/// The plot that replaces it keeps its curves, so a chart drawn again for a slide of its window
/// moves the curves it drew rather than building them again.
pub(crate) struct Plot {
    shown: Shown,
    axis: ValueAxis,
    rendered_scale: Option<Scale>,
    motion: Option<Motion>,
    entering: Option<Instant>,
    #[cfg(any(test, feature = "automation"))]
    rendered: Frame,
    clock: Weak<PlotClock>,
    #[cfg(feature = "automation")]
    motion_frames: Rc<Cell<u64>>,
    measured: Rc<Measured>,
    curves: Rc<HeldCurves>,
    glide: Option<Rc<Glide>>,
    /// Whether nothing the window draws lies over the charts, so a layer may.
    clear: bool,
    renders: Rc<Cell<u64>>,
}

impl Plot {
    /// Whether the plot, as the window last drew it, still looks right in a frame that may
    /// use layers, or may not where not `clear`. A plot a layer carries has no curves of its own.
    fn stands(&self, clear: bool) -> bool {
        let carried = self.glide.as_ref().is_some_and(|glide| glide.showing());
        !carried || (clear && self.motion.is_some())
    }

    /// What carries the plot while it slides, none where the window has to draw it.
    fn carrier(&self) -> Option<&Rc<Glide>> {
        self.glide
            .as_ref()
            .filter(|_| self.clear)
            .filter(|glide| glide.available())
    }

    /// The plot's turn on a layer, where its motion from `frame` on can be one.
    fn turn(&self, frame: Frame) -> Option<Turn> {
        let glide = self.carrier()?;
        let time = self.shown.time?;
        matches!(frame, Frame::Slide { .. })
            .then(|| Turn::new(Rc::clone(glide), frame, (time, self.shown.look)))
    }

    /// Where the plot's motion stands in this frame, after it joins a slide already under way.
    fn frame(&mut self, clock: Option<&PlotClock>, window: &Window, cx: &App) -> Frame {
        // The dashboard has now laid out all siblings, including any that started
        // a slide after this new plot was created.
        if let (Some(now), Some(clock)) = (self.entering.take(), clock)
            && let Some((_, window, motion)) = clock.last.get()
            && self.shown.time == Some(window)
            && matches!(motion.frame(now), Frame::Slide { .. })
        {
            self.motion = Some(motion);
        }

        match (self.motion, clock) {
            (Some(motion), Some(clock)) if window.is_visible() && !cx.reduce_motion() => {
                motion.frame(clock.now.get())
            }
            _ => Frame::Still,
        }
    }

    /// A plot entering mid-slide has no layout yet. Use the viewport for
    /// its first timer so a wide line cannot wait half a second to move.
    fn width(&self, window: &Window) -> Pixels {
        let bounds = self.measured.rest();
        if bounds.size.width == Pixels::ZERO {
            window.viewport_size().width
        } else {
            charts::plot_bounds(bounds).size.width
        }
    }

    /// The value axis the plot draws now. A layer shows one picture for the whole slide, so its
    /// axis changes at once rather than leave a new high cut off until the next reading.
    fn scale(&self) -> Option<Scale> {
        if let Some(Motion::Advance { .. }) = self.motion
            && self.carrier().is_none()
            && let Some(clock) = self.clock.upgrade()
        {
            return self.axis.at(clock.now.get());
        }
        self.axis.target
    }
}

impl Render for Plot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let clock = self.clock.upgrade();
        let frame = self.frame(clock.as_deref(), window, cx);
        let width = self.width(window);
        #[cfg(any(test, feature = "automation"))]
        {
            self.rendered = frame;
        }
        let scale = if frame == Frame::Still {
            self.axis.target
        } else {
            self.scale()
        };
        self.rendered_scale = scale;
        self.measured
            .slide(self.motion.filter(|_| matches!(frame, Frame::Slide { .. })));
        let turn = self.turn(frame);
        if turn.is_none()
            && let Some(glide) = &self.glide
        {
            glide.hide(cx);
        }
        let mut delay = frame.delay(&self.shown.panel, width, window.scale_factor());
        if scale != self.axis.target {
            delay = delay.map(|delay| delay.min(Duration::from_millis(16)));
        }
        if turn.is_some() {
            // The layer moves the plot, and the next reading replaces it.
        } else if let (Some(clock), Some(delay)) = (clock, delay) {
            #[cfg(feature = "automation")]
            self.motion_frames.set(self.motion_frames.get() + 1);
            clock.request(delay, cx);
        } else {
            self.motion = None;
        }

        let plot = charts::plot_without_cursor(
            Rc::clone(&self.shown.panel),
            self.shown.inspection,
            Rc::clone(&self.measured),
            (self.shown.time, self.shown.look),
            (Rc::clone(&self.shown.edge), scale),
            (Rc::clone(&self.curves), frame, turn),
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
    /// Makes the layers that carry the charts, none where the window draws every step.
    layers: Option<Layers>,
    clear: bool,
    /// Where the frame under way draws the tooltip of a chart, none while it draws none.
    tooltip: Rc<Cell<Option<Bounds<Pixels>>>>,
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
    glide: Option<Rc<Glide>>,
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
            layers: None,
            clear: false,
            tooltip: Rc::default(),
        }
    }

    /// Lets layers made by `layers` carry the charts between readings.
    pub(crate) fn carry_with(&mut self, layers: Layers) {
        self.layers = Some(layers);
    }

    /// Where a frame says it draws a chart's tooltip, which the layers leave room for.
    pub(crate) fn tooltip_place(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        Rc::clone(&self.tooltip)
    }

    /// What ends a frame: it takes the layers of the charts the frame did not draw off the
    /// window, and has the others show the line at the pointer, `pointed` across every plot, and
    /// leave room for the tooltip.
    pub(crate) fn finish_frame(
        &self,
        pointed: impl Fn() -> Option<f32> + 'static,
    ) -> impl Fn(&mut App) + 'static {
        let clock = Rc::clone(&self.clock);
        let tooltip = Rc::clone(&self.tooltip);
        move |cx| {
            for held in clock.views.borrow().values() {
                let Some(glide) = &held.glide else {
                    continue;
                };
                if !held.drawn {
                    glide.hide(cx);
                    continue;
                }

                let plot = charts::plot_bounds(held.view.read(cx).measured.rest());
                glide.overlay(Overlay {
                    cursor: pointed().map(|fraction| plot.left() + plot.size.width * fraction),
                    tooltip: tooltip.get(),
                });
            }
        }
    }

    /// How many pixels each chart a layer carries has left to travel now.
    #[cfg(feature = "automation")]
    pub(crate) fn gliding(&self) -> BTreeMap<String, f32> {
        let views = self.clock.views.borrow();
        let carried = views.iter().filter_map(|(id, held)| {
            let remaining = held.glide.as_ref()?.remaining()?;
            Some((id.clone(), remaining))
        });
        carried.collect()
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
            let measured = plot.measured.rest();
            if measured.size.width == Pixels::ZERO {
                continue;
            }
            let bounds = charts::plot_bounds(measured);
            let limits = plot
                .rendered_scale
                .map(|scale| [scale.minimum, scale.maximum]);
            axes.insert(
                id.clone(),
                serde_json::json!({
                    "left": f32::from(bounds.left()),
                    "right": f32::from(bounds.right()),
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
                plot.measured.slide(None);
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
            .map(|held| held.view.read(cx).measured.rest().size.width)
            .filter(|&width| width > Pixels::ZERO)
            .reduce(Pixels::max)
    }

    /// Dialogs are built before this frame lays out its rows. At that point `begin_frame`
    /// has kept precisely the last frame's plots and cleared their drawn flags.
    pub(crate) fn last_width(&self, id: &str, cx: &App) -> Option<Pixels> {
        let views = self.clock.views.borrow();
        let bounds = views.get(id)?.view.read(cx).measured.rest();
        (bounds.size.width > Pixels::ZERO).then(|| charts::plot_bounds(bounds).size.width)
    }

    /// Where the plot of the chart `id` lies.
    #[cfg(feature = "automation")]
    pub(crate) fn rest(&self, id: &str, cx: &App) -> Option<Bounds<Pixels>> {
        let views = self.clock.views.borrow();
        let held = views.get(id).filter(|held| held.drawn)?;
        Some(held.view.read(cx).measured.rest())
    }

    /// The bounds and time axis of what the pointer will hit now.
    #[cfg(feature = "automation")]
    pub(crate) fn measured(
        &self,
        id: &str,
        cx: &App,
    ) -> Option<(Bounds<Pixels>, TimeWindow, Frame)> {
        let views = self.clock.views.borrow();
        let held = views.get(id).filter(|held| held.drawn)?;
        let plot = held.view.read(cx);
        let now = cx.background_executor().now();

        Some((
            plot.measured.at(now),
            plot.shown.time?,
            plot.measured.frame(now),
        ))
    }

    /// The ids of the charts whose plots the last frame drew, those in view. Only the charts
    /// drawn from the files read them.
    pub(crate) fn drawn_ids(&self) -> std::collections::BTreeSet<String> {
        let views = self.clock.views.borrow();
        let drawn = views.iter().filter(|(_, held)| held.drawn);
        drawn
            .map(|(key, _)| key.strip_prefix(MINI_KEY).unwrap_or(key).to_owned())
            .collect()
    }

    /// Lets go of the plots the last frame did not draw, before the page draws the next.
    /// Layers may carry the charts while the page is `clear` of anything drawn over them.
    pub(crate) fn begin_frame(&mut self, following: Option<Instant>, clear: bool) {
        self.following = following;
        self.clear = clear;
        self.tooltip.set(None);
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
        let Some(held) = views.get(&shown.key()) else {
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
        {
            return Rc::new(plot.curves.left_edge(&shown.panel));
        }

        Rc::default()
    }

    /// The line of the chart `id` that `pointer` lies on, as the chart stands at `now`.
    pub(crate) fn pointed_line(
        &self,
        id: &str,
        pointer: gpui::Point<Pixels>,
        now: Instant,
        cx: &App,
    ) -> Option<usize> {
        let views = self.clock.views.borrow();
        let plot = views.get(id)?.view.read(cx);
        let shown = &plot.shown;
        let subject = charts::pointed::Subject {
            panel: &shown.panel,
            inspection: shown.inspection,
            edge: &shown.edge,
            scale: plot.scale(),
        };
        charts::pointed::pointed_line(
            &subject,
            charts::plot_bounds(plot.measured.at(now)),
            pointer,
        )
    }

    pub(crate) fn scale(&self, id: &str, cx: &App) -> Option<Scale> {
        self.clock.views.borrow()[id].view.read(cx).scale()
    }

    /// What carries a chart that `follows` the newest second. A chart first drawn at rest, as each
    /// is before the first reading, has none until it follows.
    fn glide(&self, follows: bool) -> Option<Rc<Glide>> {
        let layers = self.layers.as_ref().filter(|_| follows)?;
        Some(Rc::new(Glide::new(Rc::clone(layers))))
    }

    /// The plot that shows `shown`, and where it was laid out. The plot is the last frame's
    /// when it showed the same, and a new view otherwise, since a view notified while the
    /// window draws is drawn again only in the next frame.
    pub(crate) fn plot(&self, shown: Shown, cx: &mut App) -> (AnyElement, Rc<Measured>) {
        let mut views = self.clock.views.borrow_mut();
        let follows = self.following.is_some() && charts::slides(&shown.panel);
        let key = shown.key();
        let mut entering = None;
        let (measured, curves, motion, glide) = if let Some(held) = views.get_mut(&key) {
            held.drawn = true;
            let plot = held.view.read(cx);
            let motion = self
                .following
                .filter(|_| follows && held.follows)
                .and_then(|now| shown.transition(plot, now, &self.clock));
            if plot.shown.same(&shown) && motion == plot.motion && plot.stands(self.clear) {
                held.follows = follows;
                return (plot_held(held.view.clone()), Rc::clone(&plot.measured));
            }

            (
                Rc::clone(&plot.measured),
                Rc::clone(&plot.curves),
                motion,
                held.glide.clone().or_else(|| self.glide(follows)),
            )
        } else {
            if views.len() >= PLOTS_MAX {
                views.clear();
            }

            entering = self.following.filter(|_| follows);
            let curves = HeldCurves::new(Rc::clone(&self.curve_builds));
            (Rc::default(), Rc::new(curves), None, self.glide(follows))
        };

        // The page places the pointer on the new readings before the plot draws them.
        measured.slide(motion);
        let previous = views
            .get(&key)
            .filter(|_| matches!(motion, Some(Motion::Advance { .. })))
            .map(|held| held.view.read(cx));
        let axis = ValueAxis::new(&shown, previous, self.clock.now.get());
        let plot = Plot {
            rendered_scale: axis.target,
            axis,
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
            glide: glide.clone(),
            clear: self.clear,
            renders: Rc::clone(&self.renders),
        };
        let view = cx.new(|_| plot);
        let held = Held {
            view: view.clone(),
            drawn: true,
            follows,
            glide,
        };
        views.insert(key, held);

        (plot_held(view), measured)
    }
}

fn plot_held(view: Entity<Plot>) -> AnyElement {
    view.cached(StyleRefinement::default().size_full())
        .into_any_element()
}
