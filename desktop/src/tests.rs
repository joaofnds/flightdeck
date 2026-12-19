use crate::charts::{Inspection, domain};
use crate::data::Panel;

#[test]
fn keeps_installed_memory_independent_of_stacked_categories() {
    // Installed RAM is a reference, so it must not be added to the memory stack.
    let panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"memory", "title":"Memory", "kind":"chart", "unit":"GiB", "stack":true,
        "lines":[
            {"name":"App", "color":"#5794f2", "values":[12,14]},
            {"name":"Wired", "color":"#ff9830", "values":[4,6]},
            {"name":"Installed", "color":"#ccccdc", "stack":false, "values":[48,48]}
        ]
    }))
    .expect("valid chart fixture");
    let inspection = Inspection {
        lower: 0,
        selected: 1,
        upper: 1,
    };

    let (_, maximum) = domain(&panel, inspection, &[]);

    // The axis keeps 4% headroom over installed RAM and ticks at 16 GiB, as the prototype does.
    assert!((maximum - 49.92).abs() < 0.001);
}

#[test]
fn gives_outgoing_traffic_room_below_zero() {
    // Null sends remain absent, while a real send expands the signed vertical scale.
    let panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"network", "title":"Network", "kind":"chart", "unit":"MB/s",
        "lines":[
            {"name":"Receive", "color":"#5794f2", "values":[2,3]},
            {"name":"Send", "color":"#73bf69", "negative":true, "values":[null,8]}
        ]
    }))
    .expect("valid chart fixture");

    let (minimum, maximum) = domain(
        &panel,
        Inspection {
            lower: 0,
            selected: 1,
            upper: 1,
        },
        &[],
    );

    // The prototype rounds the padded range out to its 2.5 MB/s ticks.
    assert!((minimum + 10.0).abs() < f32::EPSILON);
    assert!((maximum - 5.0).abs() < f32::EPSILON);
}

#[test]
fn keeps_secondary_units_out_of_the_primary_scale() {
    // Real open-file counts and their percentage of a limit have separate domains.
    let panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"openFiles", "title":"Open files", "kind":"chart", "unit":"files",
        "lines":[
            {"name":"Open", "color":"#00ffff", "values":[15951, 15904]},
            {"name":"Share of limit", "color":"#ccccdc", "unit":"%", "axis":"right1",
             "values":[4.327, 4.314]}
        ]
    }))
    .expect("valid chart fixture");
    let inspection = Inspection {
        lower: 0,
        selected: 1,
        upper: 1,
    };

    let (_, count_maximum) = domain(&panel, inspection, &[]);
    let share = crate::charts::axis_scale(
        &panel,
        inspection,
        &[],
        "right1",
        &crate::charts::LeftEdge::default(),
    );

    assert!(count_maximum > 10_000.0);
    assert!(share.maximum < 100.0);
}
