//! Draws a chart's readings as lines, each reading its own point while the plot has room for a
//! point every second. Past that, each span of a few seconds that the window shows whole is one
//! point at its readings' mean, and a span the window cuts draws nothing, so the whole line is
//! drawn one way. Why, and the drawings weighed and ruled out, are in `docs/chart-research.md`;
//! read it before changing how a chart draws its readings.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Background, Bounds, IntoElement, Path, PathBuilder, Pixels, Point, Window, canvas, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size,
};

pub use crate::chart_axes::{AxisSide, TimeWindow, axis_column, axis_labels, time_labels};
use crate::data::Panel;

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

impl Inspection {
    #[must_use]
    pub fn select_fraction(&self, fraction: f32) -> usize {
        assert!(self.upper < crate::data::LIVE_SAMPLE_LIMIT);
        assert!(self.lower <= self.upper);
        let count = self.upper - self.lower + 1;
        (self.lower..=self.upper)
            .find(|index| fraction < number(index - self.lower + 1) / number(count))
            .unwrap_or(self.upper)
    }
}

pub fn plot(
    panel: Rc<Panel>,
    inspection: Inspection,
    hidden: Rc<Vec<String>>,
    measured: Rc<Cell<Bounds<Pixels>>>,
) -> impl IntoElement {
    plot_cursor(panel, inspection, hidden, measured, (true, None), None)
}

/// A plot with no cursor, which paints its curves through `held_curves` where it holds them.
pub fn plot_without_cursor(
    panel: Rc<Panel>,
    inspection: Inspection,
    hidden: Rc<Vec<String>>,
    measured: Rc<Cell<Bounds<Pixels>>>,
    time: Option<TimeWindow>,
    held_curves: Option<Rc<HeldCurves>>,
) -> impl IntoElement {
    plot_cursor(
        panel,
        inspection,
        hidden,
        measured,
        (false, time),
        held_curves,
    )
}

fn plot_cursor(
    panel: Rc<Panel>,
    inspection: Inspection,
    hidden: Rc<Vec<String>>,
    measured: Rc<Cell<Bounds<Pixels>>>,
    (show_cursor, time): (bool, Option<TimeWindow>),
    held_curves: Option<Rc<HeldCurves>>,
) -> impl IntoElement {
    canvas(
        move |bounds, _, _| measured.set(bounds),
        move |bounds, (), window, cx| {
            let chart = plot_bounds(bounds);
            crate::render_evidence::chart(&panel, inspection, chart, window);
            if matches!(panel.kind.as_str(), "line" | "self-chart") {
                paint_grid(
                    chart,
                    axis_scale(&panel, inspection, &hidden, "left"),
                    window,
                );
            }
            if let Some(time) = time {
                if panel.kind != "timeline" {
                    let ticks = crate::chart_axes::time_ticks(time, f32::from(chart.size.width));
                    paint_time_grid(chart, &ticks, window);
                }
            }
            clip_plot(chart, window, |window| match panel.kind.as_str() {
                "timeline" => paint_timeline(&panel, chart, inspection, &hidden, (window, cx)),
                "heatmap" => paint_heatmap(&panel, chart, inspection, &hidden, window),
                "core-bars" | "pressure" => paint_bars(&panel, chart, inspection, &hidden, window),
                _ => {
                    let held_curves = held_curves.as_deref();
                    paint_lines(&panel, chart, inspection, &hidden, held_curves, window);
                }
            });
            if !show_cursor {
                return;
            }
            if panel.positions.is_some() {
                if panel.selected_index.is_none() {
                    return;
                }
            }
            let fraction = fraction_in_view(&panel, &inspection, inspection.selected);
            let x = chart.origin.x + chart.size.width * fraction;
            window.paint_quad(fill(
                Bounds::new(point(x, chart.origin.y), size(px(1.0), chart.size.height)),
                alpha(TEXT, 0.5),
            ));
        },
    )
    .w_full()
    .h_full()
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

fn paint_grid(bounds: Bounds<Pixels>, scale: Scale, window: &mut Window) {
    for value in scale.ticks() {
        let y = bounds.bottom() - bounds.size.height * scale.fraction(value);
        let color = if value == 0.0 {
            alpha(TEXT, 0.12)
        } else {
            rgb(GRID)
        };
        window.paint_quad(fill(
            Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(1.0))),
            color,
        ));
    }
}

fn paint_time_grid(bounds: Bounds<Pixels>, ticks: &[(f32, u64)], window: &mut Window) {
    for (fraction, _) in ticks.iter().take(64) {
        window.paint_quad(fill(
            Bounds::new(
                point(
                    bounds.origin.x + bounds.size.width * *fraction,
                    bounds.origin.y,
                ),
                size(px(1.0), bounds.size.height),
            ),
            alpha(GRID, 0.55),
        ));
    }
}

fn paint_lines(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    hidden: &[String],
    held_curves: Option<&HeldCurves>,
    window: &mut Window,
) {
    HeldCurves::hold(held_curves, |mut frame| {
        prepare_lines(
            panel,
            bounds,
            inspection,
            hidden,
            |line, values, geometry| {
                let frame = frame.as_deref_mut();
                paint_line_runs(line, panel, values, geometry, frame, window);
            },
        );
    });
}

pub(crate) fn prepare_lines(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    hidden: &[String],
    mut paint: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>], &Geometry<'_>),
) {
    let left = axis_scale(panel, inspection, hidden, "left");
    let clock = panel_clock(panel);
    let partial_spans = clock.map_or_else(Vec::new, |clock| {
        prepare_lines_partial_spans(panel, inspection, hidden, clock, bounds.size.width)
    });
    stacked_lines(panel, inspection, hidden, |line, values| {
        let scale = match &line.axis {
            Some(axis) => axis_scale(panel, inspection, hidden, axis),
            None => left,
        };
        let geometry = Geometry {
            bounds,
            minimum: scale.minimum,
            maximum: scale.maximum,
            count: values.len(),
            positions: panel.positions.as_deref(),
            segments: panel.segments.as_deref(),
            lower: inspection.lower,
            clock,
            partial_spans: &partial_spans,
        };
        paint(line, values, &geometry);
    });
}

/// The spans of a chart's mean in which some shown stacked line has a reading for only some of
/// the seconds, as where an App starts or stops partway through one, in time order. Every line
/// draws each reading of such a span, since a line's base is the sum of the lines below it at
/// each second and would part from their means.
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
            let second = clock.second_of(positions[index])?;
            // Floors, to the span the reading's first second lies in.
            Some((index, clock.covered(second).start / span_seconds))
        })
        .collect();

    spans
        .chunk_by(|left, right| left.1 == right.1)
        .filter(|span| {
            stack.iter().any(|line| {
                let present = |(index, _): &&(usize, u64)| {
                    line.values.get(*index).copied().flatten().is_some()
                };
                let count = span.iter().filter(present).count();
                0 < count && count < span.len()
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
    panel.window.map(|window| {
        let thinning = panel.detail_first.map(|detail_first| Thinning {
            detail_first,
            seconds: viewer::EARLIER_STRIDE_SECONDS,
        });
        ReadingClock::of(window, thinning, panel.reading_seconds)
    })
}

pub(crate) struct Geometry<'a> {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) minimum: f32,
    pub(crate) maximum: f32,
    pub(crate) count: usize,
    pub(crate) positions: Option<&'a [f32]>,
    pub(crate) segments: Option<&'a [u64]>,
    pub(crate) lower: usize,
    /// When each reading was taken, or `None` for a chart that draws its readings evenly apart.
    pub(crate) clock: Option<ReadingClock>,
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
            lower: self.lower,
        })
    }

    /// Where a curve's point for the reading taken in `second` sits at height `value`.
    fn clock_point(&self, clock: ReadingClock, second: u64, value: f32) -> gpui::Point<Pixels> {
        point(
            self.bounds.origin.x + self.bounds.size.width * clock.fraction(clock.end(second)),
            self.y(value),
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

fn paint_line_runs(
    line: &crate::data::Line,
    panel: &Panel,
    values: &[Option<(f32, f32)>],
    geometry: &Geometry<'_>,
    mut frame: Option<&mut CurveFrame<'_>>,
    window: &mut Window,
) {
    paint_line_runs_curves(values, geometry, |curve| {
        #[cfg(test)]
        newest_drawn::remember(panel, line, &curve.points, geometry);
        paint_curve(line, panel, curve, geometry, frame.as_deref_mut(), window);
    });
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
    readings: Vec<CurveReading>,
    points: Vec<RunPoint>,
}

/// The unbroken curves through one run of readings. A chart with a clock leaves out the readings
/// of a span the window cuts, breaks the curve where the next reading starts past the stretch the
/// last one covers, after a missed tick, draws the readings of each span `mean_span_seconds`
/// picks as one point at their mean, as `span_means` finds them, and stands each point at the end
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
            readings: Vec::new(),
            points,
        }];
    };

    let span_seconds = clock.clock.span_seconds(geometry.bounds.size.width);
    let mut readings = curve_readings(values, run, clock);
    readings.retain(|reading| clock.clock.shown(reading.second, span_seconds));
    readings
        .chunk_by(|left, right| clock.clock.joins(left.second, right.second))
        .map(|readings| {
            let readings = span_means(readings, clock.clock, span_seconds, geometry.partial_spans);
            Curve {
                points: readings
                    .iter()
                    .map(|reading| RunPoint {
                        top: geometry.clock_point(clock.clock, reading.second, reading.top),
                        bottom: geometry.clock_point(clock.clock, reading.second, reading.bottom),
                    })
                    .collect(),
                readings,
            }
        })
        .collect()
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
    assert!(MEAN_SPAN_SECONDS_MAX.is_multiple_of(viewer::EARLIER_STRIDE_SECONDS));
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

/// `seconds` within a span, as a float.
fn span_seconds_f64(seconds: u64) -> f64 {
    match u32::try_from(seconds) {
        Ok(seconds) => f64::from(seconds),
        Err(error) => panic!("a span lasts at most a day: {error}"),
    }
}

/// The points of one unbroken curve, `readings` in time order: the curve's readings in each span
/// of `span_seconds` as one reading at their mean, standing where the last of them does, and
/// every other reading as it is. A curve beside a missed tick holds only part of a span, and its
/// mean is of that part, so no mean reaches across the break. A reading that covers more than one
/// span, and every reading of a span in `partial_spans`, draws as it is, so a stacked line meets
/// the line below it.
fn span_means(
    readings: &[CurveReading],
    clock: ReadingClock,
    span_seconds: u64,
    partial_spans: &[u64],
) -> Vec<CurveReading> {
    let mut points = Vec::with_capacity(readings.len());
    for span in readings.chunk_by(|left, right| {
        let span = clock.span_index(left.second, span_seconds);
        span.is_some() && span == clock.span_index(right.second, span_seconds)
    }) {
        let index = clock.span_index(span[0].second, span_seconds);
        if index.is_some_and(|index| partial_spans.binary_search(&index).is_err()) {
            points.push(span_mean(span, clock));
        } else {
            points.extend_from_slice(span);
        }
    }
    assert!(points.len() <= readings.len());
    points
}

/// The mean of a span's `readings`, at their top and at their base, each counted for the seconds
/// it covers, standing where the last of them does.
fn span_mean(readings: &[CurveReading], clock: ReadingClock) -> CurveReading {
    let Some(last) = readings.last() else {
        panic!("a span groups at least one reading");
    };

    let mut seconds = 0.0;
    let mut top = 0.0;
    let mut bottom = 0.0;
    for reading in readings {
        let covered = clock.covered(reading.second);
        let weight = span_seconds_f64(covered.end - covered.start);
        seconds += weight;
        top += weight * f64::from(reading.top);
        bottom += weight * f64::from(reading.bottom);
    }
    assert!(seconds > 0.0);

    CurveReading {
        second: last.second,
        top: span_mean_f32(top / seconds),
        bottom: span_mean_f32(bottom / seconds),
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
    let tint = color(&line.color);
    if curve.points.is_empty() {
        return;
    }

    if curve.points.len() == 1 {
        let position = curve.points[0].top;
        window.paint_quad(fill(
            Bounds::new(position - point(px(1.5), px(1.5)), size(px(3.0), px(3.0))),
            rgb(tint),
        ));
        return;
    }

    let paths = held_curve_paths(line, panel, curve, geometry, frame);
    if let Some((area, fill)) = paths.area {
        window.paint_path(area, fill);
    }
    if let Some(stroke) = paths.stroke {
        window.paint_path(stroke, rgb(tint));
    }
}

/// The paths of `curve`, which has at least two points: those `frame` holds for the curve
/// painted in its order last, moved to where `curve` stands, where that curve had the shape
/// `curve` has, and newly built ones otherwise.
fn held_curve_paths(
    line: &crate::data::Line,
    panel: &Panel,
    curve: Curve,
    geometry: &Geometry<'_>,
    frame: Option<&mut CurveFrame<'_>>,
) -> CurvePaths {
    assert!(curve.points.len() > 1);
    let look = CurveLook::of(line, panel);
    let Curve { readings, points } = curve;
    let Some(frame) = frame else {
        return curve_paths(look, &points, geometry.bounds);
    };
    // The points of a chart with no clock stand at no second, so no move finds them again.
    let Some(clock) = geometry.clock() else {
        return curve_paths(look, &points, geometry.bounds);
    };
    assert_eq!(readings.len(), points.len());

    let window = clock.clock.window;
    let shape = CurveShape {
        readings,
        look,
        scale: [geometry.minimum, geometry.maximum],
        size: geometry.bounds.size,
        span: window.span,
    };
    let place = CurvePlace {
        first: window.first,
        origin: geometry.bounds.origin,
    };
    frame.paths(shape, place, || curve_paths(look, &points, geometry.bounds))
}

/// How a line's curve is drawn, whatever its points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CurveLook {
    tint: u32,
    dashed: bool,
    stacked: bool,
    /// The opacity of the area beneath the curve at the plot's top.
    opacity: f32,
    negative: bool,
}

impl CurveLook {
    fn of(line: &crate::data::Line, panel: &Panel) -> Self {
        let stacked = stacked(panel, line);
        let default_opacity = if stacked { 0.45 } else { 0.12 };
        Self {
            tint: color(&line.color),
            dashed: line.dashed == Some(true),
            stacked,
            opacity: line.fill.or(panel.fill).unwrap_or(default_opacity),
            negative: line.negative == Some(true),
        }
    }
}

/// The tessellated stroke of the curve through `points`, which are at least two, on `plot` and,
/// for a curve that is neither dashed nor clear, the area beneath it with its fill.
fn curve_paths(look: CurveLook, points: &[RunPoint], plot: Bounds<Pixels>) -> CurvePaths {
    let width = if look.stacked { px(1.0) } else { px(2.0) };
    let mut stroke = PathBuilder::stroke(width);
    if look.dashed {
        stroke = stroke.dash_array(&[px(6.0), px(4.0)]);
    }
    let top: Vec<_> = points.iter().map(|sample| sample.top).collect();
    smooth(&mut stroke, &top);

    let mut area = None;
    if !look.dashed {
        if look.opacity > 0.0 {
            area = curve_area(points).map(|area| {
                let fill = curve_fill(look, plot, area.bounds);
                (area, fill)
            });
        }
    }

    CurvePaths {
        stroke: built_path(stroke),
        area,
    }
}

/// How far, in pixels, a straight piece of an area's edge may lie from the bend it stands for:
/// as far as the tessellator lets the stroke of the same bend lie from it.
const AREA_TOLERANCE_PIXELS: f32 = gpui::StrokeOptions::DEFAULT_TOLERANCE;
/// The most pieces one stretch of an area is cut into, which hold a bend of any width within
/// `AREA_TOLERANCE_PIXELS` while it is no taller than 273 pixels.
const AREA_PIECE_COUNT_MAX: u16 = 64;

/// The corners of one triangle of an area.
type AreaTriangle = (Point<Pixels>, Point<Pixels>, Point<Pixels>);

/// The area between the top and the bottom of the curve through `points`, which are at least
/// two, as triangles, or `None` where the curve stands on its base throughout. A top and a
/// bottom point share their place across the plot, and so do the bends between two of them, so
/// each stretch is cut straight down into pieces of two triangles, where a general tessellator
/// sorts and sweeps every edge to cover the same. The area starts at its first piece that has a
/// height, so its bounds, which its fill fades over, hold only what it covers.
fn curve_area(points: &[RunPoint]) -> Option<Path<Pixels>> {
    assert!(points.len() > 1);
    // A triangle whose corners all say this is filled whole, as the tessellator's are.
    let whole = (point(0.0, 1.0), point(0.0, 1.0), point(0.0, 1.0));
    let mut area: Option<Path<Pixels>> = None;
    let mut left = points[0];
    for right in curve_area_cuts(points) {
        if let Some([first, second]) = curve_area_piece(left, right) {
            let area = area.get_or_insert_with(|| {
                let mut area = Path::new(left.top);
                // Two triangles a stretch, which is all of them where no stretch bends.
                area.vertices.reserve(6 * (points.len() - 1));
                area
            });
            area.push_triangle(first, whole);
            area.push_triangle(second, whole);
        }
        left = right;
    }

    area
}

/// Where the area of the curve through `points` is cut past its first point, in their order:
/// between two points wherever a piece of their stretch ends, and at the second of them.
fn curve_area_cuts(points: &[RunPoint]) -> impl Iterator<Item = RunPoint> + '_ {
    points.windows(2).flat_map(|pair| {
        let (source, target) = (pair[0], pair[1]);
        let piece_count = curve_area_piece_count(source, target);
        (1..piece_count)
            .map(move |piece_index| f32::from(piece_index) / f32::from(piece_count))
            .map(move |share| curve_area_cut(source, target, share))
            .chain(std::iter::once(target))
    })
}

/// How many pieces the stretch from `source` to `target` is cut into: one where it runs
/// straight, and otherwise as many as keep each piece's edges within `AREA_TOLERANCE_PIXELS` of
/// the taller of its two bends.
fn curve_area_piece_count(source: RunPoint, target: RunPoint) -> u16 {
    if stretch_runs_straight(source.top, target.top) {
        return 1;
    }

    let half_width = f32::from(target.top.x - source.top.x) / 2.0;
    let top_height = f32::from(target.top.y - source.top.y).abs();
    let bottom_height = f32::from(target.bottom.y - source.bottom.y).abs();
    let height = top_height.max(bottom_height);
    // A piece of a cubic cut at even steps lies within three quarters of the second difference
    // of the cubic's control points, over the square of the piece count. For a bend that
    // difference is half its width across and its whole height down. What lies across moves a
    // piece off its bend only as far as the piece leans, and no piece leans more than the bend
    // does halfway, twice its height over its width, so twice the height bounds the difference
    // too, and a bend with little height takes few pieces however wide it is.
    let second_difference = half_width.hypot(height).min(2.0 * height);
    let piece_count = (0.75 * second_difference / AREA_TOLERANCE_PIXELS)
        .sqrt()
        .ceil();
    // A count that no `u16` holds, or that is no number, takes the most pieces.
    num_traits::ToPrimitive::to_u16(&piece_count).map_or(AREA_PIECE_COUNT_MAX, |piece_count| {
        piece_count.clamp(1, AREA_PIECE_COUNT_MAX)
    })
}

/// Where the stretch from `source` to `target` is cut at `share` of its bends' way, which is
/// one place across the plot for its top and its bottom.
fn curve_area_cut(source: RunPoint, target: RunPoint, share: f32) -> RunPoint {
    assert!(share > 0.0);
    assert!(share < 1.0);
    // A bend leaves its source level and reaches its target level through control points
    // halfway across, as `smooth_stretches` places them, so it runs across by this cubic of
    // the share and down by the next.
    let across = share * (1.5 - 1.5 * share + share * share);
    let down = share * share * (3.0 - 2.0 * share);
    let x = source.top.x + (target.top.x - source.top.x) * across;

    RunPoint {
        top: point(x, source.top.y + (target.top.y - source.top.y) * down),
        bottom: point(
            x,
            source.bottom.y + (target.bottom.y - source.bottom.y) * down,
        ),
    }
}

/// The two triangles that cover the area between the cuts `left` and `right`, or `None` where
/// it has no height at either. The triangles meet where the top crosses the bottom between the
/// cuts, so neither covers what lies outside the area or what the other covers, which would
/// show twice as dense.
fn curve_area_piece(left: RunPoint, right: RunPoint) -> Option<[AreaTriangle; 2]> {
    assert_eq!(left.top.x, left.bottom.x);
    assert_eq!(right.top.x, right.bottom.x);
    let left_height = f32::from(left.bottom.y - left.top.y);
    let right_height = f32::from(right.bottom.y - right.top.y);
    if left_height == 0.0 {
        if right_height == 0.0 {
            return None;
        }
    }

    if left_height * right_height < 0.0 {
        let share = left_height / (left_height - right_height);
        let crossing = point(
            left.top.x + (right.top.x - left.top.x) * share,
            left.top.y + (right.top.y - left.top.y) * share,
        );
        Some([
            (left.top, left.bottom, crossing),
            (right.top, right.bottom, crossing),
        ])
    } else {
        Some([
            (left.top, left.bottom, right.top),
            (left.bottom, right.bottom, right.top),
        ])
    }
}

/// The prototype fades every area from its full opacity at the plot's top to nothing at the
/// plot's bottom, however tall the area is. A gradient spans the bounds of the path it fills,
/// `area` here, so each end takes the opacity the plot-wide fade has at that height.
fn curve_fill(look: CurveLook, plot: Bounds<Pixels>, area: Bounds<Pixels>) -> Background {
    let fade = |y: Pixels| {
        let depth = ((y - plot.origin.y) / plot.size.height).clamp(0.0, 1.0);
        let level = if look.negative { depth } else { 1.0 - depth };
        alpha(look.tint, look.opacity * level)
    };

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

impl HeldCurves {
    pub fn new(builds: Rc<Cell<u64>>) -> Self {
        Self {
            curves: RefCell::new(Vec::new()),
            builds,
        }
    }

    /// Runs `paint` with the curves `held` holds from the last paint, and holds the curves it
    /// paints for the next. Where nothing holds a plot's curves, `paint` builds each.
    fn hold(held: Option<&Self>, paint: impl FnOnce(Option<&mut CurveFrame<'_>>)) {
        let Some(held) = held else {
            paint(None);
            return;
        };

        let last = held.curves.take();
        let mut frame = CurveFrame {
            next: Vec::with_capacity(last.len()),
            last: last.into_iter(),
            builds: &held.builds,
        };
        paint(Some(&mut frame));
        assert!(frame.next.len() <= HELD_CURVES_MAX);
        *held.curves.borrow_mut() = frame.next;
    }
}

/// One paint of a plot's curves, which meets them in the order the last paint did.
struct CurveFrame<'a> {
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
    readings: Vec<CurveReading>,
    look: CurveLook,
    scale: [f32; 2],
    size: gpui::Size<Pixels>,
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
/// for each `viewer::EARLIER_STRIDE_SECONDS`.
pub(crate) const TICK_SECONDS: u64 = 1;
/// How far before the start of its second a reading's position may fall and still count in that
/// second, in a short window. A position is an f32 fraction of the window, whose rounding can put
/// a reading taken on a whole second, as the self-monitoring reports are, a few microseconds
/// before it, in some windows and not others, so it would hop between seconds as the window
/// slides. A longer window adds a step of the fraction, `f32::EPSILON` of its span: a third of a
/// second over 30 days, whose readings the recording names by whole seconds.
const SECOND_TOLERANCE: f64 = 0.001;
const _: () = assert!(TICK_SECONDS < viewer::EARLIER_STRIDE_SECONDS);

/// When a chart's readings were taken. Each reading stands at the end of the stretch of the clock
/// it covers, since only then is it whole, and keeps its second as the window slides. A span's
/// mean stands where its last reading does, appears once the window holds the span's last second,
/// and leaves once the window's first second passes the span's first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ReadingClock {
    window: TimeWindow,
    spacing: Spacing,
    thinning: Option<Thinning>,
}

/// Where a chart's readings are thinned: each reading before `detail_first`, the first second of
/// full-detail readings, stands for `seconds`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Thinning {
    pub(crate) detail_first: u64,
    pub(crate) seconds: u64,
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
        let Some(offset) = second.checked_sub(self.window.first) else {
            panic!("a point's second lies after its window's first");
        };
        window_fraction(offset, self.window.span)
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

    /// Whether the reading taken in `second` has a point on a chart averaging spans of
    /// `span_seconds`: one that stands for itself does, and one in a span does where the window
    /// holds that span whole. A span the window cuts, at its first second or at its newest, would
    /// draw the mean of only the part the window holds, which is not the span's mean and which
    /// changes as a following window slides, so its readings wait for the span to end or leave
    /// with its first second.
    fn shown(&self, second: u64, span_seconds: u64) -> bool {
        let Some(index) = self.span_index(second, span_seconds) else {
            return true;
        };

        let span_start = index * span_seconds;
        let window_end = self.window.first + self.window.span;
        self.window.first <= span_start && span_start + span_seconds <= window_end
    }

    /// Whether a curve runs on from the reading taken in `left` to the next, taken in `right`:
    /// the seconds the next covers start where those `left` covers end or before, so no tick
    /// between them was missed.
    fn joins(&self, left: u64, right: u64) -> bool {
        assert!(left <= right);
        self.covered(right).start <= self.covered(left).end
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
    /// The index in `positions` of the first reading in view.
    lower: usize,
}

/// One point of a curve, at its top and at its base: a line's reading taken in `second`, or the
/// mean of a span's readings, standing where the last of them, taken in `second`, does.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CurveReading {
    second: u64,
    top: f32,
    bottom: f32,
}

/// The readings of one segment's run, `run`, in time order, each with the second it was taken
/// in. A reading taken before the clock's zero has no point, and neither has one whose time
/// ends before the window, which a view keeps when no reading lies inside it.
fn curve_readings(
    values: &[Option<(f32, f32)>],
    run: std::ops::Range<usize>,
    clock: ClockedReadings<'_>,
) -> Vec<CurveReading> {
    run.filter_map(|index| {
        let (top, bottom) = values[index]?;
        let second = clock
            .clock
            .second_of(clock.positions[clock.lower + index])?;
        if clock.clock.end(second) < clock.clock.window.first {
            return None;
        }

        Some(CurveReading {
            second,
            top,
            bottom,
        })
    })
    .collect()
}

/// Where a reading or a curve's point sits on the plot: the top of its line and the bottom of
/// its area.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RunPoint {
    top: gpui::Point<Pixels>,
    bottom: gpui::Point<Pixels>,
}

/// Draws a curve through `points` in the order given, one stretch to each point from the one
/// before.
fn smooth(builder: &mut PathBuilder, points: &[gpui::Point<Pixels>]) {
    let Some(first) = points.first() else {
        return;
    };

    builder.move_to(*first);
    for stretch in smooth_stretches(points) {
        match stretch {
            Stretch::Straight(to) => builder.line_to(to),
            Stretch::Bend([to, leaving, reaching]) => {
                builder.cubic_bezier_to(to, leaving, reaching);
            }
        }
    }
}

/// One stretch of a curve, as the point it reaches and, for a bend, its two control points.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stretch {
    Straight(gpui::Point<Pixels>),
    Bend([gpui::Point<Pixels>; 3]),
}

/// A straight stretch this narrow lies under a third of a pixel from the bend it stands for,
/// and costs the tessellator a fifth of the bend's triangles.
const STRAIGHT_STRETCH_WIDTH_MAX: Pixels = px(2.0);

/// The stretches of a curve through `points` in the order given, as GNOME System Monitor and
/// Smoothie Charts draw a live curve: a stretch leaves one point level and reaches the next
/// level, bending halfway between them, or runs straight where it is too narrow for the bend to
/// show. It depends on its two ends alone, so a point arriving or leaving reshapes no stretch
/// already drawn, and it never passes above or below its ends. An area cuts the bends of its top
/// and of its bottom where `curve_area_cut` finds them from the control points chosen here.
fn smooth_stretches(points: &[gpui::Point<Pixels>]) -> impl Iterator<Item = Stretch> + '_ {
    points.windows(2).map(|pair| {
        let (source, target) = (pair[0], pair[1]);
        if stretch_runs_straight(source, target) {
            Stretch::Straight(target)
        } else {
            let halfway = source.x + (target.x - source.x) / 2.0;
            Stretch::Bend([target, point(halfway, source.y), point(halfway, target.y)])
        }
    })
}

/// Whether the stretch between `source` and `target` is too narrow for its bend to show.
fn stretch_runs_straight(source: gpui::Point<Pixels>, target: gpui::Point<Pixels>) -> bool {
    (target.x - source.x).abs() <= STRAIGHT_STRETCH_WIDTH_MAX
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
    pub fn ticks(self) -> impl Iterator<Item = f32> {
        (0..=12_u8)
            .map(move |index| self.minimum + f32::from(index) * self.step)
            .take_while(move |value| *value <= self.maximum + self.step * 0.0001)
    }

    #[must_use]
    pub fn fraction(self, value: f32) -> f32 {
        (value - self.minimum) / (self.maximum - self.minimum)
    }
}

/// The left axis range, which the tests read without building a whole scale.
#[cfg(test)]
#[must_use]
pub fn domain(panel: &Panel, inspection: Inspection, hidden: &[String]) -> (f32, f32) {
    let scale = axis_scale(panel, inspection, hidden, "left");
    (scale.minimum, scale.maximum)
}

#[must_use]
pub fn axis_domain(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    axis: &str,
) -> (f32, f32) {
    let scale = axis_scale(panel, inspection, hidden, axis);
    (scale.minimum, scale.maximum)
}

#[must_use]
pub fn axis_scale(panel: &Panel, inspection: Inspection, hidden: &[String], axis: &str) -> Scale {
    followed_scale(panel, inspection, hidden, axis)
        .unwrap_or_else(|| own_scale(panel, inspection, hidden, axis))
}

/// The scale of an axis whose line restates another line in another unit: the leading line's
/// range times the ratio between the two, so both axes mark the same heights. It is the
/// ratio at the newest second in view that both lines read.
fn followed_scale(
    panel: &Panel,
    inspection: Inspection,
    hidden: &[String],
    axis: &str,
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
    );
    let minimum = leading.minimum * ratio;
    let maximum = leading.maximum * ratio;
    Some(Scale {
        minimum,
        maximum,
        step: decimal_step(maximum - minimum),
    })
}

fn own_scale(panel: &Panel, inspection: Inspection, hidden: &[String], axis: &str) -> Scale {
    let (low, high) = axis_extent(panel, inspection, hidden, axis);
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

/// Where the reading at `index` sits across the plot, from 0 at its left to 1 at its right.
fn fraction_in_view(panel: &Panel, inspection: &Inspection, index: usize) -> f32 {
    panel.positions.as_deref().map_or_else(
        || number(index - inspection.lower) / number((inspection.upper - inspection.lower).max(1)),
        |positions| positions[index],
    )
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

    match value {
        0.0 => GREEN,
        1.0 => ORANGE,
        2.0 | 3.0 => RED,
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
#[path = "charts_drawn_curves.rs"]
pub(crate) mod drawn_curves;

#[cfg(test)]
mod live_tests {
    use super::*;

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
    fn shared_chart_domain_keeps_sent_traffic_negative_and_power_unstacked() {
        // Goal: chart rendering interprets projection metadata without summing independent power.
        // Method: calculate domains from one actual projection with directional and power data,
        // read at 1020.
        let selection = serde_json::json!({"second": 1020, "context_last_second": 1020,
            "selected": null, "trends": [{
            "run": "00000000000000010000000000000002",
            "boot": "00000000000000030000000000000004", "publication": 1, "segment": 1,
            "wall_ns": 1_000_000_000_000_u64, "network_rx_bps": 2_000_000,
            "network_tx_bps": 1_000_000, "power_watts": 8.0, "gpu_watts": 2.0}]});
        let inspection = Inspection {
            lower: 0,
            selected: 0,
            upper: 0,
        };

        let network = crate::live_projection::panels(
            "network",
            &crate::live_store_fixtures::selection_of_json(&selection),
            None,
        )
        .unwrap();
        let (minimum, maximum) = domain(&network[0], inspection, &[]);
        assert!((minimum + 2.0).abs() < f32::EPSILON);
        assert!((maximum - 3.0).abs() < f32::EPSILON);
        let energy = crate::live_projection::panels(
            "energy",
            &crate::live_store_fixtures::selection_of_json(&selection),
            None,
        )
        .unwrap();
        let (minimum, maximum) = domain(&energy[0], inspection, &[]);
        assert!(minimum.abs() < f32::EPSILON);
        assert!((maximum - 10.0).abs() < f32::EPSILON);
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
            segments: None,
            lower,
            clock: Some(ReadingClock::of(
                TimeWindow { first, span: 900 },
                None,
                TICK_SECONDS,
            )),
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
        let thinning = detail_first.map(|detail_first| Thinning {
            detail_first,
            seconds: viewer::EARLIER_STRIDE_SECONDS,
        });
        geometry.clock = Some(ReadingClock::of(window, thinning, TICK_SECONDS));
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

        let mut paths = Vec::new();
        HeldCurves::hold(Some(held), |mut frame| {
            prepare_lines(&panel, plot, inspection, &[], |line, values, geometry| {
                for curve in run_curves(values, 0..values.len(), geometry) {
                    let frame = frame.as_deref_mut();
                    paths.push(held_curve_paths(line, &panel, curve, geometry, frame));
                }
            });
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
    fn a_curve_whose_oldest_span_the_window_slid_past_is_built_again() {
        // Goal: a window that slides past the start of a span leaves that span's mean out, so
        // the curve is built again even though no reading arrived. Method: paint the readings
        // of 1002 to 1899 on a plot 360 pixels wide, ten seconds a point, in the window from 1000,
        // which holds the span from 1000 whole, and then from 1001 through one held set of
        // curves, and compare the second paint with a new build.
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(360.0);
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1000, 1899, plot, &held);

        let painted = held_paths(1001, 1899, plot, &held);

        assert_eq!(builds.get(), 2);
        assert_same_shapes(&painted, &built_paths(1001, 1899, plot));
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

    #[test]
    fn a_stretch_of_curve_bends_halfway_between_its_ends_at_their_heights() {
        // Goal: as GNOME System Monitor and Smoothie Charts draw a live curve, each stretch
        // leaves one point level and reaches the next level, bending halfway between them, and
        // drawn backwards, as an area's bottom edge is, it traces the same curve.
        // Method: read the stretches through (10, 80), (40, 20) and (70, 50), each as the point
        // it reaches and its two control points, and those of the same points backwards.
        let at = |x: f32, y: f32| point(px(x), px(y));
        let forward = [at(10.0, 80.0), at(40.0, 20.0), at(70.0, 50.0)];
        let mut backward = forward;
        backward.reverse();

        let drawn: Vec<_> = smooth_stretches(&forward).collect();
        let reversed: Vec<_> = smooth_stretches(&backward).collect();

        assert_eq!(
            drawn,
            vec![
                Stretch::Bend([at(40.0, 20.0), at(25.0, 80.0), at(25.0, 20.0)]),
                Stretch::Bend([at(70.0, 50.0), at(55.0, 20.0), at(55.0, 50.0)]),
            ]
        );
        assert_eq!(
            reversed,
            vec![
                Stretch::Bend([at(40.0, 20.0), at(55.0, 50.0), at(55.0, 20.0)]),
                Stretch::Bend([at(10.0, 80.0), at(25.0, 20.0), at(25.0, 80.0)]),
            ]
        );
    }

    #[test]
    fn a_stretch_of_curve_two_pixels_wide_or_narrower_runs_straight() {
        // Goal: where a chart's points sit two pixels apart or closer, the halfway bend lies
        // under a third of a pixel from a straight line, so the stretch is drawn straight, which
        // costs the tessellator a fifth of the triangles, and a wider stretch still bends.
        // Method: read the stretches through points one, two and two and a half pixels apart,
        // forwards and backwards.
        let at = |x: f32, y: f32| point(px(x), px(y));
        let forward = [
            at(10.0, 80.0),
            at(11.0, 20.0),
            at(13.0, 50.0),
            at(15.5, 30.0),
        ];
        let mut backward = forward;
        backward.reverse();

        let drawn: Vec<_> = smooth_stretches(&forward).collect();
        let reversed: Vec<_> = smooth_stretches(&backward).collect();

        assert_eq!(
            drawn,
            vec![
                Stretch::Straight(at(11.0, 20.0)),
                Stretch::Straight(at(13.0, 50.0)),
                Stretch::Bend([at(15.5, 30.0), at(14.25, 50.0), at(14.25, 30.0)]),
            ]
        );
        assert_eq!(
            reversed,
            vec![
                Stretch::Bend([at(13.0, 50.0), at(14.25, 30.0), at(14.25, 50.0)]),
                Stretch::Straight(at(11.0, 20.0)),
                Stretch::Straight(at(10.0, 80.0)),
            ]
        );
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
            dashed: false,
            stacked: false,
            opacity: 0.5,
            negative: true,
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

        let paths = curve_paths(look, &points, plot_at(0.0, 0.0));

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
        let top: Vec<_> = points.iter().map(|sample| sample.top).collect();
        let bottom: Vec<_> = points.iter().rev().map(|sample| sample.bottom).collect();
        let mut builder = PathBuilder::fill();
        smooth(&mut builder, &top);
        builder.line_to(bottom[0]);
        for stretch in smooth_stretches(&bottom) {
            match stretch {
                Stretch::Straight(to) => builder.line_to(to),
                Stretch::Bend([to, leaving, reaching]) => {
                    builder.cubic_bezier_to(to, leaving, reaching);
                }
            }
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
    fn an_area_under_bends_covers_what_the_tessellator_fills_but_for_its_edge() {
        // Goal: an area whose top and bottom both bend, as a stacked line's do, covers what the
        // tessellator fills. The two cut each bend into straight pieces at other places, so they
        // differ in a sliver along the bends and nowhere else.
        // Method: points 30 pixels apart whose tops and bases vary, compared with the
        // tessellator's area, allowing a sliver of a two-hundredth of it.
        let heights = [
            (80.0, 95.0),
            (20.0, 60.0),
            (50.0, 90.0),
            (5.0, 40.0),
            (70.0, 70.0),
        ];
        let points = area_points(30.0, &heights);

        assert_covers_what_the_tessellator_fills(&points, 5);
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

    /// How far `place` lies from the straight line between `from` and `to`, in pixels.
    fn distance(place: Point<Pixels>, from: Point<Pixels>, to: Point<Pixels>) -> f32 {
        let along = (f32::from(to.x - from.x), f32::from(to.y - from.y));
        let offset = (f32::from(place.x - from.x), f32::from(place.y - from.y));
        let length_squared = along.0 * along.0 + along.1 * along.1;
        let share = ((offset.0 * along.0 + offset.1 * along.1) / length_squared).clamp(0.0, 1.0);
        (offset.0 - along.0 * share).hypot(offset.1 - along.1 * share)
    }

    /// How far `place` lies from the bend from `source` to `target` that the stroke draws, read
    /// as 4,000 straight pieces of the cubic through the bend's control points.
    fn bend_distance(place: Point<Pixels>, source: Point<Pixels>, target: Point<Pixels>) -> f32 {
        let stretches: Vec<_> = smooth_stretches(&[source, target]).collect();
        let [Stretch::Bend([_, leaving, reaching])] = stretches[..] else {
            panic!("the stretch bends");
        };
        let at = |step: u16| {
            let share = f32::from(step) / 4000.0;
            let rest = 1.0 - share;
            let weights = [
                rest * rest * rest,
                3.0 * rest * rest * share,
                3.0 * rest * share * share,
                share * share * share,
            ];
            let corners = [source, leaving, reaching, target];
            let mix = |coordinate: fn(Point<Pixels>) -> f32| {
                corners
                    .iter()
                    .zip(weights)
                    .map(|(corner, weight)| coordinate(*corner) * weight)
                    .sum::<f32>()
            };
            point(
                px(mix(|corner| f32::from(corner.x))),
                px(mix(|corner| f32::from(corner.y))),
            )
        };

        (0..4000)
            .map(|step| distance(place, at(step), at(step + 1)))
            .fold(f32::INFINITY, f32::min)
    }

    /// The pieces of `area`, the area of a curve whose top stays above its bottom, in order
    /// across the plot: each as the cut it starts at and the cut it ends at, which are the
    /// corners of its two triangles.
    fn area_pieces(area: &Path<Pixels>) -> Vec<(RunPoint, RunPoint)> {
        assert!(area.vertices.len().is_multiple_of(6));
        area.vertices
            .as_chunks::<6>()
            .0
            .iter()
            .map(|piece| {
                let corners = piece.each_ref().map(|corner| corner.xy_position);
                let left = RunPoint {
                    top: corners[0],
                    bottom: corners[1],
                };
                let right = RunPoint {
                    top: corners[2],
                    bottom: corners[4],
                };
                (left, right)
            })
            .collect()
    }

    /// Asserts that the area of the one stretch `points` hold, whose top stays above its bottom,
    /// is cut into `piece_count` pieces that join from its first point to its second, each of
    /// which ends on the bends the stroke draws there, at one place across the plot, and lies
    /// within a tenth of a pixel of each bend halfway along.
    fn assert_follows_its_bends(points: &[RunPoint], piece_count: usize) {
        let [source, target] = points else {
            panic!("the points hold one stretch");
        };
        let area = curve_area(points).unwrap();

        let pieces = area_pieces(&area);
        assert_eq!(pieces.len(), piece_count);
        assert_eq!(pieces[0].0, *source);
        assert_eq!(pieces[piece_count - 1].1, *target);
        for (index, pair) in pieces.windows(2).enumerate() {
            assert_eq!(pair[0].1, pair[1].0, "piece {index}");
        }
        let middle = |from: Point<Pixels>, to: Point<Pixels>| {
            point(
                from.x + (to.x - from.x) * 0.5,
                from.y + (to.y - from.y) * 0.5,
            )
        };
        for (index, (left, right)) in pieces.iter().enumerate() {
            assert_eq!(right.top.x, right.bottom.x, "piece {index}");
            let top = bend_distance(right.top, source.top, target.top);
            assert!(top < 0.001, "piece {index} {top}");
            let bottom = bend_distance(right.bottom, source.bottom, target.bottom);
            assert!(bottom < 0.001, "piece {index} {bottom}");
            let top = middle(left.top, right.top);
            let top = bend_distance(top, source.top, target.top);
            assert!(top <= 0.1, "piece {index} {top}");
            let bottom = middle(left.bottom, right.bottom);
            let bottom = bend_distance(bottom, source.bottom, target.bottom);
            assert!(bottom <= 0.1, "piece {index} {bottom}");
        }
    }

    #[test]
    fn a_bend_of_an_area_is_cut_into_pieces_a_tenth_of_a_pixel_from_it_at_most() {
        // Goal: each straight piece of an area's edge starts and ends on the bend the stroke
        // draws there and lies within a tenth of a pixel of it, which is how closely the
        // tessellator follows the stroke.
        // Method: one stretch 30 pixels wide whose top falls 70 pixels and whose base rises 10.
        // The taller bend, the top, takes the root of 0.75 times the hypotenuse of 15 and 70
        // over a tenth, which is 23.2, so 24 pieces.
        let points = area_points(30.0, &[(15.0, 100.0), (85.0, 90.0)]);

        assert_follows_its_bends(&points, 24);
    }

    #[test]
    fn an_area_whose_base_bends_further_than_its_top_is_cut_for_its_base() {
        // Goal: a stacked line that hardly moves over a line that climbs under it is cut often
        // enough for its base, the taller of its two bends, to stay within a tenth of a pixel.
        // Method: one stretch 30 pixels wide whose top rises 5 pixels and whose base falls 70,
        // which takes the 24 pieces a top falling 70 does, where the top alone would take 9.
        let points = area_points(30.0, &[(20.0, 30.0), (15.0, 100.0)]);

        assert_follows_its_bends(&points, 24);
    }

    #[test]
    fn a_wide_bend_of_an_area_with_little_height_takes_few_pieces() {
        // Goal: a stretch that spans a long gap between two readings and hardly moves costs few
        // triangles, since its pieces lean too little for their width to move them off the
        // bend, and it still lies within a tenth of a pixel of it.
        // Method: one stretch 200 pixels wide whose top falls one pixel over a level base. Twice
        // its height bounds it, so it takes the root of 0.75 times 2 over a tenth, which is
        // 3.9, so 4 pieces, where its width would have it take 28.
        let points = area_points(200.0, &[(50.0, 100.0), (51.0, 100.0)]);

        assert_follows_its_bends(&points, 4);
    }

    #[test]
    fn a_bend_taller_than_the_bound_allows_for_is_cut_into_the_most_pieces() {
        // Goal: the pieces of a stretch stay bounded however tall its bend is.
        // Method: count the corners of the area of a stretch three pixels wide that falls 5,000
        // pixels, six for each of its 64 pieces.
        let points = area_points(3.0, &[(0.0, 0.0), (5000.0, 0.0)]);

        let area = curve_area(&points).unwrap();

        assert_eq!(area.vertices.len(), 6 * 64);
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
            dashed: false,
            stacked: true,
            opacity: 1.0,
            negative: false,
        };
        let heights = [(25.0, 25.0), (75.0, 75.0), (50.0, 75.0), (50.0, 75.0)];
        let points = area_points(30.0, &heights);

        let paths = curve_paths(look, &points, plot_at(0.0, 0.0));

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
