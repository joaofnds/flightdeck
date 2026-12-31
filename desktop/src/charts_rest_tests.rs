//! Goal: the layers of a stack add up to its whole wherever its owners do not pass it.
//! Method: each test reads a minute in which the whole follows its owner a second late, so that the
//! owner passes it in every other second.
use gpui::{Pixels, px};
use serde_json::json;

use super::*;
use crate::charts::content::tests::{panel_of, whole};
use crate::charts::facts::{line_facts, line_mean};
use crate::charts::trend::span_read;
use crate::data::Peak;
use crate::live_plot::Look;

const FIRST: u64 = 1000;
const NEWEST: u64 = FIRST + 59;
/// The width of a plot that draws the mean of several seconds at each point.
const WIDTH: Pixels = px(60.0);
const REST: usize = 2;

/// A stack of one owner, all the others and the rest under the whole, of which every other second
/// reads `early` and the ones between them `late`, each the owner's reading and the whole's.
fn stack(early: (f32, f32), late: (f32, f32)) -> Panel {
    let seconds = |of: fn((f32, f32)) -> f32| [of(early), of(late)].repeat(30);
    let layer =
        |name: &str, values: Vec<f32>| json!({"name": name, "color": "#4080c0", "values": values});
    let mut mac = layer("Whole Mac", seconds(|(_, whole)| whole));
    mac["stack"] = json!(false);
    let mut panel = panel_of(&json!({
        "id": "power", "title": "Power", "unit": "W", "stack": true,
        "lines": [
            layer("rustc", seconds(|(owner, _)| owner)),
            layer("Other apps", vec![0.0; 60]),
            layer("Rest of the Mac", seconds(|(owner, whole)| rest_of(whole, owner))),
            mac,
        ],
    }));
    panel.board.owners.count = 1;
    let places = (FIRST..=NEWEST).map(|second| Peak {
        wall_second: second,
        run: [0; 16],
        part: 0,
        tick: second,
    });
    panel.places = Some(places.collect());
    panel
}

/// Where each point of line `line` of `panel` ends, up the plot.
fn tops(panel: &Panel, line: usize) -> Vec<f32> {
    let content = whole((panel, Look::Page), WIDTH);
    let traces = content.traces().iter().filter(|trace| trace.line == line);
    traces
        .flat_map(|trace| trace.dots.iter().map(|dot| dot.top))
        .collect()
}

#[test]
fn the_layers_of_a_point_end_at_the_line_of_the_whole() {
    // Goal: no layer stands over the white line, which reads the most the Mac did.
    // Method: the owner reads 30 in the seconds the whole reads 10, and nothing where it reads 40,
    // so the seconds alone would leave a mean of 20 over the owner's 15.
    let panel = stack((30.0, 10.0), (0.0, 40.0));

    let layers = tops(&panel, REST);

    assert!(layers.len() < 60);
    assert_eq!(layers, tops(&panel, REST + 1));
}

#[test]
fn owners_that_pass_the_whole_over_a_point_leave_no_layer() {
    // Goal: a layer of nothing is not drawn below the owners it stands on.
    // Method: the owner's mean is 30 and the whole's 20.
    let panel = stack((60.0, 10.0), (0.0, 30.0));

    assert_eq!(tops(&panel, REST), tops(&panel, 0));
}

#[test]
fn the_averages_of_a_point_add_up_to_the_whole_s() {
    // Goal: the rows of a card add up to the row of the whole over them. Method: ask for the mean
    // of the point around one second, which holds as many of the early seconds as of the late.
    let panel = stack((30.0, 10.0), (0.0, 40.0));
    let mean = |line| span_read((&panel, line), px(72.0), (NEWEST, FIRST + 30));

    let rest = mean(REST).unwrap().mean;

    let whole = mean(REST + 1).unwrap().mean;
    let owner = mean(0).unwrap().mean;
    assert!(
        (rest - (whole - owner)).abs() < 0.001,
        "{rest} of {whole} and {owner}"
    );
}

#[test]
fn the_means_of_a_range_add_up_to_the_whole_s() {
    // Goal: the rows of a key of averages add up to the heading over them.
    let panel = stack((30.0, 10.0), (0.0, 40.0));

    assert_eq!(line_mean(&panel, REST), Some(10.0));
    assert_eq!(line_facts(&panel, REST, WIDTH).mean, Some(10.0));
}

#[test]
fn a_stack_of_everyone_leaves_nothing() {
    // Goal: the layer of all the others keeps its own readings where the stack ends at what
    // everyone used. Method: take the layer of the rest away.
    let mut panel = stack((30.0, 30.0), (10.0, 10.0));
    panel.lines.remove(REST);

    assert_eq!(panel.rest_layer(), None);
    assert_eq!(line_mean(&panel, 1), Some(0.0));
}
