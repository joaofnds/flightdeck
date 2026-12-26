use gpui::px;

use super::super::content::tests::{minute, panel_of, whole};
use super::*;
use crate::charts::states::StateRow;
use crate::live_plot::Look;

/// The line of `panel` under a pointer `height` points up a plot 100 points tall, half a minute
/// into its minute.
fn pointed(panel: &Panel, height: f32) -> Option<usize> {
    let content = minute(panel, Look::Mini);
    let pointer = point(content.strip.x(1030), px(100.0 - height));
    pointed_line(panel, &content, pointer)
}

/// A minute of `reading`.
fn steady(reading: f32) -> Vec<f32> {
    vec![reading; 60]
}

fn panel(change: serde_json::Value) -> Panel {
    let mut panel = serde_json::json!({
        "id": "chart", "title": "Chart", "unit": "%", "lines": [],
    });
    let (Some(panel), serde_json::Value::Object(change)) = (panel.as_object_mut(), change) else {
        unreachable!("a panel and its change are objects");
    };
    panel.extend(change);
    panel_of(&panel.clone().into())
}

/// Two Apps' layers of 20 and 30, under the line of a whole Mac that uses 60.
fn stack() -> Panel {
    panel(serde_json::json!({"stack": true, "lines": [
        {"name": "Safari", "color": "#5794f2", "values": steady(20.0)},
        {"name": "Xcode", "color": "#ff9830", "values": steady(30.0)},
        {"name": "Whole Mac", "color": "#ffffff", "values": steady(60.0), "stack": false},
    ]}))
}

#[test]
fn the_pointer_is_on_the_layer_it_lies_in() {
    // Goal: the tooltip puts first the App whose color is under the pointer. Method: point into
    // each of two layers, which reach 20 and 50 points up.
    let stack = stack();

    assert_eq!(pointed(&stack, 10.0), Some(0));
    assert_eq!(pointed(&stack, 35.0), Some(1));
}

#[test]
fn the_pointer_over_a_stack_is_on_no_layer() {
    // Goal: an App is never named for the empty room above it. Method: point between the layers
    // and the whole Mac's line, and past that line.
    let stack = stack();

    assert_eq!(pointed(&stack, 55.0), None);
    assert_eq!(pointed(&stack, 90.0), None);
}

#[test]
fn the_pointer_follows_the_layer_as_it_climbs() {
    // Goal: the layer is found where the curve passes the pointer. Method: a layer that climbs from
    // nothing to 59, whose thirtieth second stands at 29.
    let climb: Vec<f32> = (0..60_u8).map(f32::from).collect();
    let climbing = panel(serde_json::json!({"stack": true, "lines": [
        {"name": "Safari", "color": "#5794f2", "values": climb},
    ]}));

    assert_eq!(pointed(&climbing, 27.0), Some(0));
    assert_eq!(pointed(&climbing, 31.0), None);
}

#[test]
fn the_pointer_is_on_the_nearest_of_lines_that_fill_nothing() {
    // Goal: a chart of bare lines names the one the user points at. Method: point near each of
    // two lines, at 30 and 70.
    let lines = panel(serde_json::json!({"lines": [
        {"name": "Processor", "color": "#5794f2", "values": steady(70.0)},
        {"name": "Graphics", "color": "#ff9830", "values": steady(30.0)},
    ]}));

    assert_eq!(pointed(&lines, 45.0), Some(1));
    assert_eq!(pointed(&lines, 55.0), Some(0));
}

#[test]
fn the_area_under_the_pointer_wins_over_a_nearer_line() {
    // Goal: where lines fill their areas, the color under the pointer decides. Method: point
    // into the taller area, nearer to the top of the shorter one.
    let areas = panel(serde_json::json!({"fill": 0.2, "lines": [
        {"name": "Received", "color": "#5794f2", "values": steady(90.0)},
        {"name": "Sent", "color": "#ff9830", "values": steady(30.0)},
    ]}));

    assert_eq!(pointed(&areas, 35.0), Some(0));
    assert_eq!(pointed(&areas, 25.0), Some(1));
}

#[test]
fn a_line_with_no_reading_at_the_pointer_is_never_pointed_at() {
    // Goal: a missing reading is not taken for one. Method: a chart whose only line ends before the
    // pointer.
    let mut values = vec![Some(70.0); 60];
    values[25..].fill(None);
    let missing = panel(serde_json::json!({"lines": [
        {"name": "Processor", "color": "#5794f2", "values": values},
    ]}));

    assert_eq!(pointed(&missing, 70.0), None);
}

#[test]
fn a_reading_alone_can_be_pointed_at() {
    // Goal: a column that is drawn for one reading answers the pointer. Method: point into the one
    // of the thirtieth second.
    let mut values = vec![None; 60];
    values[30] = Some(70.0);
    let alone = panel(serde_json::json!({"fill": 0.2, "lines": [
        {"name": "Processor", "color": "#5794f2", "values": values},
    ]}));

    assert_eq!(pointed(&alone, 35.0), Some(0));
}

#[test]
fn the_pointer_is_on_the_row_of_states_it_lies_in() {
    // Goal: a chart of states names the row under the pointer. Method: two rows of 50 points.
    let mut states = panel(serde_json::json!({"lines": [
        {"name": "Memory pressure", "color": "#5794f2", "values": steady(0.0)},
        {"name": "Fans", "color": "#5794f2", "values": steady(0.0)},
    ]}));
    states.board.form =
        crate::charts::board::BoardForm::States(vec![StateRow::MemoryPressure, StateRow::Fans]);

    assert_eq!(pointed(&states, 75.0), Some(0));
    assert_eq!(pointed(&states, 25.0), Some(1));
}

#[test]
fn the_neighbours_of_the_pointer_give_the_same_crossing_as_the_whole_drawing() {
    // Sweep across turns, the level start, a gap and an isolated reading at two scales.
    // Compare both edges of the local curve with the stroke used to draw the whole chart.
    let mut values: Vec<_> = (0..60_u16).map(|i| Some(f32::from(i * 37 % 97))).collect();
    values[25..35].fill(None);
    values[30] = Some(70.0);
    for stacked in [false, true] {
        let chart = panel(serde_json::json!({"stack": stacked, "lines": [
            {"name": "Processor", "color": "#5794f2", "values": values},
        ]}));
        for width in [120_u16, 720] {
            let content = whole((&chart, Look::Page), px(f32::from(width)));
            assert!(!content.traces().is_empty());
            for trace in content.traces() {
                let points = trace.points(&content);
                let drawn = trace::outline(trace.look, &points, content.bend);
                for pixel in 0..=2 * width {
                    let x = px(f32::from(pixel) / 2.0);
                    let expected = pointed_line_crossing(&drawn, x).filter(|_| x >= drawn[0].top.x);
                    assert_eq!(pointed_line_curve_at(&content, trace, x), expected);
                }
            }
        }
    }
}
