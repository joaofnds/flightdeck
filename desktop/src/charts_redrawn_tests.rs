use std::ops::Range;

use gpui::px;
use serde_json::json;

use super::redrawn;
use crate::charts::content::Content;
use crate::charts::content::tests::{panel_of, whole};
use crate::data::Panel;
use crate::live_plot::Look;

/// All of the minute the tests chart.
const SEEN: Range<f64> = 1000.0..1060.0;
const BLUE: &str = "#4080c0";
const AMBER: &str = "#c08040";
const GREEN: &str = "#40c080";

/// What a stack of `layers` draws on a plot 100 points tall whose scale goes to 100, each layer as
/// its color and what it reads all minute, from the lowest up.
fn stack(layers: &[(&str, f32)]) -> Content {
    let layers = layers.iter().enumerate();
    let lines = layers.map(|(place, (color, reading))| {
        json!({"name": place.to_string(), "color": color, "values": vec![reading; 60]})
    });
    let lines: Vec<_> = lines.collect();
    drawn(&panel_of(&json!({
        "id": "apps", "title": "Apps", "unit": "%", "stack": true, "lines": lines,
    })))
}

fn drawn(panel: &Panel) -> Content {
    whole((panel, Look::Page), px(480.0))
}

#[test]
fn a_line_in_another_color_is_redrawn_all_along() {
    let line = |color: &str| {
        drawn(&panel_of(&json!({
            "id": "cpu", "title": "CPU", "unit": "%",
            "lines": [{"name": "Busy", "color": color, "values": vec![40.0; 60]}],
        })))
    };

    assert_eq!(redrawn(&line(BLUE), &line(AMBER), &SEEN), 60);
    assert_eq!(redrawn(&line(BLUE), &line(BLUE), &SEEN), 0);
}

#[test]
fn a_layer_in_another_color_is_redrawn_all_along() {
    let before = stack(&[(BLUE, 20.0), (AMBER, 30.0)]);
    let after = stack(&[(BLUE, 20.0), (GREEN, 30.0)]);

    assert_eq!(redrawn(&before, &after, &SEEN), 60);
}

#[test]
fn layers_that_trade_places_are_redrawn() {
    // Goal: an App that moves over another counts, though neither changes its color.
    let before = stack(&[(BLUE, 20.0), (AMBER, 20.0)]);
    let after = stack(&[(AMBER, 20.0), (BLUE, 20.0)]);

    assert_eq!(redrawn(&before, &after, &SEEN), 60);
}

#[test]
fn a_layer_too_low_to_be_seen_is_no_change() {
    // Goal: an App that gets a layer of its own once it reads enough to be seen repaints nothing.
    // Method: part a layer half a point high from the uppermost, then one two points high.
    let before = stack(&[(BLUE, 20.0), (AMBER, 30.0)]);

    let low = stack(&[(BLUE, 20.0), (AMBER, 29.5), (GREEN, 0.5)]);
    assert_eq!(redrawn(&before, &low, &SEEN), 0);

    let seen = stack(&[(BLUE, 20.0), (AMBER, 28.0), (GREEN, 2.0)]);
    assert_eq!(redrawn(&before, &seen, &SEEN), 60);
}

#[test]
fn a_layer_that_reads_nothing_is_no_change() {
    // Goal: an App out of view that keeps its layer, or loses it, repaints nothing.
    let before = stack(&[(GREEN, 0.0), (BLUE, 20.0), (AMBER, 30.0)]);
    let after = stack(&[(BLUE, 20.0), (AMBER, 30.0)]);

    assert_eq!(redrawn(&before, &after, &SEEN), 0);
}
