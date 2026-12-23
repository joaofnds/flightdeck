//! Draws a chart's readings as lines, each reading its own point while the plot has room for a
//! point every second. Past that, each span of a few seconds that the window shows whole is one
//! point at its readings' mean. Live plots keep completed spans until they scroll out.
//! Why, and the drawings weighed and ruled out, are in `docs/chart-research.md`;
//! read it before changing how a chart draws its readings.

#[path = "charts_trend.rs"]
pub(crate) mod trend;

#[path = "charts_board.rs"]
pub(crate) mod board;

#[path = "charts_facts.rs"]
pub(crate) mod facts;

#[path = "charts_cores.rs"]
pub(crate) mod cores;

#[path = "charts_states.rs"]
pub(crate) mod states;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Background, Bounds, IntoElement, Path, PathBuilder, Pixels, Point, Window, canvas, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size,
};

pub use crate::chart_axes::{AxisSide, TimeWindow, axis_column, axis_labels};
use crate::data::{Panel, Thinning};

pub const BLUE: u32 = 0x0057_94f2;
pub const GREEN: u32 = 0x0073_bf69;
pub const GRID: u32 = 0x0028_2a2e;
/// Card and divider borders: the prototype's text colour at 12% over its panels.
pub const LINE: u32 = 0x002a_2c33;
pub const MUTED: u32 = 0x009a_9aa6;
pub const ORANGE: u32 = 0x00ff_9830;
pub const PANEL: u32 = 0x0018_1b1f;
/// The ring drawn around a focused control, which holds 3:1 over every fill beneath it.
pub const FOCUS_RING: u32 = 0x008a_b4ff;
pub const PURPLE: u32 = 0x00b8_77d9;
pub const RED: u32 = 0x00f2_495c;
pub const TEXT: u32 = 0x00cc_ccdc;
pub const YELLOW: u32 = 0x00f2_cc0c;
/// Green at 0%, yellow at 50% and red at 100%, as the prototype blends them.
const UTILIZATION_SCALE: [(f32, f32, f32); 3] = [
    (115.0, 191.0, 105.0),
    (250.0, 222.0, 42.0),
    (242.0, 73.0, 92.0),
];

/// The colour of a utilization percentage, which every CPU chart takes from here so that a
/// core's bar and the heatmap cell for the same reading are the same colour.
#[must_use]
pub fn utilization_color(percent: f64) -> gpui::Rgba {
    let Some(position) = num_traits::ToPrimitive::to_f32(&(percent.clamp(0.0, 100.0) / 50.0))
    else {
        unreachable!("A clamped percentage fits f32");
    };
    let stop = position.floor().min(1.0);
    let fraction = position - stop;
    let (from, to) = if stop < 1.0 {
        (UTILIZATION_SCALE[0], UTILIZATION_SCALE[1])
    } else {
        (UTILIZATION_SCALE[1], UTILIZATION_SCALE[2])
    };
    let channel = |from: f32, to: f32| {
        let Some(value) = num_traits::ToPrimitive::to_u32(&(from + (to - from) * fraction).round())
        else {
            unreachable!("A blend of two channels stays within 0 to 255");
        };
        value
    };

    rgb(channel(from.0, to.0) << 16 | channel(from.1, to.1) << 8 | channel(from.2, to.2))
}

pub const PLOT_INSETS: gpui::Edges<Pixels> = gpui::Edges {
    top: px(12.0),
    right: px(8.0),
    bottom: px(0.0),
    left: px(0.0),
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub lower: usize,
    pub selected: usize,
    pub upper: usize,
}

/// A plot with no cursor, which paints its curves through `held_curves` where it holds them.
pub fn plot_without_cursor(
    panel: Rc<Panel>,
    inspection: Inspection,
    hidden: Rc<Vec<String>>,
    measured: Rc<Cell<Bounds<Pixels>>>,
    (time, look): (Option<TimeWindow>, crate::live_plot::Look),
    (edge, scales): (Rc<LeftEdge>, Rc<Scales>),
    (held_curves, frame, turn): (
        Rc<HeldCurves>,
        crate::live_plot::Frame,
        Option<crate::live_plot_glide::Turn>,
    ),
) -> impl IntoElement {
    let framed = look != crate::live_plot::Look::Mini;
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let chart = plot_bounds(bounds);
            let mut axis = bounds;
            axis.origin.x += frame.offset(chart.size.width);
            measured.set(axis);
            let moving = plot_bounds(axis);
            crate::render_evidence::chart(&panel, inspection, chart, window);
            if framed && matches!(panel.kind.as_str(), "line" | "self-chart") {
                paint_grid(chart, scales["left"], GridInk::of(&panel), window);
            }
            if let Some(turn) = &turn {
                let subject = picture::Subject {
                    panel: &panel,
                    inspection,
                    hidden: &hidden,
                    edge: &edge,
                    scales: &scales,
                    grid: &[],
                };
                if turn.paint(chart, &subject, window) {
                    return;
                }
            }
            if let Some(time) = time.filter(|_| framed && draws_time_axis(&panel)) {
                paint_time_axis((&panel, time), (chart, moving), window, cx);
            }
            let clip = plot_clip(&panel, chart, frame);
            clip_plot(clip, window, |window| match panel.kind.as_str() {
                "timeline" => paint_timeline(&panel, chart, inspection, &hidden, (window, cx)),
                "cores" => {
                    let levels = panel.board.as_ref().map(|board| board.form.core_levels());
                    cores::paint_cores(&panel, levels.unwrap_or_default(), chart, window);
                }
                "heatmap" => paint_heatmap(&panel, chart, inspection, &hidden, window),
                "core-bars" | "pressure" => paint_bars(&panel, chart, inspection, &hidden, window),
                _ => {
                    paint_lines(
                        &panel,
                        moving,
                        inspection,
                        &hidden,
                        (&held_curves, &edge, &scales),
                        window,
                    );
                }
            });
        },
    )
    .w_full()
    .h_full()
}

/// A chart of states on a page of its own shares the times under the chart above it.
fn draws_time_axis(panel: &Panel) -> bool {
    panel.kind != "timeline" || panel.board.is_some()
}

/// The times beneath `chart` and their lines across it, both carried with `moving`.
fn paint_time_axis(
    (panel, time): (&Panel, TimeWindow),
    (chart, moving): (Bounds<Pixels>, Bounds<Pixels>),
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let width = moving.size.width;
    let ticks = crate::chart_axes::time_ticks(time, f32::from(width));
    let look = crate::chart_axes::TimeLook::of(panel);
    let origin = point(moving.origin.x, chart.bottom());
    crate::chart_axes::paint_time_labels((&ticks, look), origin, width, window, cx);
    clip_plot(chart, window, |window| {
        paint_time_grid(moving, &ticks, GridInk::of(panel), window);
    });
}

/// The axis already slides one second through the right edge. Reveal the
/// rest of a newly completed span at the same pace, including its fill.
fn plot_clip(
    panel: &Panel,
    mut chart: Bounds<Pixels>,
    frame: crate::live_plot::Frame,
) -> Bounds<Pixels> {
    chart.size.width -= covered(panel, chart.size.width, frame);
    chart
}

/// How much of the plot's right end `frame` leaves out, where a newly completed span has yet to
/// come into view.
pub(crate) fn covered(panel: &Panel, width: Pixels, frame: crate::live_plot::Frame) -> Pixels {
    incoming_span(panel, width, frame).map_or(Pixels::ZERO, |(extra, remaining)| extra * remaining)
}

pub(crate) fn incoming_span(
    panel: &Panel,
    width: Pixels,
    frame: crate::live_plot::Frame,
) -> Option<(Pixels, f32)> {
    let crate::live_plot::Frame::Slide { remaining, .. } = frame else {
        return None;
    };
    let clock = panel_clock(panel)?;
    let span = clock.span_seconds(width);
    let age = (clock.window.first + clock.window.span) % span;
    let remaining = match age {
        0 => remaining,
        1 => remaining - 1.0,
        _ => return None,
    };

    let extra = width * window_fraction(span - 1, clock.window.span);
    (span > 1 && remaining > 0.0).then_some((extra, remaining.min(1.0)))
}

/// The inspection a plot of `panel` draws. Bars draw the selected reading, and every other
/// kind draws the readings in view whatever is selected, so a hover leaves its plot as it was.
#[must_use]
pub fn plot_inspection(panel: &Panel, inspection: Inspection) -> Inspection {
    if matches!(panel.kind.as_str(), "core-bars" | "pressure") {
        return inspection;
    }

    Inspection {
        selected: inspection.upper,
        ..inspection
    }
}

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

#[must_use]
pub fn color(value: &str) -> u32 {
    match u32::from_str_radix(value.trim_start_matches('#'), 16) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("invalid captured color {value}: {error}");
            MUTED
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

/// The colors of a plot's grid.
#[derive(Clone, Copy)]
struct GridInk {
    value: gpui::Rgba,
    zero: gpui::Rgba,
    time: gpui::Rgba,
}

impl GridInk {
    fn of(panel: &Panel) -> Self {
        if panel.board.is_some() {
            return Self {
                value: rgb(board::GRID),
                zero: rgb(board::GRID_ZERO),
                time: rgb(board::GRID_TIME),
            };
        }

        Self {
            value: rgb(GRID),
            zero: alpha(TEXT, 0.12),
            time: alpha(GRID, 0.55),
        }
    }
}

fn paint_grid(bounds: Bounds<Pixels>, scale: Scale, ink: GridInk, window: &mut Window) {
    let hairline = px(1.0 / window.scale_factor());
    for value in scale.ticks() {
        let y = bounds.bottom() - bounds.size.height * scale.fraction(value);
        let color = if value == 0.0 { ink.zero } else { ink.value };
        window.paint_quad(fill(
            Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, hairline)),
            color,
        ));
    }
}

fn paint_time_grid(
    bounds: Bounds<Pixels>,
    ticks: &[(f32, u64)],
    ink: GridInk,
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
            ink.time,
        ));
    }
}

fn paint_lines(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    hidden: &[String],
    (held_curves, edge, scales): (&HeldCurves, &LeftEdge, &Scales),
    window: &mut Window,
) {
    let right = window.content_mask().bounds.right();
    held_curves.hold(right, |frame| {
        prepare_lines_on_axes(
            panel,
            bounds,
            inspection,
            hidden,
            scales,
            |line, values, geometry| {
                edge.curves(line, panel, values, geometry, |curve| {
                    #[cfg(test)]
                    newest_drawn::remember(panel, line, &curve.points, geometry, right);
                    paint_curve(line, panel, curve, geometry, Some(frame), window);
                });
            },
        );
    });
}

#[cfg(test)]
fn prepare_lines(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    hidden: &[String],
    paint: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>], &Geometry<'_>),
) {
    prepare_lines_on_axes(
        panel,
        bounds,
        inspection,
        hidden,
        &scales(panel, inspection, hidden, &LeftEdge::default(), None),
        paint,
    );
}

fn prepare_lines_on_axes(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    hidden: &[String],
    scales: &Scales,
    mut paint: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>], &Geometry<'_>),
) {
    let clock = panel_clock(panel);
    let partial_spans = clock.map_or_else(Vec::new, |clock| {
        prepare_lines_partial_spans(panel, inspection, hidden, clock, bounds.size.width)
    });
    stacked_lines(panel, inspection, hidden, |line, values| {
        let scale = scales[line.axis.as_deref().unwrap_or("left")];
        let geometry = Geometry {
            bounds,
            minimum: scale.minimum,
            maximum: scale.maximum,
            count: values.len(),
            positions: panel.positions.as_deref(),
            places: panel.places.as_deref(),
            segments: panel.segments.as_deref(),
            lower: inspection.lower,
            clock,
            line: Some(line),
            partial_spans: &partial_spans,
        };
        paint(line, values, &geometry);
    });
}

/// The spans of a chart's mean in which some shown stacked line has a reading for only some of
/// the seconds others read, as where an App starts or stops partway through one, in time order.
/// Every line draws each reading of such a span, since a line's base is the sum of the lines below
/// it at each second and would part from their means.
fn prepare_lines_partial_spans(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    clock: ReadingClock,
    width: Pixels,
) -> Vec<u64> {
    let Some(positions) = panel.positions.as_deref() else {
        return Vec::new();
    };

    let stack: Vec<_> = panel
        .lines
        .iter()
        .filter(|line| !hidden.contains(&line.name) && stacked(panel, line))
        .collect();
    if stack.is_empty() {
        return Vec::new();
    }

    let span_seconds = clock.span_seconds(width);
    let spans: Vec<(usize, u64)> = (inspection.lower..=inspection.upper)
        .filter_map(|index| {
            // An empty chart still has a view at index zero until its readings arrive.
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

/// Calls `visit` with each shown line of `panel` and its readings in view, each as the top of
/// its area and the base it stands on, which is the line stacked below it or zero.
fn stacked_lines(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    mut visit: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>]),
) {
    assert!(inspection.upper < crate::data::LIVE_SAMPLE_LIMIT);
    let mut previous = [0.0; crate::data::LIVE_SAMPLE_LIMIT];
    let mut values = Vec::new();
    for line in &panel.lines {
        if hidden.contains(&line.name) {
            continue;
        }
        let stacked = stacked(panel, line);
        let readings = (inspection.lower..=inspection.upper).map(|index| {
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

/// The clock of a panel whose readings stand on one, or `None` for a chart of readings in order.
fn panel_clock(panel: &Panel) -> Option<ReadingClock> {
    panel
        .window
        .map(|window| ReadingClock::of(window, panel.thinning, panel.reading_seconds))
}

pub(crate) struct Geometry<'a> {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) minimum: f32,
    pub(crate) maximum: f32,
    pub(crate) count: usize,
    pub(crate) positions: Option<&'a [f32]>,
    places: Option<&'a [crate::data::Peak]>,
    pub(crate) segments: Option<&'a [u64]>,
    pub(crate) lower: usize,
    /// When each reading was taken, or `None` for a chart that draws its readings evenly apart.
    pub(crate) clock: Option<ReadingClock>,
    line: Option<&'a crate::data::Line>,
    /// The spans in which a stacked line has a reading for only some of the seconds, in time
    /// order, which every line draws reading by reading.
    pub(crate) partial_spans: &'a [u64],
}

impl Geometry<'_> {
    /// Where the chart's readings fall on the clock, or `None` for a chart with no clock.
    fn clock(&self) -> Option<ClockedReadings<'_>> {
        Some(ClockedReadings {
            clock: self.clock?,
            positions: self.positions?,
            places: self.places,
            lower: self.lower,
        })
    }

    /// Where a curve's point for the reading taken in `second` sits at height `value`.
    fn clock_point(&self, clock: ReadingClock, second: u64, value: f32) -> gpui::Point<Pixels> {
        point(
            self.bounds.origin.x + self.bounds.size.width * clock.fraction(clock.end(second)),
            // While the axis expands the new endpoint is still offscreen.
            // Keep its entering segment within the height of the moving plot.
            self.y(value.clamp(self.minimum, self.maximum)),
        )
    }

    fn y(&self, value: f32) -> Pixels {
        self.bounds.bottom()
            - self.bounds.size.height * ((value - self.minimum) / (self.maximum - self.minimum))
    }

    pub(crate) fn point(&self, index: usize, value: f32) -> gpui::Point<Pixels> {
        point(
            self.bounds.origin.x
                + self.bounds.size.width
                    * self.positions.map_or_else(
                        || number(index) / number(self.count.saturating_sub(1).max(1)),
                        |positions| positions[self.lower + index],
                    ),
            self.y(value),
        )
    }
}

/// Hands `visit` each unbroken curve a line of `values` draws, in time order.
fn paint_line_runs_curves(
    values: &[Option<(f32, f32)>],
    geometry: &Geometry<'_>,
    mut visit: impl FnMut(Curve),
) {
    // With a clock, the curves of a run break where a stretch of the clock holds no reading,
    // which `run_curves` finds, so only a change of segment ends a run. Without one, a missing
    // reading breaks the line.
    let clocked = geometry.clock().is_some();
    let present = |offset: usize| clocked || values[offset].is_some();
    for_each_run(
        values.len(),
        geometry.segments,
        geometry.lower,
        present,
        |run| {
            for curve in run_curves(values, run, geometry) {
                visit(curve);
            }
        },
    );
}

/// One unbroken curve, as its points in time order and, on a chart with a clock, the reading or
/// span mean each point stands for.
#[derive(Debug)]
struct Curve {
    dash_phase: Pixels,
    readings: Vec<CurveReading>,
    points: Vec<RunPoint>,
}

/// The unbroken curves through one run of readings. A chart with a clock leaves out the readings
/// of a span the window cuts, breaks the curve where the next reading starts past the stretch the
/// last one covers, after a missed tick, draws the readings of each span `mean_span_seconds`
/// picks as one point at their mean, as `SpanMean` computes them, and stands each point at the end
/// of the stretch it covers. A chart with no clock draws a point for each reading, evenly apart.
fn run_curves(
    values: &[Option<(f32, f32)>],
    run: std::ops::Range<usize>,
    geometry: &Geometry<'_>,
) -> Vec<Curve> {
    let Some(clock) = geometry.clock() else {
        let points = run
            .map(|index| {
                let Some((top, bottom)) = values[index] else {
                    panic!("a run of a chart with no clock holds only readings");
                };
                RunPoint {
                    top: geometry.point(index, top),
                    bottom: geometry.point(index, bottom),
                }
            })
            .collect();
        return vec![Curve {
            dash_phase: Pixels::ZERO,
            readings: Vec::new(),
            points,
        }];
    };

    clocked_curves(values, run, geometry, clock)
}

fn clocked_curves(
    values: &[Option<(f32, f32)>],
    run: std::ops::Range<usize>,
    geometry: &Geometry<'_>,
    samples: ClockedReadings<'_>,
) -> Vec<Curve> {
    let mut curves = Vec::new();
    let mut readings = Vec::new();
    let mut mean = SpanMean::default();
    let clock = samples.clock;
    let span = clock.span_seconds(geometry.bounds.size.width);
    let mut previous = None;
    let mut active_end = None;

    for index in run {
        let reading = values[index];
        let offset = samples.lower + index;
        let Some((second, covered)) = samples.at(offset) else {
            continue;
        };
        // A thinned reading already covers the empty slots inside its stride.
        // At full detail even one missing tick breaks a repeated wall second.
        let missing = reading.is_none() && !geometry.line.is_some_and(|line| line.idle_at(offset));
        if missing && clock.stride(second) > 1 {
            continue;
        }
        if missing
            || previous.is_some_and(|end| covered.start > end)
            || (reading.is_some()
                && active_end.is_some_and(|end| idle_breaks_line(end, covered.start, span)))
        {
            finish_curve(&mut curves, &mut readings, &mut mean, geometry);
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
        let Some((top, bottom)) = reading else {
            // The interval includes this second even though its mean has no new term.
            mean.last = second;
            continue;
        };

        active_end = Some(covered.end);
        let point = CurveReading::at(second, top, bottom);
        let Some(bucket) = interval else {
            readings.push(point);
            continue;
        };
        let start = bucket * span;
        if start < clock.window.first || start + span > clock.window.first + clock.window.span {
            continue;
        }

        if mean.interval.is_some() || geometry.partial_spans.binary_search(&bucket).is_err() {
            mean.interval = interval;
            mean.add(second, top, bottom, covered.end - covered.start);
        } else {
            readings.push(point);
        }
    }

    finish_curve(&mut curves, &mut readings, &mut mean, geometry);
    curves
}

/// The width of one trend point on a compact fifteen-minute plot.
const IDLE_SECONDS_MAX: u64 = 15;

/// An idle tick can share a mean with measured ticks. A whole span without
/// a measurement has no point on the line, even at one-second resolution.
fn idle_breaks_line(end: u64, next: u64, span: u64) -> bool {
    if next <= end {
        return false;
    }

    // Floor each second to the index of the span that contains it.
    next - end > IDLE_SECONDS_MAX || next / span > (end - 1) / span + 1
}

fn finish_curve(
    curves: &mut Vec<Curve>,
    readings: &mut Vec<CurveReading>,
    mean: &mut SpanMean,
    geometry: &Geometry<'_>,
) {
    mean.finish(readings);
    if readings.is_empty() {
        return;
    }

    let Some(clock) = geometry.clock else {
        unreachable!("only a chart with a clock groups readings");
    };
    let points = readings
        .iter()
        .map(|reading| RunPoint {
            top: geometry.clock_point(clock, reading.second, reading.top),
            bottom: geometry.clock_point(clock, reading.second, reading.bottom),
        })
        .collect();

    curves.push(Curve {
        dash_phase: Pixels::ZERO,
        readings: std::mem::take(readings),
        points,
    });
}

/// Only the completed points survive the pass over the line. An idle second
/// contributes no value and no weight, even within a partly active span.
#[derive(Default)]
struct SpanMean {
    interval: Option<u64>,
    last: u64,
    weight: f64,
    top: f64,
    bottom: f64,
}

impl SpanMean {
    fn add(&mut self, second: u64, top: f32, bottom: f32, seconds: u64) {
        let weight = span_seconds_f64(seconds);
        self.last = second;
        self.weight += weight;
        self.top += weight * f64::from(top);
        self.bottom += weight * f64::from(bottom);
    }

    fn reading(&self) -> CurveReading {
        assert!(self.weight > 0.0);
        CurveReading::at(
            self.last,
            span_mean_f32(self.top / self.weight),
            span_mean_f32(self.bottom / self.weight),
        )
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
const MEAN_SPAN_SECONDS: [u64; 18] = [
    1, 2, 5, 10, 15, 20, 30, 60, 120, 300, 600, 1_800, 3_600, 7_200, 10_800, 21_600, 43_200, 86_400,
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
/// over fifteen minutes, as the Overview's CPU card was in the windows measured, draws a point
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

    let seconds_per_point = window_span * POINT_SPACING_PIXELS_MIN / width;
    MEAN_SPAN_SECONDS
        .into_iter()
        .filter(|span| stride_seconds.is_multiple_of(*span) || span.is_multiple_of(stride_seconds))
        .find(|span| span_seconds_f64(*span) >= seconds_per_point)
        .unwrap_or(MEAN_SPAN_SECONDS_MAX)
}

/// The seconds each point of a board's chart over `window_span` seconds stands for on a plot
/// `points_wide` wide, where its readings stand a second apart.
pub(crate) fn board_span_seconds(window_span: u64, points_wide: u32) -> u64 {
    let width = num_traits::ToPrimitive::to_f32(&points_wide.max(1)).unwrap_or(f32::MAX);
    mean_span_seconds(window_span, px(width), 1)
}

/// The seconds each point of `panel`'s lines stands for on a plot `width` wide, none where the
/// chart draws no line against the clock.
pub(crate) fn point_seconds(panel: &Panel, width: Pixels) -> Option<u64> {
    panel_clock(panel).map(|clock| clock.span_seconds(width))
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

/// Calls `visit` with each run of the `count` readings in view from `lower` that `present`
/// finds, as offsets from `lower`. A missing reading or a change of segment ends a run.
fn for_each_run(
    count: usize,
    segments: Option<&[u64]>,
    lower: usize,
    present: impl Fn(usize) -> bool,
    mut visit: impl FnMut(std::ops::Range<usize>),
) {
    let mut start = 0;
    for end in 0..=count {
        if end < count {
            if present(end) {
                if end > start {
                    if let Some(segments) = segments {
                        if segments[lower + end] != segments[lower + end - 1] {
                            visit(start..end);
                            start = end;
                        }
                    }
                }
                continue;
            }
        }
        if end > start {
            visit(start..end);
        }
        start = end + 1;
    }
}

const DOT_RADIUS: Pixels = px(1.5);

/// Draws one unbroken curve, in time order, with the area beneath it, moving the paths `frame`
/// holds from the last paint where it holds the curve.
fn paint_curve(
    line: &crate::data::Line,
    panel: &Panel,
    curve: Curve,
    geometry: &Geometry<'_>,
    frame: Option<&mut CurveFrame<'_>>,
    window: &mut Window,
) {
    let CurveLook { tint, ink, .. } = CurveLook::of(line, panel);
    if curve.points.is_empty() {
        return;
    }

    let paths = held_curve_paths(line, panel, curve, geometry, frame);
    if let Some(position) = paths.dot {
        window.paint_quad(
            fill(
                Bounds::new(
                    position - point(DOT_RADIUS, DOT_RADIUS),
                    size(DOT_RADIUS * 2.0, DOT_RADIUS * 2.0),
                ),
                rgb(tint),
            )
            .corner_radii(DOT_RADIUS),
        );
        return;
    }

    if let Some((area, fill)) = paths.area {
        window.paint_path(area, fill);
    }
    if let Some(stroke) = paths.stroke {
        window.paint_path(stroke, rgb(ink));
    }
}

/// Only lines scroll continuously between ticks.
pub(crate) fn slides(panel: &Panel) -> bool {
    panel.kind == "line"
}

/// The paths of `curve`, including isolated points: those `frame` holds for the curve
/// painted in its order last, moved to where `curve` stands, where that curve had the shape
/// `curve` has, and newly built ones otherwise.
fn held_curve_paths(
    line: &crate::data::Line,
    panel: &Panel,
    curve: Curve,
    geometry: &Geometry<'_>,
    frame: Option<&mut CurveFrame<'_>>,
) -> CurvePaths {
    assert!(!curve.points.is_empty());
    let look = CurveLook::of(line, panel);
    let Curve {
        readings,
        points,
        dash_phase,
    } = curve;
    let Some(frame) = frame else {
        return curve_paths(look, &points, geometry.bounds, dash_phase);
    };
    // The points of a chart with no clock stand at no second, so no move finds them again.
    let Some(clock) = geometry.clock() else {
        return curve_paths(look, &points, geometry.bounds, dash_phase);
    };
    assert_eq!(readings.len(), points.len());

    let window = clock.clock.window;
    let mut visible = geometry.bounds;
    if !look.layered && points.last().is_some_and(|point| point.top.x > frame.right) {
        visible.size.width = frame.right - visible.left();
    }
    let shape = CurveShape {
        dash_phase,
        line: line.legend_id.as_ref().unwrap_or(&line.name).clone(),
        readings,
        look,
        scale: [geometry.minimum, geometry.maximum],
        size: geometry.bounds.size,
        visible_width: visible.size.width,
        span: window.span,
    };
    let place = CurvePlace {
        first: window.first,
        origin: geometry.bounds.origin,
    };
    frame.paths(shape, place, || {
        curve_paths(look, &points, visible, dash_phase)
    })
}

/// How a line's curve is drawn, whatever its points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CurveLook {
    /// The color of the area, and of a reading alone.
    tint: u32,
    /// The color of the stroke.
    ink: u32,
    width: f32,
    dashed: bool,
    /// Whether the curve bends as the layers of a stack do, so it lies exactly on one.
    layered: bool,
    /// The opacity of the area beneath the curve at the plot's top.
    opacity: f32,
    shade: Shade,
}

/// How the opacity of a curve's area changes over the plot's height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shade {
    /// The same from the curve to its base.
    Flat,
    /// Full at the plot's top and nothing at its bottom.
    FadingDown,
    /// Full at the plot's bottom, for an area that hangs from its axis.
    FadingUp,
}

impl CurveLook {
    fn of(line: &crate::data::Line, panel: &Panel) -> Self {
        let stacked = stacked(panel, line);
        let default_opacity = if stacked { 0.45 } else { 0.12 };
        let tint = color(&line.color);
        let dashed = line.dashed == Some(true);
        let look = Self {
            tint,
            ink: tint,
            width: if dashed {
                1.5
            } else if stacked {
                1.1
            } else {
                1.8
            },
            dashed,
            layered: stacked,
            opacity: line.fill.or(panel.fill).unwrap_or(default_opacity),
            shade: if line.negative == Some(true) {
                Shade::FadingUp
            } else {
                Shade::FadingDown
            },
        };
        if panel.board.is_some() {
            look.on_board(stacked, panel.stack == Some(true))
        } else {
            look
        }
    }

    /// A stack on a board hides the grid behind it, so its layers are opaque and a thin line
    /// parts each from the next. The line over it is the whole Mac's, which is its top.
    fn on_board(self, stacked: bool, over_stack: bool) -> Self {
        if stacked {
            return Self {
                ink: board::SEPARATOR,
                width: 0.5,
                opacity: 1.0,
                shade: Shade::Flat,
                ..self
            };
        }

        if over_stack {
            return Self {
                width: 1.25,
                layered: true,
                opacity: 0.0,
                shade: Shade::Flat,
                ..self
            };
        }

        Self {
            width: 1.5,
            shade: Shade::Flat,
            ..self
        }
    }
}

#[path = "charts_trace.rs"]
mod trace;
use trace::curve_paths;

#[path = "charts_picture.rs"]
pub(crate) mod picture;

/// The prototype fades every area from its full opacity at the plot's top to nothing at the
/// plot's bottom, however tall the area is. A gradient spans the bounds of the path it fills,
/// `area` here, so each end takes the opacity the plot-wide fade has at that height.
fn curve_fill(look: CurveLook, plot: Bounds<Pixels>, area: Bounds<Pixels>) -> Background {
    let fade = |y: Pixels| {
        let depth = ((y - plot.origin.y) / plot.size.height).clamp(0.0, 1.0);
        let level = match look.shade {
            Shade::Flat => 1.0,
            Shade::FadingDown => 1.0 - depth,
            Shade::FadingUp => depth,
        };
        alpha(look.tint, look.opacity * level)
    };

    if look.shade == Shade::Flat {
        return fade(area.top()).into();
    }
    linear_gradient(
        180.0,
        linear_color_stop(fade(area.top()), 0.0),
        linear_color_stop(fade(area.bottom()), 1.0),
    )
}

/// The tessellation of `builder`, or `None`, reported, where lyon refuses the path.
fn built_path(builder: PathBuilder) -> Option<Path<Pixels>> {
    match builder.build() {
        Ok(path) => Some(path),
        Err(error) => {
            eprintln!("chart path: {error}");
            None
        }
    }
}

/// The paths of one curve: its tessellated stroke, and the area beneath it with its fill.
#[derive(Clone)]
struct CurvePaths {
    dash_phases: Rc<[Pixels]>,
    dot: Option<Point<Pixels>>,
    stroke: Option<Path<Pixels>>,
    area: Option<(Path<Pixels>, Background)>,
}

impl CurvePaths {
    /// These paths, each moved by `offset`.
    fn moved(&self, offset: Point<Pixels>) -> Self {
        let moved = |path: &Path<Pixels>| {
            let mut path = path.clone();
            path.bounds.origin += offset;
            for vertex in &mut path.vertices {
                vertex.xy_position += offset;
            }
            path
        };

        Self {
            dash_phases: Rc::clone(&self.dash_phases),
            dot: self.dot.map(|position| position + offset),
            stroke: self.stroke.as_ref().map(moved),
            area: self.area.as_ref().map(|(path, fill)| (moved(path), *fill)),
        }
    }
}

/// The most curves a plot holds, far more than the lines and breaks of any chart draw. A plot
/// builds each curve past them at every paint.
const HELD_CURVES_MAX: usize = 256;

/// The paths of the curves a plot painted last, each with the place it was built for. The
/// window of a following chart slides a second at a time while its points stay at their seconds,
/// so a paint that finds a curve with the shape it had, standing a second's width further left,
/// moves the paths held for it rather than build them again.
pub struct HeldCurves {
    curves: RefCell<Vec<HeldCurve>>,
    /// How many curves the plots sharing it have built, which the page's reports give.
    builds: Rc<Cell<u64>>,
}

struct HeldCurve {
    shape: CurveShape,
    place: CurvePlace,
    paths: CurvePaths,
}

#[path = "charts_edge.rs"]
mod edge;
pub(crate) use edge::LeftEdge;

impl HeldCurves {
    pub fn new(builds: Rc<Cell<u64>>) -> Self {
        Self {
            curves: RefCell::new(Vec::new()),
            builds,
        }
    }

    /// Reuse the last paint's curves and keep this paint's for the next frame.
    fn hold(&self, right: Pixels, paint: impl FnOnce(&mut CurveFrame<'_>)) {
        let last = self.curves.take();
        let mut frame = CurveFrame {
            right,
            next: Vec::with_capacity(last.len()),
            last: last.into_iter(),
            builds: &self.builds,
        };

        paint(&mut frame);
        assert!(frame.next.len() <= HELD_CURVES_MAX);
        *self.curves.borrow_mut() = frame.next;
    }
}

/// One paint of a plot's curves, which meets them in the order the last paint did.
struct CurveFrame<'a> {
    right: Pixels,
    last: std::vec::IntoIter<HeldCurve>,
    next: Vec<HeldCurve>,
    builds: &'a Cell<u64>,
}

impl CurveFrame<'_> {
    /// The paths of the next curve, of `shape` at `place`: the last paint's curve in the same
    /// order moved to `place` where it had `shape`, and the paths `build` makes otherwise.
    fn paths(
        &mut self,
        shape: CurveShape,
        place: CurvePlace,
        build: impl FnOnce() -> CurvePaths,
    ) -> CurvePaths {
        if let Some(last) = self.last.next() {
            if last.shape == shape {
                let paths = last.paths.moved(last.place.offset(place, &last.shape));
                self.next.push(last);
                return paths;
            }
        }

        let paths = build();
        self.builds.set(self.builds.get() + 1);
        if self.next.len() < HELD_CURVES_MAX {
            self.next.push(HeldCurve {
                shape,
                place,
                paths: paths.clone(),
            });
        }
        paths
    }
}

/// What a curve's paths depend on besides where its window starts and where its plot stands:
/// the readings its points stand for, how it is drawn, its scale, the plot's size and the
/// seconds its window spans. Two curves of one shape differ only by a move.
#[derive(PartialEq)]
struct CurveShape {
    dash_phase: Pixels,
    line: String,
    readings: Vec<CurveReading>,
    look: CurveLook,
    scale: [f32; 2],
    size: gpui::Size<Pixels>,
    visible_width: Pixels,
    span: u64,
}

/// Where a curve stands: the first second of its window and the top left corner of its plot.
#[derive(Clone, Copy)]
struct CurvePlace {
    first: u64,
    origin: Point<Pixels>,
}

impl CurvePlace {
    /// How far a curve of `shape` built at `self` moves to stand at `to`: as far as its plot
    /// moved, and back across the plot by the share of its window the window slid on by.
    fn offset(self, to: Self, shape: &CurveShape) -> Point<Pixels> {
        let moved = to.origin - self.origin;
        let slide = if to.first >= self.first {
            -(shape.size.width * window_fraction(to.first - self.first, shape.span))
        } else {
            shape.size.width * window_fraction(self.first - to.first, shape.span)
        };
        point(moved.x + slide, moved.y)
    }
}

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

    /// Where `second` sits across the window, from 0 at its first second to 1 past its newest.
    fn fraction(&self, second: u64) -> f32 {
        let offset = window_fraction(second.abs_diff(self.window.first), self.window.span);
        if second < self.window.first {
            -offset
        } else {
            offset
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
    /// The index in `positions` of the first reading in view.
    lower: usize,
}

impl ClockedReadings<'_> {
    /// A view can keep one point before the window when the window is empty.
    fn at(&self, offset: usize) -> Option<(u64, std::ops::Range<u64>)> {
        // An empty inspection has a placeholder at zero, without a position.
        let second = self.clock.second_at(self.positions, self.places, offset)?;
        let covered = self.clock.covered(second);
        (covered.end >= self.clock.window.first).then_some((second, covered))
    }
}

/// A reading taken in `second`, or a mean ending with that second's tick.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CurveReading {
    second: u64,
    top: f32,
    bottom: f32,
}

impl CurveReading {
    fn at(second: u64, top: f32, bottom: f32) -> Self {
        Self {
            second,
            top,
            bottom,
        }
    }
}

/// Where a reading or a curve's point sits on the plot: the top of its line and the bottom of
/// its area.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RunPoint {
    top: gpui::Point<Pixels>,
    bottom: gpui::Point<Pixels>,
}

/// One axis of a chart: its bounds and the spacing of its labelled ticks, chosen as the approved
/// prototype chooses them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub minimum: f32,
    pub maximum: f32,
    pub step: f32,
}

impl Scale {
    pub(crate) fn toward(self, target: Self, progress: f32, unit: &str) -> Self {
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
        let step = if unit == "GiB" {
            binary_step((maximum - minimum) / 3.0)
        } else {
            decimal_step(maximum - minimum)
        };
        Self {
            minimum,
            maximum,
            step,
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

pub(crate) type Scales = std::collections::BTreeMap<String, Scale>;

/// The grid, labels, strokes and fills share the same projection for a frame. `board_width` is how
/// wide a board draws the plot, none for a chart of a page.
pub(crate) fn scales(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    edge: &LeftEdge,
    board_width: Option<Pixels>,
) -> Scales {
    let mut scales = Scales::new();
    if matches!(panel.kind.as_str(), "timeline" | "cores") {
        return scales;
    }
    if let (Some(board), Some(width)) = (&panel.board, board_width) {
        let drawn = scales_drawn_extent(panel, inspection, hidden, width);
        let (low, high) = edge.extent("left", drawn);
        scales.insert("left".into(), board.scale(low, high));
        return scales;
    }
    let axes = panel.lines.iter().filter_map(|line| line.axis.as_deref());
    for axis in std::iter::once("left").chain(axes) {
        if !scales.contains_key(axis) {
            scales.insert(
                axis.to_owned(),
                axis_scale(panel, inspection, hidden, axis, edge),
            );
        }
    }
    scales
}

/// The range of the points the lines of a board's chart draw on a plot `width` wide. A second far
/// above the mean its span draws at would leave most of the plot empty.
fn scales_drawn_extent(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    width: Pixels,
) -> (f32, f32) {
    if panel_clock(panel).is_none() {
        return axis_extent(panel, inspection, hidden, "left");
    }

    // The points are read before they have heights, so any scale does.
    let any = Scale {
        minimum: 0.0,
        maximum: 1.0,
        step: 1.0,
    };
    let bounds = Bounds::new(gpui::Point::default(), size(width, px(1.0)));
    let mut extent = (0.0_f32, 0.0_f32);
    prepare_lines_on_axes(
        panel,
        bounds,
        inspection,
        hidden,
        &Scales::from([("left".into(), any)]),
        |_, values, geometry| {
            paint_line_runs_curves(values, geometry, |curve| {
                for reading in &curve.readings {
                    extent.0 = extent.0.min(reading.top).min(reading.bottom);
                    extent.1 = extent.1.max(reading.top).max(reading.bottom);
                }
            });
        },
    );
    extent
}

/// The left axis range, which the tests read without building a whole scale.
#[cfg(test)]
#[must_use]
pub fn domain(panel: &Panel, inspection: Inspection, hidden: &[String]) -> (f32, f32) {
    let scale = axis_scale(panel, inspection, hidden, "left", &LeftEdge::default());
    (scale.minimum, scale.maximum)
}

#[must_use]
pub fn axis_scale(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    axis: &str,
    edge: &LeftEdge,
) -> Scale {
    followed_scale(panel, inspection, hidden, axis, edge)
        .unwrap_or_else(|| own_scale(panel, inspection, hidden, axis, edge))
}

/// The scale of an axis whose line restates another line in another unit: the leading line's
/// range times the ratio between the two, so both axes mark the same heights. It is the
/// ratio at the newest second in view that both lines read.
fn followed_scale(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    axis: &str,
    edge: &LeftEdge,
) -> Option<Scale> {
    let restating = panel
        .lines
        .iter()
        .find(|line| line.axis.as_deref() == Some(axis) && !hidden.contains(&line.name))?;
    let name = restating.follows.as_deref()?;
    let leader = panel
        .lines
        .iter()
        .find(|line| line.name == name && !hidden.contains(&line.name))?;
    let ratio = (inspection.lower..=inspection.upper)
        .rev()
        .find_map(|index| {
            let led = leader.values.get(index).copied().flatten()?;
            let restated = restating.values.get(index).copied().flatten()?;
            (led > 0.0 && restated > 0.0).then(|| restated / led)
        })?;
    let leading = own_scale(
        panel,
        inspection,
        hidden,
        leader.axis.as_deref().unwrap_or("left"),
        edge,
    );
    let minimum = leading.minimum * ratio;
    let maximum = leading.maximum * ratio;
    Some(Scale {
        minimum,
        maximum,
        step: decimal_step(maximum - minimum),
    })
}

fn own_scale(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    axis: &str,
    edge: &LeftEdge,
) -> Scale {
    let (low, high) = edge.extent(axis, axis_extent(panel, inspection, hidden, axis));
    if let Some(board) = &panel.board {
        return board.scale(low, high);
    }

    let fixed = if axis == "left" {
        panel.maximum.filter(|maximum| *maximum > 0.0)
    } else {
        None
    };
    let mut maximum = fixed.unwrap_or(high * 1.04);
    let mut minimum = low * 1.04;
    if maximum <= minimum {
        maximum = minimum + 1.0;
    }

    let binary = axis_unit(panel, axis) == "GiB";
    let step = if binary {
        binary_step((maximum - minimum) / 3.0)
    } else {
        decimal_step(maximum - minimum)
    };
    minimum = (minimum / step).floor() * step;
    if fixed.is_none() {
        if !binary {
            maximum = (maximum / step).ceil() * step;
        }
    }
    Scale {
        minimum,
        maximum,
        step,
    }
}

#[must_use]
pub fn axis_unit<'a>(panel: &'a Panel, axis: &str) -> &'a str {
    panel
        .lines
        .iter()
        .find(|line| line.axis.as_deref().unwrap_or("left") == axis)
        .and_then(|line| line.unit.as_deref())
        .unwrap_or(&panel.unit)
}

/// The range of the readings the lines on `axis` draw. It spans each reading, not the means a line
/// draws its spans at, so the scale holds still as spans turn whole and every mean lies inside it.
/// A board's chart takes `scales_drawn_extent` instead.
fn axis_extent(panel: &Panel, inspection: Inspection, hidden: &[String], axis: &str) -> (f32, f32) {
    let floor = if axis == "left" {
        panel.minimum.unwrap_or(0.0).min(0.0)
    } else {
        0.0
    };
    let mut extent = (floor, 0.0_f32);
    stacked_lines(panel, inspection, hidden, |line, values| {
        if line.axis.as_deref().unwrap_or("left") != axis {
            return;
        }
        for (top, bottom) in values.iter().flatten() {
            extent = (
                extent.0.min(*top).min(*bottom),
                extent.1.max(*top).max(*bottom),
            );
        }
    });
    extent
}

/// The prototype's tick spacing: about five ticks, each 1, 2, 2.5, 5 or 10 times a power of ten.
fn decimal_step(span: f32) -> f32 {
    assert!(span > 0.0);
    let rough = span / 5.0;
    let mut power = 1.0_f32;
    for _ in 0..40 {
        if power * 10.0 > rough {
            break;
        }
        power *= 10.0;
    }
    for _ in 0..40 {
        if power <= rough {
            break;
        }
        power /= 10.0;
    }
    let normalized = rough / power;
    let factor = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|factor| *factor >= normalized)
        .unwrap_or(10.0);
    factor * power
}

/// Binary quantities tick at a power of two, as 16, 32 and 48 GiB do.
fn binary_step(rough: f32) -> f32 {
    assert!(rough > 0.0);
    let mut power = 1.0_f32;
    for _ in 0..64 {
        if power * 2.0 > rough {
            break;
        }
        power *= 2.0;
    }
    for _ in 0..64 {
        if power <= rough {
            break;
        }
        power /= 2.0;
    }
    power
}

pub(crate) fn stacked(panel: &Panel, line: &crate::data::Line) -> bool {
    if panel.stack == Some(true) {
        return line.stack != Some(false);
    }
    false
}

fn paint_timeline(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    view: Inspection,
    hidden: &[String],
    (window, cx): (&mut Window, &mut gpui::App),
) {
    if let Some(board) = &panel.board {
        states::paint_states(panel, board.form.states(), (bounds, view), (window, cx));
        return;
    }
    let Some(line) = panel.lines.first() else {
        return;
    };
    if hidden.contains(&line.name) {
        return;
    }
    let count = view.upper - view.lower + 1;
    let cell = bounds.size.width / number(count);
    let mut index = view.lower;
    while index <= view.upper {
        let Some(value) = line.values.get(index).copied().flatten() else {
            index += 1;
            continue;
        };
        let mut end = index + 1;
        while end <= view.upper && line.values.get(end).copied().flatten() == Some(value) {
            end += 1;
        }
        let run = Bounds::new(
            point(
                bounds.origin.x + bounds.size.width * (number(index - view.lower) / number(count)),
                bounds.origin.y,
            ),
            size(cell * number(end - index), bounds.size.height),
        );
        window.paint_quad(fill(run, alpha(timeline_color(panel, value), 0.85)));
        paint_run_label(panel, value, run, window, cx);
        index = end;
    }
}

/// The charging state's name inside a run wider than 90 pixels, as the prototype draws it.
fn paint_run_label(
    panel: &Panel,
    value: f32,
    run: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    if panel.id != "live-battery-charging" || run.size.width <= px(90.0) {
        return;
    }
    let Some(name) = panel
        .states
        .as_ref()
        .and_then(|states| states.get(usize::from(value != 0.0)))
    else {
        return;
    };
    let shaped = window.text_system().shape_line(
        name.clone().into(),
        px(12.0),
        &[gpui::TextRun {
            len: name.len(),
            font: gpui::font(".SystemUIFont"),
            color: rgb(0x0011_1217).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let origin = point(
        run.origin.x + (run.size.width - shaped.width) / 2.0,
        run.origin.y + (run.size.height - px(18.0)) / 2.0,
    );
    if let Err(error) = shaped.paint(origin, px(18.0), gpui::TextAlign::Left, None, window, cx) {
        eprintln!("timeline label: {error}");
    }
}

pub(crate) fn timeline_color(panel: &Panel, value: f32) -> u32 {
    if panel.id == "live-battery-charging" {
        return match value {
            0.0 => BLUE,
            1.0 => GREEN,
            _ => MUTED,
        };
    }

    if panel.id == crate::live_projection::THERMAL_PRESSURE_ID {
        return match value {
            0.0 => GREEN,
            1.0 => YELLOW,
            2.0 => ORANGE,
            3.0 => RED,
            4.0 => PURPLE,
            _ => MUTED,
        };
    }

    match value {
        0.0 => GREEN,
        1.0 => ORANGE,
        2.0 => RED,
        _ => MUTED,
    }
}

fn paint_heatmap(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    view: Inspection,
    hidden: &[String],
    window: &mut Window,
) {
    let columns = view.upper - view.lower + 1;
    for (row, line) in panel.lines.iter().enumerate() {
        if hidden.contains(&line.name) {
            continue;
        }
        for index in view.lower..=view.upper {
            let value = line.values.get(index).copied().flatten();
            let cell = Bounds::new(
                point(
                    bounds.origin.x
                        + bounds.size.width * (number(index - view.lower) / number(columns)),
                    bounds.origin.y
                        + bounds.size.height * (number(row) / number(panel.lines.len())),
                ),
                size(
                    bounds.size.width / number(columns) - px(1.0),
                    bounds.size.height / number(panel.lines.len()) - px(1.0),
                ),
            );
            let tint = value.map_or(MUTED, threshold);
            window.paint_quad(fill(
                cell,
                alpha(tint, value.map_or(0.1, |v| (v / 100.0).clamp(0.12, 1.0))),
            ));
        }
    }
}

fn paint_bars(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    view: Inspection,
    hidden: &[String],
    window: &mut Window,
) {
    let count = panel.lines.len();
    for (index, line) in panel.lines.iter().enumerate() {
        if hidden.contains(&line.name) {
            continue;
        }
        if let Some(value) = line.values.get(view.selected).copied().flatten() {
            let height = bounds.size.height * value.clamp(0.0, 100.0) / 100.0;
            let width = bounds.size.width / number(count);
            window.paint_quad(fill(
                Bounds::new(
                    point(
                        bounds.origin.x + width * number(index),
                        bounds.bottom() - height,
                    ),
                    size(width - px(3.0), height),
                ),
                rgb(threshold(value)),
            ));
        }
    }
}

fn threshold(value: f32) -> u32 {
    if value < 60.0 {
        GREEN
    } else {
        if value < 80.0 {
            BLUE
        } else {
            if value < 90.0 { ORANGE } else { RED }
        }
    }
}

pub fn clip_plot(bounds: Bounds<Pixels>, window: &mut Window, paint: impl FnOnce(&mut Window)) {
    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| paint(window));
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
    alpha(TEXT, 0.55)
}

#[must_use]
pub fn alpha(value: u32, opacity: f32) -> gpui::Rgba {
    let mut color = rgb(value);
    color.a = opacity;
    color
}

#[cfg(test)]
#[path = "charts_live_edge_tests.rs"]
mod live_edge_tests;

#[cfg(test)]
#[path = "charts_span_mean_tests.rs"]
mod span_mean_tests;

#[cfg(test)]
#[path = "charts_newest_drawn.rs"]
pub(crate) mod newest_drawn;

#[cfg(test)]
mod live_tests {
    use super::*;

    #[test]
    fn idle_seconds_have_no_line_or_fill_at_full_detail() {
        // Inspect the painted paths where each reading has its own point.
        assert_idle_gap(1.0);
    }

    #[test]
    fn a_whole_idle_span_has_no_line_or_fill_between_means() {
        // The same five idle seconds occupy one whole span between measured means.
        assert_idle_gap(5.0);
    }

    fn assert_idle_gap(scale: f32) {
        let mut values = [Some(80.0); 25];
        values[10..15].fill(None);
        let mut panel = live_panel(3600, &values);
        panel.maximum = Some(100.0);
        panel.lines[0].idle = (10..15).collect();
        let inspection = Inspection {
            lower: 0,
            selected: 12,
            upper: 24,
        };

        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(3600.0 / scale);
        let mut paths = Vec::new();
        prepare_lines(&panel, plot, inspection, &[], |line, values, geometry| {
            paint_line_runs_curves(values, geometry, |curve| {
                paths.push(held_curve_paths(line, &panel, curve, geometry, None));
            });
        });

        let painted = |x: f32, y| {
            paths.iter().any(|path| {
                covers(path.stroke.as_ref().unwrap(), x / scale, y)
                    || covers(&path.area.as_ref().unwrap().0, x / scale, y)
            })
        };
        assert!(painted(30.0, 19.8));
        assert!(painted(90.0, 40.0));
        assert!(!painted(50.0, 19.8));
        assert!(!painted(50.0, 40.0));
    }

    #[test]
    fn idle_seconds_add_neither_zero_nor_a_break_to_the_active_frequency_trend() {
        // A measured zero and four average to two despite three idle ticks.
        // A lost reading in the third span must split the line.
        let mut panel = live_panel(
            3600,
            &[
                Some(0.0),
                None,
                Some(4.0),
                None,
                None,
                Some(3.0),
                None,
                None,
                None,
                Some(4.0),
                Some(2.0),
                None,
                Some(1.0),
                None,
                None,
            ],
        );
        panel.lines[0].idle = vec![1, 3, 4, 6, 7, 8, 13, 14];
        let inspection = Inspection {
            lower: 0,
            selected: 1,
            upper: 14,
        };
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(720.0);
        let mut runs = Vec::new();

        prepare_lines(&panel, plot, inspection, &[], |_, values, geometry| {
            paint_line_runs_curves(values, geometry, |curve| {
                runs.push(
                    curve
                        .readings
                        .iter()
                        .map(|reading| (reading.second, reading.top))
                        .collect::<Vec<_>>(),
                );
            });
        });

        assert_eq!(
            runs,
            [
                vec![(3604, 2.0), (3609, 3.5), (3610, 2.0)],
                vec![(3614, 1.0)]
            ]
        );
        assert_eq!(panel.lines[0].values[1], None);
        let trends = trend::Trends::new(&panel, inspection, &[], plot.size.width, 3614).unwrap();
        let line = &panel.lines[0];
        assert!((trends.mean(line, Some(3602)).unwrap().value - 2.0).abs() < f32::EPSILON);
        assert!((trends.mean(line, Some(3606)).unwrap().value - 3.5).abs() < f32::EPSILON);
        assert_eq!(trends.mean(line, Some(3610)), None);
    }

    #[test]
    fn a_tick_just_before_the_boundary_stays_in_its_recorded_second_on_screen_and_on_hover() {
        // The last half millisecond rounds forward when recovered from the plot position.
        // The five recorded seconds still make one complete mean, including the first peak.
        let mut panel = live_panel(
            3600,
            &[Some(10.0), Some(5.0), Some(5.0), Some(5.0), Some(5.0)],
        );
        panel.positions = Some(
            (0..5_u16)
                .map(|offset| (f32::from(offset) + 0.9995) / 900.0)
                .collect(),
        );
        panel.places = Some(
            (0..5)
                .map(|tick| crate::data::Peak {
                    run: [1; 16],
                    part: 0,
                    tick,
                    wall_second: 3600 + tick,
                })
                .collect(),
        );
        let inspection = Inspection {
            lower: 0,
            selected: 3,
            upper: 4,
        };
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(720.0);
        let mut drawn = Vec::new();
        prepare_lines(&panel, plot, inspection, &[], |_, values, geometry| {
            paint_line_runs_curves(values, geometry, |curve| {
                drawn.extend(
                    curve
                        .readings
                        .iter()
                        .map(|reading| (reading.second, reading.top)),
                );
            });
        });
        assert_eq!(drawn, [(3604, 6.0)]);
        let interval = trend::Interval::at(&panel, &[], plot.size.width, 3604, 3603).unwrap();
        let stats = interval.statistics(&panel.lines[0]).unwrap();
        assert_eq!(stats.mean.to_bits(), 6.0_f32.to_bits());
        assert_eq!(stats.second, 3600);
    }

    #[test]
    fn adjacent_means_allow_fifteen_idle_seconds_but_no_lost_reading_or_restart() {
        // The readings fall in adjacent ten-second spans, sixteen idle seconds apart.
        // Repeating a second shortens the pause to fifteen seconds.
        let mut values = [None; 18];
        values[0] = Some(2.0);
        values[17] = Some(3.0);
        let mut panel = live_panel(3600, &values);
        let lengths = |panel: &Panel| {
            let inspection = Inspection {
                lower: 0,
                selected: 0,
                upper: 17,
            };
            let mut lengths = Vec::new();
            let mut plot = plot_at(0.0, 0.0);
            plot.size.width = px(360.0);
            prepare_lines(panel, plot, inspection, &[], |_, values, geometry| {
                paint_line_runs_curves(values, geometry, |curve| {
                    lengths.push(curve.points.len());
                });
            });
            lengths
        };

        panel.lines[0].idle = (1..17).collect();
        assert_eq!(lengths(&panel), [1, 1]);
        panel.positions.as_mut().unwrap().copy_within(7..17, 8);
        assert_eq!(lengths(&panel), [2]);
        panel.segments = Some((0..18).map(|index| u64::from(index > 10)).collect());
        assert_eq!(lengths(&panel), [1, 1]);
        panel.segments = None;
        // A second tick cannot cover a failed read at the same time.
        panel.lines[0].idle.retain(|index| *index != 7);
        assert_eq!(lengths(&panel), [1, 1]);
    }

    #[test]
    fn one_measurement_among_idle_ticks_is_the_mean_but_idle_alone_has_none() {
        // Repeat an idle second inside a five-second interval. Only its one
        // active tick contributes. The next interval has no denominator.
        let mut values = [None; 11];
        values[2] = Some(3.0);
        let mut panel = live_panel(3600, &values);
        let positions = panel.positions.as_mut().unwrap();
        positions.copy_within(3..10, 4);
        positions.truncate(11);
        panel.lines[0].idle = (0..11).filter(|index| *index != 2).collect();
        let inspection = Inspection {
            lower: 0,
            selected: 2,
            upper: 10,
        };
        let trends = trend::Trends::new(&panel, inspection, &[], px(720.0), 3609).unwrap();

        let line = &panel.lines[0];
        let peak = trends.mean(line, Some(3602)).unwrap();
        assert_eq!(peak.value.to_bits(), 3.0_f32.to_bits());
        assert_eq!(trends.mean(line, None), None);
    }

    #[test]
    fn a_long_idle_tail_completes_the_mean_without_linking_the_next_measurement() {
        // The first second of each thirty-second span has work. The line and
        // the Data table both place each mean at the end of its full span.
        let mut values = [None; 60];
        values[0] = Some(3.0);
        values[30] = Some(2.0);
        let mut panel = live_panel(3600, &values);
        panel.lines[0].idle = (1..60).filter(|index| *index != 30).collect();
        let inspection = Inspection {
            lower: 0,
            selected: 0,
            upper: 59,
        };
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(140.0);
        let mut runs = Vec::new();

        prepare_lines(&panel, plot, inspection, &[], |_, values, geometry| {
            paint_line_runs_curves(values, geometry, |curve| {
                runs.push(
                    curve
                        .readings
                        .iter()
                        .map(|point| point.second)
                        .collect::<Vec<_>>(),
                );
            });
        });

        assert_eq!(runs, [vec![3629], vec![3659]]);
        let trends = trend::Trends::new(&panel, inspection, &[], plot.size.width, 3659).unwrap();
        let mean = trends.mean(&panel.lines[0], None).unwrap();
        assert_eq!(mean.first + mean.seconds, 3660);
        assert_eq!(mean.value.to_bits(), 2.0_f32.to_bits());
    }

    #[test]
    fn a_narrow_spike_keeps_its_height_at_a_sharp_turn() {
        // A miter extended through this turn would be taller than the spike itself.
        let points = area_points(1.0, &[(95.0, 100.0), (5.0, 100.0), (95.0, 100.0)]);
        let look = CurveLook {
            tint: BLUE,
            ink: BLUE,
            width: 1.8,
            dashed: false,
            layered: false,
            opacity: 0.0,
            shade: Shade::FadingDown,
        };
        let path = curve_paths(look, &points, plot_at(0.0, 0.0), Pixels::ZERO)
            .stroke
            .unwrap();

        assert!((px(4.0)..px(5.0)).contains(&path.bounds.top()));
        assert!(covers(&path, 11.1, 4.7));
    }

    #[test]
    fn a_steady_climb_never_levels_off_between_readings() {
        // A constant slope has no shoulders. Check every cut along a rising ramp.
        let points = area_points(20.0, &[(80.0, 100.0), (60.0, 100.0), (40.0, 100.0)]);
        let area = curve_area(&points).unwrap();

        for corner in &area.vertices {
            let at = corner.xy_position;
            if at.y != px(100.0) {
                assert!((at.x + at.y - px(90.0)).abs() < px(0.01), "{at:?}");
            }
        }
        assert_eq!(area.vertices.len(), 12);
    }

    #[test]
    fn lines_slide_while_state_cells_stay_on_the_axis() {
        // Compare how the two kinds of plot advance.
        let line = kind_panel("line");
        let states = kind_panel("timeline");

        assert!(slides(&line));
        assert!(!slides(&states));
    }

    #[test]
    fn the_focus_ring_is_drawn_inside_the_element_so_a_transparent_one_stays_unfilled() {
        // Goal: a focused control with no background of its own shows a ring and nothing else.
        // Method: read the shadows of the ring's style and check the one it adds is inset, since
        // a shadow outside the element fills the element's own bounds too.
        let style = focus_ring(gpui::StyleRefinement::default());

        let shadows = style.box_shadow.unwrap();

        assert_eq!(shadows.len(), 1);
        assert!(shadows[0].inset);
    }

    #[test]
    fn a_line_plot_draws_the_readings_in_view_whatever_is_selected() {
        // Goal: a hover over a line chart leaves what its plot draws as it was. Method: take the
        // plot's inspection of a line panel while an earlier reading is selected.
        let panel = kind_panel("line");
        let hovered = Inspection {
            lower: 3,
            selected: 5,
            upper: 9,
        };

        let drawn = plot_inspection(&panel, hovered);

        assert_eq!(
            drawn,
            Inspection {
                selected: 9,
                ..hovered
            }
        );
    }

    #[test]
    fn a_bar_plot_draws_the_selected_reading() {
        // Goal: the bars of a hovered second are the bars the plot draws. Method: take the
        // plot's inspection of a core bar panel while an earlier reading is selected.
        let panel = kind_panel("core-bars");
        let hovered = Inspection {
            lower: 3,
            selected: 5,
            upper: 9,
        };

        let drawn = plot_inspection(&panel, hovered);

        assert_eq!(drawn, hovered);
    }

    fn kind_panel(kind: &str) -> Panel {
        serde_json::from_value(
            serde_json::json!({"id":"chart", "title":"Chart", "unit":"%",
            "kind":kind, "lines":[]}),
        )
        .unwrap()
    }

    #[test]
    fn prepared_lines_keep_stack_bases_through_hidden_negative_and_missing_readings() {
        // Goal: storage reuse preserves independent gaps, stack bases and directional readings.
        // Method: prepare three visible lines and compare their exact values across two segments.
        let panel: Panel = serde_json::from_value(serde_json::json!({
            "id":"memory", "title":"Memory", "unit":"GiB", "kind":"line", "stack":true,
            "positions":[0.0,0.5,1.0], "segments":[0,0,1], "lines":[
                {"name":"active", "color":"#5794f2", "values":[1.0,null,3.0]},
                {"name":"hidden", "color":"#ffffff", "values":[100.0,100.0,100.0]},
                {"name":"wired", "color":"#ff9830", "values":[2.0,4.0,null]},
                {"name":"out", "color":"#b877d9", "values":[5.0,6.0,7.0],
                    "negative":true, "stack":false}]}))
        .unwrap();
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(100.0)));
        let inspection = Inspection {
            lower: 0,
            selected: 2,
            upper: 2,
        };
        let mut prepared = Vec::new();

        prepare_lines(
            &panel,
            bounds,
            inspection,
            &["hidden".into()],
            |line, values, geometry| {
                prepared.push((
                    line.name.clone(),
                    values.to_vec(),
                    geometry.segments.map(<[_]>::to_vec),
                ));
            },
        );

        assert_eq!(
            prepared,
            vec![
                (
                    "active".into(),
                    vec![Some((1.0, 0.0)), None, Some((3.0, 0.0))],
                    Some(vec![0, 0, 1])
                ),
                (
                    "wired".into(),
                    vec![Some((3.0, 1.0)), Some((4.0, 0.0)), None],
                    Some(vec![0, 0, 1])
                ),
                (
                    "out".into(),
                    vec![Some((-5.0, 0.0)), Some((-6.0, 0.0)), Some((-7.0, 0.0))],
                    Some(vec![0, 0, 1])
                ),
            ]
        );
    }

    #[test]
    fn zero_stays_on_a_tick_as_a_signed_axis_changes_scale() {
        // A transfer plot changes its range in both directions. Zero
        // should travel halfway and remain labelled between the two limits.
        let old = Scale {
            minimum: -100.0,
            maximum: 100.0,
            step: 50.0,
        };
        let new = Scale {
            minimum: -300.0,
            maximum: 900.0,
            step: 250.0,
        };
        let middle = old.toward(new, 0.5, "MB/s");

        assert!((middle.fraction(0.0) - 0.375).abs() < 0.000_001);
        assert!(middle.ticks().any(|tick| tick == 0.0));
        assert!(
            middle
                .ticks()
                .all(|tick| (middle.minimum..=middle.maximum).contains(&tick))
        );
    }

    #[test]
    fn scales_tick_like_the_prototype() {
        // Goal: axes use the prototype's readable ticks rather than quarters of the range.
        // Method: compute decimal and binary steps for spans taken from the captured reference.
        assert!((decimal_step(104.0) - 25.0).abs() < f32::EPSILON);
        assert!((decimal_step(8.32) - 2.0).abs() < f32::EPSILON);
        assert!((decimal_step(0.6) - 0.2).abs() < 0.000_001);
        assert!((binary_step(49.92 / 3.0) - 16.0).abs() < f32::EPSILON);
        let scale = Scale {
            minimum: 0.0,
            maximum: 49.92,
            step: 16.0,
        };
        assert_eq!(
            scale.ticks().collect::<Vec<_>>(),
            vec![0.0, 16.0, 32.0, 48.0]
        );
    }

    /// The geometry of a 3600-pixel chart of the 900 seconds from `first`, four pixels a second,
    /// room for a point every second, from 0 at its bottom to 100 at its top, whose readings in
    /// view start at `lower`.
    fn live_geometry(first: u64, lower: usize, positions: &[f32]) -> Geometry<'_> {
        Geometry {
            bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(3600.0), px(100.0))),
            minimum: 0.0,
            maximum: 100.0,
            count: positions.len() - lower,
            positions: Some(positions),
            places: None,
            segments: None,
            lower,
            clock: Some(ReadingClock::of(
                TimeWindow { first, span: 900 },
                None,
                TICK_SECONDS,
            )),
            line: None,
            partial_spans: &[],
        }
    }

    /// The geometry of `live_geometry` over the `span` seconds from `first`, whose full-detail
    /// readings start at `detail_first`.
    fn spanned_geometry(
        first: u64,
        span: u16,
        detail_first: Option<u64>,
        positions: &[f32],
    ) -> Geometry<'_> {
        let mut geometry = live_geometry(first, 0, positions);
        let window = TimeWindow {
            first,
            span: u64::from(span),
        };
        geometry.clock = Some(ReadingClock::of(
            window,
            detail_first.map(|detail_first| Thinning {
                detail_first,
                seconds: 10,
            }),
            TICK_SECONDS,
        ));
        geometry
    }

    /// Where readings 0.3 seconds into each second of a window of `span` seconds sit across it,
    /// as a tick lands.
    fn tick_positions(span: u16) -> Vec<f32> {
        (0..span)
            .map(|offset| (f32::from(offset) + 0.3) / f32::from(span))
            .collect()
    }

    fn live_positions() -> Vec<f32> {
        tick_positions(900)
    }

    /// A reading that turns from second to second.
    fn varying_reading(second: u64) -> f32 {
        f32::from(u16::try_from(second * 37 % 101).unwrap())
    }

    /// A one-line CPU chart of `values` across the 900 seconds from `first`.
    fn live_panel(first: u64, values: &[Option<f32>]) -> Panel {
        let mut panel: Panel = serde_json::from_value(serde_json::json!({
            "id":"cpu", "title":"CPU", "unit":"%", "kind":"line",
            "positions": live_positions(), "lines":[
                {"name":"All cores", "color":"#5794f2", "values": values}]}))
        .unwrap();
        panel.window = Some(TimeWindow { first, span: 900 });
        panel
    }

    const LIVE_INSPECTION: Inspection = Inspection {
        lower: 0,
        selected: 899,
        upper: 899,
    };

    /// Each point as its place across the chart, its height, and the height of its base.
    fn places(points: &[RunPoint]) -> Vec<[f32; 3]> {
        points
            .iter()
            .map(|sample| {
                [
                    f32::from(sample.top.x),
                    f32::from(sample.top.y),
                    f32::from(sample.bottom.y),
                ]
            })
            .collect()
    }

    fn same<const N: usize>(place: &[f32; N], expected: &[f32; N]) -> bool {
        place
            .iter()
            .zip(expected)
            .all(|(value, expected)| (value - expected).abs() < 0.01)
    }

    fn assert_places(points: &[RunPoint], expected: &[[f32; 3]]) {
        let places = places(points);
        assert_eq!(places.len(), expected.len(), "{places:?}");
        for (place, expected) in places.iter().zip(expected) {
            assert!(same(place, expected), "{places:?}");
        }
    }

    /// The points of the one curve a run of `values` draws, which must not break.
    fn one_curve(
        values: &[Option<(f32, f32)>],
        run: std::ops::Range<usize>,
        geometry: &Geometry<'_>,
    ) -> Vec<RunPoint> {
        let mut curves = run_curves(values, run, geometry);
        assert_eq!(curves.len(), 1, "{curves:?}");
        curves.remove(0).points
    }

    #[test]
    fn a_reading_that_ends_before_the_window_draws_no_point() {
        // Goal: a zoom whose window holds no reading keeps the one before it, as `visible` does,
        // and paints the plot empty. Method: one reading five seconds before a window from 1000.
        let positions = [-5.0 / 900.0];

        let curves = run_curves(
            &[Some((10.0, 0.0))],
            0..1,
            &live_geometry(1000, 0, &positions),
        );

        assert!(curves.is_empty());
    }

    #[test]
    fn a_point_stands_at_the_end_of_its_readings_second_over_its_base() {
        // Goal: on a plot with a point for every second, each reading is a point of its own at the
        // end of the second it was taken in, over its own base, with no mean of its neighbours.
        // Method: in a window from 1000, place readings of 20 over a base of 0 in seconds 1100
        // and 1101 and of 60 over a base of 10 in 1102 and 1103, and read the points on a chart
        // four pixels a second and one pixel a unit.
        let positions = live_positions();
        let mut values = vec![None; 900];
        for value in &mut values[100..102] {
            *value = Some((20.0, 0.0));
        }
        for value in &mut values[102..104] {
            *value = Some((60.0, 10.0));
        }

        let points = one_curve(&values, 0..900, &live_geometry(1000, 0, &positions));

        assert_places(
            &points,
            &[
                [404.0, 80.0, 100.0],
                [408.0, 80.0, 100.0],
                [412.0, 40.0, 90.0],
                [416.0, 40.0, 90.0],
            ],
        );
    }

    #[test]
    fn a_curve_breaks_where_a_tick_was_missed() {
        // Goal: a missed tick leaves a second with no reading, which breaks the line, and a
        // reading each second keeps it whole.
        // Method: in a window from 1000, place readings in 1100 to 1139 and in the forty seconds
        // after a gap of none or one second, and count the curves each draws.
        let positions = live_positions();
        let curves = |gap: usize| {
            let mut values = vec![None; 900];
            for value in &mut values[100..140] {
                *value = Some((50.0, 0.0));
            }
            for value in &mut values[140 + gap..180 + gap] {
                *value = Some((50.0, 0.0));
            }
            run_curves(&values, 0..900, &live_geometry(1000, 0, &positions)).len()
        };

        assert_eq!([curves(0), curves(1)], [1, 2]);
    }

    /// A one-line chart of a varying reading in each second from 1002 to `newest`, viewed in the
    /// 900 seconds from `first`, from 0 to 100.
    fn steady_panel(first: u64, newest: u64) -> (Panel, Inspection) {
        let seconds = 1002..=newest;
        let positions: Vec<f32> = seconds
            .clone()
            .map(|second| (f32::from(u16::try_from(second - first).unwrap()) + 0.3) / 900.0)
            .collect();
        let values: Vec<Option<f32>> = seconds
            .map(|second| Some(varying_reading(second)))
            .collect();
        let newest_index = values.len() - 1;
        let mut panel: Panel = serde_json::from_value(serde_json::json!({
            "id":"cpu", "title":"CPU", "unit":"%", "kind":"line",
            "positions": positions, "lines":[
                {"name":"All cores", "color":"#5794f2", "values": values}]}))
        .unwrap();
        panel.window = Some(TimeWindow { first, span: 900 });
        panel.maximum = Some(100.0);
        let inspection = Inspection {
            lower: 0,
            selected: newest_index,
            upper: newest_index,
        };
        (panel, inspection)
    }

    /// A plot 3600 pixels wide and 100 tall, room for a point every second of 900, whose top
    /// left corner stands at `x` and `y`.
    fn plot_at(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(3600.0), px(100.0)))
    }

    /// The paths of the one curve `steady_panel(first, newest)` paints on `plot` through
    /// `held`.
    fn held_paths(first: u64, newest: u64, plot: Bounds<Pixels>, held: &HeldCurves) -> CurvePaths {
        let (panel, inspection) = steady_panel(first, newest);

        painted_paths(&panel, inspection, plot, held)
    }

    fn painted_paths(
        panel: &Panel,
        inspection: Inspection,
        plot: Bounds<Pixels>,
        held: &HeldCurves,
    ) -> CurvePaths {
        let mut paths = Vec::new();
        let edge = held.left_edge(panel, &[]);
        held.hold(plot.right(), |frame| {
            prepare_lines_on_axes(
                panel,
                plot,
                inspection,
                &[],
                &scales(panel, inspection, &[], &edge, None),
                |line, values, geometry| {
                    edge.curves(line, panel, values, geometry, |curve| {
                        paths.push(held_curve_paths(line, panel, curve, geometry, Some(frame)));
                    });
                },
            );
        });

        assert_eq!(paths.len(), 1);
        paths.remove(0)
    }

    /// The paths a plot that holds no curves yet builds for `held_paths`.
    fn built_paths(first: u64, newest: u64, plot: Bounds<Pixels>) -> CurvePaths {
        held_paths(first, newest, plot, &HeldCurves::new(Rc::new(Cell::new(0))))
    }

    fn assert_near(value: gpui::Point<Pixels>, expected: gpui::Point<Pixels>) {
        assert!(
            (value.x - expected.x).abs() < px(0.01),
            "{value:?} {expected:?}"
        );
        assert!(
            (value.y - expected.y).abs() < px(0.01),
            "{value:?} {expected:?}"
        );
    }

    fn assert_same_bounds(path: &gpui::Path<Pixels>, expected: &gpui::Path<Pixels>) {
        assert_near(path.bounds.origin, expected.bounds.origin);
        assert_near(
            point(path.bounds.size.width, path.bounds.size.height),
            point(expected.bounds.size.width, expected.bounds.size.height),
        );
    }

    /// The square pixels the triangles of `path` cover.
    fn covered_area(path: &gpui::Path<Pixels>) -> f64 {
        assert!(path.vertices.len().is_multiple_of(3));
        path.vertices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|triangle| {
                let [a, b, c] = triangle.each_ref().map(|corner| corner.xy_position);
                let cross = f32::from(b.x - a.x) * f32::from(c.y - a.y)
                    - f32::from(c.x - a.x) * f32::from(b.y - a.y);
                f64::from(cross.abs()) / 2.0
            })
            .sum()
    }

    /// Asserts that `paths` draw the shapes `expected` draws, whatever their fills. A point
    /// that moves by a rounding error can cut an area into other pieces, so areas compare by
    /// where they stand and what they cover, and strokes, which the tessellator builds point by
    /// point, by each vertex.
    fn assert_same_shapes(paths: &CurvePaths, expected: &CurvePaths) {
        let (Some(stroke), Some(expected_stroke)) = (&paths.stroke, &expected.stroke) else {
            panic!("both curves have a stroke");
        };
        assert_same_bounds(stroke, expected_stroke);
        assert_eq!(stroke.vertices.len(), expected_stroke.vertices.len());
        for (vertex, expected) in stroke.vertices.iter().zip(&expected_stroke.vertices) {
            assert_near(vertex.xy_position, expected.xy_position);
        }

        let (Some((area, _)), Some((expected_area, _))) = (&paths.area, &expected.area) else {
            panic!("both curves have an area");
        };
        assert_same_bounds(area, expected_area);
        let (covered, expected_covered) = (covered_area(area), covered_area(expected_area));
        assert!(
            (covered - expected_covered).abs() < 0.5,
            "{covered} {expected_covered}"
        );
    }

    fn area_fill(paths: &CurvePaths) -> Background {
        let Some((_, fill)) = paths.area else {
            panic!("the curve has an area");
        };
        fill
    }

    #[test]
    fn a_curve_whose_window_slid_with_no_new_reading_is_moved_rather_than_built_again() {
        // Goal: a plot painted again after its window slid a second with no reading arriving or
        // leaving draws its curve as a new build would, without building it again.
        // Method: paint the readings of 1002 to 1900 in the window from 1001 and then from 1002
        // through one held set of curves, and compare the second paint with a new build.
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1001, 1900, plot_at(0.0, 0.0), &held);

        let moved = held_paths(1002, 1900, plot_at(0.0, 0.0), &held);

        let built = built_paths(1002, 1900, plot_at(0.0, 0.0));
        assert_eq!(builds.get(), 1);
        assert_same_shapes(&moved, &built);
        assert_eq!(area_fill(&moved), area_fill(&built));
    }

    #[test]
    fn a_curve_on_a_plot_laid_out_elsewhere_is_moved_with_its_plot() {
        // Goal: a plot the page lays out at another place, as a scroll does, draws its curve
        // there as a new build would, without building the curve again. The fill fades by
        // the height within the plot, so a move leaves it as it was. Method: paint a chart on a
        // plot at the page's corner and then on one 20 pixels right and 30 down through one held
        // set of curves, and compare the second paint with a new build.
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1001, 1900, plot_at(0.0, 0.0), &held);

        let moved = held_paths(1001, 1900, plot_at(20.0, 30.0), &held);

        assert_eq!(builds.get(), 1);
        assert_same_shapes(&moved, &built_paths(1001, 1900, plot_at(20.0, 30.0)));
    }

    #[test]
    fn a_curve_that_gained_a_reading_is_built_again() {
        // Goal: a curve that gained a point is built again, so no paint draws the curve it
        // had. Method: paint the readings of 1002 to 1900 in the window from 1001 and then those
        // to 1901 in the window from 1002 through one held set of curves, and compare the second
        // paint with a new build.
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1001, 1900, plot_at(0.0, 0.0), &held);

        let painted = held_paths(1002, 1901, plot_at(0.0, 0.0), &held);

        assert_eq!(builds.get(), 2);
        assert_same_shapes(&painted, &built_paths(1002, 1901, plot_at(0.0, 0.0)));
    }

    #[test]
    fn dashes_travel_with_the_line_when_the_oldest_point_leaves() {
        // At five pixels per second, dropping one point restarts the dash
        // halfway through its ten-pixel pattern unless its phase travels too.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let draw = |first| {
            let mut panel = live_panel(first, &[Some(50.0); 900]);
            panel.lines[0].dashed = Some(true);
            panel.maximum = Some(100.0);
            let mut plot = plot_at(0.0, 0.0);
            plot.size.width = px(4500.0);
            painted_paths(&panel, LIVE_INSPECTION, plot, &held)
                .stroke
                .unwrap()
        };
        let before = draw(1000);
        for first in 1001..1005 {
            draw(first);
        }

        let after = draw(1005);

        assert!(covers(&before, 106.3, 50.1));
        assert!(covers(&after, 81.3, 50.1));
    }

    #[test]
    fn an_outgoing_mean_stays_inside_the_value_axis() {
        // Drop the only high reading while its completed mean is still on screen.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut panel = live_panel(1000, &[Some(1.0); 900]);
        panel.lines[0].values[0] = Some(100.0);
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(450.0);
        painted_paths(&panel, LIVE_INSPECTION, plot, &held);

        let next = live_panel(1001, &[Some(1.0); 900]);
        // A shorter axis label gives the same ten-second spans more room.
        plot.size.width += px(7.44);
        let after = painted_paths(&next, LIVE_INSPECTION, plot, &held);

        let area = after.area.unwrap().0;
        assert!(area.bounds.top() >= plot.top());
        assert!(area.bounds.left() < px(5.0));
    }

    #[test]
    fn an_isolated_mean_leaves_only_after_its_dot_clears_the_plot() {
        // At half a pixel per second, a dot still crosses the edge two
        // seconds after its centre leaves.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [None; 900];
        values[..10].fill(Some(50.0));
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(450.0);
        painted_paths(&live_panel(1000, &values), LIVE_INSPECTION, plot, &held);
        for first in 1001..1012 {
            painted_paths(
                &live_panel(first, &[None; 900]),
                LIVE_INSPECTION,
                plot,
                &held,
            );
        }
        let blank = live_panel(1012, &[None; 900]);

        let after = painted_paths(&blank, LIVE_INSPECTION, plot, &held);

        assert_eq!(after.dot.unwrap().x, px(-1.0));
    }

    #[test]
    fn the_last_segment_before_a_gap_slides_out_intact() {
        // Leave just one whole mean after the tick and compare the stroke and fill.
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(450.0);
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let before = held_paths(1000, 1019, plot, &held);

        let after = held_paths(1001, 1019, plot, &held);

        assert_same_shapes(&after, &before.moved(point(px(-0.5), px(0.0))));
    }

    #[test]
    fn a_completed_mean_slides_out_with_its_stroke_and_fill() {
        // A ten-second mean still stands nine seconds inside the plot after one tick.
        // Compare both paths halfway through that tick with the previous frame translated.
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(360.0);
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let before = held_paths(1000, 1899, plot, &held);

        plot.origin.x = px(0.2);
        let halfway = held_paths(1001, 1899, plot, &held);

        assert_same_shapes(&halfway, &before.moved(point(px(-0.2), px(0.0))));
    }

    #[test]
    fn a_curve_on_a_taller_plot_is_built_again() {
        // Goal: a plot that changed its size draws its curve to the new size. Method: paint a
        // chart on a plot 100 pixels tall and then on one 150 tall through one held set of
        // curves, and count the curves built.
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1001, 1900, plot_at(0.0, 0.0), &held);
        let mut taller = plot_at(0.0, 0.0);
        taller.size.height = px(150.0);

        held_paths(1001, 1900, taller, &held);

        assert_eq!(builds.get(), 2);
    }

    fn curve_area(points: &[RunPoint]) -> Option<Path<Pixels>> {
        let look = CurveLook {
            tint: BLUE,
            ink: BLUE,
            width: 1.8,
            dashed: false,
            layered: false,
            opacity: 0.5,
            shade: Shade::FadingDown,
        };
        curve_paths(look, points, plot_at(0.0, 0.0), Pixels::ZERO)
            .area
            .map(|(area, _)| area)
    }

    #[test]
    fn an_area_below_its_base_fades_between_the_ends_of_what_it_covers() {
        // Goal: the area of a line drawn below its base, as sent traffic is, takes at each end
        // the opacity the plot-wide fade has there, so it grows denser down to its deepest
        // reading. Method: build a curve on a plot 100 pixels tall whose base stands a quarter of
        // the way down and whose readings reach from the base to three quarters of the way down,
        // and compare its fill with a gradient between the plot-wide fade at those two heights.
        let look = CurveLook {
            tint: 0x004f_8cff,
            ink: 0x004f_8cff,
            width: 1.8,
            dashed: false,
            layered: false,
            opacity: 0.5,
            shade: Shade::FadingUp,
        };
        let points: Vec<_> = [25.0, 75.0, 50.0]
            .iter()
            .enumerate()
            .map(|(index, top)| {
                let x = px(30.0 * number(index));
                RunPoint {
                    top: point(x, px(*top)),
                    bottom: point(x, px(25.0)),
                }
            })
            .collect();

        let paths = curve_paths(look, &points, plot_at(0.0, 0.0), Pixels::ZERO);

        let expected = linear_gradient(
            180.0,
            linear_color_stop(alpha(look.tint, 0.125), 0.0),
            linear_color_stop(alpha(look.tint, 0.375), 1.0),
        );
        assert_eq!(area_fill(&paths), expected);
    }

    /// The points of a curve `width` pixels apart, each as the height of its top and of its
    /// base.
    fn area_points(width: f32, heights: &[(f32, f32)]) -> Vec<RunPoint> {
        heights
            .iter()
            .enumerate()
            .map(|(index, (top, bottom))| {
                let x = px(10.0 + width * number(index));
                RunPoint {
                    top: point(x, px(*top)),
                    bottom: point(x, px(*bottom)),
                }
            })
            .collect()
    }

    /// The area between the top and the bottom of the curve through `points` as the general
    /// tessellator fills it by its even-odd rule: out along the top and back along the bottom.
    fn swept_area(points: &[RunPoint]) -> Path<Pixels> {
        let mut builder = PathBuilder::fill();
        builder.move_to(points[0].top);
        for sample in &points[1..] {
            builder.line_to(sample.top);
        }
        for sample in points.iter().rev() {
            builder.line_to(sample.bottom);
        }
        builder.close();
        builder.build().unwrap()
    }

    /// Whether a triangle of `path` covers the place `x` across and `y` down.
    fn covers(path: &Path<Pixels>, x: f32, y: f32) -> bool {
        path.vertices.as_chunks::<3>().0.iter().any(|triangle| {
            let [first, second, third] = triangle.each_ref().map(|corner| corner.xy_position);
            // Most triangles stand wholly to one side of the place, which costs less to see.
            let across = [first.x, second.x, third.x].map(f32::from);
            if across.iter().all(|corner| *corner < x) {
                return false;
            }
            if across.iter().all(|corner| *corner > x) {
                return false;
            }

            let side = |from: Point<Pixels>, to: Point<Pixels>| {
                f32::from(to.x - from.x) * (y - f32::from(from.y))
                    - f32::from(to.y - from.y) * (x - f32::from(from.x))
            };
            let sides = [side(first, second), side(second, third), side(third, first)];
            let inside = |turn: fn(f32) -> bool| sides.iter().all(|side| turn(*side));
            inside(|side| side > 0.0) || inside(|side| side < 0.0)
        })
    }

    /// How many places of a grid half a pixel apart over `expected` it covers, and at how many
    /// places of that grid `area` covers what `expected` leaves or leaves what it covers. The
    /// grid starts 1.877 pixels before `expected`, so none of its places stands on the edge of
    /// a triangle of a curve whose points stand at whole pixels, where a rounding error decides
    /// which side the place is on.
    fn covered_places(area: &Path<Pixels>, expected: &Path<Pixels>) -> (usize, usize) {
        let bounds = expected.bounds;
        let (mut covered, mut differing) = (0, 0);
        let mut y = f32::from(bounds.origin.y) - 1.877;
        while y < f32::from(bounds.origin.y + bounds.size.height) + 2.0 {
            let mut x = f32::from(bounds.origin.x) - 1.877;
            while x < f32::from(bounds.origin.x + bounds.size.width) + 2.0 {
                let expected_covers = covers(expected, x, y);
                covered += usize::from(expected_covers);
                differing += usize::from(covers(area, x, y) != expected_covers);
                x += 0.5;
            }
            y += 0.5;
        }
        (covered, differing)
    }

    /// Asserts that the area of the curve through `points` covers what the general tessellator
    /// fills between the curve's top and its bottom, but for a sliver of at most
    /// `sliver_thousandths` of it: at the same places of a half-pixel grid, over the same square
    /// pixels, which count twice where two triangles cover one place, and within the same
    /// bounds, so its fill fades over the same heights.
    fn assert_covers_what_the_tessellator_fills(points: &[RunPoint], sliver_thousandths: u16) {
        let area = curve_area(points).unwrap();

        let swept = swept_area(points);
        let (covered, differing) = covered_places(&area, &swept);
        assert!(covered > 0);
        assert!(
            differing * 1000 <= covered * usize::from(sliver_thousandths),
            "{differing} {covered}"
        );
        let (pixels, swept_pixels) = (covered_area(&area), covered_area(&swept));
        let sliver_pixels = swept_pixels * f64::from(sliver_thousandths) / 1000.0;
        assert!(
            (pixels - swept_pixels).abs() <= 0.5 + sliver_pixels,
            "{pixels} {swept_pixels}"
        );
        assert_same_bounds(&area, &swept);
    }

    #[test]
    fn an_area_under_straight_stretches_covers_what_the_tessellator_fills() {
        // Goal: the area cut stretch by stretch covers what the general tessellator fills, each
        // place once, and stands where it stands.
        // Method: points two pixels apart at varying heights over a level base, a stretch of
        // them on the base, compared with the tessellator's area.
        let heights = [80.0, 20.0, 50.0, 50.0, 100.0, 100.0, 100.0, 10.0, 60.0];
        let points = area_points(2.0, &heights.map(|top| (top, 100.0)));

        assert_covers_what_the_tessellator_fills(&points, 0);
    }

    #[test]
    fn an_area_whose_top_crosses_its_base_covers_both_sides_of_the_crossing() {
        // Goal: where a line passes through its base between two readings, as a battery's power
        // does between charging and draining, the area covers what lies between the line and the
        // base on each side of the crossing and nothing else, as the tessellator fills it.
        // Method: points two pixels apart whose tops stand above and below a base at 50, some
        // of them on it, compared with the tessellator's area.
        let heights = [20.0, 80.0, 30.0, 50.0, 70.0, 50.0, 90.0, 45.0];
        let points = area_points(2.0, &heights.map(|top| (top, 50.0)));

        assert_covers_what_the_tessellator_fills(&points, 0);
    }

    #[test]
    fn every_triangle_of_an_area_is_filled_whole() {
        // Goal: the renderer fills each triangle of an area to its edges, and cuts none along a
        // curve inside it, as it would a triangle whose corners carry a curve's coordinates.
        // Method: read the coordinates every corner of an area under bends carries, which are
        // the ones the tessellator gives the triangles it fills whole.
        let points = area_points(30.0, &[(80.0, 95.0), (20.0, 60.0), (50.0, 90.0)]);

        let area = curve_area(&points).unwrap();

        let whole = point(0.0, 1.0);
        assert!(
            area.vertices
                .iter()
                .all(|corner| corner.st_position == whole)
        );
    }

    #[test]
    fn a_level_stretch_of_an_area_is_one_piece() {
        // Goal: a stretch wide enough to bend whose top and base both stay level costs two
        // triangles, since no cut would move its edges.
        // Method: count the corners of the area of a level stretch three pixels wide.
        let points = area_points(3.0, &[(50.0, 100.0), (50.0, 100.0)]);

        let area = curve_area(&points).unwrap();

        assert_eq!(area.vertices.len(), 6);
    }

    #[test]
    fn a_curve_that_stands_on_its_base_has_no_area() {
        // Goal: a line at its base, as a counter that stays at zero is, costs no triangle.
        // Method: build the area of a curve level with its base.
        let points = area_points(2.0, &[(100.0, 100.0); 6]);

        assert!(curve_area(&points).is_none());
    }

    #[test]
    fn a_curve_that_leaves_its_base_at_one_reading_has_an_area_beside_that_reading_alone() {
        // Goal: a line that leaves its base for one reading costs the triangles of the two
        // stretches that reach that reading, and its area stands only over them.
        // Method: count the corners of the area of a curve level with its base but for one
        // point, each stretch one piece of two triangles, and compare where the area stands
        // with where the tessellator's does.
        let mut points = area_points(2.0, &[(100.0, 100.0); 6]);
        points[3].top.y = px(60.0);

        let area = curve_area(&points).unwrap();

        assert_eq!(area.vertices.len(), 12);
        assert_same_bounds(&area, &swept_area(&points));
    }

    #[test]
    fn an_area_that_starts_past_a_stretch_on_its_base_fades_over_what_it_covers() {
        // Goal: a stacked line that stands on its base for a stretch, as an App with nothing to
        // add to the Apps below it does, has an area only where it leaves the base, and that
        // area takes at each end the opacity the plot-wide fade has there, however far up the
        // plot the stretch on the base stood.
        // Method: build a curve on a plot 100 pixels tall that stands on its base a quarter of
        // the way down, then three quarters of the way down, and leaves it there to reach
        // halfway down, and compare its fill with a gradient between the plot-wide fade at
        // halfway and at three quarters.
        let look = CurveLook {
            tint: 0x004f_8cff,
            ink: 0x004f_8cff,
            width: 1.1,
            dashed: false,
            layered: true,
            opacity: 1.0,
            shade: Shade::FadingDown,
        };
        let heights = [(25.0, 25.0), (75.0, 75.0), (50.0, 75.0), (50.0, 75.0)];
        let points = area_points(30.0, &heights);

        let paths = curve_paths(look, &points, plot_at(0.0, 0.0), Pixels::ZERO);

        let expected = linear_gradient(
            180.0,
            linear_color_stop(alpha(look.tint, 0.5), 0.0),
            linear_color_stop(alpha(look.tint, 0.25), 1.0),
        );
        assert_eq!(area_fill(&paths), expected);
    }

    #[test]
    fn a_reading_on_a_whole_second_keeps_its_second_as_the_window_slides() {
        // Goal: a reading taken on or just after a whole second, whose f32 position rounds a
        // hair either side of it, stays in its own second in every window.
        // Method: place readings 0 and 10 microseconds into second 4980, as the projection does,
        // in each 900-second window that holds them, directly and through a zoom from an hour,
        // and collect the seconds they fall in.
        let mut seconds = std::collections::BTreeSet::new();
        for fraction in [0.0, 0.000_01] {
            for first in 4081..=4980 {
                let offset = f32::from(u16::try_from(4980 - first).unwrap());
                let window = TimeWindow { first, span: 900 };
                let clock = ReadingClock::of(window, None, TICK_SECONDS);
                seconds.insert(clock.second_of((offset + fraction) / 900.0));

                // The zoom from an hour, in the arithmetic the range zoom uses.
                let hour_position = (offset + 2700.0 + fraction) / 3600.0;
                let zoomed = (hour_position * 3600.0 - 2700.0) / 900.0;
                seconds.insert(clock.second_of(zoomed));
            }
        }

        assert_eq!(seconds, [Some(4980)].into_iter().collect());
    }

    #[test]
    fn an_hourly_reading_keeps_its_hour_in_a_thirty_day_window() {
        // Goal: a reading on a whole hour, as the recording's hour level names each, stays in
        // its own second in the widest window the recording keeps, whose f32 positions are
        // coarser than a second near its end.
        // Method: place a reading on each hour of a 30-day window, as the projection does, and
        // collect the hours whose reading falls in another second.
        let span: u64 = 30 * 86_400;
        let clock = ReadingClock::of(TimeWindow { first: 0, span }, None, TICK_SECONDS);

        let moved: Vec<_> = (0..span)
            .step_by(3600)
            .filter(|second| {
                let position = num_traits::ToPrimitive::to_f32(second).unwrap()
                    / num_traits::ToPrimitive::to_f32(&span).unwrap();
                clock.second_of(position) != Some(*second)
            })
            .collect();

        assert_eq!(moved, Vec::<u64>::new());
    }

    /// The curves a 30-minute window from 1000 draws on the 3600-pixel plot, two pixels a second,
    /// through a reading in each ten seconds before `join` and in each second after it, but none
    /// in the ten seconds from `missed`.
    fn half_hour_curves(join: u64, missed: Option<u64>) -> Vec<Curve> {
        let positions = tick_positions(1800);
        let geometry = spanned_geometry(1000, 1800, Some(join), &positions);
        let values: Vec<_> = (1000..2800_u64)
            .map(|second| {
                let held = second >= join || second % 10 == 0;
                let missing = missed.is_some_and(|from| (from..from + 10).contains(&second));
                (held && !missing).then(|| (varying_reading(second), 0.0))
            })
            .collect();

        run_curves(&values, 0..1800, &geometry)
    }

    /// The seconds each point of `curve` stands at on the 30-minute plot.
    fn half_hour_seconds(curve: &Curve) -> Vec<f32> {
        curve
            .points
            .iter()
            .map(|point| 1000.0 + f32::from(point.top.x) / 2.0)
            .collect()
    }

    #[test]
    fn a_curve_runs_on_from_thinned_readings_into_full_detail_and_never_back_in_time() {
        // Goal: a chart whose older part holds one reading in each ten seconds draws it as one
        // unbroken curve into the readings of each second, each older reading at the end of its
        // ten seconds, and the one whose ten seconds reach past the join at the join.
        // Method: in a 30-minute window from 1000 with the join at 1905, read where the points
        // of the readings of 1890, 1900 and 1905 stand, and check the points run forward.
        let curves = half_hour_curves(1905, None);

        assert_eq!(curves.len(), 1, "{curves:?}");
        let seconds = half_hour_seconds(&curves[0]);
        let at = |second: u64| {
            let index = curves[0]
                .readings
                .iter()
                .position(|reading| reading.second == second);
            index.map(|index| seconds[index])
        };
        assert_eq!(
            [at(1890), at(1900), at(1905)],
            [Some(1900.0), Some(1905.0), Some(1906.0)]
        );
        assert!(
            seconds.windows(2).all(|pair| pair[0] < pair[1]),
            "{seconds:?}"
        );
    }

    #[test]
    fn a_missed_older_reading_breaks_the_curve() {
        // Goal: an older reading the recording lacks breaks the line as a missed tick does.
        // Method: in the 30-minute window from 1000 with the join at 1905, leave out the reading
        // of the ten seconds from 1500, and count the curves.
        assert_eq!(half_hour_curves(1905, Some(1500)).len(), 2);
    }

    #[test]
    fn a_missed_first_full_detail_tick_breaks_the_curve_after_the_last_thinned_reading() {
        // Goal: the last older reading covers only the seconds up to the join, so a tick missed
        // at the join breaks the line as any missed tick does. Method: in a 30-minute window from
        // 1000 with the join at 1905, read one reading in each ten seconds before it and one in
        // each second after it but 1905, and count the curves.
        let positions = tick_positions(1800);
        let geometry = spanned_geometry(1000, 1800, Some(1905), &positions);
        let values: Vec<_> = (1000..2800_u64)
            .map(|second| {
                let held = second > 1905 || second % 10 == 0;
                held.then(|| (varying_reading(second), 0.0))
            })
            .collect();

        let curves = run_curves(&values, 0..1800, &geometry);

        assert_eq!(curves.len(), 2, "{curves:?}");
    }

    #[test]
    fn whole_spans_of_reports_draw_as_their_mean_up_to_the_newest_report() {
        // Goal: a chart of ten-second reports narrow enough to average twenty seconds draws each
        // two reports whose seconds make up a span as one point at their mean, up to the newest
        // report, read this second, which ends a span. Method: read a report of 10, 30, 10, 30
        // and so on every ten seconds into a 600-second window from 1000 on a plot 120 pixels
        // wide, and read the heights of the points.
        let positions: Vec<f32> = (1..=60_u16)
            .map(|report| f32::from(report) * 10.0 / 600.0)
            .collect();
        let mut geometry = live_geometry(1000, 0, &positions);
        geometry.bounds.size.width = px(120.0);
        let window = TimeWindow {
            first: 1000,
            span: 600,
        };
        geometry.clock = Some(ReadingClock::of(window, None, 10));
        let values: Vec<_> = (0..60_u64)
            .map(|report| Some((if report % 2 == 0 { 10.0 } else { 30.0 }, 0.0)))
            .collect();

        let curves = run_curves(&values, 0..60, &geometry);

        assert_eq!(curves.len(), 1, "{curves:?}");
        let heights: Vec<f32> = curves[0]
            .points
            .iter()
            .map(|point| 100.0 - f32::from(point.top.y))
            .collect();
        assert_eq!(heights.len(), 30, "{heights:?}");
        assert!(
            heights.iter().all(|height| (height - 20.0).abs() < 0.01),
            "{heights:?}"
        );
    }

    #[test]
    fn a_chart_scrolled_through_its_readings_stands_each_at_its_own_second() {
        // Goal: a chart whose first reading in view is not its first reading still stands each
        // reading at the second it was taken in.
        // Method: view the readings of a window from 1000 from the 107th, place three readings
        // in seconds 1107 to 1109, and read their points.
        let positions = live_positions();
        let values: Vec<_> = [10.0, 20.0, 30.0]
            .into_iter()
            .map(|reading| Some((reading, 0.0)))
            .collect();

        let points = one_curve(&values, 0..3, &live_geometry(1000, 107, &positions));

        assert_places(
            &points,
            &[
                [432.0, 90.0, 100.0],
                [436.0, 80.0, 100.0],
                [440.0, 70.0, 100.0],
            ],
        );
    }

    #[test]
    fn a_panel_with_no_clock_draws_each_reading_on_its_own() {
        // Goal: a chart that knows no seconds draws its readings as they are.
        // Method: draw three readings of a geometry with no clock.
        let positions = [0.0, 0.5, 1.0];
        let mut geometry = live_geometry(1000, 0, &positions);
        geometry.clock = None;
        let values = [Some((10.0, 0.0)), Some((20.0, 0.0)), Some((30.0, 0.0))];

        let points = one_curve(&values, 0..3, &geometry);

        assert_places(
            &points,
            &[
                [0.0, 90.0, 100.0],
                [1800.0, 80.0, 100.0],
                [3600.0, 70.0, 100.0],
            ],
        );
    }

    #[test]
    fn ten_second_reports_draw_one_unbroken_curve_to_the_newest_report() {
        // Goal: a chart of reports the collector writes every ten ticks, as the Diagnostics
        // charts are, takes their spacing as the seconds each covers, so the curve does not
        // break into dots between them, and each report stands at the second this app read it,
        // the end of its ten seconds, so the newest report read this second is at the right
        // edge. Method: read a report every ten seconds into a 600-second window from 1000 that
        // ends at the newest, and read the curves and where the first and last points stand.
        let positions: Vec<f32> = (1..=60_u16)
            .map(|report| f32::from(report) * 10.0 / 600.0)
            .collect();
        let mut geometry = live_geometry(1000, 0, &positions);
        let window = TimeWindow {
            first: 1000,
            span: 600,
        };
        geometry.clock = Some(ReadingClock::of(window, None, 10));
        let values: Vec<_> = (0..60_u64)
            .map(|report| Some((varying_reading(report), 0.0)))
            .collect();

        let curves = run_curves(&values, 0..60, &geometry);

        assert_eq!(curves.len(), 1, "{curves:?}");
        let xs: Vec<f32> = curves[0]
            .points
            .iter()
            .map(|point| f32::from(point.top.x))
            .collect();
        assert_eq!(xs.len(), 60);
        assert!((xs[0] - 60.0).abs() < 0.01, "{xs:?}");
        assert!((xs[59] - 3600.0).abs() < 0.01, "{xs:?}");
    }

    #[test]
    fn the_value_axis_spans_every_reading_in_view() {
        // Goal: the axis spans each reading, not a span's mean, so it reaches a one-second spike.
        // Method: put one reading of 90 among readings of 10 and read the axis.
        let values: Vec<_> = (0..900)
            .map(|offset| Some(if offset == 500 { 90.0 } else { 10.0 }))
            .collect();

        let (_, maximum) = domain(&live_panel(1000, &values), LIVE_INSPECTION, &[]);

        assert!(maximum >= 90.0, "{maximum}");
    }
}
