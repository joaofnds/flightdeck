//! Goal: a chart's lines hold what the recording holds, each reading at its own second, whole where
//! the readings are and broken where one is missing.
//! Method: each test gives readings by their seconds and compares the seconds and values of the
//! points the chart draws its lines through.
use gpui::px;

use super::*;

/// A plot this wide has room for a point every second of fifteen minutes.
const WIDE: Pixels = px(3600.0);

/// The points of each curve `panel` draws on a plot `width` wide, by the last second each stands
/// for and its value.
fn drawn(panel: &Panel, width: Pixels) -> Vec<Vec<(u64, f32)>> {
    let mut curves = Vec::new();
    prepare_lines(panel, width, |_, values, geometry| {
        line_curves(values, geometry, |curve| {
            let points = curve.iter().map(|reading| (reading.second, reading.top));
            curves.push(points.collect());
        });
    });
    curves
}

/// A one-line chart of `values`, one a second, over the 900 seconds from `first`.
fn panel(first: u64, values: &[Option<f32>]) -> Panel {
    let seconds = u16::try_from(values.len()).unwrap();
    let positions: Vec<f32> = (0..seconds).map(across_fifteen_minutes).collect();
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"cpu", "title":"CPU", "unit":"%", "positions": positions,
        "lines":[{"name":"All cores", "color":"#5794f2", "values": values}]}))
    .unwrap();
    panel.window = Some(TimeWindow { first, span: 900 });
    panel
}

/// Where a tick 0.3 seconds into second `offset` of fifteen minutes stands.
fn across_fifteen_minutes(offset: u16) -> f32 {
    (f32::from(offset) + 0.3) / 900.0
}

#[test]
fn idle_seconds_add_neither_zero_nor_a_break_to_the_mean_of_the_rest() {
    // A measured zero and four average to two despite three idle ticks. A lost reading in the
    // third span splits the line.
    let values = [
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
    ];
    let mut panel = panel(3600, &values);
    panel.lines[0].idle = vec![1, 3, 4, 6, 7, 8, 13, 14];

    let curves = drawn(&panel, px(720.0));

    assert_eq!(
        curves,
        [
            vec![(3604, 2.0), (3609, 3.5), (3610, 2.0)],
            vec![(3614, 1.0)]
        ]
    );
}

#[test]
fn a_tick_just_before_the_boundary_stays_in_its_recorded_second() {
    // The last half millisecond rounds forward when recovered from the plot position. The five
    // recorded seconds still make one whole mean, the first peak included.
    let mut panel = panel(3600, &[10.0, 5.0, 5.0, 5.0, 5.0].map(Some));
    let late = |offset: u16| (f32::from(offset) + 0.9995) / 900.0;
    panel.positions = Some((0..5).map(late).collect());
    let place = |tick: u64| crate::data::Peak {
        run: [1; 16],
        part: 0,
        tick,
        wall_second: 3600 + tick,
    };
    panel.places = Some((0..5).map(place).collect());

    let curves = drawn(&panel, px(720.0));

    assert_eq!(curves, [vec![(3604, 6.0)]]);
}

#[test]
fn a_line_runs_on_past_fifteen_idle_seconds_but_no_lost_reading_or_restart() {
    // The readings fall in adjacent ten-second spans, sixteen idle seconds apart. Repeating a
    // second shortens the pause to fifteen seconds.
    let mut values = [None; 18];
    values[0] = Some(2.0);
    values[17] = Some(3.0);
    let mut panel = panel(3600, &values);
    let lengths = |panel: &Panel| -> Vec<usize> {
        let curves = drawn(panel, px(360.0));
        curves.iter().map(Vec::len).collect()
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
    // The first second of the first and of the third thirty-second span has work, and each mean
    // stands for its full span.
    let curves = drawn(&worked_at([0, 60]), px(140.0));

    assert_eq!(curves, [vec![(3629, 3.0)], vec![(3689, 2.0)]]);
}

#[test]
fn a_line_runs_on_over_a_rest_no_longer_than_a_point_stands_for() {
    // Goal: a disk that rests for twenty seconds of each half minute draws one line and not a row
    // of dashes. Method: work in two thirty-second spans side by side, 29 idle seconds apart and
    // then 58.
    let near = drawn(&worked_at([0, 30]), px(140.0));
    let far = drawn(&worked_at([0, 59]), px(140.0));

    assert_eq!(near, [vec![(3629, 3.0), (3659, 2.0)]]);
    assert_eq!(far, [vec![(3629, 3.0)], vec![(3659, 2.0)]]);
}

/// A minute and a half idle but for the second at each of `places`, the first of which read 3 and
/// the other 2.
fn worked_at(places: [usize; 2]) -> Panel {
    let mut values = [None; 90];
    values[places[0]] = Some(3.0);
    values[places[1]] = Some(2.0);
    let mut panel = panel(3600, &values);
    let idle = (0..90).filter(|index| values[usize::from(*index)].is_none());
    panel.lines[0].idle = idle.collect();
    panel
}

#[test]
fn a_line_draws_each_reading_where_there_is_room_and_breaks_at_a_missed_tick() {
    let readings = [20.0, 20.0, 60.0, 10.0, 30.0];
    let whole = panel(1000, &readings.map(Some));
    let mut missed = readings.map(Some);
    missed[2] = None;
    let missed = panel(1000, &missed);

    assert_eq!(
        drawn(&whole, WIDE),
        [vec![
            (1000, 20.0),
            (1001, 20.0),
            (1002, 60.0),
            (1003, 10.0),
            (1004, 30.0)
        ]]
    );
    assert_eq!(
        drawn(&missed, WIDE),
        [
            vec![(1000, 20.0), (1001, 20.0)],
            vec![(1003, 10.0), (1004, 30.0)]
        ]
    );
}

#[test]
fn a_reading_that_ends_before_the_window_draws_no_point() {
    let mut panel = panel(1000, &[Some(10.0)]);
    panel.positions = Some(vec![-5.0 / 900.0]);

    assert!(drawn(&panel, WIDE).is_empty());
}

#[test]
fn stacked_lines_stand_on_those_below_through_negative_and_missing_readings() {
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"memory", "title":"Memory", "unit":"GiB", "stack":true,
        "positions":[0.0,0.5,0.9], "segments":[0,0,1], "lines":[
            {"name":"active", "color":"#5794f2", "values":[1.0,null,3.0]},
            {"name":"wired", "color":"#ff9830", "values":[2.0,4.0,null]},
            {"name":"out", "color":"#b877d9", "values":[5.0,6.0,7.0],
                "negative":true, "stack":false}]}))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: 1000,
        span: 900,
    });
    let mut prepared = Vec::new();

    prepare_lines(&panel, px(200.0), |line, values, geometry| {
        assert_eq!(geometry.segments, Some(&[0, 0, 1][..]));
        prepared.push((line.name.clone(), values.to_vec()));
    });

    assert_eq!(
        prepared,
        [
            (
                "active".into(),
                vec![Some((1.0, 0.0)), None, Some((3.0, 0.0))]
            ),
            (
                "wired".into(),
                vec![Some((3.0, 1.0)), Some((4.0, 0.0)), None]
            ),
            (
                "out".into(),
                vec![Some((-5.0, 0.0)), Some((-6.0, 0.0)), Some((-7.0, 0.0))]
            ),
        ]
    );
}

#[test]
fn zero_stays_on_a_tick_as_a_signed_axis_changes_scale() {
    // A transfer plot changes its range in both directions. Zero should travel halfway and remain
    // labelled between the two limits.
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
    let limits = middle.minimum..=middle.maximum;
    assert!(middle.ticks().all(|tick| limits.contains(&tick)));
}

#[test]
fn a_short_stretch_of_a_row_reaches_back_into_the_room_before_it() {
    // Goal: a second of a core or a state is found in a long range, and the seconds missed before
    // it still show. Method: a stretch a point wide with plenty of room, with less than it wants
    // and with none, and one that is wide by itself.
    let start = |end: f32, before: f32| widened_start(px(100.0), px(end), px(before));

    assert_eq!(start(101.0, 0.0), px(97.0));
    assert_eq!(start(101.0, 97.5), px(98.5));
    assert_eq!(start(101.0, 100.0), px(100.0));
    assert_eq!(start(130.0, 0.0), px(100.0));
}

#[test]
fn the_focus_ring_is_drawn_inside_the_element_so_a_transparent_one_stays_unfilled() {
    // A shadow outside the element would fill the element's own bounds too.
    let shadows = focus_ring(gpui::StyleRefinement::default())
        .box_shadow
        .unwrap();

    assert_eq!(shadows.len(), 1);
    assert!(shadows[0].inset);
}

#[test]
fn a_reading_on_a_whole_second_keeps_its_second_as_the_window_slides() {
    // Goal: a reading taken on or just after a whole second, whose f32 position rounds a hair
    // either side of it, stays in its own second in every window.
    // Method: place readings 0 and 10 microseconds into second 4980, as the projection does, in
    // each 900-second window that holds them, directly and through a zoom from an hour, and
    // collect the seconds they fall in.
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
    // Goal: a reading on a whole hour, as the recording's hour level names each, stays in its own
    // second in the widest window the recording keeps, whose f32 positions are coarser than a
    // second near its end.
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

/// Half an hour from 1000 with a reading in each ten seconds before 1905 and in each second from
/// it, but those `missed`, drawn with a point a reading.
fn half_hour(missed: std::ops::Range<u64>) -> Vec<Vec<CurveReading>> {
    const JOIN: u64 = 1905;
    let seconds = (1000..2800_u64).filter(|second| *second >= JOIN || second % 10 == 0);
    let seconds: Vec<u64> = seconds.filter(|second| !missed.contains(second)).collect();
    let place = |second: &u64| (f32::from(u16::try_from(second - 1000).unwrap()) + 0.3) / 1800.0;
    let positions: Vec<f32> = seconds.iter().map(place).collect();
    let window = TimeWindow {
        first: 1000,
        span: 1800,
    };
    let thinning = Thinning {
        detail_first: JOIN,
        seconds: OLDER_STRIDE_SECONDS,
    };
    let geometry = Geometry {
        width: px(7200.0),
        segments: None,
        samples: ClockedReadings {
            clock: ReadingClock::of(window, Some(thinning), TICK_SECONDS),
            positions: &positions,
            places: None,
        },
        line: None,
        partial_spans: &[],
        counted: None,
    };
    let values = vec![Some((1.0, 0.0)); positions.len()];
    run_curves(&values, 0..values.len(), &geometry)
}

#[test]
fn a_curve_runs_on_from_older_readings_into_full_detail_and_never_back_in_time() {
    // Goal: each older reading stands at the end of its ten seconds, and the one whose ten
    // seconds reach past the join at the join.
    let curves = half_hour(0..0);

    let window = TimeWindow {
        first: 1000,
        span: 1800,
    };
    let thinning = Thinning {
        detail_first: 1905,
        seconds: OLDER_STRIDE_SECONDS,
    };
    let clock = ReadingClock::of(window, Some(thinning), TICK_SECONDS);
    assert_eq!(curves.len(), 1);
    let ends: Vec<u64> = curves[0]
        .iter()
        .map(|reading| clock.end(reading.second))
        .collect();
    assert_eq!(
        [clock.end(1890), clock.end(1900), clock.end(1905)],
        [1900, 1905, 1906]
    );
    assert!(
        ends.is_sorted_by(|before, after| before < after),
        "{ends:?}"
    );
}

#[test]
fn a_missed_reading_breaks_the_curve_before_the_join_and_at_it() {
    assert_eq!(half_hour(1500..1510).len(), 2);
    assert_eq!(half_hour(1905..1906).len(), 2);
}

#[test]
fn ten_second_reports_draw_one_unbroken_curve_to_the_newest_report() {
    // Goal: a chart of reports the collector writes every ten ticks takes their spacing as the
    // seconds each covers, so the curve does not break into dots between them. Method: read a
    // report every ten seconds into a 600-second window that ends at the newest.
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"self", "title":"Self", "unit":"%", "reading_seconds": 10,
        "positions": (1..=60_u16).map(|report| f32::from(report) / 60.0).collect::<Vec<_>>(),
        "lines":[{"name":"collector", "color":"#5794f2", "values": vec![1.0; 60]}]}))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: 1000,
        span: 600,
    });
    panel.reading_seconds = 10;

    let curves = drawn(&panel, WIDE);

    assert_eq!(curves.len(), 1);
    let seconds: Vec<u64> = curves[0].iter().map(|(second, _)| *second).collect();
    assert_eq!(seconds, (1010..=1600).step_by(10).collect::<Vec<_>>());
}
