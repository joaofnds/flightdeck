//! The plots of a page. Every chart of it ends at an edge that moves with the clock
//! (`live_plot_time`), and shows pictures of the seconds around it (`charts_picture`). While the
//! page stands still, macOS moves those pictures by itself beneath everything the window draws, so
//! neither a menu nor a frame the window skips stops a chart. While it scrolls or changes, and in a
//! hidden window or a picture of one, the window draws the same pictures itself
//! (`live_plot_surface`).
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, Corners, Pixels, Size, WeakEntity, Window, canvas, fill, point,
    prelude::*, px, rgb, size,
};
use num_traits::ToPrimitive;

use crate::chart_axes::{LABEL_LINE, TIME_LABEL_TOP, TimeWindow, tick_seconds};
use crate::charts::content::{Content, Strip, TIMES_REACH, View};
use crate::charts::picture::{Bitmap, LayerPicture, Spaces, WindowPicture};
use crate::charts::redrawn::redrawn;
use crate::charts::{self, Scale};
use crate::data::Panel;
use crate::hour_cycle::HourCycle;
use crate::live_board::{MODULE_RADIUS, ink};

#[path = "live_plot_drawing.rs"]
mod drawing;
#[path = "live_plot_fade.rs"]
pub(crate) mod fade;
#[path = "live_plot_stage.rs"]
pub(crate) mod stage;
#[path = "live_plot_surface.rs"]
mod surface;
#[path = "live_plot_time.rs"]
pub(crate) mod time;
#[cfg(test)]
#[path = "live_plot_told.rs"]
pub(crate) mod told;

use drawing::Drawn;
use fade::Fade;
use stage::{Actor, Easing, Scene, Stage};
use surface::{Layout, Lying, Settling, Surface};
use time::{Asked, Axis, Course, Pace, SAME_SECONDS_MAX, Way, seconds_f64};

/// The most charts whose plots a page holds, well above the charts of every page together.
const PLOTS_MAX: usize = 4096;

/// Whether macOS or the app's own setting asks for no motion.
pub(crate) fn motion_reduced(cx: &App) -> bool {
    let mac = cx.try_global::<MacMotion>();
    cx.reduce_motion() || mac.is_some_and(|mac| (mac.reduced)())
}

/// Reads whether macOS asks for no motion. The launch installs it, so a page drawn without a
/// launch, as in a test, moves the same on every Mac.
pub(crate) struct MacMotion {
    pub(crate) reduced: fn() -> bool,
}

impl gpui::Global for MacMotion {}

/// How many things ask the window to draw the charts itself.
#[derive(Default)]
struct Covers(Rc<Cell<u32>>);

impl gpui::Global for Covers {}

/// Has the window draw the charts itself for as long as it lives, so a picture of what the window
/// draws holds them too.
pub(crate) struct Cover(Rc<Cell<u32>>);

impl Cover {
    #[cfg(feature = "automation")]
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

impl Look {
    /// What names the plot of chart `id` among those of its page.
    pub(crate) fn key(self, id: &str) -> String {
        match self {
            Self::Mini => format!("{MINI_KEY}{id}"),
            Self::Page | Self::Tall => id.to_owned(),
        }
    }
}

/// A chart and how large its plot is.
pub(crate) struct Shown {
    pub panel: Rc<Panel>,
    pub look: Look,
    pub size: Size<Pixels>,
}

/// What a page says of its charts before it draws them.
pub(crate) struct Begin {
    pub now: Instant,
    /// What the wall clock reads at `now`, in seconds.
    pub wall: f64,
    /// The time the charts show, none before the page has any.
    pub window: Option<TimeWindow>,
    /// The wall seconds whose readings the charts hold, and how many each reading stands for.
    pub read: Range<u64>,
    pub stride_seconds: u64,
    /// How often the recording is read for them.
    pub read_every_seconds: u64,
    pub motion: Motion,
    /// The second the user picked.
    pub picked: Option<u64>,
    /// How wide the page's plots are, in view or not, by what names each.
    pub widths: BTreeMap<String, Pixels>,
    /// Whether layers may show the charts, as they may under a shown window whose user moves no
    /// module over the others.
    pub layered: bool,
    /// The screen's pixels a point takes.
    pub scale: f32,
}

/// How the charts of a page move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion {
    /// They stand where they are.
    Stands,
    /// They stand at the end of the stretch the user picked, which they show to the second.
    Ends,
    /// They stand at the newest second read, for a user who asks for no motion, and where a pixel
    /// stands for several seconds, at the last that moved them by one.
    Steps,
    /// They glide with the clock.
    Glides,
}

/// The right edge of the charts of a page whose points stand for as many seconds. Those of a small
/// plot stand for more, and waiting for them would hold back the large ones by minutes over an
/// hour.
#[derive(Clone, Debug)]
struct Edge {
    window: TimeWindow,
    /// The seconds each point of its charts stands for.
    point: u64,
    course: Edging,
    /// How far its charts move at once.
    pace: Pace,
    way: Rc<Way>,
    /// The second the user had picked while it stands.
    picked: Option<u64>,
    /// The frame of the page that last had it jump, or first had it.
    began: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Edging {
    Moves(Course),
    Stands(f64),
    /// It stands until the next frame, as `Motion::Steps` says.
    Steps(f64),
}

/// The least and the most a chart trails the clock past what its points need, so that a reading
/// still comes before the edge has reached it where the Mac is busy.
const TRAIL_SPARE_SECONDS: Range<f64> = 0.5..2.5;
/// The least where the recording is read less often than every second, since a reading that just
/// missed one read comes only with the next.
const TRAIL_SPARE_SELDOM_SECONDS: f64 = 1.5;
/// How far the end of the range may stand from the edge for a chart that stops to stay where it
/// is, past what it trails by and the step it takes next.
const STOP_SECONDS: f64 = 4.0;

impl Edge {
    /// What the charts whose points stand for `point` seconds ask of their edge at `pace`, where
    /// their readings are of the wall seconds `read` and are read every `every` seconds.
    fn asked(point: u64, pace: Pace, (read, every): (&Range<u64>, u64)) -> Asked {
        // A smooth curve bends into a point by the one after it.
        let waits = u64::from(point == 1);
        let least = if every == 1 {
            TRAIL_SPARE_SECONDS.start
        } else {
            TRAIL_SPARE_SELDOM_SECONDS
        };
        let spare = (seconds_f64(point) / 4.0).clamp(least, TRAIL_SPARE_SECONDS.end);
        Asked {
            // Whole steps, so that every edge of the page takes its steps at the same instants.
            trail_seconds: pace.whole(seconds_f64((point + waits).max(every)) + spare),
            // Floors, to the end of the last point whose seconds were all read.
            end: seconds_f64((read.end / point * point).saturating_sub(waits)),
            // The points before the first in view bend the line up to it.
            first: seconds_f64((read.start.div_ceil(point) + 2) * point),
        }
    }

    /// Whether the edge stands at `now` where `last` did, but for the step it may just have taken.
    fn goes_on(&self, last: &Self, now: Instant) -> bool {
        if self.window.span != last.window.span {
            return false;
        }

        let step = self.step_seconds().max(last.step_seconds());
        (self.right(now) - last.right(now)).abs() <= step + SAME_SECONDS_MAX
    }

    /// How far it moves at once, none while it stands.
    fn step_seconds(&self) -> f64 {
        match self.course {
            Edging::Moves(_) => self.pace.step_seconds(),
            Edging::Stands(_) => 0.0,
            // A read brings one second, and a pixel can stand for more.
            Edging::Steps(_) => self.pace.step_seconds().max(1.0),
        }
    }

    fn of(last: Option<&Self>, begin: &Begin, window: TimeWindow, point: u64) -> Option<Self> {
        let widest = begin.widths.values().copied().reduce(Pixels::max)?;
        // From the pixels the pictures move by. A plot half a pixel wider than whole took a step of
        // two every other minute while its steps were timed by its own width.
        let widest = Measure::of(widest, begin.scale, window.span);
        let pace = Pace::of(widest.pixels_per_second);
        let asked = Self::asked(point, pace, (&begin.read, begin.read_every_seconds));

        let stands = match begin.motion {
            Motion::Ends => {
                let right = seconds_f64(window.first + window.span);
                Some((right, Edging::Stands(right)))
            }
            Motion::Stands => {
                let right = Self::stand(last, begin, window, asked.trail_seconds);
                Some((right, Edging::Stands(right)))
            }
            Motion::Steps => {
                let newest = seconds_f64(window.first + window.span);
                // Where a pixel stands for seconds, a chart that moved less would be built again
                // each second to look the same.
                let right = if pace.step_seconds() > 1.0 {
                    pace.step(newest)
                } else {
                    newest
                };
                Some((right, Edging::Steps(right)))
            }
            Motion::Glides => None,
        };
        if let Some((right, course)) = stands {
            return Some(Self {
                window,
                point,
                course,
                pace,
                way: Rc::new(Way::still(right, begin.now)),
                picked: begin.picked,
                began: 0,
            });
        }
        let clock = (begin.now, begin.wall);
        let last = last.filter(|last| last.window.span == window.span);
        let course = match last.map(|last| last.course) {
            Some(Edging::Moves(course)) => course.follow(clock, (window.span, asked)),
            Some(Edging::Stands(right)) => Course::from(Some(right), clock, (window.span, asked)),
            // One that stepped stands ahead of the clock's place, and would creep until that came.
            Some(Edging::Steps(_)) | None => Course::from(None, clock, (window.span, asked)),
        };
        let way = match last {
            // The same course at the same pace leads the same way, which layers already go.
            Some(last) if last.goes((course, pace)) => Rc::clone(&last.way),
            _ => Rc::new(Way::of(&course, pace, begin.now)),
        };
        Some(Self {
            window,
            point,
            course: Edging::Moves(course),
            pace,
            way,
            picked: None,
            began: 0,
        })
    }

    fn goes(&self, (course, pace): (Course, Pace)) -> bool {
        self.course == Edging::Moves(course) && self.pace == pace
    }

    /// Where the edge stands while nothing moves it: where it was when it stopped, so a pause or a
    /// press shifts no chart, or past it by the seconds the user then steps past it. At the end of
    /// the range where the user picked another.
    fn stand(last: Option<&Self>, begin: &Begin, window: TimeWindow, trail: f64) -> f64 {
        let end = seconds_f64(window.first + window.span);
        let Some(last) = last.filter(|last| last.window.span == window.span) else {
            return end;
        };
        let stood = last.right(begin.now);
        // A window that moved to end where the charts do leaves them there.
        let beside = (end - stood).abs() < 1.0;
        let stays = match last.course {
            Edging::Stands(_) | Edging::Steps(_) => last.window == window || beside,
            // The charts trail the newest second, and never pass it.
            Edging::Moves(_) => {
                let trails = 0.0..=trail + last.step_seconds() + STOP_SECONDS;
                beside || trails.contains(&(end - stood))
            }
        };
        if !stays {
            return end;
        }

        match (last.picked, begin.picked) {
            (Some(before), Some(picked)) if picked > before && seconds_f64(picked) >= stood => {
                seconds_f64(picked + 1)
            }
            _ => stood,
        }
    }

    const fn stands(&self) -> bool {
        !matches!(self.course, Edging::Moves(_))
    }

    fn right(&self, now: Instant) -> f64 {
        match self.course {
            Edging::Stands(right) | Edging::Steps(right) => right,
            Edging::Moves(_) => self.way.at(now),
        }
    }

    fn axis(&self, now: Instant) -> Axis {
        Axis {
            right: self.right(now),
            span: self.window.span,
        }
    }

    /// What a chart shows from now until it waits for its next reading. One that stands shows the
    /// readings it has up to its edge, and one that steps shows its points up to there, which its
    /// next steps only move on until another is whole.
    fn view(&self) -> View {
        let reach = self.way.reach();
        let (read, end) = match self.course {
            Edging::Moves(course) => (course.asked().end, reach.end),
            Edging::Stands(right) => (right.ceil(), reach.end),
            Edging::Steps(right) => {
                let point = seconds_f64(self.point);
                let read = (right / point).floor() * point;
                (read, read + point)
            }
        };
        let Some(read) = read.to_u64() else {
            unreachable!("a chart's seconds fit the clock");
        };
        View {
            seconds: reach.start - seconds_f64(self.window.span)..end,
            read,
        }
    }
}

/// Where a chart's plot lies in the window, which the pointer needs between two frames.
#[derive(Default)]
pub(crate) struct Placed {
    plot: Cell<Bounds<Pixels>>,
    /// The part of the window its page leaves in view.
    mask: Cell<Bounds<Pixels>>,
    /// The module it stands in, whose ground is drawn with it.
    card: Cell<Option<Bounds<Pixels>>>,
}

impl Placed {
    /// Where the plot lies in the window.
    pub(crate) fn plot(&self) -> Bounds<Pixels> {
        self.plot.get()
    }
}

/// A picture on its way through a plot.
pub(crate) struct Sprite<Picture> {
    pub picture: Picture,
    /// Its size in the screen's pixels.
    pub width: usize,
    pub height: usize,
    pub area: Area,
    /// How far below the top of its area it stands.
    pub top: Pixels,
    pub track: Track,
    /// How it comes and goes, none for the plot itself, which its edges cut.
    pub fade: Option<Fade>,
}

impl<Picture> Sprite<Picture> {
    /// How far right of the left edge of its plot it stands while that edge is at pixel `left`, and
    /// how much of it shows there, for a plot `width` pixels wide.
    pub(crate) fn stands(&self, left: f64, (width, scale): (f64, f32)) -> (f64, f64) {
        let across = self.track.across(left);
        let Some(fade) = self.fade else {
            return (across, 1.0);
        };
        let Some(own) = self.width.to_f64() else {
            unreachable!("a picture's sides are within its limit");
        };
        let reach = f64::from(f32::from(self.area.reach()) * scale);
        let start = self.track.padding() - fade.over;
        let start = start.max(0.0) - reach;
        let shows = fade.opacity(&(across..across + own), &(start..width + reach));
        (across, shows)
    }
}

/// The part of a chart a picture shows in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Area {
    Plot,
    /// The row of times under it.
    Labels,
}

impl Area {
    /// The area of a chart whose plot lies at `plot`.
    pub(crate) fn bounds(self, plot: Bounds<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Plot => plot,
            Self::Labels => Bounds::new(
                point(
                    plot.left() - self.reach(),
                    plot.bottom() + px(TIME_LABEL_TOP),
                ),
                size(plot.size.width + self.reach() * 2.0, px(LABEL_LINE)),
            ),
        }
    }

    /// How far it reaches past the plot at each end.
    pub(crate) const fn reach(self) -> Pixels {
        match self {
            Self::Plot => Pixels::ZERO,
            Self::Labels => TIMES_REACH,
        }
    }
}

/// Where the left edge of a picture goes, counted in the screen's pixels from the clock's zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Track {
    /// It stands at its time.
    Time(f64),
    /// It stands at the start of its room, or as far left as the plot shows of it until the room
    /// ends.
    Within { start: f64, end: f64, padding: f64 },
}

impl Track {
    /// How far right of the plot's left edge the picture stands while that edge is at pixel
    /// `left`.
    pub(crate) fn across(self, left: f64) -> f64 {
        match self {
            Self::Time(origin) => origin - left,
            Self::Within {
                start,
                end,
                padding,
            } => (start - left).max(padding).min(end - left).round(),
        }
    }

    /// How far right of the plot's left edge the picture stands at least while it shows whole, so
    /// that one the end of its room pushes out goes before it is pressed against the edge.
    const fn padding(self) -> f64 {
        match self {
            Self::Time(_) => 0.0,
            Self::Within { padding, .. } => padding,
        }
    }
}

/// A plot's size as its pictures need it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Measure {
    /// How wide the plot is, in the screen's pixels.
    pub width: f64,
    /// The screen's pixels a second takes.
    pub pixels_per_second: f64,
}

/// How far below half a pixel a place still rounds up, more than the wall clock's seconds lose in
/// a product. A plot half as wide as the widest is on a half every other step, and what was lost
/// would otherwise decide each time which way it goes.
const HALF_PIXEL_SPARE: f64 = 1e-3;

impl Measure {
    /// That of a plot `width` wide on a screen of `scale` pixels a point, which shows `span`
    /// seconds.
    pub(crate) fn of(width: Pixels, scale: f32, span: u64) -> Self {
        let width = f64::from((f32::from(width) * scale).round().max(1.0));
        Self {
            width,
            pixels_per_second: width / seconds_f64(span),
        }
    }

    /// The pixel the plot's left edge stands at while its right one is at `right`.
    pub(crate) fn left(self, right: f64) -> f64 {
        (right * self.pixels_per_second + HALF_PIXEL_SPARE).round() - self.width
    }
}

/// One chart of the page.
struct Chart {
    /// Whether the frame under way drew it.
    drawn: bool,
    /// Whether that frame drew its plot, which a module without readings has none of.
    plots: bool,
    placed: Rc<Placed>,
    plotted: Option<Plotted>,
}

impl Chart {
    fn lying(&self, key: &str, edge: Option<&Edge>) -> Lying {
        let plotted = self.plotted.as_ref().filter(|_| self.plots);
        Lying {
            key: key.to_owned(),
            card: self.placed.card.get(),
            mask: self.placed.mask.get(),
            plot: plotted.map(|_| self.placed.plot.get()),
            began: plotted.map(|plotted| plotted.began),
            edge_began: plotted.and(edge).map(|edge| edge.began),
        }
    }
}

/// What a chart's plot shows.
struct Plotted {
    panel: Rc<Panel>,
    look: Look,
    measure: Measure,
    /// The hours its times are written in.
    hours: HourCycle,
    content: Arc<Content>,
    /// What the chart showed when `content` was built.
    view: View,
    pictures: Rc<Pictures>,
    /// Counts the contents drawn, so a layer knows a new one.
    version: u64,
    /// The version that began what it shows, which the readings that follow only go on with.
    began: u64,
    /// What `Edge::began` was in the last frame that drew it.
    edge_began: u64,
    easing: Option<Easing>,
    /// How many seconds in view changed how they look while the chart moved on.
    #[cfg(feature = "automation")]
    redrawn: usize,
    /// How often its curves were built, to draw them or to find that they stay as they are.
    #[cfg(any(test, feature = "automation"))]
    built: usize,
}

impl Plotted {
    /// Whether what is drawn still shows `shown` over `view`, of which `content` gives what a strip
    /// would draw. New readings past what the pictures were drawn for leave them as they are.
    fn stays(&mut self, shown: &Shown, view: &View, content: impl Fn(Strip) -> Content) -> bool {
        if !self.content.strip.covers(&view.seconds) {
            return false;
        }
        // A range that moved on has another panel each second. It draws the same readings over the
        // same view until the next are read.
        let readings_stay = std::ptr::eq(self.panel.reached(), shown.panel.reached());
        if Rc::ptr_eq(&self.panel, &shown.panel) || (readings_stay && self.view == *view) {
            return true;
        }

        #[cfg(any(test, feature = "automation"))]
        {
            self.built += 1;
        }
        let stays = content(self.content.strip) == *self.content;
        if stays {
            self.view = view.clone();
        }
        stays
    }
}

/// What `Plotted::edge_began` is of a chart that comes back into view, whose edge began in no frame
/// it remembers. The first frame is 1.
const NO_FRAME: u64 = 0;

impl Plotted {
    /// Has the chart keep no more than its drawing, from which the frame that brings it back goes
    /// on. A stack of Apps takes longer to draw than the screen shows a frame, so a scroll would
    /// stall where one comes back. It comes back on the scale it has by then, and goes to none.
    fn leave_view(&mut self) {
        self.pictures.window_retire();
        self.easing = None;
        self.edge_began = NO_FRAME;
    }
}

/// The pictures of a content. It is drawn once, when something first shows it, and both the layers
/// and the window show that drawing, so a chart goes from one to the other within a frame.
struct Pictures {
    drawing: RefCell<Drawn>,
    /// Counts the drawings of every chart.
    drawings: Rc<Cell<u64>>,
    layers: OnceCell<Vec<Sprite<LayerPicture>>>,
    /// None while the layers show the chart, since the window keeps two copies of each.
    window: RefCell<Option<Vec<Sprite<WindowPicture>>>>,
    retired: Retired,
}

/// Pictures the window drew once and shows no longer. It keeps each until told to let go of it.
type Retired = Rc<RefCell<Vec<WindowPicture>>>;

impl Pictures {
    /// The pictures of `content`, each as `hand` gives it over.
    fn sprites<Picture>(
        &self,
        (content, spaces): (&Arc<Content>, &Spaces),
        hand: impl Fn(&Bitmap) -> Option<Picture>,
    ) -> Vec<Sprite<Picture>> {
        let mut drawing = self.drawing.borrow_mut();
        if !drawing.is_whole() {
            self.drawings.set(self.drawings.get() + 1);
        }
        drawing.whole(content, &spaces.drawing).sprites(hand)
    }

    fn layers(&self, content: &Arc<Content>, spaces: &Spaces) -> &[Sprite<LayerPicture>] {
        self.layers
            .get_or_init(|| self.sprites((content, spaces), Bitmap::layer_picture))
    }

    fn window_retire(&self) {
        let sprites = self.window.take().into_iter().flatten();
        let pictures = sprites.map(|sprite| sprite.picture);
        self.retired.borrow_mut().extend(pictures);
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        self.window_retire();
    }
}

/// What draws the pictures. A page drawn without it, as in a test, has every chart in its place and
/// shows none.
pub(crate) struct Studio {
    /// What macOS moves the charts with, none in a window never shown.
    pub stage: Option<Box<dyn Stage>>,
    pub spaces: Spaces,
}

/// A view of a window whose frames draw the plots it holds.
pub(crate) trait Page: 'static {
    fn plots(&self) -> &Plots;
}

/// The plots of the charts of a page, by key.
pub(crate) struct Plots {
    /// Each chart the page drew in the last frame, and those of it out of view it drew before.
    charts: RefCell<BTreeMap<String, Chart>>,
    /// The seconds a point of each chart of the page stands for, by what names the chart.
    points: BTreeMap<String, u64>,
    /// The edge of the charts whose points stand for as many seconds.
    edges: BTreeMap<u64, Edge>,
    /// Counts the frames of the page.
    frame: u64,
    now: Instant,
    eases: bool,
    /// Whether layers may show the charts of the frame under way.
    layered: bool,
    /// What the charts of the last frame were drawn on, which is known once all of it was laid out.
    surface: Rc<Cell<Surface>>,
    settling: RefCell<Settling>,
    scale: f32,
    studio: Option<Rc<RefCell<Studio>>>,
    versions: Cell<u64>,
    /// Counts the times a chart was drawn.
    drawings: Rc<Cell<u64>>,
    retired: Retired,
}

impl Plots {
    pub(crate) fn new() -> Self {
        Self {
            charts: RefCell::default(),
            points: BTreeMap::new(),
            edges: BTreeMap::new(),
            frame: 0,
            now: Instant::now(),
            eases: false,
            layered: false,
            surface: Rc::new(Cell::new(Surface::Window)),
            settling: RefCell::default(),
            scale: 1.0,
            studio: None,
            versions: Cell::new(0),
            drawings: Rc::default(),
            retired: Rc::default(),
        }
    }

    pub(crate) fn draw_with(&mut self, studio: Studio) {
        self.studio = Some(Rc::new(RefCell::new(studio)));
    }

    /// Lets go of the plots of a page the user left, and moves the edges on, before the page draws
    /// the next frame.
    pub(crate) fn begin_frame(&mut self, begin: &Begin) {
        let stage = self.studio.as_ref();
        self.layered = begin.layered && stage.is_some_and(|studio| studio.borrow().stage.is_some());
        self.scale = begin.scale;
        self.frame += 1;
        self.now = begin.now;
        self.eases = begin.motion == Motion::Glides;
        self.begin_frame_edges(begin);
        let mut charts = self.charts.borrow_mut();
        charts.retain(|key, chart| chart.drawn || begin.widths.contains_key(key));
        for chart in charts.values_mut() {
            if let Some(plotted) = chart.plotted.as_mut().filter(|_| !chart.drawn) {
                plotted.leave_view();
            }
            chart.drawn = false;
            chart.plots = false;
        }
    }

    /// Takes that nobody sees the charts from here on. The next frame has those that moved in their
    /// place at once, rather than on their way there from where they were.
    pub(crate) fn leave(&mut self) {
        self.edges.retain(|_, edge| edge.stands());
    }

    fn begin_frame_edges(&mut self, begin: &Begin) {
        let last = std::mem::take(&mut self.edges);
        self.points.clear();
        let Some(window) = begin.window else {
            return;
        };
        for (key, width) in &begin.widths {
            let point = charts::plot_span_seconds(window.span, *width, begin.stride_seconds);
            self.points.insert(key.clone(), point);
        }
        for point in self.points.values() {
            if self.edges.contains_key(point) {
                continue;
            }
            let last = last.get(point);
            let Some(mut edge) = Edge::of(last, begin, window, *point) else {
                continue;
            };
            let goes_on = last.filter(|last| edge.goes_on(last, begin.now));
            edge.began = goes_on.map_or(self.frame, |last| last.began);
            self.edges.insert(*point, edge);
        }
    }

    /// The page's ground, in the `ink` its window was given, which covers the layers while the
    /// window draws the charts itself. Draw it under everything else.
    pub(crate) fn ground(&self, ink: u32) -> AnyElement {
        let surface = Rc::clone(&self.surface);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if surface.get().window_draws() {
                    window.paint_quad(fill(bounds, rgb(ink)));
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// The time the plot `key` names shows at `now`, none before it has any.
    pub(crate) fn axis(&self, key: &str, now: Instant) -> Option<Axis> {
        self.edge(key).map(|edge| edge.axis(now))
    }

    /// Whether the plot `key` names showed a reading of `second` in the last frame. The stroke of
    /// its line is less than a point wide, and its half stays in view after the reading has left.
    pub(crate) fn shows(&self, key: &str, second: u64) -> bool {
        self.edge(key).is_some_and(|edge| {
            let axis = edge.axis(self.now);
            let gone = seconds_f64(second + 1 + edge.point);
            seconds_f64(second) < axis.right && axis.left() < gone
        })
    }

    /// The newest second a chart of the page shows at `now`.
    pub(crate) fn newest(&self, now: Instant) -> Option<u64> {
        let edges = self.edges.values();
        edges.filter_map(|edge| edge.axis(now).second_at(1.0)).max()
    }

    /// The oldest second that the charts showing `second` show at `now`, none where no chart shows
    /// it. Where their edges trail the clock unequally, the newest such second.
    pub(crate) fn oldest_beside(&self, second: u64, now: Instant) -> Option<u64> {
        let edges = self.edges.values();
        let oldest = edges.filter_map(|edge| edge.axis(now).second_at(0.0));
        oldest.filter(|oldest| *oldest <= second).max()
    }

    /// How many seconds after `now` the next second reaches `fraction` of the way across the plot
    /// `key` names, none while it stands.
    pub(crate) fn crossing(&self, key: &str, fraction: f32, now: Instant) -> Option<f64> {
        let edge = self.edge(key)?;
        let Edging::Moves(_) = edge.course else {
            return None;
        };
        Some(edge.axis(now).until_next(fraction))
    }

    /// The edge of the plot `key` names. One the page did not tell of waits for as long as any.
    fn edge(&self, key: &str) -> Option<&Edge> {
        let point = self.points.get(key);
        let edge = point.and_then(|point| self.edges.get(point));
        edge.or_else(|| self.edges.values().next_back())
    }

    /// The ground of the module of chart `id`. Draw it under everything else of the module.
    pub(crate) fn card(&self, id: &str) -> AnyElement {
        let mut charts = self.charts.borrow_mut();
        let chart = Self::chart(&mut charts, id.to_owned());
        let placed = Rc::clone(&chart.placed);
        let surface = Rc::clone(&self.surface);
        canvas(
            move |bounds, window, _| {
                placed.card.set(Some(bounds));
                placed.mask.set(window.content_mask().bounds);
            },
            move |bounds, (), window, _| {
                if surface.get().window_draws() {
                    let ground = fill(bounds, rgb(ink::MODULE));
                    window.paint_quad(ground.corner_radii(px(MODULE_RADIUS)));
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn chart(charts: &mut BTreeMap<String, Chart>, key: String) -> &mut Chart {
        if charts.len() >= PLOTS_MAX {
            charts.clear();
        }
        let chart = charts.entry(key).or_insert_with(|| Chart {
            drawn: true,
            plots: false,
            placed: Rc::default(),
            plotted: None,
        });
        chart.drawn = true;
        chart
    }

    /// The plot that shows `shown`, and where it is laid out. A chart whose readings are those of
    /// the last frame keeps its pictures, so a frame that moves the pointer draws no chart again.
    pub(crate) fn plot(&self, shown: &Shown) -> (AnyElement, Rc<Placed>) {
        let mut charts = self.charts.borrow_mut();
        let (chart, edge) = self.plot_shown(&mut charts, shown);
        let placed = Rc::clone(&chart.placed);
        let painting = self.painting(chart.plotted.as_ref(), edge);
        let laid = Rc::clone(&placed);
        // A small plot stands in no module of its own.
        let alone = shown.look == Look::Mini;
        let panel = Rc::clone(&shown.panel);
        let element = canvas(
            move |bounds, window, _| {
                let plot = charts::plot_bounds(bounds);
                laid.plot.set(plot);
                if alone {
                    laid.mask.set(window.content_mask().bounds.intersect(&plot));
                }
                plot
            },
            move |_, plot, window, _| {
                crate::render_evidence::chart(&panel, plot, window);
                if let Some(painting) = painting.filter(Painting::shows) {
                    report(&panel, painting.paint(plot, window));
                }
            },
        );
        (element.size_full().into_any_element(), placed)
    }

    /// The chart of `shown`, which shows it from here on, and its edge.
    fn plot_shown<'charts>(
        &self,
        charts: &'charts mut BTreeMap<String, Chart>,
        shown: &Shown,
    ) -> (&'charts mut Chart, Option<&Edge>) {
        let key = shown.look.key(&shown.panel.id);
        let edge = self.edge(&key);
        let chart = Self::chart(charts, key);
        chart.plots = true;
        match edge {
            Some(edge) => self.plot_again(&mut chart.plotted, shown, edge),
            None => chart.plotted = None,
        }
        (chart, edge)
    }

    /// Shows `shown` alone on all of the layers. It takes no frame of a window, so a chart in the
    /// menu bar is drawn while the app has none.
    pub(crate) fn show_alone(&mut self, begin: &Begin, shown: &Shown) {
        self.begin_frame(begin);
        let all = Bounds::new(gpui::Point::default(), shown.size);
        {
            let mut charts = self.charts.borrow_mut();
            let (chart, _) = self.plot_shown(&mut charts, shown);
            chart.placed.plot.set(all);
            chart.placed.mask.set(all);
        }

        self.surface.set(Surface::Layers);
        self.present(shown.size);
    }

    /// How the window draws `plotted` in this frame where it has to, none where nothing draws
    /// pictures.
    fn painting(&self, plotted: Option<&Plotted>, edge: Option<&Edge>) -> Option<Painting> {
        let (plotted, edge) = plotted.zip(edge)?;
        Some(Painting {
            surface: Rc::clone(&self.surface),
            studio: Rc::clone(self.studio.as_ref()?),
            content: Arc::clone(&plotted.content),
            pictures: Rc::clone(&plotted.pictures),
            left: plotted.measure.left(edge.right(self.now)),
            width: plotted.measure.width,
            stretch: plotted.easing.and_then(|easing| easing.stretch(self.now)),
            scale: self.scale,
        })
    }

    /// Has `last` show `shown` where what it was drawn of no longer does.
    fn plot_again(&self, last: &mut Option<Plotted>, shown: &Shown, edge: &Edge) {
        let measure = Measure::of(shown.size.width, self.scale, edge.window.span);
        let view = edge.view();
        let look = shown.look;
        let hours = HourCycle::current();
        let every_seconds = tick_seconds(edge.window.span, f32::from(shown.size.width));
        let panel = shown.panel.reached();
        let content = |strip: Strip| Content::of((panel, look), (strip, &view), every_seconds);
        let size = (measure.pixels_per_second, shown.size.height, self.scale);
        let strip = Strip::around(&view.seconds, size);

        let alike = |last: &&mut Plotted| {
            (last.measure, last.look, last.hours) == (measure, look, hours)
                && last.content.strip.draws_alike(strip)
        };
        if let Some(last) = last.as_mut().filter(alike)
            && last.stays(shown, &view, content)
        {
            last.panel = Rc::clone(&shown.panel);
            last.edge_began = edge.began;
            return;
        }

        self.versions.set(self.versions.get() + 1);
        let mut next = Plotted {
            panel: Rc::clone(&shown.panel),
            look,
            measure,
            hours,
            content: Arc::new(content(strip)),
            view: view.clone(),
            pictures: Rc::new(Pictures {
                drawing: RefCell::default(),
                drawings: Rc::clone(&self.drawings),
                layers: OnceCell::new(),
                window: RefCell::default(),
                retired: Rc::clone(&self.retired),
            }),
            version: self.versions.get(),
            began: self.versions.get(),
            edge_began: edge.began,
            easing: None,
            #[cfg(feature = "automation")]
            redrawn: 0,
            #[cfg(any(test, feature = "automation"))]
            built: last.as_ref().map_or(0, |last| last.built) + 1,
        };
        if let Some(last) = last.as_mut().filter(alike) {
            let before = last.pictures.drawing.borrow_mut().handed_on();
            next.pictures.drawing.replace(before);
            self.plot_again_after(&mut next, last, edge);
        }
        if let Some(studio) = &self.studio {
            let spaces = &studio.borrow().spaces.drawing;
            next.pictures
                .drawing
                .borrow_mut()
                .begin(&next.content, spaces);
        }
        *last = Some(next);
    }

    /// Has `next` go on from `last`, which showed the same chart as large, where the chart does.
    fn plot_again_after(&self, next: &mut Plotted, last: &Plotted, edge: &Edge) {
        // A chart without a curve yet shows none on its scale, so none leaves it. Neither does one
        // whose edge jumped, since its curves then stand somewhere else at once.
        let goes_on = last.edge_began == edge.began && last.content.curves();
        let scales = last.content.scale.zip(next.content.scale);
        let scales = scales.filter(|_| self.eases && goes_on);
        next.easing = scales.and_then(|scales| Easing::between(last.easing, scales, self.now));

        // A reading that came late shows where none did, and changes none of those before it.
        let right = edge.right(self.now).min(seconds_f64(last.content.read));
        let seen = edge.view().seconds.start..right;
        let changed = redrawn(&last.content, &next.content, &seen);
        // A scale that comes at once moves every curve in the frame that writes its values.
        let moves = next.content.scale != last.content.scale && next.easing.is_none();
        if changed == 0 && !moves {
            next.began = last.began;
        }
        #[cfg(feature = "automation")]
        {
            next.redrawn = last.redrawn + changed;
        }
    }

    /// What ends a frame. Once everything was laid out it settles what the charts are drawn on, and
    /// once everything was drawn it hands the layers what they show from here on. Draw it last.
    pub(crate) fn finish_frame(page: WeakEntity<impl Page>) -> AnyElement {
        let laid_out = page.clone();
        canvas(
            move |_, window, cx| {
                let viewport = window.viewport_size();
                let settled = laid_out.read_with(cx, |page, _| page.plots().settle(viewport));
                if settled.is_ok_and(|moves| moves) {
                    move_on(laid_out.clone(), cx);
                }
            },
            move |_, (), window, cx| {
                let presented = page.read_with(cx, |page, _| {
                    page.plots().present(window.viewport_size());
                    page.plots().let_go(window)
                });
                if let Err(error) = presented.flatten() {
                    eprintln!("charts: {error}");
                }
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    /// Settles what the charts of the frame laid out are drawn on. Whether the window has to draw
    /// another frame soon, as it does until the layers have taken over. Without a studio nothing
    /// shows the charts, so none has to move.
    fn settle(&self, viewport: Size<Pixels>) -> bool {
        let charts = self.charts.borrow();
        let drawn = charts.iter().filter(|(_, chart)| chart.drawn);
        let layout = self.layered.then(|| Layout {
            viewport,
            scale: self.scale,
            charts: drawn
                .map(|(key, chart)| chart.lying(key, self.edge(key)))
                .collect(),
        });
        let surface = self.settling.borrow_mut().next(layout);
        self.surface.set(surface);
        self.studio.is_some() && surface.window_draws() && (self.layered || self.eases)
    }

    fn present(&self, viewport: Size<Pixels>) {
        let Some(studio) = self
            .studio
            .as_ref()
            .filter(|_| self.surface.get().layers_show())
        else {
            return;
        };
        let charts = self.charts.borrow();
        let shown = charts.iter().filter(|(_, chart)| chart.drawn);
        let mut studio = studio.borrow_mut();
        let Studio { stage, spaces } = &mut *studio;
        let actors = shown.map(|(key, chart)| {
            let plotted = chart.plotted.as_ref().filter(|_| chart.plots);
            let plotted = plotted.zip(self.edge(key));
            Actor {
                key,
                card: chart.placed.card.get(),
                mask: chart.placed.mask.get(),
                plot: chart.placed.plot.get(),
                plotted: plotted.map(|(plotted, edge)| stage::Plotted {
                    sprites: plotted.pictures.layers(&plotted.content, spaces),
                    version: plotted.version,
                    measure: plotted.measure,
                    way: &edge.way,
                    easing: plotted.easing,
                }),
            }
        });
        let scene = Scene {
            viewport,
            scale: self.scale,
            actors: actors.collect(),
        };
        if let Some(stage) = stage {
            stage.present(&scene);
        }

        if self.surface.get() == Surface::Layers {
            let plotted = charts.values().filter_map(|chart| chart.plotted.as_ref());
            plotted.for_each(|plotted| plotted.pictures.window_retire());
        }
    }

    /// Has the window let go of the pictures no chart shows any longer.
    fn let_go(&self, window: &mut Window) -> gpui::Result<()> {
        for image in self.retired.take() {
            window.drop_image(image)?;
        }
        Ok(())
    }

    /// Where the large plot of chart `id` lies in the window, none while the page draws none.
    pub(crate) fn placed(&self, id: &str) -> Option<Bounds<Pixels>> {
        let charts = self.charts.borrow();
        let chart = charts.get(id).filter(|chart| chart.plots)?;
        Some(chart.placed.plot.get())
    }

    /// The value axis of the large plot of chart `id`, none for a chart of rows.
    pub(crate) fn scale(&self, id: &str) -> Option<Scale> {
        self.charts
            .borrow()
            .get(id)?
            .plotted
            .as_ref()?
            .content
            .scale
    }

    /// The line of the large plot of chart `id` that `pointer` lies on at `now`.
    pub(crate) fn pointed_line(
        &self,
        id: &str,
        pointer: gpui::Point<Pixels>,
        now: Instant,
    ) -> Option<usize> {
        let charts = self.charts.borrow();
        let chart = charts.get(id)?;
        let plotted = chart.plotted.as_ref()?;
        let plot = chart.placed.plot.get();
        if !plot.contains(&pointer) {
            return None;
        }
        let left = plotted.measure.left(self.edge(id)?.right(now));
        let into = left - plotted.content.strip.origin();
        let into = px(into.to_f32()? / self.scale);
        let place = pointer - plot.origin + point(into, Pixels::ZERO);
        charts::pointed::pointed_line(plotted.panel.reached(), &plotted.content, place)
    }

    /// The width of the widest plot the last frame drew, none where it drew none.
    pub(crate) fn widest(&self) -> Option<Pixels> {
        let charts = self.charts.borrow();
        let drawn = charts.values().filter(|chart| chart.plots);
        drawn
            .map(|chart| chart.placed.plot.get().size.width)
            .filter(|&width| width > Pixels::ZERO)
            .reduce(Pixels::max)
    }

    /// How wide the large plot of chart `id` was laid out last.
    pub(crate) fn last_width(&self, id: &str) -> Option<Pixels> {
        let width = self.charts.borrow().get(id)?.placed.plot.get().size.width;
        (width > Pixels::ZERO).then_some(width)
    }

    /// The ids of the charts whose plots the last frame drew, those in view.
    pub(crate) fn drawn_ids(&self) -> std::collections::BTreeSet<String> {
        let charts = self.charts.borrow();
        let drawn = charts.iter().filter(|(_, chart)| chart.plots);
        drawn
            .map(|(key, _)| key.strip_prefix(MINI_KEY).unwrap_or(key).to_owned())
            .collect()
    }

    /// How many times a chart of the page changed what it shows so far, which its reports give.
    pub(crate) fn versions(&self) -> u64 {
        self.versions.get()
    }

    /// How many times a chart of the page was drawn so far, for the layers and the window alike.
    #[cfg(test)]
    pub(crate) fn drawings(&self) -> u64 {
        self.drawings.get()
    }

    /// Whether the window drew the charts of the last frame itself.
    #[cfg(test)]
    pub(crate) fn window_draws(&self) -> bool {
        self.surface.get().window_draws()
    }

    /// How many plots the page holds.
    pub(crate) fn held(&self) -> usize {
        self.charts.borrow().len()
    }
}

/// Has the window draw `page` again at the screen's next refresh, as it does to move the charts
/// itself. A frame asked of the window would come at once while macOS resizes it, and a few drawn
/// before the first was shown leave macOS no buffer for another, which stops the app for a second.
fn move_on(page: WeakEntity<impl Page>, cx: &App) {
    let next = cx.spawn(async move |cx| {
        // A page that has closed has no charts to move.
        if let Some(page) = page.upgrade() {
            page.update(cx, |_, cx| cx.notify());
        }
    });
    next.detach();
}

/// Says why the window could not draw `panel` as it should.
fn report(panel: &Panel, drawn: gpui::Result<()>) {
    if let Err(error) = drawn {
        eprintln!("chart {}: {error}", panel.id);
    }
}

/// How the window draws a chart itself in one frame.
struct Painting {
    surface: Rc<Cell<Surface>>,
    studio: Rc<RefCell<Studio>>,
    content: Arc<Content>,
    pictures: Rc<Pictures>,
    /// The pixel the plot's left edge stands at.
    left: f64,
    /// How many pixels the plot is wide.
    width: f64,
    /// How much taller the curves are than on their own scale, and how far lower they begin, as a
    /// share of the plot's height.
    stretch: Option<(f64, f64)>,
    scale: f32,
}

impl Painting {
    fn shows(&self) -> bool {
        self.surface.get().window_draws()
    }

    fn paint(&self, plot: Bounds<Pixels>, window: &mut Window) -> gpui::Result<()> {
        let mut sprites = self.pictures.window.borrow_mut();
        let sprites = sprites.get_or_insert_with(|| {
            let spaces = &self.studio.borrow().spaces;
            let drawn = (&self.content, spaces);
            self.pictures
                .sprites(drawn, |bitmap| bitmap.window_picture(spaces))
        });
        for sprite in sprites.iter() {
            self.paint_sprite(sprite, plot, window)?;
        }
        Ok(())
    }

    fn paint_sprite(
        &self,
        sprite: &Sprite<WindowPicture>,
        plot: Bounds<Pixels>,
        window: &mut Window,
    ) -> gpui::Result<()> {
        let scale = self.scale;
        let whole = |length: Pixels| (f32::from(length) * scale).round();
        let side = |pixels: usize| px(pixels.to_f32().unwrap_or(f32::MAX) / scale);
        let area = sprite.area.bounds(plot);
        let (across, shows) = sprite.stands(self.left, (self.width, scale));
        if shows <= 0.0 {
            return Ok(());
        }
        let across = across.to_f32().unwrap_or(f32::MAX);
        let place = point(
            px((whole(plot.left()) + across) / scale),
            px(whole(area.top() + sprite.top) / scale),
        );
        let mut picture = Bounds::new(place, size(side(sprite.width), side(sprite.height)));
        if let Some((grows, down)) = self.stretch.filter(|_| sprite.area == Area::Plot) {
            let share = |share: f64| share.to_f32().unwrap_or(1.0);
            picture.origin.y = area.top() + area.size.height * share(down);
            picture.size.height *= share(grows);
        }
        window.paint_image(
            area,
            picture,
            Corners::default(),
            Arc::clone(&sprite.picture),
            0,
            false,
        )?;
        // The window draws no picture in part, so what fades has its ground drawn over it instead.
        if let Some(fade) = sprite.fade.filter(|_| shows < 1.0) {
            let hides = (1.0 - shows).to_f32().unwrap_or(1.0);
            let ground = gpui::Hsla::from(rgb(fade.ground)).opacity(hides);
            window.paint_quad(fill(picture.intersect(&area), ground));
        }
        Ok(())
    }
}

#[cfg(feature = "automation")]
#[path = "live_plot_report.rs"]
mod report;
#[cfg(feature = "automation")]
pub(crate) use report::Standing;

#[cfg(test)]
#[path = "live_plot_tests.rs"]
mod tests;
