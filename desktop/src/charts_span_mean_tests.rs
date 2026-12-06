//! A chart whose range holds more seconds than its plot has room for draws each span of seconds
//! the window holds whole as the mean of its readings, so its line reads as a line, while the
//! readings themselves stay exact for every other surface.
use gpui::{Bounds, point, px, size};

use super::*;

/// A second that is a multiple of every span, so a span starts on it.
const FIRST: u64 = 3600;

/// An overview card in the 1320-pixel window over fifteen minutes, the Overview's default range,
/// which draws a point for every five seconds.
const FIFTEEN_MINUTES: Card = Card {
    first: FIRST,
    range_seconds: 900,
    width: 360.0,
    detail_first: None,
};

#[test]
fn a_span_the_window_holds_whole_draws_as_the_mean_of_its_readings_at_its_end() {
    // Goal: five seconds of readings draw as one point, at their mean, where the span ends.
    // Method: chart fifteen minutes on an overview card, with five readings of 10 to 50 in one
    // span, and read the points drawn over that span.
    let span_first = FIRST + 100;
    let readings = FIFTEEN_MINUTES.each_second(|second| match second.checked_sub(span_first) {
        Some(offset) if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });

    let drawn = FIFTEEN_MINUTES.drawn_between(&readings, span_first, span_first + 5);

    assert_eq!(drawn, vec![(FIFTEEN_MINUTES.x_at(span_first + 5), 70.0)]);
}

#[test]
fn a_span_weighs_each_reading_by_the_seconds_it_covers() {
    // Goal: where a span holds an older reading that stands for several seconds beside readings
    // of one second each, the mean counts each reading for the seconds it covers. Method: chart
    // half an hour on a card that draws a point for every ten seconds, with full detail from five
    // seconds into a span, so the span holds an older reading of 0 for its first five seconds and
    // five readings of 100, and read the point drawn over the span.
    let join = FIRST + 905;
    let card = Card {
        first: FIRST,
        range_seconds: 1800,
        width: 180.0,
        detail_first: Some(join),
    };
    let readings = card.thinned_then_each_second(|second| if second < join { 0.0 } else { 100.0 });

    let drawn = card.drawn_between(&readings, join - 5, join + 5);

    assert_eq!(drawn, vec![(card.x_at(join + 5), 50.0)]);
}

#[test]
fn the_span_the_window_has_not_reached_the_end_of_draws_each_reading() {
    // Goal: the newest readings reach the line as they arrive, each its own point, until the
    // window holds their whole span. Method: chart fifteen minutes whose newest two seconds are
    // the first two of a span, with readings of 20 and 40 there, and read their points.
    let card = Card {
        first: FIRST + 2,
        ..FIFTEEN_MINUTES
    };
    let newest = card.newest();
    let readings = card.each_second(|second| match newest - second {
        1 => 20.0,
        0 => 40.0,
        _ => 5.0,
    });

    let drawn = card.drawn_between(&readings, newest - 1, newest + 1);

    assert_eq!(
        drawn,
        vec![(card.x_at(newest), 80.0), (card.x_at(newest + 1), 60.0)]
    );
}

#[test]
fn the_span_the_newest_reading_completes_draws_each_reading_until_a_later_second_arrives() {
    // Goal: a burst whose first reading ends a span reaches the line at its own height, not
    // averaged with the steady readings before it. Method: chart fifteen minutes whose newest
    // second is the last of a span, with readings of 10 there and a burst reading of 100 in that
    // newest second, and read the points of its last two seconds.
    let card = Card {
        first: FIRST + 5,
        ..FIFTEEN_MINUTES
    };
    let newest = card.newest();
    let readings = card.each_second(|second| if second == newest { 100.0 } else { 10.0 });

    let drawn = card.drawn_between(&readings, newest - 1, newest + 1);

    assert_eq!(
        drawn,
        vec![(card.x_at(newest), 90.0), (card.x_at(newest + 1), 0.0)]
    );
}

#[test]
fn the_span_the_window_cuts_at_its_start_draws_each_reading() {
    // Goal: a span whose first seconds have left the window draws the readings it still shows,
    // each its own point, so no mean changes as readings leave. Method: chart fifteen minutes
    // from two seconds into a span, with readings of 20, 40 and 60 in its last three seconds,
    // and read their points.
    let card = Card {
        first: FIRST + 2,
        ..FIFTEEN_MINUTES
    };
    let readings = card.each_second(|second| match second - card.first {
        0 => 20.0,
        1 => 40.0,
        2 => 60.0,
        _ => 5.0,
    });

    let drawn = card.drawn_between(&readings, card.first, card.first + 3);

    assert_eq!(
        drawn,
        vec![
            (card.x_at(card.first + 1), 80.0),
            (card.x_at(card.first + 2), 60.0),
            (card.x_at(card.first + 3), 40.0),
        ]
    );
}

#[test]
fn a_span_with_a_missed_tick_draws_each_reading_on_either_side_of_the_break() {
    // Goal: a gap stays a gap however readings are averaged, and the readings beside it keep
    // their line rather than shrinking to a dot. Method: chart fifteen minutes with a span whose
    // middle tick was missed, readings of 10 and 20 before the gap and 40 and 50 after it, and
    // read the curves drawn over the span.
    let span_first = FIRST + 100;
    let missed = span_first + 2;
    let readings: Vec<_> = FIFTEEN_MINUTES
        .each_second(|second| match second.checked_sub(span_first) {
            Some(0) => 10.0,
            Some(1) => 20.0,
            Some(3) => 40.0,
            Some(4) => 50.0,
            _ => 5.0,
        })
        .into_iter()
        .filter(|(second, _)| *second != missed)
        .collect();

    let drawn = FIFTEEN_MINUTES.drawn_curves_between(&readings, span_first, span_first + 5);

    let x = |second| FIFTEEN_MINUTES.x_at(second);
    assert_eq!(
        drawn,
        vec![
            vec![(x(span_first + 1), 90.0), (x(missed), 80.0)],
            vec![(x(span_first + 4), 60.0), (x(span_first + 5), 50.0)],
        ]
    );
}

#[test]
fn a_span_draws_as_its_mean_once_the_window_holds_a_second_after_it() {
    // Goal: the newest readings give way to their mean one second after their span ends, so the
    // line settles as soon as a later second arrives. Method: chart fifteen minutes whose newest
    // second is the first after a span, with readings of 10 to 50 in that span, and read the
    // points drawn over it.
    let card = Card {
        first: FIRST + 6,
        ..FIFTEEN_MINUTES
    };
    let span_first = card.newest() - 5;
    let readings = card.each_second(|second| match second.checked_sub(span_first) {
        Some(offset) if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });

    let drawn = card.drawn_between(&readings, span_first, span_first + 5);

    assert_eq!(drawn, vec![(card.x_at(span_first + 5), 70.0)]);
}

#[test]
fn a_span_that_starts_on_the_windows_first_second_draws_as_its_mean() {
    // Goal: a span the window shows from its first second is whole, so it draws as its mean.
    // Method: chart fifteen minutes from the start of a span, with readings of 10 to 50 in it,
    // and read the points drawn over it.
    let readings = FIFTEEN_MINUTES.each_second(|second| match second - FIRST {
        offset if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });

    let drawn = FIFTEEN_MINUTES.drawn_between(&readings, FIRST, FIRST + 5);

    assert_eq!(drawn, vec![(FIFTEEN_MINUTES.x_at(FIRST + 5), 70.0)]);
}

#[test]
fn a_stacked_line_stands_on_the_mean_of_the_line_below_it() {
    // Goal: a stacked line's base meets the line below it where both draw a span's mean, so
    // their areas neither overlap nor part. Method: stack a line of 10 on one of 10 to 50 over
    // fifteen minutes and read the points each draws over one span, as place, top and base.
    let span_first = FIRST + 100;
    let below = FIFTEEN_MINUTES.each_second(|second| match second.checked_sub(span_first) {
        Some(offset) if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });
    let above = FIFTEEN_MINUTES.each_second(|_| 10.0);

    let drawn = FIFTEEN_MINUTES.stacked_between(
        &[present(&below), present(&above)],
        span_first,
        span_first + 5,
    );

    let end = FIFTEEN_MINUTES.x_at(span_first + 5);
    assert_eq!(drawn, [vec![(end, 70.0, 100.0)], vec![(end, 60.0, 70.0)]]);
}

#[test]
fn a_span_where_a_stacked_line_starts_draws_each_reading_of_every_stacked_line() {
    // Goal: where an App starts partway through a span, the stack draws that span's readings as
    // they are, so each line's base still meets the line below it. Method: stack a line that
    // starts two seconds into a span on a line of 10 to 50 over fifteen minutes, and read the
    // points each draws over the span.
    let span_first = FIRST + 100;
    let below = FIFTEEN_MINUTES.each_second(|second| match second.checked_sub(span_first) {
        Some(offset) if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });
    let above: Vec<_> = FIFTEEN_MINUTES
        .each_second(|_| 10.0)
        .into_iter()
        .map(|(second, reading)| (second, (second >= span_first + 2).then_some(reading)))
        .collect();

    let drawn =
        FIFTEEN_MINUTES.stacked_between(&[present(&below), above], span_first, span_first + 5);

    let x = |offset| FIFTEEN_MINUTES.x_at(span_first + offset);
    assert_eq!(
        drawn,
        [
            vec![
                (x(1), 90.0, 100.0),
                (x(2), 80.0, 100.0),
                (x(3), 70.0, 100.0),
                (x(4), 60.0, 100.0),
                (x(5), 50.0, 100.0),
            ],
            vec![(x(3), 60.0, 70.0), (x(4), 50.0, 60.0), (x(5), 40.0, 50.0)],
        ]
    );
}

macro_rules! mean_span_cases {
    ($($name:ident, $window_seconds:expr, $width:expr, $span_seconds:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a chart averages over the shortest span that leaves each point at least a
            // point of the plot. Method: a window's length and a plot's width, then the span.
            let span_seconds = mean_span_seconds($window_seconds, px($width));

            assert_eq!(span_seconds, $span_seconds);
        }
    )*};
}

mean_span_cases! {
    five_minutes_on_an_overview_card_draw_each_reading, 300, 360.0, 1;
    fifteen_minutes_on_an_overview_card_draw_a_point_for_every_five_seconds, 900, 360.0, 5;
    fifteen_minutes_across_the_whole_window_draw_each_reading, 900, 900.0, 1;
    half_an_hour_on_an_overview_card_draw_a_point_for_every_five_seconds, 1800, 360.0, 5;
    half_an_hour_and_a_second_on_an_overview_card_draw_a_point_for_every_ten_seconds,
        1801, 360.0, 10;
    half_an_hour_on_a_narrow_card_draws_a_point_for_every_ten_seconds, 1800, 180.0, 10;
    an_hour_on_an_overview_card_draws_a_point_for_every_ten_seconds, 3600, 360.0, 10;
}

/// A chart following the Mac, 100 pixels high on a scale from 0 to 100.
struct Card {
    /// The first second the chart shows.
    first: u64,
    range_seconds: u16,
    width: f32,
    /// The first second of full-detail readings, before which there is one reading in each
    /// `viewer::EARLIER_STRIDE_SECONDS`.
    detail_first: Option<u64>,
}

impl Card {
    /// The newest second the chart shows.
    fn newest(&self) -> u64 {
        self.first + u64::from(self.range_seconds) - 1
    }

    /// A reading of `reading` in each second the chart shows, each with the second it was taken
    /// in.
    fn each_second(&self, reading: impl Fn(u64) -> f32) -> Vec<(u64, f32)> {
        (self.first..=self.newest())
            .map(|second| (second, reading(second)))
            .collect()
    }

    /// A reading of `reading` in each ten seconds before `detail_first`, taken in the first of
    /// them, and in each second from it.
    fn thinned_then_each_second(&self, reading: impl Fn(u64) -> f32) -> Vec<(u64, f32)> {
        let join = self.detail_first.unwrap();
        let thinned = (self.first..join).step_by(10);
        thinned
            .chain(join..=self.newest())
            .map(|second| (second, reading(second)))
            .collect()
    }

    /// The points the chart of `readings` draws for the readings taken from `first` up to `end`,
    /// in pixels from the card's top left corner.
    fn drawn_between(&self, readings: &[(u64, f32)], first: u64, end: u64) -> Vec<(f32, f32)> {
        self.drawn_curves_between(readings, first, end)
            .into_iter()
            .flatten()
            .collect()
    }

    /// The points of each unbroken curve the chart of `readings` draws for the readings taken
    /// from `first` up to `end`, in pixels from the card's top left corner.
    fn drawn_curves_between(
        &self,
        readings: &[(u64, f32)],
        first: u64,
        end: u64,
    ) -> Vec<Vec<(f32, f32)>> {
        let span = f32::from(self.range_seconds);
        let positions: Vec<f32> = readings
            .iter()
            .map(|(second, _)| {
                (f32::from(u16::try_from(second - self.first).unwrap()) + 0.3) / span
            })
            .collect();
        let values: Vec<_> = readings
            .iter()
            .map(|(_, reading)| Some((*reading, 0.0)))
            .collect();
        let geometry = self.geometry(&positions);

        let curves = run_curves(&values, 0..values.len(), &geometry);

        curves
            .iter()
            .map(|curve| {
                curve
                    .points
                    .iter()
                    .map(|point| drawn_at(point.top))
                    .filter(|(x, _)| self.x_at(first) < *x && *x <= self.x_at(end))
                    .collect::<Vec<_>>()
            })
            .filter(|points| !points.is_empty())
            .collect()
    }

    /// The points each line of a stacked chart of `lines` draws for the readings taken from
    /// `first` up to `end`, in pixels from the card's top left corner, as place, top and base.
    /// Each line holds a reading or none for every second the chart shows.
    fn stacked_between(
        &self,
        lines: &[Vec<(u64, Option<f32>)>],
        first: u64,
        end: u64,
    ) -> Vec<Vec<(f32, f32, f32)>> {
        let span = f32::from(self.range_seconds);
        let positions: Vec<f32> = (self.first..=self.newest())
            .map(|second| (f32::from(u16::try_from(second - self.first).unwrap()) + 0.3) / span)
            .collect();
        let lines: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(index, readings)| {
                assert_eq!(readings.len(), positions.len());
                let values: Vec<_> = readings.iter().map(|(_, reading)| *reading).collect();
                serde_json::json!({"name": index.to_string(), "color": "#5794f2", "values": values})
            })
            .collect();
        let mut panel: Panel = serde_json::from_value(serde_json::json!({
            "id": "apps", "title": "Apps", "unit": "%", "kind": "line", "stack": true,
            "positions": positions, "lines": lines}))
        .unwrap();
        panel.window = Some(TimeWindow {
            first: self.first,
            span: u64::from(self.range_seconds),
        });
        panel.maximum = Some(100.0);
        let newest_index = positions.len() - 1;
        let inspection = Inspection {
            lower: 0,
            selected: newest_index,
            upper: newest_index,
        };
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(self.width), px(100.0)));

        let mut drawn = Vec::new();
        prepare_lines(&panel, bounds, inspection, &[], |_, values, geometry| {
            let points = run_curves(values, 0..values.len(), geometry)
                .into_iter()
                .flat_map(|curve| curve.points)
                .map(|point| {
                    let (x, top) = drawn_at(point.top);
                    let (_, base) = drawn_at(point.bottom);
                    (x, top, base)
                })
                .filter(|(x, _, _)| self.x_at(first) < *x && *x <= self.x_at(end))
                .collect::<Vec<_>>();
            drawn.push(points);
        });
        drawn
    }

    fn geometry<'a>(&self, positions: &'a [f32]) -> Geometry<'a> {
        let window = TimeWindow {
            first: self.first,
            span: u64::from(self.range_seconds),
        };
        Geometry {
            bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(self.width), px(100.0))),
            minimum: 0.0,
            maximum: 100.0,
            count: positions.len(),
            positions: Some(positions),
            segments: None,
            lower: 0,
            clock: Some(ReadingClock::of(window, self.detail_first, TICK_SECONDS)),
            partial_spans: &[],
        }
    }

    /// Where the start of `second` falls across the card, in pixels, to the thousandth.
    fn x_at(&self, second: u64) -> f32 {
        let offset = f32::from(u16::try_from(second - self.first).unwrap());
        (self.width * offset / f32::from(self.range_seconds) * 1000.0).round() / 1000.0
    }
}

/// Each of `readings` as a reading the line has.
fn present(readings: &[(u64, f32)]) -> Vec<(u64, Option<f32>)> {
    readings
        .iter()
        .map(|(second, reading)| (*second, Some(*reading)))
        .collect()
}

/// A drawn point's place in pixels, to the thousandth of a pixel, which leaves out the rounding
/// of the fractions of the window the chart computes it from.
fn drawn_at(place: gpui::Point<Pixels>) -> (f32, f32) {
    let thousandths = |pixels: Pixels| (f32::from(pixels) * 1000.0).round() / 1000.0;
    (thousandths(place.x), thousandths(place.y))
}
