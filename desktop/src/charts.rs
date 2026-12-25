//! Draws a chart's readings as lines, each reading its own point while the plot has room for a
//! point every second. Past that, each span of a few seconds that the window shows whole is one
//! point at its readings' mean, or at the part of them the user has the charts draw. Live plots
//! keep completed spans until they scroll out.
//! Why, and the drawings weighed and ruled out, are in `docs/chart-research.md`;
//! read it before changing how a chart draws its readings.

#[path = "charts_trend.rs"]
pub(crate) mod trend;

#[path = "charts_board.rs"]
pub(crate) mod board;

#[path = "charts_condense.rs"]
pub(crate) mod condense;

#[path = "charts_facts.rs"]
pub(crate) mod facts;

#[path = "charts_cores.rs"]
pub(crate) mod cores;

#[path = "charts_pointed.rs"]
pub(crate) mod pointed;

#[path = "charts_states.rs"]
pub(crate) mod states;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Bounds, IntoElement, Path, Pixels, Point, Window, canvas, fill, point, prelude::*, px, rgb,
    size,
};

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
    measured: Rc<crate::live_plot::Measured>,
    (time, look): (Option<TimeWindow>, crate::live_plot::Look),
    (edge, scale): (Rc<LeftEdge>, Option<Scale>),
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
            measured.lay(bounds);
            let moving = plot_bounds(axis);
            crate::render_evidence::chart(&panel, inspection, chart, window);
            if let Some(scale) = scale.filter(|_| framed) {
                paint_grid(chart, scale, window);
            }
            measured.carry(false);
            if let (Some(turn), Some(scale)) = (&turn, scale) {
                let subject = picture::Subject {
                    panel: &panel,
                    inspection,
                    edge: &edge,
                    scale,
                    grid: &[],
                };
                if turn.paint(chart, &subject, window) {
                    measured.carry(true);
                    return;
                }
            }
            if let Some(time) = time.filter(|_| framed) {
                paint_time_axis(time, (chart, moving), window, cx);
            }
            let clip = plot_clip(&panel, chart, frame);
            clip_plot(clip, window, |window| match (&panel.board.form, scale) {
                (board::BoardForm::States(rows), _) => {
                    states::paint_states(&panel, rows, (chart, inspection), (window, cx));
                }
                (board::BoardForm::Cores(levels), _) => {
                    cores::paint_cores(&panel, levels, chart, window);
                }
                (board::BoardForm::Lines, Some(scale)) => {
                    let held = (&*held_curves, &*edge, scale);
                    paint_lines(&panel, moving, inspection, held, window);
                }
                (board::BoardForm::Lines, None) => unreachable!("a chart of lines has a scale"),
            });
        },
    )
    .w_full()
    .h_full()
}

/// The times beneath `chart` and their lines across it, both carried with `moving`.
fn paint_time_axis(
    time: TimeWindow,
    (chart, moving): (Bounds<Pixels>, Bounds<Pixels>),
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let width = moving.size.width;
    let ticks = crate::chart_axes::time_ticks(time, f32::from(width));
    let origin = point(moving.origin.x, chart.bottom());
    crate::chart_axes::paint_time_labels(&ticks, origin, width, window, cx);
    clip_plot(chart, window, |window| {
        paint_time_grid(moving, &ticks, board::GRID_TIME, window);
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

/// The inspection a plot draws: the readings in view, whatever is selected, so a hover leaves its
/// plot as it was.
#[must_use]
pub fn plot_inspection(inspection: Inspection) -> Inspection {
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

fn paint_grid(bounds: Bounds<Pixels>, scale: Scale, window: &mut Window) {
    let hairline = px(1.0 / window.scale_factor());
    for value in scale.ticks() {
        let y = bounds.bottom() - bounds.size.height * scale.fraction(value);
        let color = if value == 0.0 {
            board::GRID_ZERO
        } else {
            board::GRID
        };
        window.paint_quad(fill(
            Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, hairline)),
            rgb(color),
        ));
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

fn paint_lines(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    (held_curves, edge, scale): (&HeldCurves, &LeftEdge, Scale),
    window: &mut Window,
) {
    let right = window.content_mask().bounds.right();
    held_curves.hold(right, |frame| {
        prepare_lines_on_axes(
            panel,
            bounds,
            inspection,
            scale,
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
    paint: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>], &Geometry<'_>),
) {
    prepare_lines_on_axes(
        panel,
        bounds,
        inspection,
        readings_scale(panel, inspection),
        paint,
    );
}

fn prepare_lines_on_axes(
    panel: &Panel,
    bounds: Bounds<Pixels>,
    inspection: Inspection,
    scale: Scale,
    mut paint: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>], &Geometry<'_>),
) {
    let clock = panel_clock(panel);
    let view = inspection.lower..inspection.upper + 1;
    let condensed = condense::Condensed::of(panel, view, bounds.size.width);
    let counted = condensed
        .as_ref()
        .and_then(condense::Condensed::counted_shared);
    let partial_spans = clock.map_or_else(Vec::new, |clock| {
        let width = bounds.size.width;
        prepare_lines_partial_spans(panel, inspection, (clock, width), counted.as_deref())
    });
    let mut index = 0;
    stacked_lines(panel, inspection, |line, values| {
        let condensed = condensed.as_ref();
        let drawn = condensed.map(|condensed| condensed.drawn(index, values));
        let (values, counted) = match &drawn {
            Some((values, counted)) => (&values[..], Some(&counted[..])),
            None => (values, None),
        };
        index += 1;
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
            counted,
            opens: false,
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
    let counts = |index: &usize| counted.is_none_or(|counted| counted[index - inspection.lower]);
    let spans: Vec<(usize, u64)> = (inspection.lower..=inspection.upper)
        .filter(counts)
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
    mut visit: impl FnMut(&crate::data::Line, &[Option<(f32, f32)>]),
) {
    assert!(inspection.upper < crate::data::LIVE_SAMPLE_LIMIT);
    let mut previous = [0.0; crate::data::LIVE_SAMPLE_LIMIT];
    let mut values = Vec::new();
    for line in &panel.lines {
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
    /// Which of the readings in view a point of the line counts, or `None` where all of them do.
    pub(crate) counted: Option<&'a [bool]>,
    /// Whether the window just opened here, so the line starts with the mean of the readings it
    /// holds of the span its first second cuts.
    pub(crate) opens: bool,
}

impl Geometry<'_> {
    /// Whether a point of the line counts the reading in view `index`.
    fn counts(&self, index: usize) -> bool {
        self.counted.is_none_or(|counted| counted[index])
    }

    /// Whether the line draws nothing for span `index` of `span_seconds`, which the window cuts.
    fn leaves_out(&self, clock: ReadingClock, index: u64, span_seconds: u64) -> bool {
        let opening = self.opens && clock.window_opens_in(index, span_seconds);
        clock.window_cuts(index, span_seconds) && !opening
    }

    /// Whether the line draws each reading of span `index` as it is.
    fn draws_each(&self, index: u64) -> bool {
        self.partial_spans.binary_search(&index).is_ok()
    }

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
    readings: Vec<CurveReading>,
    points: Vec<RunPoint>,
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

impl Curve {
    /// The points the curve is drawn through. It starts where the first of its seconds does, level
    /// with its first point, which stands at the end of the seconds it is of. A curve too narrow to
    /// follow is drawn level at its mean.
    fn drawn(&self, geometry: &Geometry<'_>) -> Vec<RunPoint> {
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return Vec::new();
        };
        let began = geometry.clock.zip(self.readings.first());
        let began = began.map_or(first.top.x, |(clock, reading)| {
            geometry.bounds.left() + geometry.bounds.size.width * clock.fraction(reading.start)
        });

        if last.top.x - began < CURVE_WIDTH_MIN {
            let mean = self.drawn_mean(geometry.clock);
            return vec![mean.at(last.top.x - CURVE_WIDTH_MIN), mean];
        }

        let mut points = Vec::with_capacity(self.points.len() + 1);
        if began < first.top.x {
            points.push(first.at(began));
        }
        points.extend_from_slice(&self.points);
        points
    }

    /// The mean height of the points, each for the seconds it stands for, where the last stands.
    fn drawn_mean(&self, clock: Option<ReadingClock>) -> RunPoint {
        assert!(!self.points.is_empty());
        let (mut shares, mut top, mut bottom) = (0.0, Pixels::ZERO, Pixels::ZERO);
        for (index, point) in self.points.iter().enumerate() {
            let reading = clock.zip(self.readings.get(index));
            let share = reading.map_or(1.0, |(clock, reading)| {
                let seconds = clock.end(reading.second) - reading.start;
                window_fraction(seconds, clock.window.span)
            });
            shares += share;
            top += point.top.y * share;
            bottom += point.bottom.y * share;
        }
        assert!(shares > 0.0);

        let x = self.points[self.points.len() - 1].top.x;
        RunPoint {
            top: point(x, top / shares),
            bottom: point(x, bottom / shares),
        }
    }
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
            Some(span_index) if geometry.leaves_out(clock, span_index, span) => continue,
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
        readings: std::mem::take(readings),
        points,
    });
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
    let CurveLook { ink, .. } = CurveLook::of(line, panel);
    if curve.points.is_empty() {
        return;
    }

    let paths = held_curve_paths(line, panel, curve, geometry, frame);
    if let Some((area, fill)) = paths.area {
        window.paint_path(area, fill);
    }
    if let Some(stroke) = paths.stroke {
        window.paint_path(stroke, rgb(ink));
    }
}

/// Only lines scroll continuously between ticks.
pub(crate) fn slides(panel: &Panel) -> bool {
    panel.board.form == board::BoardForm::Lines
}

/// The paths of `curve`: those `frame` holds for the curve painted in its order last, moved to
/// where `curve` stands, where that curve had the shape `curve` has, and newly built ones
/// otherwise.
fn held_curve_paths(
    line: &crate::data::Line,
    panel: &Panel,
    curve: Curve,
    geometry: &Geometry<'_>,
    frame: Option<&mut CurveFrame<'_>>,
) -> CurvePaths {
    assert!(!curve.points.is_empty());
    let look = CurveLook::of(line, panel);
    let points = curve.drawn(geometry);
    let readings = curve.readings;
    let Some(frame) = frame else {
        return curve_paths(look, &points, geometry.bounds);
    };
    // The points of a chart with no clock stand at no second, so no move finds them again.
    let Some(clock) = geometry.clock() else {
        return curve_paths(look, &points, geometry.bounds);
    };
    assert!(!readings.is_empty());

    let window = clock.clock.window;
    let mut visible = geometry.bounds;
    if !look.layered && points.last().is_some_and(|point| point.top.x > frame.right) {
        visible.size.width = frame.right - visible.left();
    }
    let shape = CurveShape {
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
    frame.paths(shape, place, || curve_paths(look, &points, visible))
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
    /// What its points say of their seconds, so no point of one way joins another's.
    condense: condense::Condense,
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
            condense: panel.board.condense,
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
}

#[path = "charts_trace.rs"]
mod trace;
use trace::curve_paths;

#[path = "charts_picture.rs"]
pub(crate) mod picture;

/// The paths of one curve: its tessellated stroke, and the area beneath it with its fill.
#[derive(Clone)]
struct CurvePaths {
    stroke: Option<Path<Pixels>>,
    area: Option<(Path<Pixels>, gpui::Rgba)>,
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

    /// Whether the window cuts span `index` of `span_seconds`, which then has no mean.
    fn window_cuts(&self, index: u64, span_seconds: u64) -> bool {
        let first = index * span_seconds;
        let window = &self.window;
        first < window.first || first + span_seconds > window.first + window.span
    }

    /// Whether the window holds the end of span `index` of `span_seconds` and not its beginning.
    fn window_opens_in(&self, index: u64, span_seconds: u64) -> bool {
        let first = index * span_seconds;
        let window = &self.window;
        first < window.first && first + span_seconds <= window.first + window.span
    }

    /// The second a reading is taken in whose point stands at the start of `second`.
    fn second_ending(&self, second: u64) -> u64 {
        let stride = match self.spacing {
            Spacing::Reports { .. } => return second,
            Spacing::Ticks => match self.thinning {
                Some(thinning) if second <= thinning.detail_first => thinning.seconds,
                _ => TICK_SECONDS,
            },
        };
        let Some(taken) = second.checked_sub(stride) else {
            panic!("a window starts past the clock's zero by what a reading covers");
        };
        assert_eq!(self.end(taken), second);
        taken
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

/// The scale of a chart of lines drawn `width` wide, which its grid, labels, strokes and fills
/// share for a frame. None for a chart of rows, which measures nothing up its side.
pub(crate) fn plot_scale(
    panel: &Panel,
    inspection: Inspection,
    edge: &LeftEdge,
    width: Pixels,
) -> Option<Scale> {
    if panel.board.form != board::BoardForm::Lines {
        return None;
    }

    let (low, high) = plot_scale_extent((panel, edge), inspection, width);
    Some(panel.board.scale(low, high))
}

/// The range of the points the lines of a chart draw on a plot `width` wide. A second far
/// above the mean its span draws at would leave most of the plot empty.
fn plot_scale_extent(
    (panel, edge): (&Panel, &LeftEdge),
    inspection: Inspection,
    width: Pixels,
) -> (f32, f32) {
    if panel_clock(panel).is_none() {
        return readings_extent(panel, inspection);
    }

    // The points are read before they have heights, so any scale does.
    let any = Scale {
        minimum: 0.0,
        maximum: 1.0,
        step: 1.0,
    };
    let bounds = Bounds::new(gpui::Point::default(), size(width, px(1.0)));
    let mut extent = (0.0_f32, 0.0_f32);
    prepare_lines_on_axes(panel, bounds, inspection, any, |line, values, geometry| {
        edge.curves(line, panel, values, geometry, |curve| {
            for reading in &curve.readings {
                extent.0 = extent.0.min(reading.top).min(reading.bottom);
                extent.1 = extent.1.max(reading.top).max(reading.bottom);
            }
        });
    });
    extent
}

/// The range of the readings in view, which a chart with no clock draws each at a point of its
/// own.
fn readings_extent(panel: &Panel, inspection: Inspection) -> (f32, f32) {
    let mut extent = (0.0_f32, 0.0_f32);
    stacked_lines(panel, inspection, |_, values| {
        for (top, bottom) in values.iter().flatten() {
            extent = (
                extent.0.min(*top).min(*bottom),
                extent.1.max(*top).max(*bottom),
            );
        }
    });
    extent
}

/// A scale that holds every reading in view, for the tests of what draws on one.
#[cfg(test)]
fn readings_scale(panel: &Panel, inspection: Inspection) -> Scale {
    let (low, high) = readings_extent(panel, inspection);
    panel.board.scale(low, high)
}

pub(crate) fn stacked(panel: &Panel, line: &crate::data::Line) -> bool {
    if panel.stack == Some(true) {
        return line.stack != Some(false);
    }
    false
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
    alpha(ink::TEXT, 0.55)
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
    use gpui::PathBuilder;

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
        panel.board.top_min = 100.0;
        panel.lines[0].idle = (10..15).collect();
        let inspection = Inspection {
            lower: 0,
            selected: 12,
            upper: 24,
        };

        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(3600.0 / scale);
        let mut paths = Vec::new();
        prepare_lines(&panel, plot, inspection, |line, values, geometry| {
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

        prepare_lines(&panel, plot, inspection, |_, values, geometry| {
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
    }

    #[test]
    fn a_tick_just_before_the_boundary_stays_in_its_recorded_second() {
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
        prepare_lines(&panel, plot, inspection, |_, values, geometry| {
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
            prepare_lines(panel, plot, inspection, |_, values, geometry| {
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
    fn a_long_idle_tail_completes_the_mean_without_linking_the_next_measurement() {
        // The first second of each thirty-second span has work. The line places each mean at the
        // end of its full span.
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

        prepare_lines(&panel, plot, inspection, |_, values, geometry| {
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
    }

    #[test]
    fn a_narrow_spike_keeps_its_height_at_a_sharp_turn() {
        // A miter extended through this turn would be taller than the spike itself.
        let points = area_points(1.0, &[(95.0, 100.0), (5.0, 100.0), (95.0, 100.0)]);
        let look = CurveLook {
            tint: BLUE,
            ink: BLUE,
            width: 1.8,
            layered: false,
            opacity: 0.0,
            condense: condense::Condense::Average,
        };
        let path = curve_paths(look, &points, plot_at(0.0, 0.0))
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
        let line = form_panel(board::BoardForm::Lines);
        let states = form_panel(board::BoardForm::States(Vec::new()));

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
        // plot's inspection while an earlier reading is selected.
        let hovered = Inspection {
            lower: 3,
            selected: 5,
            upper: 9,
        };

        let drawn = plot_inspection(hovered);

        assert_eq!(
            drawn,
            Inspection {
                selected: 9,
                ..hovered
            }
        );
    }

    fn form_panel(form: board::BoardForm) -> Panel {
        let mut panel: Panel = serde_json::from_value(
            serde_json::json!({"id":"chart", "title":"Chart", "unit":"%", "lines":[]}),
        )
        .unwrap();
        panel.board.form = form;
        panel
    }

    #[test]
    fn prepared_lines_keep_stack_bases_through_negative_and_missing_readings() {
        // Goal: storage reuse preserves independent gaps, stack bases and directional readings.
        // Method: prepare three visible lines and compare their exact values across two segments.
        let panel: Panel = serde_json::from_value(serde_json::json!({
            "id":"memory", "title":"Memory", "unit":"GiB", "stack":true,
            "positions":[0.0,0.5,1.0], "segments":[0,0,1], "lines":[
                {"name":"active", "color":"#5794f2", "values":[1.0,null,3.0]},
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

        prepare_lines(&panel, bounds, inspection, |line, values, geometry| {
            prepared.push((
                line.name.clone(),
                values.to_vec(),
                geometry.segments.map(<[_]>::to_vec),
            ));
        });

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
        let middle = old.toward(new, 0.5);

        assert!((middle.fraction(0.0) - 0.375).abs() < 0.000_001);
        assert!(middle.ticks().any(|tick| tick == 0.0));
        assert!(
            middle
                .ticks()
                .all(|tick| (middle.minimum..=middle.maximum).contains(&tick))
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
            counted: None,
            opens: false,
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
            "id":"cpu", "title":"CPU", "unit":"%",
            "positions": live_positions(), "lines":[
                {"name":"All cores", "color":"#5794f2", "fill": 0.4, "values": values}]}))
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
            "id":"cpu", "title":"CPU", "unit":"%",
            "positions": positions, "lines":[
                {"name":"All cores", "color":"#5794f2", "fill": 0.4, "values": values}]}))
        .unwrap();
        panel.window = Some(TimeWindow { first, span: 900 });
        panel.board.top_min = 100.0;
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
        let mut paths = painted_curves(panel, inspection, plot, held);

        assert_eq!(paths.len(), 1);
        paths.remove(0)
    }

    fn painted_curves(
        panel: &Panel,
        inspection: Inspection,
        plot: Bounds<Pixels>,
        held: &HeldCurves,
    ) -> Vec<CurvePaths> {
        let mut paths = Vec::new();
        let scale = readings_scale(panel, inspection);
        let edge = held.left_edge(panel);
        held.hold(plot.right(), |frame| {
            prepare_lines_on_axes(panel, plot, inspection, scale, |line, values, geometry| {
                edge.curves(line, panel, values, geometry, |curve| {
                    paths.push(held_curve_paths(line, panel, curve, geometry, Some(frame)));
                });
            });
        });
        paths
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

    fn area_fill(paths: &CurvePaths) -> gpui::Rgba {
        let Some((_, fill)) = paths.area else {
            panic!("the curve has an area");
        };
        fill
    }

    #[test]
    fn a_curve_whose_window_slid_with_no_new_reading_is_moved_rather_than_built_again() {
        // Goal: a plot painted again after its window slid a second with no reading arriving or
        // leaving draws its curve as a new build would, without building it again.
        // Method: paint the readings of 1002 to 1899 in the window from 1000 and then from 1001
        // through one held set of curves, and compare the second paint with a new build.
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1000, 1899, plot_at(0.0, 0.0), &held);

        let moved = held_paths(1001, 1899, plot_at(0.0, 0.0), &held);

        let built = built_paths(1001, 1899, plot_at(0.0, 0.0));
        assert_eq!(builds.get(), 1);
        assert_same_shapes(&moved, &built);
        assert_eq!(area_fill(&moved), area_fill(&built));
    }

    #[test]
    fn a_curve_on_a_plot_laid_out_elsewhere_is_moved_with_its_plot() {
        // Goal: a plot the page lays out at another place, as a scroll does, draws its curve
        // there as a new build would, without building the curve again. Method: paint a chart on a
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
        // had. Method: paint the readings of 1002 to 1899 in the window from 1000 and then those
        // to 1900 in the window from 1001 through one held set of curves, and compare the second
        // paint with a new build.
        let builds = Rc::new(Cell::new(0));
        let held = HeldCurves::new(Rc::clone(&builds));
        held_paths(1000, 1899, plot_at(0.0, 0.0), &held);

        let painted = held_paths(1001, 1900, plot_at(0.0, 0.0), &held);

        assert_eq!(builds.get(), 2);
        assert_same_shapes(&painted, &built_paths(1001, 1900, plot_at(0.0, 0.0)));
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
    fn a_short_stretch_of_a_row_reaches_back_into_the_room_before_it() {
        // Goal: a second of a core or a state is found in a long range, and the seconds missed
        // before it still show. Method: a stretch a point wide with plenty of room, with less than
        // it wants and with none, and one that is wide by itself.
        let start = |end: f32, before: f32| widened_start(px(100.0), px(end), px(before));

        assert_eq!(start(101.0, 0.0), px(97.0));
        assert_eq!(start(101.0, 97.5), px(98.5));
        assert_eq!(start(101.0, 100.0), px(100.0));
        assert_eq!(start(130.0, 0.0), px(100.0));
    }

    #[test]
    fn a_mean_alone_draws_over_its_seconds_until_they_have_left_the_plot() {
        // Goal: a reading between two missed stretches is found, and slides out as it was drawn.
        // Method: a missed first second and nine read ones, half a point each, then blank seconds
        // until the ninth ended two seconds before the plot does.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [None; 900];
        values[1..10].fill(Some(50.0));
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(450.0);
        let blank = |first| {
            let panel = live_panel(first, &[None; 900]);
            painted_curves(&panel, LIVE_INSPECTION, plot, &held)
        };
        let across = |paths: &CurvePaths| {
            let (area, _) = paths.area.as_ref().unwrap();
            [area.bounds.left(), area.bounds.right()]
        };

        let first = painted_paths(&live_panel(1000, &values), LIVE_INSPECTION, plot, &held);
        let leaving = (1001..=1011).map(blank).last().unwrap();

        assert_eq!(across(&first), [px(0.5), px(5.0)]);
        assert_eq!(leaving.len(), 1);
        assert_eq!(across(&leaving[0]), [px(-5.0), px(-0.5)]);
        assert!(blank(1012).is_empty());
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

    const AVERAGE: condense::Condense = condense::Condense::Average;

    /// Where a chart of 900 seconds from `first`, whose points say `condense` of ten each, draws
    /// those of its one line, as the seconds past the window's first and the heights they stand at.
    fn opened_points(
        (first, condense): (u64, condense::Condense),
        values: &[Option<f32>; 900],
        held: &HeldCurves,
    ) -> Vec<(f32, f32)> {
        let mut panel = live_panel(first, values);
        panel.board.condense = condense;
        drawn_points(&panel, 900.0, held)
    }

    /// The points of the one line of `panel`, whose range is `span` seconds, on a plot 450 wide.
    fn drawn_points(panel: &Panel, span: f32, held: &HeldCurves) -> Vec<(f32, f32)> {
        let mut plot = plot_at(0.0, 0.0);
        plot.size.width = px(450.0);
        let upper = panel.positions.as_ref().unwrap().len() - 1;
        let inspection = Inspection {
            lower: 0,
            selected: upper,
            upper,
        };
        painted_paths(panel, inspection, plot, held);
        let curves = held.curves.borrow();
        let clock = panel_clock(panel).unwrap();
        let readings = curves[0].shape.readings.iter();

        readings
            .map(|reading| {
                let past = clock.fraction(clock.end(reading.second)) * span;
                (past.round(), reading.top)
            })
            .collect()
    }

    #[test]
    fn a_range_that_opens_within_a_mean_starts_at_its_first_second() {
        // Goal: a range leaves no empty strip before its line, and what it draws there never
        // changes. Method: open one three seconds before a ten-second span ends, its own seconds
        // of it at 40, then slide it by a second.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [Some(10.0); 900];
        values[..3].fill(Some(40.0));

        let opened = opened_points((1007, AVERAGE), &values, &held);
        let slid = opened_points((1008, AVERAGE), &[Some(10.0); 900], &held);

        assert_eq!(opened[..3], [(0.0, 40.0), (3.0, 40.0), (13.0, 10.0)]);
        assert_eq!(slid[..3], [(-1.0, 40.0), (2.0, 40.0), (12.0, 10.0)]);
    }

    #[test]
    fn a_range_that_opens_within_a_point_picks_from_the_seconds_it_holds() {
        // Goal: no way of drawing a point leaves an empty strip before the line.
        // Method: open a range four seconds before a ten-second span ends, one of them far above
        // the others, with points of the busiest two seconds and then of the highest one.
        let mut values = [Some(10.0); 900];
        values[1] = Some(90.0);

        for (condense, height) in [
            (condense::Condense::BusiestStretch, 50.0),
            (condense::Condense::HighestSecond, 90.0),
        ] {
            let held = HeldCurves::new(Rc::new(Cell::new(0)));
            let opened = opened_points((1006, condense), &values, &held);
            let slid = opened_points((1007, condense), &[Some(10.0); 900], &held);

            assert_eq!(opened[..3], [(0.0, height), (4.0, height), (14.0, 10.0)]);
            assert_eq!(slid[..3], [(-1.0, height), (3.0, height), (13.0, 10.0)]);
        }
    }

    #[test]
    fn a_range_moved_past_what_it_showed_starts_at_its_first_second() {
        // Goal: a range opens where the user moves it, as it does where they first pick it.
        // Method: draw a range, then the one a minute before it on the same plot.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        opened_points((1067, AVERAGE), &[Some(10.0); 900], &held);

        let moved = opened_points((1007, AVERAGE), &[Some(20.0); 900], &held);

        assert_eq!(moved[..2], [(0.0, 20.0), (3.0, 20.0)]);
    }

    #[test]
    fn a_line_that_begins_within_a_range_keeps_its_beginning_as_the_range_slides() {
        // Goal: what a line drew never changes as it leaves.
        // Method: slide a range until its first second is the first a line read.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [Some(10.0); 900];
        values[0] = None;
        opened_points((1006, AVERAGE), &values, &held);

        for _ in 0..2 {
            let slid = opened_points((1007, AVERAGE), &[Some(10.0); 900], &held);

            assert_eq!(slid[0], (3.0, 10.0));
        }
    }

    /// An hour from 1004, which cuts the first of its readings of ten seconds each, from 1010 on.
    fn hour_panel(values: &[Option<f32>; 359]) -> Panel {
        let mut panel = live_panel(1004, values);
        let positions = (0..359_u16).map(|index| (f32::from(index * 10 + 6) + 0.3) / 3600.0);
        panel.positions = Some(positions.collect());
        panel.window = Some(TimeWindow {
            first: 1004,
            span: 3600,
        });
        panel.thinning = Some(Thinning {
            detail_first: 1004 + 3600,
            seconds: 10,
        });
        panel
    }

    #[test]
    fn a_range_that_cuts_a_reading_of_many_seconds_starts_at_its_first_second() {
        // Goal: a long range leaves no strip where it cuts one of its longer readings, and a
        // missed reading still leaves one.
        // Method: open an hour four seconds into a reading, then with the next one missed.
        let held = || HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [Some(10.0); 359];
        values[0] = Some(40.0);

        let opened = drawn_points(&hour_panel(&values), 3600.0, &held());
        values[0] = None;
        let missed = drawn_points(&hour_panel(&values), 3600.0, &held());

        assert_eq!(opened[..3], [(0.0, 40.0), (16.0, 40.0), (76.0, 10.0)]);
        assert_eq!(missed[0], (76.0, 10.0));
    }

    #[test]
    fn a_line_that_ended_leaves_as_it_was_drawn() {
        // Goal: what a line drew never changes as it leaves, after its last reading either.
        // Method: slide a range into the last span a line read, whose readings differ.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [None; 900];
        values[..14].copy_from_slice(&[Some(10.0); 14]);
        values[10] = Some(50.0);
        opened_points((1000, AVERAGE), &values, &held);

        let mut values = [None; 900];
        values[..3].fill(Some(10.0));
        let slid = opened_points((1011, AVERAGE), &values, &held);

        assert_eq!(held.curves.borrow().len(), 1);
        assert_eq!(slid.last(), Some(&(3.0, 20.0)));
    }

    #[test]
    fn a_range_that_opens_on_a_missed_second_begins_after_it() {
        // Goal: a missing reading never looks measured. Method: miss the first second of a range.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        let mut values = [Some(10.0); 900];
        values[0] = None;

        let opened = opened_points((1000, AVERAGE), &values, &held);

        assert_eq!(opened[0], (10.0, 10.0));
    }

    #[test]
    fn a_range_read_again_in_finer_seconds_still_starts_at_its_first_second() {
        // Goal: the readings a range gets once it has drawn leave no strip either. Method: draw a
        // range and then other readings of the same seconds.
        let held = HeldCurves::new(Rc::new(Cell::new(0)));
        opened_points((1007, AVERAGE), &[Some(10.0); 900], &held);

        let finer = opened_points((1007, AVERAGE), &[Some(20.0); 900], &held);

        assert_eq!(finer[..2], [(0.0, 20.0), (3.0, 20.0)]);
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
            layered: false,
            opacity: 0.5,
            condense: condense::Condense::Average,
        };
        curve_paths(look, points, plot_at(0.0, 0.0))
            .area
            .map(|(area, _)| area)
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
    /// bounds.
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
}
