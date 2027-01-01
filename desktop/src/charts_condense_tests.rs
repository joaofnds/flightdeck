use gpui::px;

use super::*;
use crate::charts::TimeWindow;
use crate::charts::facts::{Highest, line_facts, line_stretches};
use crate::charts::{CurveReading, prepare_lines, run_curves};
use crate::data::{LineReach, Panel, Peak};

/// A second every span of these charts starts on.
const FIRST: u64 = 3600;
/// Room for a point every ten seconds of a hundred.
const WIDTH: f32 = 40.0;

/// A line called `name` with a reading or none for each second from `FIRST`.
fn line(name: &str, values: &[Option<f32>]) -> serde_json::Value {
    serde_json::json!({"name": name, "color": "#ffffff", "values": values})
}

/// A hundred seconds of `lines`, whose points say `condense` of ten seconds each.
fn chart(condense: Condense, lines: &[serde_json::Value]) -> Panel {
    let positions: Vec<f32> = (0..100_u8)
        .map(|second| (f32::from(second) + 0.3) / 100.0)
        .collect();
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "cpu", "title": "Processor", "unit": "cores", "positions": positions,
        "lines": lines}))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: FIRST,
        span: 100,
    });
    panel.board.condense = condense;
    panel
}

/// One line that reads 1 but for what `reading` gives.
fn readings(reading: impl Fn(usize) -> Option<Option<f32>>) -> Vec<Option<f32>> {
    (0..100)
        .map(|second| reading(second).unwrap_or(Some(1.0)))
        .collect()
}

/// The heights each line's curves draw, a list for each unbroken curve.
fn heights(panel: &Panel) -> Vec<Vec<Vec<f32>>> {
    let mut heights = Vec::new();
    prepare_lines(panel, px(WIDTH), |_, values, geometry| {
        let curves = run_curves(values, 0..values.len(), geometry).into_iter();
        let tops = |curve: Vec<CurveReading>| {
            let tops = curve.iter().map(|reading| reading.top);
            tops.collect::<Vec<_>>()
        };
        heights.push(curves.map(tops).collect());
    });
    heights
}

/// Six seconds at 11 in the second point and one second at 101 in the third.
fn burst_and_blip() -> Vec<Option<f32>> {
    readings(|second| match second {
        12..18 => Some(Some(11.0)),
        25 => Some(Some(101.0)),
        _ => None,
    })
}

#[test]
fn an_average_draws_the_mean_of_a_points_seconds() {
    // Goal: the way every chart starts with stays the mean of all of a point's seconds.
    // Method: a burst of six seconds in one point and a second alone in the next.
    let panel = chart(Condense::Average, &[line("Mac", &burst_and_blip())]);

    assert_eq!(heights(&panel)[0][0][..4], [1.0, 7.0, 11.0, 1.0]);
}

#[test]
fn a_busiest_stretch_keeps_a_burst_that_lasted_and_not_a_blip() {
    // Goal: a burst keeps its height, and one second counts only for its share of a stretch.
    // Method: the same burst and second, where a stretch is two seconds of a point's ten.
    let panel = chart(Condense::BusiestStretch, &[line("Mac", &burst_and_blip())]);

    assert_eq!(heights(&panel)[0][0][..4], [1.0, 11.0, 51.0, 1.0]);
}

#[test]
fn a_highest_second_keeps_every_second_at_its_height() {
    // Goal: no second is hidden, however short.
    // Method: the same burst and second.
    let panel = chart(Condense::HighestSecond, &[line("Mac", &burst_and_blip())]);

    assert_eq!(heights(&panel)[0][0][..4], [1.0, 11.0, 101.0, 1.0]);
}

#[test]
fn a_missed_second_parts_a_point_whatever_it_draws() {
    // Goal: a missing reading breaks the line, and neither side reaches across it.
    // Method: miss a second in the middle of the second point, with 5 before it and 9 after it.
    let missed = readings(|second| match second {
        10..14 => Some(Some(5.0)),
        14 => Some(None),
        15..20 => Some(Some(9.0)),
        _ => None,
    });

    for condense in [Condense::BusiestStretch, Condense::HighestSecond] {
        let panel = chart(condense, &[line("Mac", &missed)]);

        let curves = &heights(&panel)[0];

        assert_eq!(curves[0], [1.0, 5.0]);
        assert_eq!(curves[1][..2], [9.0, 1.0]);
    }
}

#[test]
fn a_stretch_cut_short_by_a_missed_second_gives_way_to_a_whole_one() {
    // Goal: a second beside a missed one is no stretch, so it cannot make a blip a burst.
    // Method: read 101 in the one second of a stretch whose other second was missed.
    let missed = readings(|second| match second {
        11 | 16 => Some(None),
        12 => Some(Some(11.0)),
        10 | 15 => Some(Some(101.0)),
        _ => None,
    });
    let panel = chart(Condense::BusiestStretch, &[line("Mac", &missed)]);

    let curves = &heights(&panel)[0];

    // From second 12 to 15 the whole stretches read 6 and 51.
    assert_eq!(curves[1], [51.0]);
    // Second 10 stands alone on its side, so it is all there is to draw.
    assert_eq!(curves[0], [1.0, 101.0]);
}

/// The Mac over two Apps, where `Build` runs hard while `Mail` rests and the other way round.
fn stack(condense: Condense) -> Panel {
    let build = readings(|second| (12..18).contains(&second).then_some(Some(9.0)));
    let mail = readings(|second| (18..20).contains(&second).then_some(Some(6.0)));
    let mac: Vec<_> = build
        .iter()
        .zip(&mail)
        .map(|(build, mail)| Some(build.unwrap() + mail.unwrap() + 1.0))
        .collect();
    let mut whole = line("Mac", &mac);
    whole["stack"] = false.into();
    let mut panel = chart(
        condense,
        &[line("Build", &build), line("Mail", &mail), whole],
    );
    panel.stack = Some(true);
    panel
}

#[test]
fn a_stack_draws_every_app_over_the_macs_busiest_stretch() {
    // Goal: the layers add up under the Mac's line and name the App that made it high, rather
    // than each stand at a height it reached at another time.
    // Method: one App reads 9 while the other reads 1, and later the other reads 6.
    let panel = stack(Condense::BusiestStretch);

    let heights = heights(&panel);

    assert_eq!(heights[0][0][..2], [1.0, 9.0]);
    assert_eq!(heights[1][0][..2], [2.0, 10.0]);
    assert_eq!(heights[2][0][..2], [3.0, 11.0]);
}

#[test]
fn a_stack_without_a_line_of_its_own_draws_its_layers_highest_sum() {
    // Goal: a graph of processes, which has no reading of the whole Mac, shares a stretch too.
    // Method: the same Apps without the Mac.
    let mut panel = stack(Condense::BusiestStretch);
    panel.lines.pop();

    let heights = heights(&panel);

    assert_eq!(heights[0][0][..2], [1.0, 9.0]);
    assert_eq!(heights[1][0][..2], [2.0, 10.0]);
}

#[test]
fn an_app_that_did_not_run_in_the_busiest_stretch_has_no_layer_there() {
    // Goal: an App is not drawn at a time it was not running, nor at zero.
    // Method: one App runs only in the first two seconds of the point whose last are the busiest.
    let mut panel = stack(Condense::BusiestStretch);
    let early = |second| (10..12).contains(&second).then_some(1.0);
    panel.lines[1].values = (0..100).map(early).collect();

    let heights = heights(&panel);

    assert!(heights[1].is_empty());
    assert_eq!(heights[0][0][..2], [1.0, 9.0]);
}

/// Ten readings that each stand for ten seconds, with the highest second of each beside it.
fn summaries(condense: Condense, values: [f32; 10], highs: [f64; 10]) -> Panel {
    let mut panel = chart(condense, &[]);
    let place = |second| Peak {
        wall_second: second,
        run: [0; 16],
        part: 0,
        tick: second,
    };
    let seconds: Vec<u64> = (FIRST..FIRST + 100).step_by(10).collect();
    panel.positions = Some((0..10_u8).map(|index| f32::from(index) / 10.0).collect());
    panel.places = Some(seconds.iter().map(|second| place(*second)).collect());
    panel.thinning = Some(crate::data::Thinning {
        seconds: 10,
        detail_first: FIRST + 100,
    });
    let mut whole: crate::data::Line =
        serde_json::from_value(line("Mac", &values.map(Some))).unwrap();
    let reach = |(second, high): (&u64, f64)| {
        Some(LineReach {
            high,
            peak: place(*second + 3),
        })
    };
    whole.extremes = Some(seconds.iter().zip(highs).map(reach).collect());
    panel.lines = vec![whole].into();
    panel
}

const MEANS: [f32; 10] = [1.0, 1.0, 3.0, 20.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0];
/// The highest lies in the third summary, whose mean is lower than the next one's.
const HIGHS: [f64; 10] = [2.0, 2.0, 90.0, 25.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0];
/// Room for a point every twenty seconds of a hundred, which holds two summaries.
const TWO_SUMMARIES: f32 = 20.0;

#[test]
fn a_highest_second_draws_the_second_a_summary_kept() {
    // Goal: over a long range, whose readings are means of many seconds, the line stands at the
    // highest second and not at the highest mean.
    // Method: read the highest point, and the point that holds two highest seconds of one height.
    let panel = summaries(Condense::HighestSecond, MEANS, HIGHS);
    let width = px(TWO_SUMMARIES);

    let facts = line_facts(&panel, 0, width);

    assert_eq!(
        facts.highest,
        Some(Highest {
            value: 90.0,
            seconds: 1,
            second: FIRST + 23,
            level_seconds: 1,
        })
    );
    let tie = stretch_at((&panel, 0), width, FIRST + 99).unwrap();
    assert_eq!(tie.seconds, FIRST + 83..FIRST + 84);
}

/// The same summaries under the line of the whole Mac, which a stack draws apart from its layers.
fn whole_over_layer(stack: bool) -> Panel {
    let mut panel = summaries(Condense::HighestSecond, MEANS, HIGHS);
    let mut whole = panel.lines[0].clone();
    whole.stack = Some(false);
    panel.lines = vec![panel.lines[0].clone(), whole].into();
    panel.stack = Some(stack);
    panel
}

#[test]
fn only_over_a_stack_does_the_whole_stand_apart_from_the_lines_below_it() {
    // Goal: a graph whose every line draws its highest second names none of them in its heading.
    // Method: ask the same two lines stacked and each on its own.
    let apart = |stack| whole_apart(&whole_over_layer(stack), px(TWO_SUMMARIES));

    assert!(apart(true));
    assert!(!apart(false));
}

#[test]
fn a_busiest_stretch_of_summaries_is_the_highest_summary() {
    // Goal: over a long range a stretch is one of the readings the recording kept.
    // Method: the same summaries, whose highest mean and highest second lie in different ones.
    let panel = summaries(Condense::BusiestStretch, MEANS, HIGHS);
    let width = px(TWO_SUMMARIES);

    let stretch = stretch_at((&panel, 0), width, FIRST + 20).unwrap();

    assert_eq!(stretch.value.to_bits(), 20.0_f32.to_bits());
    assert_eq!(stretch.seconds, FIRST + 30..FIRST + 40);
    assert_eq!(stretch.covered, FIRST + 20..FIRST + 40);
    assert_eq!(stretch_seconds(&panel, width), Some(10));
}

#[test]
fn a_cell_covers_all_of_a_points_seconds_at_the_height_it_draws() {
    // Goal: a row of cells leaves no gap where only a stretch counts, since a gap is a missed
    // second.
    // Method: the cells of one core with the burst and the second alone.
    let panel = chart(
        Condense::BusiestStretch,
        &[line("Core 1", &burst_and_blip())],
    );

    let cells = line_stretches(&panel, 0, px(WIDTH));

    assert_eq!(cells.len(), 10);
    assert_eq!(cells[1].seconds, FIRST + 10..FIRST + 20);
    assert_eq!(cells[1].value.to_bits(), 11.0_f32.to_bits());
}

#[test]
fn a_chart_with_room_for_every_second_draws_each_whatever_the_way() {
    // Goal: the ways differ only where a point stands for more than one second.
    // Method: ask each way for a stretch on a plot with four points a second.
    for condense in Condense::ALL {
        let panel = chart(condense, &[line("Mac", &burst_and_blip())]);

        assert_eq!(stretch_seconds(&panel, px(400.0)), None);
    }
}

#[test]
fn a_busiest_stretch_of_a_short_point_is_all_of_it() {
    // Goal: a second alone never passes for a burst that lasted, however short the points are.
    // Method: ask for the stretch of points of five seconds, a fifth of which is one.
    let panel = chart(Condense::BusiestStretch, &[line("Mac", &burst_and_blip())]);

    assert_eq!(stretch_seconds(&panel, px(80.0)), None);
}

#[test]
fn a_line_drawn_below_zero_keeps_its_side() {
    // Goal: what is written stands under zero at the height of its highest second.
    // Method: the burst and the second alone, drawn downward.
    let mut panel = chart(
        Condense::HighestSecond,
        &[line("Written", &burst_and_blip())],
    );
    panel.lines[0].negative = Some(true);

    assert_eq!(heights(&panel)[0][0][..4], [-1.0, -11.0, -101.0, -1.0]);
}

#[test]
fn a_busiest_stretch_that_missed_most_of_its_seconds_gives_way_to_a_fuller_one() {
    // Goal: one second read beside a gap never passes for ten seconds that lasted, over a range
    // whose readings are means of many seconds.
    // Method: a point of two summaries, the higher of which holds few of its seconds, then the
    // highest second, which counts however few stand beside it.
    let mut panel = summaries(Condense::BusiestStretch, MEANS, HIGHS);
    panel.lines[0].scant = vec![3];
    let width = px(TWO_SUMMARIES);

    let stretch = stretch_at((&panel, 0), width, FIRST + 20).unwrap();
    panel.board.condense = Condense::HighestSecond;
    panel.lines[0].scant = vec![2];
    let highest = stretch_at((&panel, 0), width, FIRST + 20).unwrap();

    assert_eq!(stretch.value.to_bits(), 3.0_f32.to_bits());
    assert_eq!(highest.value.to_bits(), 90.0_f32.to_bits());
}

#[test]
fn a_highest_reading_that_fills_its_point_is_the_points_average() {
    // Goal: a graph claims no pick where each point holds one reading.
    // Method: summaries with no highest second kept, on a plot with room for each and for half.
    let mut panel = summaries(Condense::HighestSecond, MEANS, HIGHS);
    panel.lines[0].extremes = None;

    assert_eq!(stretch_seconds(&panel, px(WIDTH)), None);
    assert_eq!(stretch_seconds(&panel, px(TWO_SUMMARIES)), Some(10));
}

#[test]
fn a_missed_reading_of_a_second_read_twice_parts_a_stretch() {
    // Goal: no stretch reaches across a break the line draws.
    // Method: read the third second of a point twice, the second time nothing, so no second is
    // missing between the readings beside it.
    let read = readings(|index| (index == 13).then_some(None));
    let mut panel = chart(Condense::BusiestStretch, &[line("Mac", &read)]);
    for position in &mut panel.positions.as_mut().unwrap()[13..20] {
        *position -= 0.01;
    }

    let stretches = Condensed::of(&panel, 0..100, px(WIDTH))
        .unwrap()
        .stretches(0);

    let second = stretches
        .iter()
        .filter(|one| one.covered.start < FIRST + 20);
    let covered: Vec<_> = second.map(|one| one.covered.clone()).collect();
    assert_eq!(
        covered[1..],
        [FIRST + 10..FIRST + 13, FIRST + 13..FIRST + 19]
    );
}

#[test]
fn a_layer_draws_the_mean_of_no_fewer_seconds_than_a_reading_holds() {
    // Goal: whom a stack draws alone is judged by the seconds its layers average, since one judged
    // by a single second would draw hundreds of Apps nobody could see.
    // Method: ask for a point of ten minutes read by the minute and by the second, and for one too
    // short to hold stretches, then for two of a long range, one of them read by ten minutes.
    let layer = |range, point, reading| {
        let lengths = Lengths {
            range,
            point,
            reading,
        };
        Condense::ALL.map(|way| way.layer_seconds(lengths))
    };

    assert_eq!(layer(LONG_RANGE_SECONDS, 600, 60), [600, 60, 60]);
    assert_eq!(layer(LONG_RANGE_SECONDS, 600, 1), [600, 120, 1]);
    assert_eq!(layer(LONG_RANGE_SECONDS, 5, 1), [5, 5, 1]);
    assert_eq!(layer(LONG_RANGE_SECONDS + 1, 120, 10), [120, 60, 60]);
    assert_eq!(layer(7 * 86_400, 3_600, 600), [3_600, 600, 600]);
}

/// Readings of `reading` seconds over `span` seconds, all at 1 with a highest second of 2, but for
/// one minute that read 41 throughout and a later one that read 1 but for a second at 90.
fn minutes(condense: Condense, span: u64, reading: u64) -> Panel {
    const BUSY: std::ops::Range<u64> = FIRST + 180..FIRST + 240;
    const BLIP: u64 = FIRST + 420;
    let place = |second| Peak {
        wall_second: second,
        run: [0; 16],
        part: 0,
        tick: second,
    };
    let seconds = (FIRST..FIRST + span).step_by(usize::try_from(reading).unwrap());
    let seconds: Vec<u64> = seconds.collect();
    let high = |second: &u64| match *second {
        second if BUSY.contains(&second) => 42.0,
        BLIP => 90.0,
        _ => 2.0,
    };
    let values: Vec<Option<f32>> = seconds
        .iter()
        .map(|second| Some(if BUSY.contains(second) { 41.0 } else { 1.0 }))
        .collect();
    let mut whole: crate::data::Line = serde_json::from_value(line("Mac", &values)).unwrap();
    let reach = |second: &u64| {
        Some(LineReach {
            high: high(second),
            peak: place(*second),
        })
    };
    whole.extremes = Some(seconds.iter().map(reach).collect());
    let mut panel = chart(condense, &[]);
    panel.window = Some(TimeWindow { first: FIRST, span });
    panel.positions = Some(
        seconds
            .iter()
            .map(|second| charts_fraction(second - FIRST, span))
            .collect(),
    );
    panel.places = Some(seconds.iter().map(|second| place(*second)).collect());
    panel.thinning = Some(crate::data::Thinning {
        seconds: reading,
        detail_first: FIRST + span,
    });
    panel.lines = vec![whole].into();
    panel
}

fn charts_fraction(seconds: u64, span: u64) -> f32 {
    super::super::window_fraction(seconds, span)
}

/// Room for a point every ten minutes of four hours.
const TEN_MINUTES_OF_FOUR_HOURS: f32 = 96.0;

#[test]
fn a_highest_second_of_a_long_range_draws_the_busiest_minute() {
    // Goal: a busy day reads apart from a calm one. Where a point holds many minutes one of its
    // seconds is nearly always at the top, so a line of highest seconds runs along it all day.
    // Method: four hours that hold a busy minute and a higher second alone in one point, read by
    // the minute and by ten seconds, and the three hours before the long ranges begin.
    for reading in [60, 10] {
        let panel = minutes(Condense::HighestSecond, 14_400, reading);
        let width = px(TEN_MINUTES_OF_FOUR_HOURS);

        let stretch = stretch_at((&panel, 0), width, FIRST + 420).unwrap();

        assert_eq!(stretch.value.to_bits(), 41.0_f32.to_bits());
        assert_eq!(stretch.seconds, FIRST + 180..FIRST + 240);
        assert_eq!(stretch_seconds(&panel, width), Some(60));
        assert_eq!(heights(&panel)[0][0][0].to_bits(), 41.0_f32.to_bits());
    }
    let panel = minutes(Condense::HighestSecond, LONG_RANGE_SECONDS, 60);
    let short = stretch_at((&panel, 0), px(72.0), FIRST + 420).unwrap();
    assert_eq!(short.value.to_bits(), 90.0_f32.to_bits());
}

#[test]
fn a_busiest_stretch_of_a_long_range_is_never_shorter_than_the_highest_second_draws() {
    // Goal: the highest second never draws less than the busiest stretch, whose readings can be
    // shorter than a minute on a range past three hours.
    // Method: four hours read by ten seconds, under both.
    let drawn = |way| {
        let panel = minutes(way, 14_400, 10);
        stretch_seconds(&panel, px(TEN_MINUTES_OF_FOUR_HOURS))
    };

    assert_eq!(drawn(Condense::BusiestStretch), Some(60));
    assert_eq!(drawn(Condense::HighestSecond), Some(60));
}

#[test]
fn a_point_of_a_long_range_no_longer_than_a_minute_draws_all_of_it() {
    // Goal: a graph wide enough for every minute of a long range says that it draws averages.
    // Method: four hours on a plot with room for a point a minute.
    let panel = minutes(Condense::HighestSecond, 14_400, 10);

    assert_eq!(stretch_seconds(&panel, px(960.0)), None);
}
