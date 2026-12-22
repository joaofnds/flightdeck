use serde_json::json;

use super::{BoardPlot, Limit, SEPARATOR};
use crate::charts::{CurveLook, Scale, Shade};
use crate::data::Panel;

fn plot(limits: &[Limit], top_min: f32) -> BoardPlot {
    BoardPlot {
        limits: limits.to_vec(),
        top_min,
        all: None,
        mirrored: false,
        ends_only: false,
    }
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
    // Goal: a chart keeps the limits chosen for it, and one a stroke's width past a limit stays.
    // Method: read either side of the first limit, and past the last, where a round one takes
    // over.
    let cores = plot(&[Limit::of(3.0, 1.0), Limit::of(6.0, 2.0)], 0.0);

    assert_eq!(cores.scale(0.0, 0.2), scale(0.0, 3.0, 1.0));
    assert_eq!(cores.scale(0.0, 3.05), scale(0.0, 3.0, 1.0));
    assert_eq!(cores.scale(0.0, 3.1), scale(0.0, 6.0, 2.0));
    assert_eq!(cores.scale(0.0, 7.0), scale(0.0, 8.0, 4.0));
}

#[test]
fn a_chart_without_limits_ends_at_a_round_one_and_never_below_its_lowest() {
    // Goal: small changes of an idle Mac don't fill the plot, and large readings end round.
    // Method: read zero, a value under the lowest top, and values at two powers of ten.
    let power = plot(&[], 10.0);

    assert_eq!(power.scale(0.0, 0.0), scale(0.0, 10.0, 5.0));
    assert_eq!(power.scale(0.0, 3.0), scale(0.0, 10.0, 5.0));
    assert_eq!(power.scale(0.0, 14.0), scale(0.0, 15.0, 5.0));
    assert_eq!(power.scale(0.0, 350.0), scale(0.0, 400.0, 200.0));
    assert_eq!(plot(&[], 0.0).scale(0.0, 0.0), scale(0.0, 1.0, 0.5));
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
fn a_chart_ends_at_all_the_mac_has_when_a_late_second_reads_past_it() {
    // Goal: 18 cores never look like 30, while a reading far past all of them still shows.
    // Method: read a second that came a little late, and one no lateness explains.
    let cores = BoardPlot {
        all: Some(18.0),
        ..plot(&[Limit::of(12.0, 4.0), Limit::of(18.0, 6.0)], 0.0)
    };

    assert_eq!(cores.scale(0.0, 19.5), scale(0.0, 18.0, 6.0));
    assert_eq!(cores.scale(0.0, 25.0), scale(0.0, 30.0, 10.0));
}

#[test]
fn a_tall_plot_labels_each_step_and_a_mirrored_one_its_ends() {
    // Goal: the one large chart of a page has the labels a short one leaves out.
    // Method: take the scale of a short plot, and label its steps.
    let short = BoardPlot {
        ends_only: true,
        ..plot(&[], 10.0)
    };
    let network = BoardPlot {
        mirrored: true,
        ..plot(&[], 0.1)
    };
    let (mut upright, mut both) = (short.scale(0.0, 14.0), network.scale(-14.0, 2.0));

    short.label_steps(&mut upright);
    network.label_steps(&mut both);

    assert_eq!(upright, scale(0.0, 15.0, 5.0));
    assert_eq!(both, scale(-15.0, 15.0, 15.0));
}

#[test]
fn a_short_plot_labels_only_its_ends() {
    // Goal: labels don't touch on a plot too short for more than two.
    // Method: the same readings on a tall and on a short plot.
    let short = BoardPlot {
        ends_only: true,
        ..plot(&[], 10.0)
    };

    let labels: Vec<f32> = short.scale(0.0, 14.0).ticks().collect();
    assert_eq!(labels, [0.0, 15.0]);
}

/// A board's panel with a stacked layer and a total over it.
fn stack() -> Panel {
    let line = |name: &str| {
        json!({
            "name": name, "color": "#5b9bff", "values": [1.0, 1.0],
        })
    };
    let mut panel: Panel = serde_json::from_value(json!({
        "id": "board-cpu", "title": "Processor", "unit": "cores", "kind": "line",
        "lines": [line("Safari"), line("Whole Mac")], "stack": true,
    }))
    .unwrap();
    panel.lines[1].stack = Some(false);
    panel.board = Some(plot(&[], 0.0));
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

    assert_eq!(layer.shade, Shade::Flat);
    assert_eq!(layer.opacity.to_bits(), 1.0_f32.to_bits());
    assert_eq!(layer.ink, SEPARATOR);
    assert!(layer.layered);
    assert!(total.layered);
    assert_eq!(total.opacity.to_bits(), 0.0_f32.to_bits());
    assert_eq!(total.ink, 0x005b_9bff);
}

#[test]
fn a_page_s_chart_keeps_its_fading_look() {
    // Goal: the older pages look as they did.
    // Method: take the board's setting off the same stack.
    let panel = Panel {
        board: None,
        ..stack()
    };

    let layer = CurveLook::of(&panel.lines[0], &panel);

    assert_eq!(layer.shade, Shade::FadingDown);
    assert_eq!(layer.ink, 0x005b_9bff);
}
