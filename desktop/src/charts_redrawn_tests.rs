use std::ops::Range;

use gpui::px;
use serde_json::json;

use super::redrawn;
use crate::charts::board::BoardForm;
use crate::charts::content::Content;
use crate::charts::content::tests::{panel_of, whole};
use crate::charts::cores::CoreLevel;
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

/// Two cores over the minute, on a plot `width` points wide. The first reads `readings`, and the
/// second is a tenth busy all along.
fn cores(readings: &[Option<f32>], width: f32) -> Content {
    let mut panel = panel_of(&json!({
        "id": "cores", "title": "Cores", "unit": "%",
        "lines": [
            {"name": "Core 1", "color": BLUE, "values": readings},
            {"name": "Core 2", "color": BLUE, "values": vec![10.0; 60]},
        ],
    }));
    let level = CoreLevel {
        name: "Super".into(),
        cores: 2,
    };
    panel.board.form = BoardForm::Cores(vec![level]);
    whole((&panel, Look::Page), px(width))
}

#[test]
fn a_cell_that_leaves_comes_or_turns_is_redrawn() {
    // Goal: a graph of cells that loses a column for a second, as the cores' once did at both
    // ends, does not pass for one that goes on. Method: change one core's reading at both ends of
    // the minute, once to none and once to another, and compare each way round.
    let full = vec![Some(40.0); 60];
    let mut cut = full.clone();
    (cut[0], cut[59]) = (None, None);
    let mut busier = full.clone();
    (busier[0], busier[59]) = (Some(90.0), Some(90.0));
    let [full, cut, busier] = [full, cut, busier].map(|readings| cores(&readings, 480.0));

    assert_eq!(redrawn(&full, &full, &SEEN), 0);
    assert_eq!(redrawn(&full, &cut, &SEEN), 2);
    assert_eq!(redrawn(&cut, &full, &SEEN), 2);
    assert_eq!(redrawn(&full, &busier, &SEEN), 2);
    assert_eq!(redrawn(&full, &cut, &(1001.0..1059.0)), 0);
}

#[test]
fn cells_of_less_than_a_pixel_are_compared_a_pixel_at_a_time() {
    // Goal: comparing a graph of a day costs no more than the graph is wide. Method: draw the
    // minute 32 pixels wide, two seconds a pixel, in cells a few pixels wide, and lose the second
    // half of it. The pixel between two cells is empty either way.
    let full = vec![Some(40.0); 60];
    let mut half = full.clone();
    half[30..].fill(None);

    let [full, half] = [full, half].map(|readings| cores(&readings, 16.0));

    let changed = redrawn(&full, &half, &SEEN);
    assert_eq!(changed % 2, 0);
    assert!((15..=30).contains(&changed), "{changed}");
}
