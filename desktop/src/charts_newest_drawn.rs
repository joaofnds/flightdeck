//! The newest point each line of a chart drew, and the seconds each of its points stood for,
//! which a test that puts nothing on screen reads to learn what a frame showed.
use std::cell::RefCell;
use std::collections::BTreeMap;

use super::{Geometry, ReadingClock, RunPoint};
use crate::data::{Line, Panel};

thread_local! {
    /// The newest point of each line as this thread last drew it, by panel id and line name.
    static NEWEST: RefCell<BTreeMap<(String, String), NewestPoint>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// A line's newest point as a frame drew it.
#[derive(Clone, Copy)]
struct NewestPoint {
    visible_segment: Option<gpui::Pixels>,
    /// How far down the window it stood.
    top: gpui::Pixels,
    /// The value it stood at, in the chart's own units.
    value: f32,
    /// The seconds each point of the line stood for, or none on a chart without a clock.
    span_seconds: Option<u64>,
}

/// Notes the newest of `points`, a curve of `line` on `panel` drawn in time order, as the
/// line's newest point, in the chart's own units, with the seconds each point stood for.
pub(super) fn remember(
    panel: &Panel,
    line: &Line,
    points: &[RunPoint],
    geometry: &Geometry<'_>,
    right: gpui::Pixels,
) {
    let Some(newest) = points.last() else {
        return;
    };
    let height = f32::from(geometry.bounds.size.height);
    assert!(0.0 < height);
    let above_bottom = f32::from(geometry.bounds.bottom() - newest.top.y) / height;
    let value = geometry.minimum + above_bottom * (geometry.maximum - geometry.minimum);

    let span_seconds = geometry
        .clock()
        .map(|clocked| clocked.clock.span_seconds(geometry.bounds.size.width));
    let visible_segment = match points {
        [.., previous, last] => {
            Some((right.min(last.top.x) - previous.top.x).max(gpui::Pixels::ZERO))
        }
        _ => None,
    };
    let point = NewestPoint {
        visible_segment,
        top: newest.top.y,
        value,
        span_seconds,
    };

    NEWEST.with_borrow_mut(|newest| newest.insert((panel.id.clone(), line.name.clone()), point));
}

/// Forgets every line's newest point, so a test reads only what a frame drew after this.
pub(crate) fn forget() {
    NEWEST.with_borrow_mut(BTreeMap::clear);
}

pub(super) fn visible_segment(panel: &str, line: &str) -> Option<gpui::Pixels> {
    newest_point(panel, line)?.visible_segment
}

/// How far down the window the newest point of the line `line` on the panel `panel` stood when this
/// thread last drew it, or none before it drew one.
pub(crate) fn top(panel: &str, line: &str) -> Option<gpui::Pixels> {
    newest_point(panel, line).map(|point| point.top)
}

/// The value the newest point of the line `line` on the panel `panel` stood at when this
/// thread last drew it, or none before it drew one.
pub(crate) fn value(panel: &str, line: &str) -> Option<f32> {
    newest_point(panel, line).map(|point| point.value)
}

/// The seconds each point of the line `line` on the panel `panel` stood for when this thread
/// last drew it, or none before it drew one or where its chart has no clock.
pub(crate) fn span_seconds(panel: &str, line: &str) -> Option<u64> {
    newest_point(panel, line).and_then(|point| point.span_seconds)
}

/// The newest point of the line `line` on the panel `panel` as this thread last drew it.
fn newest_point(panel: &str, line: &str) -> Option<NewestPoint> {
    NEWEST.with_borrow(|newest| newest.get(&(panel.to_owned(), line.to_owned())).copied())
}

#[test]
fn a_drawn_point_reads_as_the_value_it_was_drawn_at() {
    // Goal: the value a test reads is the one the chart drew, on the chart's own scale. Method:
    // draw a point of a line at 70 on a 0 to 100 chart, then read it back.
    draw_a_cpu_point_at(70.0, None);

    let drawn = value("live-cpu", "CPU").unwrap();
    assert!((drawn - 70.0).abs() < 0.001, "{drawn}");
    assert_eq!(value("live-cpu", "GPU"), None);
}

#[test]
fn a_forgotten_point_reads_as_none() {
    // Goal: a test that times a second window reads none of the first window's points. Method:
    // draw a point, forget the drawn points, then read the line.
    draw_a_cpu_point_at(70.0, None);

    forget();

    assert_eq!(value("live-cpu", "CPU"), None);
}

#[test]
fn a_drawn_point_reads_with_the_seconds_each_point_of_its_line_stood_for() {
    // Goal: a test learns how many seconds each point of a drawn line stood for, so it can wait
    // out a span. Method: draw a point of a chart over fifteen minutes 300 pixels wide, which
    // leaves four pixels to each twelve seconds and so draws a point for every fifteen, then read
    // it back.
    let window = super::TimeWindow {
        first: 0,
        span: 900,
    };

    draw_a_cpu_point_at(
        70.0,
        Some(ReadingClock::of(window, None, super::TICK_SECONDS)),
    );

    assert_eq!(span_seconds("live-cpu", "CPU"), Some(15));
}

#[test]
fn a_drawn_point_of_a_chart_without_a_clock_stood_for_no_span() {
    // Goal: a chart that draws its readings evenly apart, with no clock, reads as averaging
    // nothing. Method: draw a point of such a chart, then read its span back.
    draw_a_cpu_point_at(70.0, None);

    assert_eq!(span_seconds("live-cpu", "CPU"), None);
}

/// Draws the newest point of the CPU line of a 0 to 100 CPU chart 300 pixels wide at `value`,
/// on `clock` where it has one.
fn draw_a_cpu_point_at(value: f32, clock: Option<ReadingClock>) {
    let panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "CPU", "color": "#5794f2", "values": [10.0, value]}],
    }))
    .unwrap();
    let bounds = gpui::Bounds::new(
        gpui::point(gpui::px(20.0), gpui::px(30.0)),
        gpui::size(gpui::px(300.0), gpui::px(120.0)),
    );
    let geometry = Geometry {
        bounds,
        minimum: 0.0,
        maximum: 100.0,
        count: 2,
        positions: Some(&[0.25, 0.75]),
        places: None,
        segments: None,
        lower: 0,
        clock,
        line: None,
        partial_spans: &[],
        counted: None,
        opens: false,
    };
    let points = [10.0, value].map(|reading| RunPoint {
        top: geometry.point(0, reading),
        bottom: geometry.point(0, 0.0),
    });

    remember(&panel, &panel.lines[0], &points, &geometry, bounds.right());
}
