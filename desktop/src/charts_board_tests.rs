use gpui::px;
use serde_json::json;

use super::{BoardForm, BoardPlot, Condense, Limit, SEPARATOR};
use crate::charts::{CurveLook, Inspection, LeftEdge, Scale, TimeWindow, plot_scale};
use crate::data::Panel;

fn plot(limits: &[Limit], top_min: f32) -> BoardPlot {
    BoardPlot {
        limits: limits.to_vec(),
        top_min,
        all: None,
        installed: None,
        mirrored: false,
        form: BoardForm::Lines,
        alone: false,
        condense: Condense::Average,
    }
}

/// The scale of a tall `plot`, which labels each step.
fn stepped(plot: &BoardPlot, low: f32, high: f32) -> Scale {
    let mut scale = plot.scale(low, high);
    plot.label_steps(&mut scale);
    scale
}

fn scale(minimum: f32, maximum: f32, step: f32) -> Scale {
    Scale {
        minimum,
        maximum,
        step,
    }
}

#[test]
fn a_chart_ends_at_the_first_of_its_own_limits_that_holds_its_readings() {
    // Goal: a chart keeps the limits chosen for it, and a reading a stroke's width past the last
    // stays under it.
    // Method: read either side of each limit, and well past the last, where a round one takes over.
    let cores = plot(&[Limit::of(3.0, 1.0), Limit::of(6.0, 2.0)], 0.0);

    assert_eq!(stepped(&cores, 0.0, 0.2), scale(0.0, 3.0, 1.0));
    assert_eq!(stepped(&cores, 0.0, 2.8), scale(0.0, 3.0, 1.0));
    assert_eq!(stepped(&cores, 0.0, 2.9), scale(0.0, 6.0, 2.0));
    assert_eq!(stepped(&cores, 0.0, 6.05), scale(0.0, 6.0, 2.0));
    assert_eq!(stepped(&cores, 0.0, 7.0), scale(0.0, 8.0, 4.0));
}

#[test]
fn a_chart_without_limits_ends_at_a_round_one_and_never_below_its_lowest() {
    // Goal: small changes of an idle Mac don't fill the plot, and large readings end round.
    // Method: read zero, a value under the lowest top, and values at two powers of ten.
    let power = plot(&[], 10.0);

    assert_eq!(stepped(&power, 0.0, 0.0), scale(0.0, 10.0, 5.0));
    assert_eq!(stepped(&power, 0.0, 3.0), scale(0.0, 10.0, 5.0));
    assert_eq!(stepped(&power, 0.0, 14.0), scale(0.0, 15.0, 5.0));
    assert_eq!(stepped(&power, 0.0, 350.0), scale(0.0, 400.0, 200.0));
    assert_eq!(stepped(&plot(&[], 0.0), 0.0, 0.0), scale(0.0, 1.0, 0.5));
}

#[test]
fn a_peak_ends_clear_of_the_top() {
    // Goal: a peak that ends at the top edge looks cut off, so the chart ends further up.
    // Method: read just under each of several limits, and the lowest a chart may end at.
    let power = plot(&[], 10.0);

    assert_eq!(stepped(&power, 0.0, 99.0), scale(0.0, 120.0, 40.0));
    assert_eq!(stepped(&power, 0.0, 147.0), scale(0.0, 200.0, 100.0));
    assert_eq!(stepped(&power, 0.0, 9.9), scale(0.0, 12.0, 4.0));
    assert_eq!(stepped(&power, 0.0, 94.0), scale(0.0, 100.0, 50.0));
}

#[test]
fn a_mirrored_chart_gives_both_directions_the_same_scale() {
    // Goal: a byte in and a byte out take the same height.
    // Method: the direction below zero reaches further, so it sets both ends.
    let network = BoardPlot {
        mirrored: true,
        ..plot(&[], 0.1)
    };

    assert_eq!(network.scale(-14.0, 2.0), scale(-15.0, 15.0, 15.0));
    assert_eq!(network.scale(-14.0, 2.0).ticks().count(), 3);
}

#[test]
fn a_chart_ends_at_all_the_mac_has_whatever_its_layers_add_up_to() {
    // Goal: 18 cores never look like 30, however far a stalled second puts the Apps past them.
    // Method: read a second a little past all the cores, and one a third past them.
    let cores = BoardPlot {
        all: Some(Limit::of(18.0, 6.0)),
        ..plot(&[Limit::of(12.0, 4.0), Limit::of(18.0, 6.0)], 0.0)
    };

    assert_eq!(stepped(&cores, 0.0, 19.5), scale(0.0, 18.0, 6.0));
    assert_eq!(stepped(&cores, 0.0, 25.0), scale(0.0, 18.0, 6.0));
}

#[test]
fn a_chart_of_one_app_ends_no_further_than_the_mac() {
    // Goal: no graph of an 18 core Mac has a 20 core scale.
    // Method: draw an App that used most of the cores on its own scale, and one that used few.
    let alone = BoardPlot {
        all: Some(Limit::of(18.0, 6.0)),
        ..plot(&[], 0.1)
    };

    assert_eq!(stepped(&alone, 0.0, 16.0), scale(0.0, 18.0, 6.0));
    assert_eq!(stepped(&alone, 0.0, 17.9), scale(0.0, 18.0, 6.0));
    assert_eq!(stepped(&alone, 0.0, 1.3), scale(0.0, 1.5, 0.5));
}

#[test]
fn a_tall_plot_labels_each_step_and_a_mirrored_one_both_ways() {
    // Goal: the one large chart of a page has the labels a short one leaves out.
    // Method: take the scale of a short plot, and label its steps.
    let short = plot(&[], 10.0);
    let network = BoardPlot {
        mirrored: true,
        ..plot(&[], 0.1)
    };
    let (mut upright, mut both) = (short.scale(0.0, 14.0), network.scale(-14.0, 2.0));

    short.label_steps(&mut upright);
    network.label_steps(&mut both);

    assert_eq!(upright, scale(0.0, 15.0, 5.0));
    assert_eq!(both, scale(-15.0, 15.0, 5.0));
    let labels: Vec<f32> = network.scale(-14.0, 2.0).ticks().collect();
    assert_eq!(labels, [-15.0, 0.0, 15.0]);
}

#[test]
fn a_short_plot_labels_only_its_ends() {
    // Goal: labels don't touch on a plot too short for more than two.
    // Method: the same readings on a tall and on a short plot.
    let short = plot(&[], 10.0);

    let labels: Vec<f32> = short.scale(0.0, 14.0).ticks().collect();
    assert_eq!(labels, [0.0, 15.0]);
}

#[test]
fn a_chart_ends_over_the_points_it_draws_and_not_over_a_second_it_averages_away() {
    // Goal: one busy second in a long range doesn't leave most of the plot empty, and where the
    // plot has room to draw that second, it still fits.
    // Method: read 10 for twenty seconds but for one second at 100, on a plot with room for a
    // point every five seconds, whose highest is 28, and on one with room for every second.
    let mut values = [10.0; 20];
    values[7] = 100.0;
    let positions: Vec<f32> = (0..20_u8)
        .map(|second| (f32::from(second) + 0.3) / 20.0)
        .collect();
    let mut panel: Panel = serde_json::from_value(json!({
        "id": "board-disk", "title": "Disk", "unit": "MB/s",
        "positions": positions,
        "lines": [{"name": "Whole Mac", "color": "#ffffff", "values": values}],
    }))
    .unwrap();
    panel.window = Some(TimeWindow {
        first: 3600,
        span: 20,
    });
    panel.board = plot(&[], 0.0);
    let seen = Inspection {
        lower: 0,
        upper: 19,
        selected: 19,
    };
    let ends = |width: f32| {
        let scale = plot_scale(&panel, seen, &LeftEdge::default(), px(width));
        scale.unwrap().maximum
    };

    assert_eq!(ends(20.0).to_bits(), 30.0_f32.to_bits());
    assert_eq!(ends(400.0).to_bits(), 120.0_f32.to_bits());
}

/// A board's panel with a stacked layer and a total over it.
fn stack() -> Panel {
    let line = |name: &str| {
        json!({
            "name": name, "color": "#5b9bff", "values": [1.0, 1.0],
        })
    };
    let mut panel: Panel = serde_json::from_value(json!({
        "id": "board-cpu", "title": "Processor", "unit": "cores",
        "lines": [line("Safari"), line("Whole Mac")], "stack": true,
    }))
    .unwrap();
    panel.lines[1].stack = Some(false);
    panel.board = plot(&[], 0.0);
    panel
}

#[test]
fn a_board_s_layer_is_solid_and_its_total_bends_as_the_stack_does() {
    // Goal: a layer's color is the color its legend shows, and the total lies exactly on the
    // stack's top between readings too.
    // Method: read the look of both lines of one stack.
    let panel = stack();

    let layer = CurveLook::of(&panel.lines[0], &panel);
    let total = CurveLook::of(&panel.lines[1], &panel);

    assert_eq!(layer.opacity.to_bits(), 1.0_f32.to_bits());
    assert_eq!(layer.ink, SEPARATOR);
    assert!(layer.layered);
    assert!(total.layered);
    assert_eq!(total.opacity.to_bits(), 0.0_f32.to_bits());
    assert_eq!(total.ink, 0x005b_9bff);
}
