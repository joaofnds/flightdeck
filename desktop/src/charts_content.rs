//! What the plot of a chart draws over a stretch of time: its curves by the seconds each point
//! stands for, or the stretches its rows fill. A picture, the value scale and the pointer all read
//! this, so none of them can disagree on what the chart shows.
use std::ops::Range;

use gpui::{Pixels, point, px};
use num_traits::ToPrimitive;

use super::board::{self, BoardForm};
use super::trace::Bend;
use super::{
    CURVE_WIDTH_MIN, CurveLook, CurveReading, Panel, ReadingClock, RunPoint, Scale, line_curves,
    panel_clock, prepare_lines, stacked, window_fraction,
};
use crate::chart_axes;
use crate::live_board::MODULE_PADDING;
use crate::live_plot::Look;
use crate::live_plot::time::seconds_f64;

/// What a picture reaches past what it is drawn for at each end, so no line's end shows.
const STRIP_MARGIN: f32 = 2.0;

/// Where a picture lies in time, and how large it draws. Every second has its place counted in the
/// screen's pixels from the clock's zero, so two pictures of the same second at the same size lie
/// a whole number of pixels apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Strip {
    pub first: u64,
    pub end: u64,
    pub pixels_per_second: f64,
    pub height: Pixels,
    /// The screen's pixels a point takes.
    pub scale: f32,
}

impl Strip {
    /// The strip over all of `seconds`, whose ends may stand within a second, for a plot `height`
    /// tall whose seconds take `pixels_per_second`.
    pub(crate) fn around(
        seconds: &Range<f64>,
        (pixels_per_second, height, scale): (f64, Pixels, f32),
    ) -> Self {
        assert!(pixels_per_second > 0.0);
        let margin = f64::from(STRIP_MARGIN * scale) / pixels_per_second;
        let first = (seconds.start - margin).floor().max(0.0).to_u64();
        let end = (seconds.end + margin).ceil().to_u64();
        let (Some(first), Some(end)) = (first, end) else {
            unreachable!("a chart's seconds fit the clock");
        };
        assert!(first < end);
        Self {
            first,
            end,
            pixels_per_second,
            height,
            scale,
        }
    }

    pub(crate) fn covers(self, seconds: &Range<f64>) -> bool {
        seconds_f64(self.first) <= seconds.start && seconds.end <= seconds_f64(self.end)
    }

    /// Whether a second takes as many pixels in `other`, and its plot is as tall.
    pub(crate) fn draws_alike(self, other: Self) -> bool {
        let size = |strip: Self| (strip.pixels_per_second.to_bits(), strip.scale.to_bits());
        size(self) == size(other) && self.height == other.height
    }

    /// The pixel its left edge stands at.
    pub(crate) fn origin(self) -> f64 {
        (seconds_f64(self.first) * self.pixels_per_second).floor()
    }

    /// How many pixels a picture of it `height` tall has each way.
    pub(super) fn pixels(self, height: Pixels) -> Option<[usize; 2]> {
        let end = (seconds_f64(self.end) * self.pixels_per_second).ceil();
        let width = (end - self.origin()).to_usize()?;
        let height = (f32::from(height) * self.scale).ceil().to_usize()?;
        Some([width, height])
    }

    pub(super) fn width(self) -> Pixels {
        self.x(self.end) + px(1.0)
    }

    /// Where `second` begins, from the strip's left edge.
    pub(crate) fn x(self, second: u64) -> Pixels {
        let pixel = seconds_f64(second) * self.pixels_per_second - self.origin();
        let across = pixel / f64::from(self.scale);
        px(across.to_f32().unwrap_or(f32::MAX))
    }

    /// `length` cut to a whole pixel, so a line one pixel wide fills it.
    pub(super) fn whole_pixel(self, length: Pixels) -> f64 {
        let scale = f64::from(self.scale);
        (f64::from(f32::from(length)) * scale + 0.01).floor() / scale
    }

    /// `stretch` between whole pixels, without what lies left of the strip. An end within a pixel
    /// would blend there with the stretch beside it.
    pub(super) fn whole_stretch(self, stretch: &Range<Pixels>) -> Range<Pixels> {
        let whole = |length: Pixels| px((f32::from(length) * self.scale).round() / self.scale);
        whole(stretch.start.max(Pixels::ZERO))..whole(stretch.end)
    }

    /// The pixel where a picture `width` pixels wide begins that stands around the start of
    /// `second`.
    pub(crate) fn centered(self, second: u64, width: usize) -> f64 {
        let Some(width) = width.to_f64() else {
            unreachable!("a picture's sides are within its limit");
        };
        (seconds_f64(second) * self.pixels_per_second - width / 2.0).round()
    }
}

/// What a plot shows until its next readings.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct View {
    /// The seconds in view, whose ends may stand within one.
    pub seconds: Range<f64>,
    /// The end of the seconds whose readings it draws. What comes after them is still to change,
    /// so the plot leaves it empty.
    pub read: u64,
}

/// How far the row of times reaches past its plot at each end, which is the room its module leaves
/// there. A time stands around its second, so one at an edge of the plot needs it.
pub(crate) const TIMES_REACH: Pixels = px(MODULE_PADDING);

/// A point of a curve, at the end of the seconds it stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Dot {
    pub start: u64,
    pub end: u64,
    pub top: f32,
    pub bottom: f32,
}

/// One unbroken curve of a line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Trace {
    /// Which of the chart's lines it is of.
    pub line: usize,
    pub(super) look: CurveLook,
    pub dots: Vec<Dot>,
}

/// A stretch of a row in one color.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fill {
    pub across: Range<Pixels>,
    pub down: Range<Pixels>,
    pub color: u32,
}

/// The name of a state beside its stretch. It stays in view as long as the stretch does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Name {
    pub word: &'static str,
    pub ink: u32,
    /// The color of the state it stands on.
    pub ground: u32,
    pub width: Pixels,
    pub top: Pixels,
    /// Where it may stand, from where it does while all of that is in view.
    pub room: Range<Pixels>,
}

/// What a plot draws over `strip`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Content {
    pub strip: Strip,
    /// Where its readings end, past which it draws the grid alone.
    pub read: u64,
    pub(super) traces: Vec<Trace>,
    pub(super) bend: Bend,
    pub(super) fills: Vec<Fill>,
    pub names: Vec<Name>,
    /// The limits of its values, none for a chart of rows, which measures nothing up its side.
    pub scale: Option<Scale>,
    /// The lines across the plot, each at its height, and their colors.
    pub(super) rules: Vec<(Pixels, u32)>,
    /// The seconds with a line down the plot.
    pub(super) ticks: Vec<u64>,
    /// The times under the plot, each around the start of its second.
    pub labels: Vec<(u64, String)>,
}

impl Content {
    /// What `panel` draws over `strip`, to a scale that holds what a plot shows of it over
    /// `view`, with a time under it every `every_seconds`.
    pub(crate) fn of(
        (panel, look): (&Panel, Look),
        (strip, view): (Strip, &View),
        every_seconds: u64,
    ) -> Self {
        let read = view.read.clamp(strip.first, strip.end);
        // The part of the strip that has readings, which has a second even where none does.
        let drawn = Strip {
            end: read.max(strip.first + 1),
            ..strip
        };
        let mut content = Self {
            strip,
            read,
            traces: Vec::new(),
            bend: Bend::of(panel, strip),
            fills: Vec::new(),
            names: Vec::new(),
            scale: None,
            rules: Vec::new(),
            ticks: Vec::new(),
            labels: Vec::new(),
        };
        match &panel.board.form {
            BoardForm::Lines => {
                content.traces = traces(panel, drawn);
                let shown = view.seconds.start..view.seconds.end.min(seconds_f64(drawn.end));
                let (low, high) = extent(&content.traces, &shown);
                let mut scale = panel.board.scale(low, high);
                if look == Look::Tall {
                    panel.board.label_steps(&mut scale);
                }
                if panel.board.installed_within(scale).is_some() {
                    whole_raised(panel, &mut content.traces);
                }
                content.scale = Some(scale);
            }
            BoardForm::States(rows) => {
                (content.fills, content.names) = super::states::fills(panel, rows, drawn);
            }
            BoardForm::Cores(levels) => content.fills = super::cores::fills(panel, levels, drawn),
        }
        if look == Look::Mini {
            return content;
        }

        let rules = content.scale.iter().flat_map(|scale| scale.ticks());
        let rule = |value: f32| {
            let ink = if value == 0.0 {
                board::GRID_ZERO
            } else {
                board::GRID
            };
            // The lowest line stands on the plot's last row of pixels, not below it.
            let lowest = strip.height - px(1.0 / strip.scale);
            (content.height(value).min(lowest), ink)
        };
        content.rules = rules.map(rule).collect();
        content.ticks = chart_axes::ticks_within(&(strip.first..strip.end), every_seconds);
        let label = |second: &u64| (*second, chart_axes::tick_label(*second, every_seconds));
        content.labels = content.ticks.iter().map(label).collect();
        content
    }

    /// How far down the plot `value` stands. One past a limit stands at it.
    pub(super) fn height(&self, value: f32) -> Pixels {
        let Some(scale) = self.scale else {
            unreachable!("only a chart with a scale places a value");
        };
        let value = value.clamp(scale.minimum, scale.maximum);
        self.strip.height * (1.0 - scale.fraction(value))
    }

    /// Whether it draws a curve, whose height tells the scale it is on.
    pub(crate) fn curves(&self) -> bool {
        !self.traces.is_empty()
    }

    pub(super) fn traces(&self) -> &[Trace] {
        &self.traces
    }
}

impl Trace {
    /// The points the curve is drawn through, from the strip's left edge and the plot's top. It
    /// starts where the first of its seconds does, level with its first point. A curve too narrow
    /// to follow is drawn level at its mean, wide enough to find.
    pub(super) fn points(&self, content: &Content) -> Vec<RunPoint> {
        self.project(content, None)
    }

    /// The two points around the pointer and at most one neighbour on each side. Those are all
    /// the points the tangents of the segment under the pointer depend on.
    pub(super) fn points_near(&self, content: &Content, x: Pixels) -> Vec<RunPoint> {
        self.project(content, Some(x))
    }

    fn project(&self, content: &Content, near: Option<Pixels>) -> Vec<RunPoint> {
        let place = |dot: &Dot| {
            let x = content.strip.x(dot.end);
            RunPoint {
                top: point(x, content.height(dot.top)),
                bottom: point(x, content.height(dot.bottom)),
            }
        };
        let (Some(first), Some(last)) = (self.dots.first(), self.dots.last()) else {
            return Vec::new();
        };

        let (began, ended) = (content.strip.x(first.start), content.strip.x(last.end));
        if near.is_some_and(|x| x < began.min(ended - CURVE_WIDTH_MIN) || x > ended) {
            return Vec::new();
        }
        if ended - began < CURVE_WIDTH_MIN {
            let mean = place(&self.mean());
            return vec![mean.at(ended - CURVE_WIDTH_MIN), mean];
        }
        // Index zero is the level start before the first dot. The first dot at or past x
        // ends the segment. At a repeated second take the first crossing, as the stroke does.
        let count = self.dots.len() + 1;
        let range = near.map_or(0..count, |x| {
            let right = 1 + self
                .dots
                .partition_point(|dot| content.strip.x(dot.end) < x);
            right.saturating_sub(2)..count.min(right + 2)
        });
        let mut points = Vec::with_capacity(range.len());
        if range.start == 0 {
            points.push(place(first).at(began));
        }
        let dots = &self.dots[range.start.saturating_sub(1)..range.end - 1];
        points.extend(dots.iter().map(place));
        points
    }

    /// All its dots as one at their mean, each counted for the seconds it stands for.
    fn mean(&self) -> Dot {
        let (first, last) = (self.dots[0], self.dots[self.dots.len() - 1]);
        let whole = last.end - first.start;
        let (mut shares, mut top, mut bottom) = (0.0, 0.0, 0.0);
        for dot in &self.dots {
            let share = window_fraction(dot.end - dot.start, whole);
            shares += share;
            top += dot.top * share;
            bottom += dot.bottom * share;
        }
        assert!(shares > 0.0);
        Dot {
            start: first.start,
            end: last.end,
            top: top / shares,
            bottom: bottom / shares,
        }
    }
}

impl Bend {
    fn of(panel: &Panel, strip: Strip) -> Self {
        let seconds = panel_clock(panel).map(|clock| {
            let width = width_of(clock.window, strip);
            clock.span_seconds(width)
        });
        if seconds.is_none_or(|seconds| seconds == 1) {
            Self::WithNext
        } else {
            Self::WithLast
        }
    }
}

/// How wide a plot of all of `window` would be at the size of `strip`.
pub(super) fn width_of(window: chart_axes::TimeWindow, strip: Strip) -> Pixels {
    let pixels = seconds_f64(window.span) * strip.pixels_per_second;
    let width = pixels / f64::from(strip.scale);
    px(width.to_f32().unwrap_or(f32::MAX).max(1.0))
}

/// The curves of `panel` that reach into `strip`, in the order of its lines.
fn traces(panel: &Panel, strip: Strip) -> Vec<Trace> {
    let Some(clock) = panel_clock(panel) else {
        return Vec::new();
    };
    let width = width_of(clock.window, strip);
    let lead = 2 * clock.span_seconds(width);
    let mut traces = Vec::new();
    let mut line_index = 0;
    prepare_lines(panel, width, |line, values, geometry| {
        let look = CurveLook::of(line, panel);
        line_curves(values, geometry, |curve| {
            let wanted = strip.first.saturating_sub(lead)..strip.end;
            let dots = dots(&curve, clock, &wanted);
            if dots.last().is_some_and(|last| last.end > strip.first) {
                traces.push(Trace {
                    line: line_index,
                    look,
                    dots,
                });
            }
        });
        line_index += 1;
    });
    rest_lowered(panel, &mut traces);
    traces
}

/// Ends the layer of what the whole of the stack `panel` leaves at the whole's line, over which the
/// mean of what each second left can stand.
fn rest_lowered(panel: &Panel, traces: &mut [Trace]) {
    let Some(rest) = panel.rest_layer() else {
        return;
    };

    let wholes = line_dots(traces, rest + 1);
    let layers = traces.iter_mut().filter(|trace| trace.line == rest);
    for dot in layers.flat_map(|trace| &mut trace.dots) {
        let whole = dot_ending(&wholes, dot.end).map_or(dot.top, |whole| whole.top);
        dot.top = dot.top.min(whole).max(dot.bottom);
    }
}

/// Has the line the stack `panel` ends at run along the top of its layers. Under them it would
/// cross the graph at a height nothing there explains, once they pass all the Mac has.
fn whole_raised(panel: &Panel, traces: &mut [Trace]) {
    let whole = panel.lines.len().strict_sub(1);
    if panel.stack != Some(true) || stacked(panel, &panel.lines[whole]) {
        return;
    }

    let highest = whole.checked_sub(1);
    let highest = highest.map_or_else(Vec::new, |layer| line_dots(traces, layer));
    let wholes = traces.iter_mut().filter(|trace| trace.line == whole);
    for dot in wholes.flat_map(|trace| &mut trace.dots) {
        let layer = dot_ending(&highest, dot.end);
        dot.top = layer.map_or(dot.top, |layer| dot.top.max(layer.top));
    }
}

/// Every point of line `line` of `traces`, in time order.
fn line_dots(traces: &[Trace], line: usize) -> Vec<Dot> {
    let own = traces.iter().filter(|trace| trace.line == line);
    own.flat_map(|trace| trace.dots.iter().copied()).collect()
}

/// The point of `dots` that ends at second `end`.
fn dot_ending(dots: &[Dot], end: u64) -> Option<&Dot> {
    let at = dots.partition_point(|dot| dot.end < end);
    dots.get(at).filter(|dot| dot.end == end)
}

/// The points of `curve` that end within `wanted`, and the two on either side of them, which bend
/// the line on its way out. A point past those changes nothing in view, so the content stays the
/// same when it comes.
fn dots(curve: &[CurveReading], clock: ReadingClock, wanted: &Range<u64>) -> Vec<Dot> {
    let ended_by =
        |second: u64| curve.partition_point(|reading| clock.end(reading.second) <= second);
    let from = ended_by(wanted.start).saturating_sub(2);
    let to = (ended_by(wanted.end) + 2).min(curve.len());
    let dot = |reading: &CurveReading| Dot {
        start: reading.start,
        end: clock.end(reading.second),
        top: reading.top,
        bottom: reading.bottom,
    };
    curve[from..to].iter().map(dot).collect()
}

/// The lowest and highest of zero and the points whose line shows within `view`.
fn extent(traces: &[Trace], view: &Range<f64>) -> (f32, f32) {
    let mut extent = (0.0_f32, 0.0_f32);
    for trace in traces {
        let past = |dot: &Dot| seconds_f64(dot.end) <= view.start;
        let before = trace.dots.partition_point(past).saturating_sub(1);
        let shown = trace.dots[before..].iter();
        let mut left = f64::NEG_INFINITY;
        for dot in shown {
            if left >= view.end {
                break;
            }
            left = seconds_f64(dot.end);
            extent.0 = extent.0.min(dot.top).min(dot.bottom);
            extent.1 = extent.1.max(dot.top).max(dot.bottom);
        }
    }
    extent
}

#[cfg(test)]
#[path = "charts_content_tests.rs"]
pub(crate) mod tests;
