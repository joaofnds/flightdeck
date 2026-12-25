//! A chart whose range holds more seconds than its plot has room for draws each span of seconds
//! the window holds whole as the mean of its readings, so its line reads as a line, while the
//! readings themselves stay exact for every other surface.
use gpui::px;

use super::*;

/// A second that is a multiple of every span, so a span starts on it.
const FIRST: u64 = 3600;

/// A chart 720 pixels wide over fifteen minutes, which draws a point for every five
/// seconds.
const FIFTEEN_MINUTES: Card = Card {
    first: FIRST,
    range_seconds: 900,
    width: 720.0,
    thinning: None,
};

#[test]
fn an_empty_stack_on_a_clock_draws_no_values() {
    // Goal: a stacked chart stays empty while a resized window has no points in range.
    // Method: prepare a clocked App chart with no readings.
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "apps", "title": "Apps", "unit": "%", "stack": true,
        "positions": [], "lines": [{"name": "Other", "color": "#5794f2", "values": []}]
    }))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: FIRST,
        span: 900,
    });
    let mut lines = 0;

    prepare_lines(&panel, px(720.0), |_, values, geometry| {
        lines += 1;
        line_curves(values, geometry, |_| panic!("an empty chart has no curves"));
    });

    assert_eq!(lines, 1);
}

#[test]
fn a_span_the_window_holds_whole_draws_as_the_mean_of_its_readings_at_its_end() {
    // Goal: five seconds of readings draw as one point, at their mean, where the span ends.
    // Method: chart fifteen minutes on a 720-pixel plot, with five readings of 10 to 50 in one
    // span, and read the points drawn over that span.
    let span_first = FIRST + 100;
    let readings = FIFTEEN_MINUTES.each_second(|second| match second.checked_sub(span_first) {
        Some(offset) if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });

    let drawn = FIFTEEN_MINUTES.drawn_between(&readings, span_first, span_first + 5);

    assert_eq!(drawn, [(span_first + 5, 30.0)]);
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
        width: 720.0,
        thinning: Some(Thinning {
            detail_first: join,
            seconds: crate::charts::OLDER_STRIDE_SECONDS,
        }),
    };
    let readings = card.thinned_then_each_second(|second| if second < join { 0.0 } else { 100.0 });

    let drawn = card.drawn_between(&readings, join - 5, join + 5);

    assert_eq!(drawn, [(join + 5, 50.0)]);
}

#[test]
fn a_reading_that_stands_for_a_minute_draws_at_the_end_of_its_minute() {
    // Goal: a chart whose readings each stand for a minute, as a summary of the recording's
    // minutes does, draws each one where its minute ends. Method: chart two hours of one reading
    // a minute on a plot that leaves each minute four pixels, and read the points of the first
    // two minutes.
    let card = Card {
        first: FIRST,
        range_seconds: 7200,
        width: 480.0,
        thinning: Some(Thinning {
            detail_first: FIRST + 7200,
            seconds: 60,
        }),
    };
    let readings =
        card.thinned_then_each_second(|second| if second == FIRST { 10.0 } else { 30.0 });

    let drawn = card.drawn_between(&readings, FIRST, FIRST + 120);

    assert_eq!(drawn, [(FIRST + 60, 10.0), (FIRST + 120, 30.0)]);
}

#[test]
fn the_line_ends_at_the_newest_span_the_window_holds_whole() {
    // Goal: the newest readings wait for their span to end, so the line ends at the newest whole
    // span's mean and no point changes as the span fills. Method: chart fifteen minutes whose
    // newest two seconds are the first two of a span, with readings of 20 and 40 there and 10 to
    // 50 in the span before, and read the newest point.
    let card = Card {
        first: FIRST + 2,
        ..FIFTEEN_MINUTES
    };
    let newest = card.newest();
    let readings = card.each_second(|second| match newest - second {
        1 => 20.0,
        0 => 40.0,
        offset @ 2..=6 => 10.0 * f32::from(u16::try_from(7 - offset).unwrap()),
        _ => 5.0,
    });

    let drawn = card.drawn_between(&readings, card.first, newest + 1);

    assert_eq!(drawn.last(), Some(&(newest - 1, 30.0)));
}

#[test]
fn the_span_the_newest_reading_completes_draws_as_its_mean() {
    // Goal: a span draws as its mean as soon as the reading that ends it arrives, so the line
    // reaches the newest whole span without waiting for a later second. Method: chart fifteen
    // minutes whose newest second is the last of a span, with readings of 10 there and a burst
    // reading of 100 in that newest second, and read the points of the span.
    let card = Card {
        first: FIRST + 5,
        ..FIFTEEN_MINUTES
    };
    let newest = card.newest();
    let readings = card.each_second(|second| if second == newest { 100.0 } else { 10.0 });

    let drawn = card.drawn_between(&readings, newest - 4, newest + 1);

    assert_eq!(drawn, [(newest + 1, 28.0)]);
}

#[test]
fn the_line_starts_at_the_oldest_span_the_window_holds_whole() {
    // Goal: a span whose first seconds have left the window draws nothing, so no point changes
    // as readings leave and the line starts at the oldest whole span's mean. Method: chart
    // fifteen minutes from two seconds into a span, with readings of 20, 40 and 60 in its last
    // three seconds and 10 to 50 in the span after, and read the oldest point.
    let card = Card {
        first: FIRST + 2,
        ..FIFTEEN_MINUTES
    };
    let readings = card.each_second(|second| match second - card.first {
        0 => 20.0,
        1 => 40.0,
        2 => 60.0,
        offset @ 3..=7 => 10.0 * f32::from(u16::try_from(offset - 2).unwrap()),
        _ => 5.0,
    });

    let drawn = card.drawn_between(&readings, card.first, card.newest() + 1);

    assert_eq!(drawn.first(), Some(&(card.first + 8, 30.0)));
}

#[test]
fn a_span_with_a_missed_tick_draws_the_mean_of_its_readings_on_either_side_of_the_break() {
    // Goal: a gap stays a gap however readings are averaged, and the readings on each side of it
    // draw as their mean, as every other span does, so no mean reaches across the break. Method:
    // chart fifteen minutes with a span whose middle tick was missed, readings of 10 and 20
    // before the gap and 40 and 50 after it, and read the curves drawn over the span.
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

    assert_eq!(drawn, [vec![(missed, 15.0)], vec![(span_first + 5, 45.0)]]);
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

    assert_eq!(drawn, [(FIRST + 5, 30.0)]);
}

#[test]
fn a_stacked_line_stands_on_the_mean_of_the_line_below_it() {
    // Goal: a stacked line's base meets the line below it where both draw a span's mean, so
    // their areas neither overlap nor part. Method: stack a line of 10 on one of 10 to 50 over
    // fifteen minutes and read the points each draws over one span, as second, top and base.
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

    let end = span_first + 5;
    assert_eq!(drawn, [vec![(end, 30.0, 0.0)], vec![(end, 40.0, 30.0)]]);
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

    let at = |offset| span_first + offset;
    assert_eq!(
        drawn,
        [
            vec![
                (at(1), 10.0, 0.0),
                (at(2), 20.0, 0.0),
                (at(3), 30.0, 0.0),
                (at(4), 40.0, 0.0),
                (at(5), 50.0, 0.0),
            ],
            vec![
                (at(3), 40.0, 30.0),
                (at(4), 50.0, 40.0),
                (at(5), 60.0, 50.0)
            ],
        ]
    );
}

#[test]
fn a_span_no_stacked_line_reads_throughout_draws_as_the_mean_of_the_rest() {
    // Goal: a collector's first second gives no App a rate, and the span it falls in still draws
    // as calmly as those beside it. Method: leave the first second of a span out of both lines of
    // a stack, and read the points each draws over the span.
    let span_first = FIRST + 100;
    let read = |(second, reading): (u64, f32)| (second, (second != span_first).then_some(reading));
    let below = FIFTEEN_MINUTES.each_second(|second| match second.checked_sub(span_first) {
        Some(offset) if offset < 5 => 10.0 * f32::from(u16::try_from(offset + 1).unwrap()),
        _ => 5.0,
    });
    let above = FIFTEEN_MINUTES.each_second(|_| 10.0);

    let drawn = FIFTEEN_MINUTES.stacked_between(
        &[
            below.into_iter().map(read).collect(),
            above.into_iter().map(read).collect(),
        ],
        span_first,
        span_first + 5,
    );

    let end = span_first + 5;
    assert_eq!(drawn, [vec![(end, 35.0, 0.0)], vec![(end, 45.0, 35.0)]]);
}

#[test]
fn reports_ten_seconds_apart_draw_as_the_mean_of_the_whole_reports_each_span_holds() {
    // Goal: a chart of reports ten seconds apart picks its span from how far apart its reports
    // stand, so each span holds whole reports and no report stands for itself beside the means.
    // Method: chart ten minutes of reports alternating 10 and 30 on a 160-pixel plot, where
    // four pixels a point would allow fifteen seconds, a span that cuts reports, and read the
    // value of each point drawn.
    let window = TimeWindow {
        first: FIRST,
        span: 600,
    };
    let seconds: Vec<u64> = (FIRST + 10..=FIRST + 600).step_by(10).collect();
    let positions: Vec<f32> = seconds
        .iter()
        .map(|second| f32::from(u16::try_from(second - FIRST).unwrap()) / 600.0)
        .collect();
    let values: Vec<_> = seconds
        .iter()
        .map(|second| Some((if second % 20 == 0 { 30.0 } else { 10.0 }, 0.0)))
        .collect();
    let geometry = Geometry {
        width: px(160.0),
        segments: None,
        samples: ClockedReadings {
            clock: ReadingClock::of(window, None, 10),
            positions: &positions,
            places: None,
        },
        line: None,
        partial_spans: &[],
        counted: None,
    };

    let curves = run_curves(&values, 0..values.len(), &geometry);

    let means: Vec<f32> = curves.iter().flatten().map(|point| point.top).collect();
    assert_eq!(means, vec![20.0; 30]);
}

macro_rules! mean_span_cases {
    ($($name:ident, $window_seconds:expr, $width:expr, $stride_seconds:expr, $span_seconds:expr;)*)
    => {$(
        #[test]
        fn $name() {
            // Goal: a chart averages over the shortest span that leaves each point at least
            // `POINT_SPACING_PIXELS_MIN` of the plot and holds its readings whole. Method: a
            // window's length, a plot's width and the seconds its readings stand apart, then the
            // span.
            let span_seconds =
                mean_span_seconds($window_seconds, px($width), $stride_seconds);

            assert_eq!(span_seconds, $span_seconds);
        }
    )*};
}

mean_span_cases! {
    fifteen_minutes_on_the_overview_card_draw_a_point_for_every_fifteen_seconds,
        900, 269.5, 1, 15;
    fifteen_minutes_on_a_wider_card_draw_a_point_for_every_ten_seconds, 900, 360.0, 1, 10;
    fifteen_minutes_on_a_full_screen_chart_draw_a_point_for_every_five_seconds,
        900, 720.0, 1, 5;
    fifteen_minutes_four_pixels_a_second_draw_each_reading, 900, 3600.0, 1, 1;
    five_minutes_on_a_wider_card_draw_a_point_for_every_five_seconds, 300, 360.0, 1, 5;
    half_an_hour_on_the_overview_card_draws_a_point_for_every_thirty_seconds,
        1800, 269.5, 1, 30;
    an_hour_on_the_overview_card_draws_a_point_for_every_minute, 3600, 269.5, 1, 60;
    a_span_that_leaves_each_point_exactly_four_pixels_is_kept, 900, 240.0, 1, 15;
    a_second_more_than_four_pixels_allow_takes_the_next_span, 901, 240.0, 1, 20;
    a_span_that_would_cut_a_ten_second_reading_is_passed_over, 900, 269.5, 10, 20;
    a_span_inside_one_ten_second_reading_is_kept, 900, 720.0, 10, 5;
    a_span_inside_one_minute_report_is_kept, 900, 269.5, 60, 15;
    a_week_of_ten_minute_readings_on_the_overview_card_draws_a_point_for_every_two_hours,
        604_800, 568.0, 600, 7_200;
    thirty_days_of_hourly_readings_on_the_overview_card_draw_a_point_for_every_six_hours,
        2_592_000, 568.0, 3_600, 21_600;
}

/// A chart following the Mac.
struct Card {
    /// The first second the chart shows.
    first: u64,
    range_seconds: u16,
    width: f32,
    /// Where full-detail readings start, before which there is one reading in each of the
    /// thinning's seconds.
    thinning: Option<Thinning>,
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

    /// A reading of `reading` in each of the thinning's seconds before full detail starts,
    /// taken in the first of them, and in each second from it.
    fn thinned_then_each_second(&self, reading: impl Fn(u64) -> f32) -> Vec<(u64, f32)> {
        let thinning = self.thinning.unwrap();
        let thinned =
            (self.first..thinning.detail_first).step_by(usize::try_from(thinning.seconds).unwrap());
        thinned
            .chain(thinning.detail_first..=self.newest())
            .map(|second| (second, reading(second)))
            .collect()
    }

    /// The points the chart of `readings` draws for the readings taken from `first` up to `end`,
    /// each by the second it stands at and its value.
    fn drawn_between(&self, readings: &[(u64, f32)], first: u64, end: u64) -> Vec<(u64, f32)> {
        self.drawn_curves_between(readings, first, end)
            .into_iter()
            .flatten()
            .collect()
    }

    /// The points of each unbroken curve the chart of `readings` draws for the readings taken
    /// from `first` up to `end`, each by the second it stands at and its value.
    fn drawn_curves_between(
        &self,
        readings: &[(u64, f32)],
        first: u64,
        end: u64,
    ) -> Vec<Vec<(u64, f32)>> {
        let positions = self.positions(readings);
        let values: Vec<_> = readings
            .iter()
            .map(|(_, reading)| Some((*reading, 0.0)))
            .collect();
        let geometry = self.geometry(&positions);
        let clock = geometry.samples.clock;

        let curves = run_curves(&values, 0..values.len(), &geometry);

        let points = |curve: &Vec<CurveReading>| -> Vec<_> {
            let points = curve.iter();
            let points = points.map(|point| (clock.end(point.second), point.top));
            points
                .filter(|(second, _)| first < *second && *second <= end)
                .collect()
        };
        let curves = curves.iter().map(points);
        curves.filter(|points| !points.is_empty()).collect()
    }

    /// Where each of `readings` sits across the chart.
    fn positions(&self, readings: &[(u64, f32)]) -> Vec<f32> {
        let span = f32::from(self.range_seconds);
        readings
            .iter()
            .map(|(second, _)| {
                (f32::from(u16::try_from(second - self.first).unwrap()) + 0.3) / span
            })
            .collect()
    }

    /// The points each line of a stacked chart of `lines` draws for the readings taken from
    /// `first` up to `end`, as second, top and base. Each line holds a reading or none for every
    /// second the chart shows.
    fn stacked_between(
        &self,
        lines: &[Vec<(u64, Option<f32>)>],
        first: u64,
        end: u64,
    ) -> Vec<Vec<(u64, f32, f32)>> {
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
            "id": "apps", "title": "Apps", "unit": "%", "stack": true,
            "positions": positions, "lines": lines}))
        .unwrap();
        panel.window = Some(TimeWindow {
            first: self.first,
            span: u64::from(self.range_seconds),
        });

        let mut drawn = Vec::new();
        prepare_lines(&panel, px(self.width), |_, values, geometry| {
            let clock = geometry.samples.clock;
            let points = run_curves(values, 0..values.len(), geometry)
                .into_iter()
                .flatten()
                .map(|point| (clock.end(point.second), point.top, point.bottom))
                .filter(|(second, ..)| first < *second && *second <= end)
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
            width: px(self.width),
            segments: None,
            samples: ClockedReadings {
                clock: ReadingClock::of(window, self.thinning, TICK_SECONDS),
                positions,
                places: None,
            },
            line: None,
            partial_spans: &[],
            counted: None,
        }
    }
}

/// Each of `readings` as a reading the line has.
fn present(readings: &[(u64, f32)]) -> Vec<(u64, Option<f32>)> {
    readings
        .iter()
        .map(|(second, reading)| (*second, Some(*reading)))
        .collect()
}
