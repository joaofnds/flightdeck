use gpui::px;

use super::{
    Highest, LineFacts, highest_level, line_facts, line_highs, line_mean, line_reads,
    line_stretches, share,
};
use crate::charts::TimeWindow;
use crate::data::{LineReach, Panel, Peak, Thinning};

/// A second every span starts on.
const FIRST: u64 = 3600;
/// Room to draw each of twenty seconds as its own point.
const WIDE: f32 = 400.0;
/// Room for a point every five seconds of twenty.
const NARROW: f32 = 20.0;

/// A chart of twenty seconds from `FIRST` whose one line holds `readings`, each beside the second
/// it was taken in.
fn chart(readings: &[(u16, Option<f32>)]) -> Panel {
    let (positions, values): (Vec<_>, Vec<_>) = readings
        .iter()
        .map(|(second, value)| ((f32::from(*second) + 0.3) / 20.0, *value))
        .unzip();
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "power", "title": "Power", "unit": "W", "positions": positions,
        "lines": [{"name": "Whole Mac", "color": "#ffffff", "values": values}]
    }))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: FIRST,
        span: 20,
    });
    panel
}

#[test]
fn a_line_comes_to_the_mean_of_what_was_read_and_not_of_what_was_missed() {
    // Goal: a second nobody read counts neither as a zero nor as a second read.
    // Method: read 2, a gap, 4 and 0, and leave the other sixteen seconds out.
    let panel = chart(&[(0, Some(2.0)), (1, None), (2, Some(4.0)), (3, Some(0.0))]);

    let facts = line_facts(&panel, 0, px(WIDE));

    assert_eq!(
        facts,
        LineFacts {
            mean: Some(2.0),
            highest: Some(Highest {
                value: 4.0,
                seconds: 1,
                second: FIRST + 2,
                level_seconds: 1,
            }),
            seconds_read: 3,
        }
    );
}

#[test]
fn a_point_counts_for_the_seconds_the_recording_holds_of_it() {
    // Goal: a Mac that slept through most of a long span does not have the seconds it was awake
    // count for all of it. Method: read 1 and 7 over two spans of ten seconds, the recording
    // holding all of the first and two seconds of the second.
    let mut panel = chart(&[(0, Some(1.0)), (10, Some(7.0))]);
    panel.thinning = Some(Thinning {
        detail_first: FIRST + 20,
        seconds: 10,
    });
    panel.recorded = Some(vec![10, 2].into());

    assert_eq!(line_mean(&panel, 0), Some(2.0));
    let facts = line_facts(&panel, 0, px(WIDE));
    assert_eq!((facts.mean, facts.seconds_read), (Some(2.0), 12));
    let recorded = line_reads(&panel, 0)
        .iter()
        .map(|read| read.recorded)
        .collect::<Vec<_>>();
    assert_eq!(recorded, [10, 2]);
}

#[test]
fn a_process_counts_as_nothing_used_in_the_seconds_it_was_not_running() {
    // Goal: the heading of a graph of one process agrees with the table's mean over the range.
    // Method: read a process at 3 in one second, as not running in the next, and miss a third.
    let mut panel = chart(&[(0, Some(3.0)), (1, None), (2, None)]);
    panel.lines[0].absent = vec![1];

    assert_eq!(line_mean(&panel, 0), Some(1.5));
    let facts = line_facts(&panel, 0, px(WIDE));
    assert_eq!(facts.mean, Some(1.5));
}

#[test]
fn a_process_that_gave_no_reading_used_nobody_knows_how_much() {
    // Goal: a process whose memory macOS never gave has no mean of zero, and one that gave it
    // until its last second keeps the mean the table gives. Method: read neither of two seconds of
    // a process that ran in the second one alone, then the first of two it ran in.
    let mut panel = chart(&[(0, None), (1, None)]);
    (panel.lines[0].absent, panel.lines[0].unread) = (vec![0], vec![1]);

    assert_eq!(line_facts(&panel, 0, px(WIDE)), LineFacts::default());
    assert_eq!(line_mean(&panel, 0), None);

    panel.lines[0].values[0] = Some(3.0);
    panel.lines[0].absent.clear();
    assert_eq!(line_mean(&panel, 0), Some(1.5));
}

#[test]
fn a_chart_with_no_reading_comes_to_nothing() {
    // Goal: words beside an empty chart have no number to give.
    // Method: read a chart without points, one whose only point was missed, and a line the chart
    // does not have.
    let empty = LineFacts::default();

    assert_eq!(line_facts(&chart(&[]), 0, px(WIDE)), empty);
    assert_eq!(line_facts(&chart(&[(4, None)]), 0, px(WIDE)), empty);
    assert_eq!(line_facts(&chart(&[(4, Some(1.0))]), 1, px(WIDE)), empty);
}

#[test]
fn the_highest_is_the_highest_point_the_chart_draws() {
    // Goal: the words name a height the reader can find on the line, not one second it hides.
    // Method: on a plot with a point every five seconds, a second of 50 stands among zeros, and
    // five seconds of 20 beat its mean of 10.
    let readings: Vec<_> = (0..20)
        .map(|second| match second {
            7 => (second, Some(50.0)),
            10..15 => (second, Some(20.0)),
            _ => (second, Some(0.0)),
        })
        .collect();

    let facts = line_facts(&chart(&readings), 0, px(NARROW));

    let highest = Highest {
        value: 20.0,
        seconds: 5,
        second: FIRST + 15,
        level_seconds: 5,
    };
    assert_eq!(facts.highest, Some(highest));
    assert_eq!(facts.mean, Some(7.5));
}

#[test]
fn the_highest_beside_a_missed_second_is_the_part_the_chart_draws_there() {
    // Goal: where a missed second breaks the line within a point, the words name the height of the
    // part that stands highest, as the chart draws it, and not a mean across the break.
    // Method: on a plot with a point every five seconds, read five of 30, then two of 50, miss one
    // and read two of 0.
    let readings: Vec<_> = (0..10)
        .map(|second| match second {
            0..5 => (second, Some(30.0)),
            5..7 => (second, Some(50.0)),
            7 => (second, None),
            _ => (second, Some(0.0)),
        })
        .collect();

    let facts = line_facts(&chart(&readings), 0, px(NARROW));

    let highest = Highest {
        value: 50.0,
        seconds: 2,
        second: FIRST + 7,
        level_seconds: 2,
    };
    assert_eq!(facts.highest, Some(highest));
}

#[test]
fn a_line_that_stays_as_high_as_it_reads_is_level_for_all_of_that_time() {
    // Goal: the words say how long a line stood at its highest, and not how long a point of it is.
    // Method: on a plot with a point every five seconds, read four points, the first three of
    // which read 20 where a reading has no decimals, and then with a second missed in the first.
    let level = |missed: Option<u16>| {
        let readings: Vec<_> = (0..20)
            .map(|second| {
                let value = [19.6, 20.2, 19.8, 3.0][usize::from(second / 5)];
                (second, (Some(second) != missed).then_some(value))
            })
            .collect();
        let panel = chart(&readings);
        let highest = line_facts(&panel, 0, px(NARROW)).highest.unwrap();
        highest_level((&panel, 0), px(NARROW), highest, |value| {
            format!("{value:.0}")
        })
    };

    let highest = Highest {
        value: 20.2,
        seconds: 5,
        second: FIRST + 10,
        level_seconds: 15,
    };
    assert_eq!(level(None), highest);
    let parted = Highest {
        level_seconds: 12,
        ..highest
    };
    assert_eq!(level(Some(2)), parted);
}

#[test]
fn a_second_or_a_lone_point_is_level_for_as_long_as_itself() {
    // Goal: neither a graph of seconds nor a peak between lower points is said to last. Method:
    // read two seconds of 20 among zeros on a plot that draws each second, then five seconds of 20
    // on one that draws a point every five.
    let level = |high: std::ops::Range<u16>, width: f32| {
        let value = |second| if high.contains(&second) { 20.0 } else { 0.0 };
        let readings: Vec<_> = (0..20)
            .map(|second| (second, Some(value(second))))
            .collect();
        let panel = chart(&readings);
        let highest = line_facts(&panel, 0, px(width)).highest.unwrap();
        let level = highest_level((&panel, 0), px(width), highest, |value| value.to_string());
        (level.second - FIRST, level.level_seconds)
    };

    assert_eq!(level(6..8, WIDE), (6, 1));
    assert_eq!(level(5..10, NARROW), (10, 5));
}

#[test]
fn a_point_the_chart_cuts_is_never_the_highest() {
    // Goal: the chart draws no mean of a span its range cuts, so the words name none.
    // Method: start the range two seconds into a span whose readings are the highest.
    let mut panel = chart(&[
        (0, Some(90.0)),
        (1, Some(90.0)),
        (4, Some(3.0)),
        (9, Some(1.0)),
    ]);
    panel.window = Some(TimeWindow {
        first: FIRST + 2,
        span: 20,
    });

    let facts = line_facts(&panel, 0, px(NARROW));

    assert_eq!(facts.highest.map(|highest| highest.value), Some(3.0));
}

#[test]
fn a_reading_too_long_for_the_plot_s_points_can_be_the_highest() {
    // Goal: the words name the peak of a short range of old readings, which a wide plot has room to
    // draw one by one.
    // Method: give three readings of ten seconds, the last of which the range cuts, to a plot with
    // room for each second.
    let mut panel = chart(&[(0, Some(1.0)), (10, Some(7.0)), (20, Some(9.0))]);
    panel.window = Some(TimeWindow {
        first: FIRST,
        span: 25,
    });
    panel.positions = Some(vec![0.012, 0.412, 0.812]);
    panel.thinning = Some(Thinning {
        detail_first: FIRST + 30,
        seconds: 10,
    });

    let facts = line_facts(&panel, 0, px(WIDE));

    let highest = Highest {
        value: 7.0,
        seconds: 10,
        second: FIRST + 20,
        level_seconds: 10,
    };
    assert_eq!(facts.highest, Some(highest));
}

#[test]
fn a_stretch_ends_at_a_missed_second_and_at_the_end_of_its_span() {
    // Goal: no stretch covers a second nobody read, and each is the mean of its own readings.
    // Method: on a plot with a point every five seconds, miss the third of ten seconds.
    let readings: Vec<_> = (0..10)
        .map(|second| (second, (second != 2).then(|| f32::from(second))))
        .collect();

    let stretches = line_stretches(&chart(&readings), 0, px(NARROW));

    let stretches: Vec<_> = stretches
        .into_iter()
        .map(|stretch| {
            let seconds = stretch.seconds;
            (seconds.start - FIRST..seconds.end - FIRST, stretch.value)
        })
        .collect();
    assert_eq!(stretches, [(0..2, 0.5), (3..5, 3.5), (5..10, 7.0)]);
}

#[test]
fn a_span_the_range_cuts_gives_no_stretch() {
    // Goal: a stretch at the edge never takes the color of a part of its span.
    // Method: start the range two seconds into a span.
    let readings: Vec<_> = (0..10).map(|second| (second, Some(1.0))).collect();
    let mut panel = chart(&readings);
    panel.window = Some(TimeWindow {
        first: FIRST + 2,
        span: 20,
    });

    let stretches = line_stretches(&panel, 0, px(NARROW));

    assert_eq!(stretches[0].seconds, FIRST + 5..FIRST + 10);
}

#[test]
fn the_power_a_battery_gives_stays_below_nothing_at_every_length_of_a_point() {
    // Goal: the mean of a battery's power says whether it filled or drained, and says the same
    // over a range whose points are seconds as over one whose points are the mean of a few.
    // Method: drain a battery at 2 W, then at 6 W, on a plot that draws each second apart and on
    // one that does not.
    let panel = chart(&[(0, Some(-2.0)), (1, Some(-6.0))]);

    let means = [WIDE, NARROW].map(|width| line_facts(&panel, 0, px(width)).mean);

    assert_eq!(means, [Some(-4.0); 2]);
}

#[test]
fn a_reading_reaches_its_highest_second_where_the_recording_kept_one() {
    // Goal: words beside a graph can say how far a line went and not only how far its means did.
    // Method: read a second whose high lies before the chart's first, one whose own high another
    // run's clock puts before it, one with a high of its own, and one without, and then the same
    // line with none kept.
    let mut panel = chart(&[
        (4, Some(1.0)),
        (5, Some(2.0)),
        (6, Some(3.0)),
        (7, Some(4.0)),
    ]);
    let high = |high: f64, second: u64| {
        let peak = Peak {
            wall_second: second,
            run: [1; 16],
            part: 0,
            tick: 0,
        };
        Some(LineReach { high, peak })
    };
    panel.lines[0].extremes = Some(
        vec![
            high(7.0, FIRST - 1),
            high(9.0, FIRST),
            high(8.0, FIRST + 6),
            None,
        ]
        .into(),
    );

    let highs: Vec<_> = line_highs(&panel, 0)
        .into_iter()
        .map(|high| (high.seconds, high.value.to_bits()))
        .collect();

    let second = |second: u64| FIRST + second..FIRST + second + 1;
    assert_eq!(
        highs,
        [
            (second(4), 1.0_f32.to_bits()),
            (second(5), 9.0_f32.to_bits()),
            (second(6), 8.0_f32.to_bits()),
            (second(7), 4.0_f32.to_bits()),
        ]
    );
    panel.lines[0].extremes = None;
    assert_eq!(line_highs(&panel, 0), []);
}

#[test]
fn a_part_is_between_none_and_all_of_its_whole() {
    // Goal: counters read a moment apart never say an App did more than the Mac, and an idle Mac
    // divides by nothing.
    // Method: ask for a half, for more than the whole, and for a part of nothing.
    assert_eq!(share(1.0, 2.0).to_bits(), 0.5_f32.to_bits());
    assert_eq!(share(3.0, 2.0).to_bits(), 1.0_f32.to_bits());
    assert_eq!(share(1.0, 0.0).to_bits(), 0.0_f32.to_bits());
}
