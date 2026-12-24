use gpui::{Bounds, Pixels, point, px, size};

use super::*;
use crate::charts::condense::stretch_at;
use crate::charts::{
    Curve, HeldCurves, Inspection, Panel, TimeWindow, held_curve_paths, paint_line_runs_curves,
    prepare_lines,
};

/// A second a block of these charts starts on.
const FIRST: u64 = 3600;
/// The seconds these charts show: four blocks of six points of ten seconds.
const SECONDS: u16 = 240;
/// Room for a point every ten seconds of them.
const WIDTH: Pixels = px(96.0);

fn line(name: &str, values: &[Option<f32>]) -> serde_json::Value {
    serde_json::json!({"name": name, "color": "#ffffff", "values": values})
}

/// What a line reads so many seconds after `FIRST`.
type Reading<'a> = &'a dyn Fn(u64) -> Option<f32>;

/// The seconds from `first` on, each reading what `lines` give of how long after `FIRST` it is.
fn chart(first: u64, lines: &[(&str, Reading<'_>)]) -> Panel {
    let positions: Vec<f32> = (0..SECONDS)
        .map(|second| (f32::from(second) + 0.3) / f32::from(SECONDS))
        .collect();
    let seconds = first - FIRST..first - FIRST + u64::from(SECONDS);
    let lines = lines.iter().map(|(name, reading)| {
        let values: Vec<Option<f32>> = seconds.clone().map(reading).collect();
        line(name, &values)
    });
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "cpu", "title": "Processor", "unit": "cores", "positions": positions,
        "lines": lines.collect::<Vec<_>>()}))
    .unwrap();
    panel.window = Some(TimeWindow {
        first,
        span: u64::from(SECONDS),
    });
    panel.board.condense = Condense::Steps;
    panel
}

/// Where a curve stands, in seconds after `FIRST`, and how high.
type Drawn = Vec<(u64, f32)>;

fn drawn(panel: &Panel, curve: &Curve) -> Drawn {
    let clock = crate::charts::panel_clock(panel).unwrap();
    let readings = curve.readings.iter();
    readings
        .map(|reading| (clock.stands(reading) - FIRST, reading.top))
        .collect()
}

fn whole_view() -> Inspection {
    let upper = usize::from(SECONDS) - 1;
    Inspection {
        lower: 0,
        selected: upper,
        upper,
    }
}

fn plot() -> Bounds<Pixels> {
    Bounds::new(point(px(0.0), px(0.0)), size(WIDTH, px(100.0)))
}

/// The unbroken curves of each line.
fn curves(panel: &Panel) -> Vec<Vec<Drawn>> {
    let mut lines = Vec::new();
    prepare_lines(panel, plot(), whole_view(), |_, values, geometry| {
        let mut curves = Vec::new();
        paint_line_runs_curves(values, geometry, |curve| curves.push(drawn(panel, &curve)));
        lines.push(curves);
    });
    lines
}

/// The curves a plot draws that holds what it drew last in `held`.
fn curves_following(panel: &Panel, held: &HeldCurves) -> Vec<Drawn> {
    let edge = held.left_edge(panel);
    let mut curves = Vec::new();
    held.hold(WIDTH, |frame| {
        prepare_lines(panel, plot(), whole_view(), |line, values, geometry| {
            edge.curves(line, panel, values, geometry, |curve| {
                curves.push(drawn(panel, &curve));
                held_curve_paths(line, panel, curve, geometry, Some(&mut *frame));
            });
        });
    });
    curves
}

/// 1, but for 9 from second 74 to second 104, which begins and ends inside a point.
const A_BUILD: Reading<'static> = &|second| {
    let builds = (74..104).contains(&second);
    Some(if builds { 9.0 } else { 1.0 })
};

/// The one of `levels` in turn at `place`, starting over after the last.
fn level_of(place: u64, levels: &[f32]) -> f32 {
    levels[usize::try_from(place).unwrap() % levels.len()]
}

#[test]
fn a_step_begins_and_ends_where_the_reading_changed() {
    // Goal: the line says when a build began and ended, closer than its points of ten seconds.
    // Method: a build that starts and stops inside a point, on pieces of two seconds.
    let panel = chart(FIRST, &[("Mac", A_BUILD)]);

    let curves = curves(&panel);

    let build = [
        (60, 1.0),
        (74, 1.0),
        (74, 9.0),
        (104, 9.0),
        (104, 1.0),
        (120, 1.0),
    ];
    assert_eq!(curves[0][0][2..8], build);
}

#[test]
fn a_reading_that_holds_draws_one_level_a_block() {
    // Goal: noise alone parts nothing.
    // Method: readings that swing by the same amount all the time.
    let swing = |second: u64| Some(if second.is_multiple_of(4) { 5.0 } else { 6.0 });
    let panel = chart(FIRST, &[("Mac", &swing)]);

    let ends: Vec<u64> = curves(&panel)[0][0].iter().map(|(end, _)| *end).collect();

    assert_eq!(ends, [0, 60, 60, 120, 120, 180, 180, 240]);
}

#[test]
fn a_block_has_at_most_four_steps() {
    // Goal: a restless reading never draws more edges than its average would.
    // Method: a reading that keeps another level each ten seconds, so each point could be one.
    let restless = |second| Some(level_of(second / 10, &[1.0, 9.0, 3.0, 12.0, 2.0, 7.0]));
    let panel = chart(FIRST, &[("Mac", &restless)]);

    assert_eq!(curves(&panel)[0][0].len(), 4 * 4 * 2);
}

#[test]
fn a_block_the_window_cuts_draws_its_means() {
    // Goal: no step is fitted to a part of its block, which would move as the rest arrives.
    // Method: a window that starts twenty seconds into a block and so ends twenty into another.
    let panel = chart(FIRST + 20, &[("Mac", A_BUILD)]);

    let curves = curves(&panel);
    let curve = &curves[0][0];

    assert_eq!(curve[..4], [(30, 1.0), (40, 1.0), (50, 1.0), (60, 1.0)]);
    assert_eq!(curve[curve.len() - 2..], [(250, 1.0), (260, 1.0)]);
}

#[test]
fn steps_hold_still_while_the_window_holds_their_block() {
    // Goal: a step that was drawn neither moves nor changes height as seconds arrive.
    // Method: follow a restless reading for three blocks in a plot that carries what it drew last
    // out over its edge, and find each point of a frame's whole blocks in the next frame. The line
    // starts at the edge in every frame.
    let restless = |second: u64| {
        let level = level_of(second / 13, &[1.0, 9.0, 3.0, 12.0, 2.0, 7.0, 7.0]);
        Some(level + if second.is_multiple_of(3) { 0.5 } else { 0.0 })
    };
    let held = HeldCurves::new(std::rc::Rc::default());
    let mut before: Drawn = Vec::new();
    for slide in 0..180 {
        let panel = chart(FIRST + slide, &[("Mac", &restless)]);
        let frame = curves_following(&panel, &held).concat();
        let whole = slide.next_multiple_of(60);
        // Floors to the end of the last whole block of the frame before.
        let ended = (slide + u64::from(SECONDS)).saturating_sub(1) / 60 * 60;

        for point in before.iter().filter(|(at, _)| *at > whole && *at < ended) {
            assert!(frame.contains(point), "{slide}: {point:?} {frame:?}");
        }
        assert!(frame.is_sorted_by_key(|(at, _)| *at), "{slide}: {frame:?}");
        assert!(frame[0].0 <= slide, "{slide}: {frame:?}");
        before = frame;
    }
}

#[test]
fn a_hover_reads_what_the_oldest_end_draws() {
    // Goal: the words under the pointer never name a step the plot no longer draws.
    // Method: point at the build once the window cuts its block.
    let panel = chart(FIRST + 61, &[("Mac", A_BUILD)]);

    let point = stretch_at((&panel, 0), WIDTH, FIRST + 72).unwrap();

    assert_eq!(point.seconds, FIRST + 70..FIRST + 80);
    assert!(curves(&panel)[0][0].contains(&(80, point.value)));
}

#[test]
fn a_block_of_long_readings_waits_for_the_reading_after_it() {
    // Goal: a newest reading that still misses some of its seconds fits no step, since the seconds
    // to come would move it.
    // Method: readings of two seconds, in a window that ends with a block and in one that goes on.
    let every_other = |second: u64| second.is_multiple_of(2).then_some(1.0);
    let last_two = |first: u64| {
        let mut panel = chart(first, &[("Mac", &every_other)]);
        panel.thinning = Some(crate::data::Thinning {
            seconds: 2,
            detail_first: first + u64::from(SECONDS),
        });
        let curve = curves(&panel)[0].concat();
        curve[curve.len() - 2..]
            .iter()
            .map(|(at, _)| *at)
            .collect::<Vec<_>>()
    };

    assert_eq!(last_two(FIRST), [230, 240]);
    assert_eq!(last_two(FIRST + 2)[1], 240);
    assert_eq!(last_two(FIRST + 2)[0], 180);
}

#[test]
fn a_missed_second_parts_a_step() {
    // Goal: no level reaches across a second that was not read.
    // Method: miss one in the middle of a block that holds one level.
    let missed = |second| (second != 90).then_some(4.0);
    let panel = chart(FIRST, &[("Mac", &missed)]);

    let curves = curves(&panel);

    assert_eq!(curves[0].len(), 2);
    assert_eq!(curves[0][0].last(), Some(&(90, 4.0)));
    assert_eq!(curves[0][1][0], (91, 4.0));
}

/// Two Apps under the Mac, one of which runs only from second 74 to second 104.
fn stack() -> Panel {
    let build = |second: u64| (74..104).contains(&second).then_some(8.0);
    let mail = |_| Some(1.0);
    let mac = |second: u64| Some(1.5 + build(second).unwrap_or(0.0));
    let mut panel = chart(FIRST, &[("Mail", &mail), ("Build", &build), ("Mac", &mac)]);
    panel.stack = Some(true);
    panel.lines[2].stack = Some(false);
    panel
}

#[test]
fn a_stack_shares_the_macs_steps_and_leaves_out_an_app_that_did_not_run() {
    // Goal: the layers name the App that made a step, and none stands at zero for it elsewhere.
    // Method: an App that runs for as long as the Mac's step lasts.
    let curves = curves(&stack());

    assert_eq!(curves[1], [vec![(74, 9.0), (104, 9.0)]]);
    assert_eq!(curves[2][0][4..6], [(74, 9.5), (104, 9.5)]);
    assert_eq!(curves[0][0].len(), curves[2][0].len());
}

#[test]
fn an_app_that_ran_for_part_of_a_step_gives_its_work_over_all_of_it() {
    // Goal: the layers of a step add up to the Mac whichever of them came and went inside it.
    // Method: one App hands its work to another in the middle of a level the Mac held.
    let early = |second: u64| (second < 90).then_some(4.0);
    let late = |second: u64| (second >= 90).then_some(4.0);
    let mac = |_| Some(4.0);
    let mut panel = chart(FIRST, &[("Early", &early), ("Late", &late), ("Mac", &mac)]);
    panel.stack = Some(true);
    panel.lines[2].stack = Some(false);

    let curves = curves(&panel);

    assert_eq!(curves[0][0][2..4], [(60, 2.0), (120, 2.0)]);
    assert_eq!(curves[1][0][..2], [(60, 4.0), (120, 4.0)]);
}

#[test]
fn no_step_of_a_stack_crosses_seconds_only_some_of_it_read() {
    // Goal: neither the Mac's line nor its Apps draw a level over seconds they did not read.
    // Method: miss ten seconds of the Mac's line in one block and of every App in another.
    let mail = |second: u64| (!(140..150).contains(&second)).then_some(1.0);
    let mac = |second: u64| (!(80..90).contains(&second)).then_some(1.5);
    let mut panel = chart(FIRST, &[("Mail", &mail), ("Mac", &mac)]);
    panel.stack = Some(true);
    panel.lines[1].stack = Some(false);

    let curves = curves(&panel);

    let crossed = |curves: &[Drawn], gap: std::ops::Range<u64>| {
        let level = |curve: &Drawn| curve[0].0 < gap.end && curve[curve.len() - 1].0 > gap.start;
        curves.iter().any(level)
    };
    assert!(crossed(&curves[0], 80..90));
    assert!(!crossed(&curves[0], 140..150));
    assert!(!crossed(&curves[1], 80..90));
    assert!(crossed(&curves[1], 140..150));
}

#[test]
fn a_step_under_the_pointer_says_when_it_began_and_ended() {
    // Goal: a hover anywhere on a step gives the whole of it.
    // Method: point at a second in the middle of the build.
    let panel = chart(FIRST, &[("Mac", A_BUILD)]);

    let step = stretch_at((&panel, 0), WIDTH, FIRST + 90).unwrap();

    assert_eq!(step.seconds, FIRST + 74..FIRST + 104);
    assert_eq!(step.value.to_bits(), 9.0_f32.to_bits());
}

#[test]
fn an_idle_spell_longer_than_a_point_parts_a_step() {
    // Goal: a level says nothing of a time with nothing to measure, as where a disk rests.
    // Method: thirty idle seconds in the middle of a block.
    let active = |second: u64| (!(80..110).contains(&second)).then_some(4.0);
    let mut panel = chart(FIRST, &[("Latency", &active)]);
    panel.lines[0].idle = (80..110).collect();

    let curves = curves(&panel);

    assert_eq!(curves[0].len(), 2);
    assert_eq!(curves[0][0].last(), Some(&(80, 4.0)));
    assert_eq!(curves[0][1][0], (110, 4.0));
}
