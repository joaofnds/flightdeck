//! The newest end of a sliding chart's line, which ends at the newest span the window holds
//! whole, and a plot with room for a point every second, which draws each reading once, at the
//! end of its own second, and then only scrolls it left.
use gpui::{Bounds, point, px, size};

use super::*;

/// The width of a plot that over fifteen minutes draws a point for every ten seconds.
const CARD_WIDTH: f32 = 360.0;
/// The steady reading before the burst, and the burst's.
const STEADY: f32 = 10.0;
const BURST: f32 = 100.0;

#[gpui::test]
fn the_incoming_second_enters_through_the_plot_boundary(cx: &mut gpui::TestAppContext) {
    // At five pixels per second the whole new segment fits in the right inset.
    // Measure how much of it the frame exposes as the tick progresses.
    assert_eq!(
        visible_segment(cx, 60, 300.0, 0),
        [px(0.0), px(2.5), px(5.0)]
    );
}

#[gpui::test]
fn the_incoming_mean_enters_over_one_tick(cx: &mut gpui::TestAppContext) {
    // At half a pixel per second a ten-second span arrives five pixels at a time.
    assert_eq!(
        visible_segment(cx, 900, 450.0, 0),
        [px(0.0), px(2.5), px(5.0)]
    );
}

#[gpui::test]
fn an_early_tick_continues_the_incoming_mean(cx: &mut gpui::TestAppContext) {
    // Carry a half-finished reveal across the arrival of the next second.
    assert_eq!(
        visible_segment(cx, 900, 450.0, 1),
        [px(0.0), px(2.5), px(5.0)]
    );
}

struct SlidingPlot {
    panel: Rc<Panel>,
    width: Pixels,
    remaining: f32,
    held: Rc<HeldCurves>,
}

impl gpui::Render for SlidingPlot {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let clock = self.panel.window.unwrap();
        let upper = self.panel.lines[0].values.len() - 1;
        let frame = crate::live_plot::Frame::Slide {
            span: clock.span,
            remaining: self.remaining,
            time_left: self.remaining.min(1.0),
        };

        let inspection = Inspection {
            lower: 0,
            upper,
            selected: upper,
        };
        let axes = scales(&self.panel, inspection, &[], &LeftEdge::default(), None);
        gpui::div()
            .w(self.width + PLOT_INSETS.right)
            .h(px(120.0))
            .child(plot_without_cursor(
                Rc::clone(&self.panel),
                inspection,
                Rc::default(),
                Rc::default(),
                (Some(clock), crate::live_plot::Look::Page),
                (Rc::default(), Rc::new(axes)),
                (Rc::clone(&self.held), frame, None),
            ))
    }
}

fn visible_segment(cx: &mut gpui::TestAppContext, span: u16, width: f32, age: u16) -> [Pixels; 3] {
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"cpu", "title":"CPU", "unit":"%", "kind":"line",
        "positions": tick_positions(span),
        "lines":[{"name":"Busy","color":"#5794f2","values":vec![50.0; usize::from(span)]}]
    }))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: 3600 + u64::from(age),
        span: u64::from(span),
    });
    let (plot, context) = cx.add_window_view(|_, _| SlidingPlot {
        panel: Rc::new(panel),
        width: px(width),
        remaining: 1.0,
        held: Rc::new(HeldCurves::new(Rc::default())),
    });

    [1.0, 0.5, 0.0].map(|remaining| {
        context.update(|window, cx| {
            newest_drawn::forget();
            plot.update(cx, |plot, cx| {
                plot.remaining = remaining + f32::from(age);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            newest_drawn::visible_segment("cpu", "Busy").unwrap()
        })
    })
}

#[test]
fn a_three_second_burst_keeps_its_three_peaks_when_the_long_view_draws_the_mean() {
    // Chart the same fifteen seconds with room for one point and then for all fifteen.
    // Three seconds at 100% among twelve at 20% draw a mean of 36%.
    let values = readings(0, 14, |second| {
        if (6..9).contains(&second) {
            BURST
        } else {
            20.0
        }
    });
    let positions = tick_positions(15);
    let wide = sliding_geometry(0, 15, 75.0, &positions);
    let narrow = sliding_geometry(0, 15, 4.0, &positions);

    let mean = run_curves(&values, 0..15, &narrow);
    let detail = run_curves(&values, 0..15, &wide);

    assert_eq!(mean[0].points.len(), 1);
    assert_eq!(drawn_at(mean[0].points[0].top), (4.0, 64.0));
    let peaks: Vec<_> = detail[0]
        .points
        .iter()
        .map(|point| drawn_at(point.top))
        .filter(|&(_, y)| y == 0.0)
        .collect();
    assert_eq!(peaks, [(35.0, 0.0), (40.0, 0.0), (45.0, 0.0)]);
}

#[test]
fn a_burst_reaches_the_right_edge_once_the_span_it_fills_ends() {
    // Goal: a burst that fills a span draws at its own height at the right edge in the frame
    // after its span's last reading. Method: chart fifteen minutes of a steady 10% whose newest
    // ten seconds, one span, read 100%, and read where the newest point is drawn.
    assert_eq!(newest_point_after_a_burst(1990..2000), (CARD_WIDTH, 0.0));
}

#[test]
fn a_burst_waits_for_the_span_it_starts_in_to_end() {
    // Goal: the first reading of a burst that starts a span leaves the line where it was, so no
    // point changes as the span fills. Method: chart fifteen minutes of a steady 10% whose newest
    // reading, the first of a span, reads 100%, and read where the newest point is drawn.
    let newest_whole_end = CARD_WIDTH * 899.0 / 900.0;
    assert_eq!(
        newest_point_after_a_burst(2000..2001),
        (newest_whole_end, 90.0)
    );
}

#[test]
fn each_point_is_one_reading_at_the_end_of_its_second() {
    // Goal: a sliding chart with room for a point every second draws every reading in view as its
    // own point, at the end of the second it was taken in, so a point is a measurement and no
    // later reading moves it. Method: chart 15 minutes of readings that differ from second to
    // second in a card 3600 pixels wide, four pixels a second and one pixel a percent, and
    // compare its points with the readings.
    let span = 900_u16;
    let first = 2000;
    let newest = first + u64::from(span) - 1;
    let reading = |second: u64| f32::from(u16::try_from(second * 37 % 101).unwrap());
    let positions = tick_positions(span);
    let values = readings(first, newest, reading);
    let geometry = sliding_geometry(first, span, 3600.0, &positions);

    let curves = run_curves(&values, 0..values.len(), &geometry);

    let drawn: Vec<(f32, f32)> = curves
        .iter()
        .flat_map(|curve| curve.points.iter().map(|point| drawn_at(point.top)))
        .collect();
    let expected: Vec<(f32, f32)> = (first..=newest)
        .map(|second| {
            let pixel = u16::try_from(4 * (second + 1 - first)).unwrap();
            (f32::from(pixel), 100.0 - reading(second))
        })
        .collect();
    assert_eq!(drawn, expected);
}

/// Where the newest point of a fifteen-minute chart of a steady reading is drawn, in pixels from
/// the card's top left corner, where the readings taken in `burst`, the newest of them the newest
/// the chart shows, read 100%.
fn newest_point_after_a_burst(burst: std::ops::Range<u64>) -> (f32, f32) {
    let span = 900;
    let first = burst.end - u64::from(span);
    let positions = tick_positions(span);
    let values = readings(first, burst.end - 1, |second| {
        if burst.contains(&second) {
            BURST
        } else {
            STEADY
        }
    });
    let geometry = sliding_geometry(first, span, CARD_WIDTH, &positions);

    let curves = run_curves(&values, 0..values.len(), &geometry);

    let newest = curves.last().and_then(|curve| curve.points.last());
    drawn_at(newest.expect("the chart drew a point").top)
}

/// A drawn point's place in pixels, to the thousandth of a pixel, which leaves out the rounding
/// of the fractions of the window the chart computes it from.
fn drawn_at(place: gpui::Point<Pixels>) -> (f32, f32) {
    let thousandths = |pixels: Pixels| (f32::from(pixels) * 1000.0).round() / 1000.0;
    (thousandths(place.x), thousandths(place.y))
}

/// The reading `reading` gives each second from `first` to `newest`.
fn readings(first: u64, newest: u64, reading: impl Fn(u64) -> f32) -> Vec<Option<(f32, f32)>> {
    (first..=newest)
        .map(|second| Some((reading(second), 0.0)))
        .collect()
}

/// Where readings 0.3 seconds into each second of a window of `span` seconds sit across it.
fn tick_positions(span: u16) -> Vec<f32> {
    (0..span)
        .map(|offset| (f32::from(offset) + 0.3) / f32::from(span))
        .collect()
}

/// A chart following the Mac over the `span` seconds from `first`, in a card `card_width`
/// pixels wide and 100 pixels high, on a scale from 0 to 100.
fn sliding_geometry(first: u64, span: u16, card_width: f32, positions: &[f32]) -> Geometry<'_> {
    let window = TimeWindow {
        first,
        span: u64::from(span),
    };
    Geometry {
        bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(card_width), px(100.0))),
        minimum: 0.0,
        maximum: 100.0,
        count: positions.len(),
        positions: Some(positions),
        places: None,
        segments: None,
        lower: 0,
        clock: Some(ReadingClock::of(window, None, TICK_SECONDS)),
        line: None,
        partial_spans: &[],
    }
}
