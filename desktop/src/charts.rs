//! Draws a chart's readings as lines, each reading its own point while the plot has room for a
//! point every second. Past that, each span of a few seconds that the window shows whole is one
//! point at its readings' mean, or at the part of them the user has the charts draw.
//! Why, and the drawings weighed and ruled out, are in `docs/chart-research.md`;
//! read it before changing how a chart draws its readings.

#[path = "charts_trend.rs"]
pub(crate) mod trend;

#[path = "charts_board.rs"]
pub(crate) mod board;

#[path = "charts_condense.rs"]
pub(crate) mod condense;

#[path = "charts_content.rs"]
pub(crate) mod content;

#[path = "charts_facts.rs"]
pub(crate) mod facts;

#[path = "charts_facts_means.rs"]
pub(crate) mod facts_means;

#[path = "charts_cores.rs"]
pub(crate) mod cores;

#[path = "charts_kept.rs"]
mod kept;

#[path = "charts_pointed.rs"]
pub(crate) mod pointed;

#[path = "charts_redrawn.rs"]
pub(crate) mod redrawn;

#[path = "charts_rest.rs"]
pub(crate) mod rest;

#[path = "charts_states.rs"]
pub(crate) mod states;

use gpui::{Bounds, Pixels, Styled, Window, fill, point, px, rgb, size};

pub use crate::chart_axes::TimeWindow;
use crate::data::{Panel, Thinning};
use crate::live_board::ink;

pub const BLUE: u32 = 0x0057_94f2;
pub const ORANGE: u32 = 0x00ff_9830;
/// The ring drawn around a focused control, which holds 3:1 over every fill beneath it.
pub const FOCUS_RING: u32 = 0x008a_b4ff;
pub const PLOT_INSETS: gpui::Edges<Pixels> = gpui::Edges {
    top: px(12.0),
    right: px(8.0),
    bottom: px(0.0),
    left: px(0.0),
};
#[must_use]
pub fn plot_bounds(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(
            bounds.origin.x + PLOT_INSETS.left,
            bounds.origin.y + PLOT_INSETS.top,
        ),
        size(
            (bounds.size.width - (PLOT_INSETS.left + PLOT_INSETS.right)).max(px(1.0)),
            (bounds.size.height - (PLOT_INSETS.top + PLOT_INSETS.bottom)).max(px(1.0)),
        ),
    )
}

/// The box the plot draws in, which keeps room above and right of the plot for its strokes.
pub(crate) fn plot_area(plot: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(plot.left() - PLOT_INSETS.left, plot.top() - PLOT_INSETS.top),
        size(
            plot.size.width + PLOT_INSETS.left + PLOT_INSETS.right,
            plot.size.height + PLOT_INSETS.top + PLOT_INSETS.bottom,
        ),
    )
}

#[must_use]
pub fn color(value: &str) -> u32 {
    match u32::from_str_radix(value.trim_start_matches('#'), 16) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("invalid captured color {value}: {error}");
            ink::LABEL
        }
    }
}

#[must_use]
pub fn number(value: usize) -> f32 {
    match u16::try_from(value) {
        Ok(value) => f32::from(value),
        Err(error) => panic!("bounded UI dimension exceeds u16: {error}"),
    }
}

/// Draws a line in `color` down `bounds` at each of `ticks`, by its share of the width.
pub(crate) fn paint_time_grid(
    bounds: Bounds<Pixels>,
    ticks: &[(f32, u64)],
    color: u32,
    window: &mut Window,
) {
    let hairline = px(1.0 / window.scale_factor());
    for (fraction, _) in ticks.iter().take(64) {
        window.paint_quad(fill(
            Bounds::new(
                point(
                    bounds.origin.x + bounds.size.width * *fraction,
                    bounds.origin.y,
                ),
                size(hairline, bounds.size.height),
            ),
            rgb(color),
        ));
    }
}

/// Hands `visit` each line of `panel` with its readings, each as the top of its area and the base
/// it stands on, and how a plot `width` wide draws them.
fn prepare_lines(
    panel: &Panel,
    width: Pixels,
    mut visit: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>], &Geometry<'_>),
) {
    let (Some(clock), Some(positions)) = (panel_clock(panel), panel.positions.as_deref()) else {
        return;
    };
    let condensed = condense::Condensed::of(panel, 0..positions.len(), width);
    let counted = condensed
        .as_ref()
        .and_then(condense::Condensed::counted_shared);
    let partial_spans = prepare_lines_partial_spans(panel, (clock, width), counted.as_deref());
    let mut index = 0;
    stacked_lines(panel, |line, values| {
        let condensed = condensed.as_ref();
        let drawn = condensed.map(|condensed| condensed.drawn(index, values));
        let (values, counted) = match &drawn {
            Some((values, counted)) => (&values[..], Some(&counted[..])),
            None => (values, None),
        };
        index += 1;
        let geometry = Geometry {
            width,
            segments: panel.segments.as_deref(),
            samples: ClockedReadings {
                clock,
                positions,
                places: panel.places.as_deref(),
            },
            line: Some(line),
            partial_spans: &partial_spans,
            counted,
        };
        visit(line, values, &geometry);
    });
}

/// The spans of a chart's mean in which some shown stacked line has a reading for only some of
/// the seconds others read, as where an App starts or stops partway through one, in time order.
/// Every line draws each reading of such a span, since a line's base is the sum of the lines below
/// it at each second and would part from their means.
fn prepare_lines_partial_spans(
    panel: &Panel,
    (clock, width): (ReadingClock, Pixels),
    counted: Option<&[bool]>,
) -> Vec<u64> {
    let Some(positions) = panel.positions.as_deref() else {
        return Vec::new();
    };

    let stack: Vec<_> = panel
        .lines
        .iter()
        .filter(|line| stacked(panel, line))
        .collect();
    if stack.is_empty() {
        return Vec::new();
    }

    let span_seconds = clock.span_seconds(width);
    let counts = |index: &usize| counted.is_none_or(|counted| counted[*index]);
    let spans: Vec<(usize, u64)> = (0..positions.len())
        .filter(counts)
        .filter_map(|index| {
            let second = clock.second_at(positions, panel.places.as_deref(), index)?;
            // Floors, to the span the reading's first second lies in.
            Some((index, clock.covered(second).start / span_seconds))
        })
        .collect();

    spans
        .chunk_by(|left, right| left.1 == right.1)
        .filter(|span| {
            let reads = |line: &crate::data::Line, index: usize| {
                line.values.get(index).copied().flatten().is_some()
            };
            // A second no line reads parts none from another, as the first of a collector's run.
            let read = span
                .iter()
                .map(|(index, _)| *index)
                .filter(|index| stack.iter().any(|line| reads(line, *index)));
            stack.iter().any(|line| {
                let missing = read.clone().any(|index| !reads(line, index));
                missing && read.clone().any(|index| reads(line, index))
            })
        })
        .map(|span| span[0].1)
        .collect()
}

/// Calls `visit` with each shown line of `panel` and its readings, each as the top of
/// its area and the base it stands on, which is the line stacked below it or zero.
fn stacked_lines(panel: &Panel, mut visit: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>])) {
    let count = panel.positions.as_ref().map_or(0, Vec::len);
    assert!(count <= crate::data::LIVE_SAMPLE_LIMIT);
    let mut previous = [0.0; crate::data::LIVE_SAMPLE_LIMIT];
    let mut values = Vec::new();
    for line in &panel.lines {
        let stacked = stacked(panel, line);
        let readings = (0..count).map(|index| {
            let value = line.values.get(index).copied().flatten()?;
            let value = if line.negative == Some(true) {
                -value
            } else {
                value
            };
            let bottom = if stacked { previous[index] } else { 0.0 };
            if stacked {
                previous[index] += value;
            }
            Some((value + bottom, bottom))
        });
        values.clear();
        values.reserve_exact(readings.size_hint().0);
        values.extend(readings);
        visit(line, &values);
    }
}

impl Panel {
    /// The second the reading at `index` was taken in, none where the panel has no clock or no
    /// such reading.
    pub(crate) fn second_at(&self, index: usize) -> Option<u64> {
        panel_clock(self)?.second_of(*self.positions.as_ref()?.get(index)?)
    }
}

/// The clock of a panel whose readings stand on one, or `None` for a chart of readings in order.
fn panel_clock(panel: &Panel) -> Option<ReadingClock> {
    panel
        .window
        .map(|window| ReadingClock::of(window, panel.thinning, panel.reading_seconds))
}

/// How a plot draws the readings of a line.
struct Geometry<'a> {
    width: Pixels,
    segments: Option<&'a [u64]>,
    /// When each reading was taken.
    samples: ClockedReadings<'a>,
    line: Option<&'a crate::data::Line>,
    /// The spans in which a stacked line has a reading for only some of the seconds, in time
    /// order, which every line draws reading by reading.
    partial_spans: &'a [u64],
    /// Which of the readings a point of the line counts, or `None` where all of them do.
    counted: Option<&'a [bool]>,
}

impl Geometry<'_> {
    /// Whether a point of the line counts reading `index`.
    fn counts(&self, index: usize) -> bool {
        self.counted.is_none_or(|counted| counted[index])
    }

    /// Whether the line draws each reading of span `index` as it is.
    fn draws_each(&self, index: u64) -> bool {
        self.partial_spans.binary_search(&index).is_ok()
    }
}

/// Hands `visit` each unbroken curve a line of `values` draws, in time order, as the readings or
/// the means its points stand for. The curves of a run break where a stretch of the clock holds no
/// reading, which `run_curves` finds, so only a change of segment ends a run.
fn line_curves(
    values: &[Option<(f32, f32)>],
    geometry: &Geometry<'_>,
    mut visit: impl FnMut(Vec<CurveReading>),
) {
    for_each_run(values.len(), geometry.segments, |run| {
        for curve in run_curves(values, run, geometry) {
            visit(curve);
        }
    });
}

/// The least a curve draws across, since a reader does not find a narrower one, as that of a
/// process that ran for less than a second or of a Mac that woke for a minute of a day.
const CURVE_WIDTH_MIN: Pixels = px(4.0);
/// What stays empty between a stretch drawn wider than its seconds and the one before it.
const WIDENED_GAP: Pixels = px(1.0);

/// Where to start filling a stretch of a row that reaches from `start` to `end`, so that one alone
/// is found as a curve is. It takes the room back to `before`, where the last stretch ends.
fn widened_start(start: Pixels, end: Pixels, before: Pixels) -> Pixels {
    let reach = (end - CURVE_WIDTH_MIN).max(before + WIDENED_GAP);
    start.min(reach)
}

/// The unbroken curves through one run of readings. It leaves out the readings of a span the window
/// cuts, breaks the curve where the next reading starts past the stretch the last one covers, after
/// a missed tick, and draws the readings of each span `mean_span_seconds` picks as one point at
/// their mean, as `SpanMean` computes them.
fn run_curves(
    values: &[Option<(f32, f32)>],
    run: std::ops::Range<usize>,
    geometry: &Geometry<'_>,
) -> Vec<Vec<CurveReading>> {
    let samples = geometry.samples;
    let mut curves = Vec::new();
    let mut readings = Vec::new();
    let mut mean = SpanMean::default();
    let clock = samples.clock;
    let span = clock.span_seconds(geometry.width);
    let mut previous = None;
    let mut active_end = None;

    for index in run {
        let reading = values[index];
        let Some((second, covered)) = samples.at(index) else {
            continue;
        };
        // A thinned reading already covers the empty slots inside its stride.
        // At full detail even one missing tick breaks a repeated wall second.
        let missing = reading.is_none() && !geometry.line.is_some_and(|line| line.idle_at(index));
        if missing && clock.stride(second) > 1 {
            continue;
        }
        if missing
            || previous.is_some_and(|end| covered.start > end)
            || (reading.is_some()
                && active_end.is_some_and(|end| idle_breaks_line(end, covered.start, span)))
        {
            finish_curve(&mut curves, &mut readings, &mut mean);
            active_end = None;
        }
        if missing {
            continue;
        }
        previous = Some(covered.end);
        let interval = clock.span_index(second, span);
        if interval != mean.interval {
            mean.finish(&mut readings);
        }
        active_end = reading.map(|_| covered.end).or(active_end);
        let Some((top, bottom)) = reading.filter(|_| geometry.counts(index)) else {
            // The point includes this second even though its mean has no new term.
            mean.last = second;
            continue;
        };
        let point = CurveReading {
            start: covered.start,
            second,
            top,
            bottom,
        };
        let alone = match interval {
            Some(span_index) if clock.window_cuts(span_index, span) => continue,
            Some(span_index) => mean.interval.is_none() && geometry.draws_each(span_index),
            None => true,
        };
        if alone {
            readings.push(point);
        } else {
            mean.interval = interval;
            mean.add(point, covered.end - covered.start);
        }
    }

    finish_curve(&mut curves, &mut readings, &mut mean);
    curves
}

/// The longest a line rests and still runs on where its points stand for less, which is what one
/// stands for on a compact fifteen-minute plot.
const IDLE_SECONDS_MAX: u64 = 15;

/// An idle tick can share a mean with measured ticks. A whole span without
/// a measurement has no point on the line, even at one-second resolution. A rest shorter than a
/// span would part a line whose points all have a mean, and draw one of them twice.
fn idle_breaks_line(end: u64, next: u64, span: u64) -> bool {
    if next <= end {
        return false;
    }

    // Floor each second to the index of the span that contains it.
    next - end > IDLE_SECONDS_MAX.max(span) || next / span > (end - 1) / span + 1
}

fn finish_curve(
    curves: &mut Vec<Vec<CurveReading>>,
    readings: &mut Vec<CurveReading>,
    mean: &mut SpanMean,
) {
    mean.finish(readings);
    if !readings.is_empty() {
        curves.push(std::mem::take(readings));
    }
}

/// Only the completed points survive the pass over the line. An idle second
/// contributes no value and no weight, even within a partly active span.
#[derive(Default)]
struct SpanMean {
    interval: Option<u64>,
    /// The first second that contributes.
    start: u64,
    last: u64,
    weight: f64,
    top: f64,
    bottom: f64,
}

impl SpanMean {
    fn add(&mut self, reading: CurveReading, seconds: u64) {
        let weight = span_seconds_f64(seconds);
        if self.weight <= 0.0 {
            self.start = reading.start;
        }
        self.last = reading.second;
        self.weight += weight;
        self.top += weight * f64::from(reading.top);
        self.bottom += weight * f64::from(reading.bottom);
    }

    fn reading(&self) -> CurveReading {
        assert!(self.weight > 0.0);
        CurveReading {
            start: self.start,
            second: self.last,
            top: span_mean_f32(self.top / self.weight),
            bottom: span_mean_f32(self.bottom / self.weight),
        }
    }

    fn finish(&mut self, readings: &mut Vec<CurveReading>) {
        if self.interval.is_some() {
            readings.push(self.reading());
            *self = Self::default();
        }
    }
}

/// The lengths of span a chart may average its readings over, in seconds, shortest first. Past an
/// hour each cuts a day into whole hours, so a span holds whole readings of the recording's hour
/// level and a chart of thirty days still leaves each point its room.
const MEAN_SPAN_SECONDS: [u64; 21] = [
    1, 2, 5, 10, 15, 20, 30, 60, 120, 180, 240, 300, 600, 900, 1_800, 3_600, 7_200, 10_800, 21_600,
    43_200, 86_400,
];
/// The longest span, which holds whole readings of every chart, as the `const` blocks here and
/// beside the self-monitoring reports assert.
pub(crate) const MEAN_SPAN_SECONDS_MAX: u64 = MEAN_SPAN_SECONDS[MEAN_SPAN_SECONDS.len() - 1];
const _: () = {
    let mut index = 1;
    while index < MEAN_SPAN_SECONDS.len() {
        assert!(MEAN_SPAN_SECONDS[index - 1] < MEAN_SPAN_SECONDS[index]);
        index += 1;
    }

    // The longest span holds whole thinned readings, so `mean_span_seconds` finds one for them.
    assert!(MEAN_SPAN_SECONDS_MAX.is_multiple_of(OLDER_STRIDE_SECONDS));
    assert!(
        MEAN_SPAN_SECONDS_MAX.is_multiple_of(recording_files::level::Level::Hour.span_seconds())
    );
};

/// The least room a point of a line has on its plot, in pixels. Closer points draw each swing
/// between seconds and pile into a block of colour. At four pixels a plot 240 to 359 pixels wide
/// over fifteen minutes, as the CPU card was in the windows measured, draws a point
/// for every fifteen seconds, a line as calm as the dashboards that keep a reading every fifteen
/// seconds (`docs/chart-research.md`).
const POINT_SPACING_PIXELS_MIN: f64 = 4.0;

/// The seconds each point of a chart over `window_span` seconds on a plot `width` wide stands
/// for, where its readings stand `stride_seconds` apart at most: the shortest span that leaves
/// each point `POINT_SPACING_PIXELS_MIN` of the plot and holds whole readings, lying inside one
/// or holding several, or the longest span on a plot too narrow for any.
fn mean_span_seconds(window_span: u64, width: Pixels, stride_seconds: u64) -> u64 {
    assert!(stride_seconds > 0);
    assert!(
        MEAN_SPAN_SECONDS_MAX.is_multiple_of(stride_seconds),
        "the longest span holds whole readings {stride_seconds} seconds apart"
    );
    let window_span = match u32::try_from(window_span) {
        Ok(span) => f64::from(span),
        Err(error) => panic!("a chart spans at most a recording's retention: {error}"),
    };
    let width = f64::from(f32::from(width));
    assert!(width > 0.0);

    // A chart reads past its window, whose plot is wider by as much. The two take the same span
    // however their division rounds.
    let seconds_per_point = window_span * POINT_SPACING_PIXELS_MIN / width * (1.0 - 1e-4);
    MEAN_SPAN_SECONDS
        .into_iter()
        .filter(|span| span_holds_readings(*span, stride_seconds))
        .find(|span| span_seconds_f64(*span) >= seconds_per_point)
        .unwrap_or(MEAN_SPAN_SECONDS_MAX)
}

/// The seconds each point of a board's chart over `window_span` seconds stands for on a plot
/// `points_wide` wide, where its readings stand a second apart.
pub(crate) fn board_span_seconds(window_span: u64, points_wide: u32) -> u64 {
    let width = num_traits::ToPrimitive::to_f32(&points_wide.max(1)).unwrap_or(f32::MAX);
    mean_span_seconds(window_span, px(width), 1)
}

/// The seconds the points of a board's charts over `window_span` seconds may stand for on its
/// plots, the shortest first, where the narrowest and the widest of them are `points_wide` wide and
/// the readings stand `stride_seconds` apart.
pub(crate) fn board_spans_seconds(
    window_span: u64,
    points_wide: std::ops::RangeInclusive<u32>,
    stride_seconds: u64,
) -> impl Iterator<Item = u64> {
    let drawn = |points_wide: u32| {
        let width = num_traits::ToPrimitive::to_f32(&points_wide.max(1)).unwrap_or(f32::MAX);
        mean_span_seconds(window_span, px(width), stride_seconds)
    };
    let (shortest, longest) = (drawn(*points_wide.end()), drawn(*points_wide.start()));
    MEAN_SPAN_SECONDS
        .into_iter()
        .filter(move |span| span_holds_readings(*span, stride_seconds))
        .filter(move |span| (shortest..=longest).contains(span))
}

/// Whether a point of `span` seconds stands for whole readings `stride_seconds` apart, lying inside
/// one or holding several.
fn span_holds_readings(span: u64, stride_seconds: u64) -> bool {
    stride_seconds.is_multiple_of(span) || span.is_multiple_of(stride_seconds)
}

/// The seconds each point of `panel`'s lines stands for on a plot `width` wide, none where the
/// chart draws no line against the clock. A plot with room for shorter ones still draws a point for
/// each reading, so none stands for less than its newest reading covers, the shortest of them.
pub(crate) fn point_seconds(panel: &Panel, width: Pixels) -> Option<u64> {
    let clock = panel_clock(panel)?;
    // A range of averages can end within one, which it then has no reading of.
    let count = panel.positions.as_ref().map_or(0, Vec::len);
    let newest = count.checked_sub(1).and_then(|last| panel.second_at(last));
    let newest = newest.unwrap_or(clock.window.first + clock.window.span - 1);
    Some(clock.span_seconds(width).max(clock.stride(newest)))
}

/// The seconds each point of a chart over `window_span` seconds stands for on a plot `width` wide,
/// where each of its readings stands for `stride_seconds`.
pub(crate) fn plot_span_seconds(window_span: u64, width: Pixels, stride_seconds: u64) -> u64 {
    mean_span_seconds(window_span, width.max(px(1.0)), stride_seconds)
}

/// `seconds` within a span, as a float.
fn span_seconds_f64(seconds: u64) -> f64 {
    match u32::try_from(seconds) {
        Ok(seconds) => f64::from(seconds),
        Err(error) => panic!("a span lasts at most a day: {error}"),
    }
}

/// A mean of readings, which lies among them, as the f32 a chart draws.
fn span_mean_f32(mean: f64) -> f32 {
    match num_traits::ToPrimitive::to_f32(&mean) {
        Some(mean) => mean,
        None => panic!("a mean of f32 readings fits f32"),
    }
}

/// Calls `visit` with each run of `count` readings that no change of segment parts.
fn for_each_run(
    count: usize,
    segments: Option<&[u64]>,
    mut visit: impl FnMut(std::ops::Range<usize>),
) {
    let mut start = 0;
    for end in 1..=count {
        let parted = segments.is_some_and(|all| end < count && all[end] != all[end - 1]);
        if parted || end == count {
            visit(start..end);
            start = end;
        }
    }
}

/// How a line's curve is drawn, whatever its points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CurveLook {
    /// The color of the area.
    tint: u32,
    /// The color of the stroke.
    ink: u32,
    width: f32,
    /// Whether the curve bends as the layers of a stack do, so it lies exactly on one.
    layered: bool,
    /// The opacity of the area beneath the curve.
    opacity: f32,
}

impl CurveLook {
    /// A stack hides the grid behind it, so its layers are opaque and a thin line parts each from
    /// the next. The line over it is the whole Mac's, which is its top.
    fn of(line: &crate::data::Line, panel: &Panel) -> Self {
        let tint = color(&line.color);
        let alone = Self {
            tint,
            ink: tint,
            width: 1.5,
            layered: false,
            opacity: line.fill.or(panel.fill).unwrap_or_default(),
        };
        if stacked(panel, line) {
            return Self {
                ink: board::SEPARATOR,
                width: 0.5,
                layered: true,
                opacity: 1.0,
                ..alone
            };
        }
        if panel.stack == Some(true) {
            return Self {
                width: 1.25,
                layered: true,
                opacity: 0.0,
                ..alone
            };
        }

        alone
    }

    /// Whether it fills a layer of a stack, unlike the line over one, which bends as they do.
    fn is_layer(&self) -> bool {
        self.layered && self.opacity >= 1.0
    }
}

#[path = "charts_trace.rs"]
mod trace;

#[path = "charts_converter.rs"]
mod converter;
#[path = "charts_picture.rs"]
pub(crate) mod picture;

/// The seconds between two ticks, a full-detail reading apart. Thinned older readings stand one
/// for each `OLDER_STRIDE_SECONDS`.
pub(crate) const TICK_SECONDS: u64 = 1;
/// How far before the start of its second a reading's position may fall and still count in that
/// second, in a short window. A position is an f32 fraction of the window, whose rounding can put
/// a reading taken on a whole second, as the self-monitoring reports are, a few microseconds
/// before it, in some windows and not others, so it would hop between seconds as the window
/// slides. A longer window adds a step of the fraction, `f32::EPSILON` of its span: a third of a
/// second over 30 days, whose readings the recording names by whole seconds.
const SECOND_TOLERANCE: f64 = 0.001;
/// The seconds apart a chart's older readings stand, where it reaches back past sixteen minutes
/// (GLOSSARY Point).
pub(crate) const OLDER_STRIDE_SECONDS: u64 = 10;
const _: () = assert!(TICK_SECONDS < OLDER_STRIDE_SECONDS);

/// When a chart's readings were taken. Each reading stands at the end of the stretch of the clock
/// it covers, since only then is it whole, and keeps its second as the window slides. A span's
/// mean stands where its last reading does. A live plot keeps it as the window slides past.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ReadingClock {
    window: TimeWindow,
    spacing: Spacing,
    thinning: Option<Thinning>,
}

/// How far apart a chart's full-detail readings stand, and which second of what it covers each
/// names.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spacing {
    /// A reading of each tick, which names the second it was taken in and covers it.
    Ticks,
    /// Reports the collector writes every `seconds`, each naming the second this app read it,
    /// the end of the seconds it covers.
    Reports { seconds: u64 },
}

impl ReadingClock {
    fn of(window: TimeWindow, thinning: Option<Thinning>, reading_seconds: u64) -> Self {
        assert!(window.span > 0);
        assert!(reading_seconds >= TICK_SECONDS);
        let spacing = if reading_seconds == TICK_SECONDS {
            Spacing::Ticks
        } else {
            assert!(thinning.is_none(), "reports are never thinned");
            Spacing::Reports {
                seconds: reading_seconds,
            }
        };
        Self {
            window,
            spacing,
            thinning,
        }
    }

    /// How many seconds the reading taken in `second` stands for, up to the next reading.
    fn stride(&self, second: u64) -> u64 {
        match self.spacing {
            Spacing::Reports { seconds } => seconds,
            Spacing::Ticks => match self.thinning {
                Some(thinning) if second < thinning.detail_first => thinning.seconds,
                _ => TICK_SECONDS,
            },
        }
    }

    /// Where the point of the reading taken in `second` stands on the clock: the end of the
    /// stretch it covers, or the first full-detail second where a thinned reading's stretch
    /// reaches past it, so the curve never runs back in time.
    fn end(&self, second: u64) -> u64 {
        if let Spacing::Reports { .. } = self.spacing {
            return second;
        }

        let end = second + self.stride(second);
        match self.thinning {
            Some(thinning) if second < thinning.detail_first => end.min(thinning.detail_first),
            _ => end,
        }
    }

    /// A named tick has an exact second. Inverting its rounded plot position can put
    /// a tick just before a boundary into the next interval.
    fn second_at(
        &self,
        positions: &[f32],
        places: Option<&[crate::data::Peak]>,
        index: usize,
    ) -> Option<u64> {
        match places {
            Some(places) => Some(places.get(index)?.wall_second),
            None => self.second_of(*positions.get(index)?),
        }
    }

    /// The second a reading at `position` across the window was taken in, or `None` for a reading
    /// before the clock's zero.
    fn second_of(&self, position: f32) -> Option<u64> {
        assert!(position.is_finite());
        let span = match u32::try_from(self.window.span) {
            Ok(span) => f64::from(span),
            Err(error) => panic!("a chart spans at most a recording's retention: {error}"),
        };
        let tolerance = SECOND_TOLERANCE + span * f64::from(f32::EPSILON);
        // Floors, so a reading belongs to the second it was taken in.
        let offset = (f64::from(position) * span + tolerance).floor();
        let Some(seconds) = num_traits::ToPrimitive::to_u64(&offset.abs()) else {
            panic!("a finite offset of a recording's seconds fits u64");
        };
        if offset < 0.0 {
            return self.window.first.checked_sub(seconds);
        }

        Some(self.window.first + seconds)
    }

    /// The stretch of seconds the reading taken in `second` covers, from its first second to the
    /// end of its last, a thinned reading's cut at the first full-detail second as `end` cuts it.
    fn covered(&self, second: u64) -> std::ops::Range<u64> {
        match self.spacing {
            Spacing::Reports { seconds } => {
                let Some(start) = second.checked_sub(seconds) else {
                    panic!("a report names a second past the clock's zero by what it covers");
                };

                start..second
            }
            Spacing::Ticks => second..self.end(second),
        }
    }

    /// The seconds each point stands for where a chart on this clock draws on a plot `width`
    /// wide, as `mean_span_seconds` picks them. The window's first second has the widest stride
    /// of the window, a thinned reading's where the window starts before full detail, and every
    /// other stride divides it, so a span that holds whole readings there holds them everywhere.
    fn span_seconds(&self, width: Pixels) -> u64 {
        mean_span_seconds(self.window.span, width, self.stride(self.window.first))
    }

    /// Which span of `span_seconds` every second the reading taken in `second` covers lies in, or
    /// `None` for a reading that covers more than one span and stands for itself.
    fn span_index(&self, second: u64, span_seconds: u64) -> Option<u64> {
        assert!(span_seconds > 0);
        let covered = self.covered(second);
        assert!(covered.start < covered.end);
        // Each floors, to the span the second lies in.
        let first = covered.start / span_seconds;
        let last = (covered.end - 1) / span_seconds;
        (first == last).then_some(first)
    }

    /// Whether the window cuts span `index` of `span_seconds`, which then has no mean.
    fn window_cuts(&self, index: u64, span_seconds: u64) -> bool {
        let first = index * span_seconds;
        let window = &self.window;
        first < window.first || first + span_seconds > window.first + window.span
    }
}

/// The share of a window of `span` seconds that `seconds` cover.
fn window_fraction(seconds: u64, span: u64) -> f32 {
    let span = match u32::try_from(span) {
        Ok(span) => f64::from(span),
        Err(error) => panic!("a chart spans at most a recording's retention: {error}"),
    };
    let seconds = match u32::try_from(seconds) {
        Ok(seconds) => f64::from(seconds),
        Err(error) => {
            panic!("a point lies within a recording's retention of its window's first: {error}")
        }
    };
    match num_traits::ToPrimitive::to_f32(&(seconds / span)) {
        Some(fraction) => fraction,
        None => panic!("a fraction of a window fits f32"),
    }
}

/// Where a chart's readings fall on the clock.
#[derive(Clone, Copy)]
struct ClockedReadings<'a> {
    clock: ReadingClock,
    /// Where each of the panel's readings sits across its window.
    positions: &'a [f32],
    places: Option<&'a [crate::data::Peak]>,
}

impl ClockedReadings<'_> {
    /// A view can keep one point before the window when the window is empty.
    fn at(&self, offset: usize) -> Option<(u64, std::ops::Range<u64>)> {
        let second = self.clock.second_at(self.positions, self.places, offset)?;
        let covered = self.clock.covered(second);
        (covered.end >= self.clock.window.first).then_some((second, covered))
    }
}

/// A reading taken in `second`, or a mean ending with that second's tick.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CurveReading {
    /// The first of the seconds it stands for.
    start: u64,
    second: u64,
    top: f32,
    bottom: f32,
}

/// Where a reading or a curve's point sits on the plot: the top of its line and the bottom of
/// its area.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RunPoint {
    top: gpui::Point<Pixels>,
    bottom: gpui::Point<Pixels>,
}

impl RunPoint {
    /// The same heights at `x` across the plot.
    fn at(self, x: Pixels) -> Self {
        Self {
            top: point(x, self.top.y),
            bottom: point(x, self.bottom.y),
        }
    }
}

/// The value axis of a chart: its bounds and the spacing of its labelled ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub minimum: f32,
    pub maximum: f32,
    pub step: f32,
}

impl Scale {
    pub(crate) fn toward(self, target: Self, progress: f32) -> Self {
        if self == target || progress <= 0.0 {
            return self;
        }
        if progress >= 1.0 {
            return target;
        }

        // Interpolate pixels per unit, so even a thousandfold change
        // moves an existing point halfway at the middle of the transition.
        let eased = progress * progress * (3.0 - 2.0 * progress);
        let before = (1.0 - eased) / (self.maximum - self.minimum);
        let after = eased / (target.maximum - target.minimum);
        let limit = |from: f32, to: f32| {
            if from.to_bits() == to.to_bits() {
                return from;
            }
            (from * before + to * after) / (before + after)
        };
        let minimum = limit(self.minimum, target.minimum);
        let maximum = limit(self.maximum, target.maximum);
        // Only a chart's ends are labelled, so a step between two scales' would flash by.
        Self {
            minimum,
            maximum,
            step: target.step,
        }
    }

    pub fn ticks(self) -> impl Iterator<Item = f32> {
        // While a signed axis moves, its lower limit can fall between ticks.
        let first = (self.minimum / self.step - 0.0001).ceil();
        (0..=12_u8)
            .map(move |index| (first + f32::from(index)) * self.step)
            .take_while(move |value| *value <= self.maximum + self.step * 0.0001)
    }

    #[must_use]
    pub fn fraction(self, value: f32) -> f32 {
        (value - self.minimum) / (self.maximum - self.minimum)
    }
}

pub(crate) fn stacked(panel: &Panel, line: &crate::data::Line) -> bool {
    if panel.stack == Some(true) {
        return line.stack != Some(false);
    }
    false
}

/// The focus indicator: a ring along the element's inner edge, so that focusing it moves
/// nothing, the text inside keeps the contrast it has unfocused, and an element with no
/// background of its own is outlined rather than filled.
#[must_use]
pub fn focus_ring(style: gpui::StyleRefinement) -> gpui::StyleRefinement {
    style.shadow(vec![gpui::BoxShadow {
        color: rgb(FOCUS_RING).into(),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(2.0),
        inset: true,
    }])
}

/// The inspection cursor, a brighter line than any gridline so the two never read alike.
#[must_use]
pub fn cursor_color() -> gpui::Rgba {
    alpha(ink::TEXT, 0.55)
}

/// The mark of the second the user holds, which stays while the cursor moves on.
#[must_use]
pub fn held_color() -> gpui::Rgba {
    alpha(ink::TEXT, 0.9)
}

#[must_use]
pub fn alpha(value: u32, opacity: f32) -> gpui::Rgba {
    let mut color = rgb(value);
    color.a = opacity;
    color
}

#[cfg(test)]
#[path = "charts_span_mean_tests.rs"]
mod span_mean_tests;

#[cfg(test)]
#[path = "charts_tests.rs"]
mod tests;
