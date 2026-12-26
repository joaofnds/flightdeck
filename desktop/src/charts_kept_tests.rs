//! Goal: a picture keeps every second that looks the same, and none that does not.
//! Method: each test draws thirty seconds of a chart, then the thirty a second later with a reading
//! more, and asks up to which second the two are alike.
use gpui::px;
use serde_json::{Value, json};

use super::kept_until;
use crate::charts::content::tests::panel_of;
use crate::charts::content::{Content, Strip, View};
use crate::live_plot::Look;
use crate::live_plot::time::seconds_f64;

const BLUE: &str = "#4080c0";
const AMBER: &str = "#c08040";
const GREEN: &str = "#40c080";

/// Readings that turn from second to second and stay under 25, from the second `start` of a minute
/// up to `end`, and none in the rest of it.
fn turning(start: usize, end: usize) -> Vec<Option<f32>> {
    let reading = |second: u16| f32::from(second * 7 % 23) + 1.0;
    let readings = (0..60_u16).map(|second| Some(reading(second)));
    let mut readings: Vec<_> = readings.collect();
    readings[..start].fill(None);
    readings[end..].fill(None);
    readings
}

fn app(color: &str, values: &[Option<f32>]) -> Value {
    json!({"name": color, "color": color, "values": values})
}

/// What a stack of `apps`, the lowest first, draws of the thirty seconds up to the second `read` of
/// its minute.
fn stack(apps: &[Value], read: u64) -> Content {
    drawn(
        &json!({"id": "apps", "title": "Apps", "unit": "%", "stack": true, "lines": apps}),
        read,
    )
}

fn drawn(panel: &Value, read: u64) -> Content {
    let read = 1000 + read;
    let seconds = seconds_f64(read) - 30.0..seconds_f64(read);
    let strip = Strip::around(&seconds, (8.0, px(100.0), 2.0));
    let view = View { seconds, read };
    Content::of((&panel_of(panel), Look::Page), (strip, &view), 10)
}

#[test]
fn a_chart_that_moves_on_keeps_all_but_the_last_point_it_had() {
    let apps = |end| [app(BLUE, &turning(0, end)), app(AMBER, &turning(0, end))];

    let kept = kept_until(&stack(&apps(40), 40), &stack(&apps(41), 41));

    assert_eq!(kept, Some(1039));
}

#[test]
fn an_app_that_starts_leaves_what_was_before_it() {
    // Goal: a Mac that starts an App every second draws no chart whole each time. Method: start one
    // between two others at the last second, once unread until then and once at nothing.
    let apps = |end| [app(BLUE, &turning(0, end)), app(AMBER, &turning(0, end))];
    let last = stack(&apps(40), 40);
    let [low, high] = apps(41);
    let mut nothing = turning(40, 41);
    nothing[..40].fill(Some(0.0));

    let unread = stack(
        &[low.clone(), app(GREEN, &turning(40, 41)), high.clone()],
        41,
    );
    let unused = stack(&[low, app(GREEN, &nothing), high], 41);

    assert_eq!(kept_until(&last, &unread), Some(1039));
    assert_eq!(kept_until(&last, &unused), Some(1039));
}

#[test]
fn an_app_gone_from_the_chart_leaves_only_what_was_before_it() {
    let low = |end| app(BLUE, &turning(0, end));
    let last = stack(&[low(40), app(GREEN, &turning(25, 30))], 40);

    let kept = kept_until(&last, &stack(&[low(41)], 41));

    assert_eq!(kept, Some(1025));
}

#[test]
fn an_app_out_of_view_changes_nothing() {
    let low = |end| app(BLUE, &turning(0, end));
    let last = stack(&[low(40), app(GREEN, &turning(5, 9))], 40);

    let kept = kept_until(&last, &stack(&[low(41)], 41));

    assert_eq!(kept, Some(1039));
}

#[test]
fn a_chart_in_another_color_or_to_another_scale_keeps_nothing() {
    let last = stack(&[app(BLUE, &turning(0, 40))], 40);
    let mut high = turning(0, 41);
    high[40] = Some(900.0);

    let colored = stack(&[app(AMBER, &turning(0, 41))], 41);
    let scaled = stack(&[app(BLUE, &high)], 41);

    assert_eq!(kept_until(&last, &colored), None);
    assert_eq!(kept_until(&last, &scaled), None);
}

#[test]
fn a_line_at_nothing_in_another_color_is_drawn_again() {
    // A layer without a height draws nothing, and the line over a stack draws at any.
    let whole = |color, end| {
        let mut values = vec![None; 60];
        values[..end].fill(Some(0.0));
        let mut whole = app(color, &values);
        whole["stack"] = json!(false);
        whole
    };
    let last = stack(&[app(BLUE, &turning(0, 40)), whole(AMBER, 40)], 40);

    let kept = kept_until(
        &last,
        &stack(&[app(BLUE, &turning(0, 41)), whole(GREEN, 41)], 41),
    );

    assert_eq!(kept, None);
}

#[test]
fn seconds_the_last_picture_left_blank_are_drawn() {
    // Goal: a reading that comes late shows. Method: draw forty seconds of which the last five were
    // yet to be read, then all of them.
    let line = json!({
        "id": "cpu", "title": "CPU", "unit": "%", "lines": [app(BLUE, &turning(0, 60))],
    });
    let mut last = drawn(&line, 40);
    last.read = 1035;

    assert_eq!(kept_until(&last, &drawn(&line, 40)), Some(1035));
}

#[test]
fn times_at_other_seconds_are_drawn_again() {
    let line = json!({
        "id": "cpu", "title": "CPU", "unit": "%", "lines": [app(BLUE, &turning(0, 60))],
    });
    let last = drawn(&line, 40);
    let mut next = drawn(&line, 40);
    next.ticks.retain(|tick| *tick != 1020);

    assert_eq!(kept_until(&last, &next), Some(1020));
    assert_eq!(kept_until(&next, &last), Some(1020));
}

#[test]
fn a_smaller_plot_keeps_nothing_of_a_larger_one() {
    let line = json!({
        "id": "cpu", "title": "CPU", "unit": "%", "lines": [app(BLUE, &turning(0, 60))],
    });
    let last = drawn(&line, 40);
    let mut next = drawn(&line, 40);
    next.strip.height = px(90.0);

    assert_eq!(kept_until(&last, &next), None);
}
