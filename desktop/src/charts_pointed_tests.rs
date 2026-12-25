use gpui::{px, size};

use super::*;
use crate::charts::states::StateRow;

/// The line of `panel` under a pointer `height` points up a plot 100 points tall, halfway across.
fn pointed(panel: &Panel, height: f32) -> Option<usize> {
    let inspection = Inspection {
        lower: 0,
        selected: 1,
        upper: 1,
    };
    let subject = Subject {
        panel,
        inspection,
        edge: &LeftEdge::default(),
        scale: Some(Scale {
            minimum: 0.0,
            maximum: 100.0,
            step: 50.0,
        }),
    };
    let plot = Bounds::new(point(px(40.0), px(10.0)), size(px(200.0), px(100.0)));

    pointed_line(
        &subject,
        plot,
        point(plot.center().x, plot.bottom() - px(height)),
    )
}

fn panel(change: serde_json::Value) -> Panel {
    let mut panel = serde_json::json!({
        "id": "chart", "title": "Chart", "unit": "%", "positions": [0.0, 1.0], "lines": [],
    });
    let (Some(panel), serde_json::Value::Object(change)) = (panel.as_object_mut(), change) else {
        unreachable!("a panel and its change are objects");
    };
    panel.extend(change);
    serde_json::from_value(panel.clone().into()).unwrap()
}

/// Two Apps' layers of 20 and 30, under the line of a whole Mac that uses 60.
fn stack() -> Panel {
    panel(serde_json::json!({"stack": true, "lines": [
        {"name": "Safari", "color": "#5794f2", "values": [20.0, 20.0]},
        {"name": "Xcode", "color": "#ff9830", "values": [30.0, 30.0]},
        {"name": "Whole Mac", "color": "#ffffff", "values": [60.0, 60.0], "stack": false},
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
    // Goal: the layer is found where the curve passes the pointer and not at the reading beside
    // it. Method: a layer that climbs from nothing to 80, whose middle stands at 40.
    let climbing = panel(serde_json::json!({"stack": true, "lines": [
        {"name": "Safari", "color": "#5794f2", "values": [0.0, 80.0]},
    ]}));

    assert_eq!(pointed(&climbing, 35.0), Some(0));
    assert_eq!(pointed(&climbing, 45.0), None);
}

#[test]
fn the_pointer_is_on_the_nearest_of_lines_that_fill_nothing() {
    // Goal: a chart of bare lines names the one the user points at. Method: point near each of
    // two lines, at 30 and 70.
    let lines = panel(serde_json::json!({"lines": [
        {"name": "Processor", "color": "#5794f2", "values": [70.0, 70.0]},
        {"name": "Graphics", "color": "#ff9830", "values": [30.0, 30.0]},
    ]}));

    assert_eq!(pointed(&lines, 45.0), Some(1));
    assert_eq!(pointed(&lines, 55.0), Some(0));
}

#[test]
fn the_area_under_the_pointer_wins_over_a_nearer_line() {
    // Goal: where lines fill their areas, the color under the pointer decides. Method: point
    // into the taller area, nearer to the top of the shorter one.
    let areas = panel(serde_json::json!({"fill": 0.2, "lines": [
        {"name": "Received", "color": "#5794f2", "values": [90.0, 90.0]},
        {"name": "Sent", "color": "#ff9830", "values": [30.0, 30.0]},
    ]}));

    assert_eq!(pointed(&areas, 35.0), Some(0));
    assert_eq!(pointed(&areas, 25.0), Some(1));
}

#[test]
fn a_line_with_no_reading_at_the_pointer_is_never_pointed_at() {
    // Goal: a missing reading is not taken for one. Method: a chart whose only line reads at
    // one end.
    let missing = panel(serde_json::json!({"lines": [
        {"name": "Processor", "color": "#5794f2", "values": [70.0, null]},
    ]}));

    assert_eq!(pointed(&missing, 70.0), None);
}

#[test]
fn a_reading_alone_can_be_pointed_at() {
    // Goal: a column that is drawn for one reading answers the pointer. Method: point into the one
    // of a reading that stands a point right of the pointer.
    let alone = panel(
        serde_json::json!({"fill": 0.2, "positions": [0.505, 1.0], "lines": [
            {"name": "Processor", "color": "#5794f2", "values": [70.0, null]},
        ]}),
    );

    assert_eq!(pointed(&alone, 35.0), Some(0));
}

#[test]
fn the_pointer_is_on_the_row_of_states_it_lies_in() {
    // Goal: a chart of states names the row under the pointer. Method: two rows of 50 points.
    let mut states = panel(serde_json::json!({"lines": [
        {"name": "Memory pressure", "color": "#5794f2", "values": [0.0, 0.0]},
        {"name": "Fans", "color": "#5794f2", "values": [0.0, 0.0]},
    ]}));
    states.board.form =
        crate::charts::board::BoardForm::States(vec![StateRow::MemoryPressure, StateRow::Fans]);

    assert_eq!(pointed(&states, 75.0), Some(0));
    assert_eq!(pointed(&states, 25.0), Some(1));
}
