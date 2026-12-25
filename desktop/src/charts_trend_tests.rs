use gpui::{Pixels, px};
use serde_json::json;

use super::{SpanRead, span_read};
use crate::charts::TimeWindow;
use crate::data::{Panel, Peak};

/// The first second of the window, and of the readings.
const FIRST: u64 = 120;
/// A plot that over fifteen minutes draws a point for every fifteen seconds.
const WIDTH: Pixels = px(270.0);
/// A whole span of that plot, in the middle of the readings.
const SPAN: std::ops::Range<u64> = 135..150;
const NEWEST: u64 = 164;

/// The highest reading behind the point around `second` and when it was read.
fn highest_at(panel: &Panel, width: Pixels, (newest, second): (u64, u64)) -> Option<(f32, u64)> {
    span_read((panel, 0), width, (newest, second))?.highest
}

/// A line of 20 in each second from `FIRST` to `NEWEST`, but for `spikes`.
fn panel(spikes: &[(u64, f32)]) -> Panel {
    let seconds = FIRST..=NEWEST;
    let values: Vec<f32> = seconds
        .clone()
        .map(|second| {
            let spike = spikes.iter().find(|(at, _)| *at == second);
            spike.map_or(20.0, |(_, value)| *value)
        })
        .collect();
    let mut panel: Panel = serde_json::from_value(json!({
        "id": "board-cpu", "title": "Processor", "unit": "cores",
        "lines": [{"name": "Whole Mac", "color": "#ffffff", "values": values}],
    }))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: FIRST,
        span: 900,
    });
    panel.places = Some(
        seconds
            .map(|second| Peak {
                wall_second: second,
                run: [0; 16],
                part: 0,
                tick: second,
            })
            .collect(),
    );
    panel
}

#[test]
fn a_point_that_averages_a_spike_away_still_names_it_and_its_second() {
    // Goal: a pointer beside a spike learns how high it went, though the line draws its mean.
    // Method: put three high seconds in a span and a higher one before it, and ask at another
    // second of the span.
    let panel = panel(&[(133, 110.0), (140, 90.0), (141, 100.0), (142, 100.0)]);

    let highest = highest_at(&panel, WIDTH, (NEWEST, SPAN.end - 1));

    assert_eq!(highest, Some((100.0, 141)));
}

#[test]
fn a_point_says_the_mean_the_line_stands_at() {
    // Goal: a pointer beside a spike learns where the line it points at stands and over how long.
    // Method: raise three of a span's fifteen seconds from 20 to 95.
    let panel = panel(&[(140, 95.0), (141, 95.0), (142, 95.0)]);

    let read = span_read((&panel, 0), WIDTH, (NEWEST, 140));

    let expected = SpanRead {
        mean: 35.0,
        highest: Some((95.0, 140)),
        seconds: SPAN.end - SPAN.start,
    };
    assert_eq!(read, Some(expected));
}

#[test]
fn a_span_still_being_read_names_no_highest() {
    // Goal: a highest reading doesn't change under a pointer that rests on it.
    // Method: ask at the same second with the span's last second read, and one before it.
    let panel = panel(&[(140, 90.0)]);
    let highest = |newest| highest_at(&panel, WIDTH, (newest, 140));

    assert_eq!(highest(SPAN.end - 1), Some((90.0, 140)));
    assert_eq!(highest(SPAN.end - 2), None);
}

#[test]
fn a_point_that_is_one_reading_names_no_highest() {
    // Goal: a tooltip doesn't repeat the reading above it.
    // Method: widen the plot until each second has a point of its own.
    let panel = panel(&[(140, 90.0)]);

    assert_eq!(highest_at(&panel, px(3600.0), (NEWEST, 140)), None);
}

#[test]
fn a_mean_or_a_sum_of_some_parts_is_never_called_the_highest_reading() {
    // Goal: what a tooltip calls the highest is a reading some second had, and it still says
    // where the line stands.
    // Method: turn one second of the span into a mean, and then into a sum that lost a part.
    let mut combined = panel(&[(140, 90.0)]);
    combined.lines[0].combined = Some((FIRST..=NEWEST).map(|second| second == 145).collect());
    let mut partial = panel(&[(140, 90.0)]);
    let lost = recording_files::read::Evidence {
        measured: 1,
        missing: 1,
        ..Default::default()
    };
    partial.lines[0].losses.push((25, lost));

    for panel in [&combined, &partial] {
        let read = span_read((panel, 0), WIDTH, (NEWEST, 140)).unwrap();
        assert_eq!(read.highest, None);
        assert!((read.mean - 74.0 / 3.0).abs() < 0.001); // 90 among fourteen seconds of 20
    }
}

#[test]
fn a_measured_zero_is_the_highest_of_a_span_of_zeros() {
    // Goal: a zero the Mac measured is not taken for a missing reading.
    // Method: read zero in every second of the span.
    let zeros: Vec<(u64, f32)> = SPAN.map(|second| (second, 0.0)).collect();
    let panel = panel(&zeros);

    assert_eq!(
        highest_at(&panel, WIDTH, (NEWEST, 140)),
        Some((0.0, SPAN.start))
    );
}
