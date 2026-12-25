//! Goal: a picture of a stretch of time shows what the next one shows wherever nothing new came,
//! so a chart that moves never changes what the user already sees.
//! Method: each test gives a minute of readings and compares what two stretches of it draw.
use gpui::px;

use super::*;
use crate::charts::TimeWindow;
use crate::charts::redrawn::redrawn;

/// The first second of the minute the tests chart.
const FIRST: u64 = 1000;

/// The chart `json` describes, 60 readings a line, one a second from `FIRST` on, whose values stand
/// on a scale to 100.
pub(crate) fn panel_of(json: &serde_json::Value) -> Panel {
    let mut panel: Panel = serde_json::from_value(json.clone()).unwrap();
    panel.window = Some(TimeWindow {
        first: FIRST,
        span: 60,
    });
    panel.board.top_min = 100.0;
    let middle = |second: u8| (f32::from(second) + 0.5) / 60.0;
    panel.positions.get_or_insert((0..60).map(middle).collect());
    panel
}

/// A time every ten seconds, on its way past.
const PASSING: Times = Times {
    every_seconds: 10,
    stand: false,
};

/// What the minute of `panel` draws on a plot 120 points wide and 100 tall, two points a second and
/// two pixels a point.
pub(in crate::charts) fn minute(panel: &Panel, look: Look) -> Content {
    whole((panel, look), px(120.0))
}

/// What all of the window of `panel` draws on a plot `width` wide and 100 points tall, two pixels a
/// point.
pub(crate) fn whole((panel, look): (&Panel, Look), width: Pixels) -> Content {
    let window = panel.window.unwrap();
    let read = window.first + window.span;
    let view = View {
        seconds: seconds_f64(window.first)..seconds_f64(read),
        read,
    };
    let pixels_per_second = f64::from(f32::from(width)) * 2.0 / seconds_f64(window.span);
    let strip = Strip::around(&view.seconds, (pixels_per_second, px(100.0), 2.0));
    Content::of((panel, look), (strip, &view), PASSING)
}

/// A plot of forty seconds with room for a point each.
fn strip(view: &View) -> Strip {
    Strip::around(&view.seconds, (8.0, px(100.0), 2.0))
}

fn line(values: &[Option<f32>]) -> Panel {
    panel_of(&serde_json::json!({
        "id": "cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "Busy", "color": "#4080c0", "values": values}],
    }))
}

/// A minute of readings that turn from second to second.
fn varying() -> Vec<Option<f32>> {
    let readings = (0..60_u16).map(|second| f32::from(second * 37 % 101));
    readings.map(Some).collect()
}

/// What `panel` draws over the forty seconds from `start`, with every reading there is of them.
fn forty(panel: &Panel, start: f64) -> Content {
    forty_read(panel, start, FIRST + 60)
}

/// What `panel` draws over the forty seconds from `start` of the readings before `read`.
fn forty_read(panel: &Panel, start: f64, read: u64) -> Content {
    let seconds = start..start + 40.0;
    let view = View { seconds, read };
    Content::of((panel, Look::Page), (strip(&view), &view), PASSING)
}

#[test]
fn a_picture_begins_and_ends_past_what_it_is_drawn_for_on_a_whole_pixel() {
    let view = 1000.3..1060.3;
    let strip = Strip::around(&view, (7.93, px(100.0), 2.0));

    assert!(strip.covers(&view));
    assert_eq!((strip.first, strip.end), (999, 1061));
    assert_eq!(strip.origin().fract().to_bits(), 0.0_f64.to_bits());
    assert_eq!(strip.pixels(px(100.0)).unwrap()[1], 200);
}

#[test]
fn a_chart_that_moved_on_draws_the_seconds_it_still_shows_as_it_did() {
    // Goal: nothing at the left edge changes as seconds leave there, and nothing changes shape as
    // the next readings come. Method: draw forty seconds, then the forty a while later with ten
    // readings more.
    let mut values = varying();
    values[45..].fill(None);
    let before = line(&values);
    let after = line(&varying());

    let (before, after) = (forty(&before, 1000.0), forty(&after, 1003.5));

    assert_eq!(redrawn(&before, &after, &(1003.5..1040.0)), 0);
}

#[test]
fn a_reading_past_what_a_picture_draws_leaves_its_content_as_it_is() {
    // Goal: a new reading draws no picture again that already has all it shows. Method: draw forty
    // seconds without and with the readings well past them.
    let whole = varying();
    let mut early = whole.clone();
    early[50..].fill(None);

    assert_eq!(forty(&line(&early), 1000.0), forty(&line(&whole), 1000.0));
}

#[test]
fn a_reading_that_comes_late_fills_a_blank_and_changes_nothing_before_it() {
    // Goal: a graph that moved past its last reading leaves the seconds after it empty, so that
    // none of them is drawn twice. Method: draw forty seconds of which the last five are yet to be
    // read whole, with a reading of them that would change, and then with all of them.
    let whole = varying();
    let mut early = whole.clone();
    early[36] = Some(9_000.0);
    early[37..].fill(None);

    let before = forty_read(&line(&early), 1000.0, 1035);
    let after = forty(&line(&whole), 1000.0);

    assert_eq!(before.scale, after.scale);
    assert_eq!(redrawn(&before, &after, &(1000.0..1035.0)), 0);
}

#[test]
fn a_scale_holds_the_seconds_in_view_and_no_others() {
    let mut values = vec![Some(20.0); 60];
    values[5] = Some(900.0);
    let panel = line(&values);

    let limits = |start: f64| forty(&panel, start).scale.unwrap().maximum;

    assert!(limits(1000.0) >= 900.0);
    assert_eq!(limits(1010.0).to_bits(), 100.0_f32.to_bits());
}

#[test]
fn a_curve_too_narrow_to_follow_draws_level_at_its_mean() {
    // Goal: a Mac that wakes for a moment draws a column and no needle. Method: read one second,
    // which is two points wide.
    let mut values = vec![None; 60];
    values[31] = Some(40.0);
    let content = minute(&line(&values), Look::Mini);

    let points = content.traces[0].points(&content);

    let end = content.strip.x(1032);
    let across: Vec<Pixels> = points.iter().map(|sample| sample.top.x).collect();
    assert_eq!(across, [end - CURVE_WIDTH_MIN, end]);
    for sample in points {
        assert!((f32::from(sample.top.y) - 60.0).abs() < 0.01, "{sample:?}");
    }
}

#[test]
fn each_second_with_a_label_has_a_line_down_the_plot() {
    let content = minute(&line(&[Some(1.0); 60]), Look::Page);

    assert_eq!(content.ticks, [1000, 1010, 1020, 1030, 1040, 1050, 1060]);
    let labelled: Vec<u64> = content.labels.iter().map(|(second, _)| *second).collect();
    assert!(content.ticks.iter().all(|second| labelled.contains(second)));
    assert!(!minute(&line(&[Some(1.0); 60]), Look::Mini).labelled());
}

#[test]
fn a_time_an_end_would_cut_is_left_out_only_where_the_plot_stands() {
    // Goal: no half of a time stays at an end of a plot that stands, and none that passes a moving
    // one comes or goes at once.
    // Method: label forty seconds, whose first and last have a time each half past an end.
    let view = View {
        seconds: 1000.0..1040.0,
        read: 1040,
    };
    let labelled = |stand: bool| {
        let times = Times { stand, ..PASSING };
        let panel = line(&varying());
        let content = Content::of((&panel, Look::Page), (strip(&view), &view), times);
        let labels = content.labels.into_iter().map(|(second, _)| second);
        labels
            .filter(|second| (1000..=1040).contains(second))
            .collect::<Vec<_>>()
    };

    assert_eq!(labelled(true), [1010, 1020, 1030]);
    assert_eq!(labelled(false), [1000, 1010, 1020, 1030, 1040]);
}
