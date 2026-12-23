use gpui::px;

use crate::charts::{Inspection, LeftEdge, Scale, plot_scale};
use crate::data::Panel;

/// The scale `panel` draws its two readings on.
fn drawn_scale(panel: &Panel) -> Scale {
    let inspection = Inspection {
        lower: 0,
        selected: 1,
        upper: 1,
    };
    plot_scale(panel, inspection, &LeftEdge::default(), px(300.0)).unwrap()
}

#[test]
fn keeps_installed_memory_independent_of_stacked_categories() {
    // Installed RAM is a reference, so it must not be added to the memory stack.
    let panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"memory", "title":"Memory", "unit":"GiB", "stack":true,
        "lines":[
            {"name":"App", "color":"#5794f2", "values":[12,14]},
            {"name":"Wired", "color":"#ff9830", "values":[4,6]},
            {"name":"Installed", "color":"#ccccdc", "stack":false, "values":[48,48]}
        ]
    }))
    .expect("valid chart fixture");

    let scale = drawn_scale(&panel);

    assert!((48.0..68.0).contains(&scale.maximum), "{scale:?}");
}

#[test]
fn gives_outgoing_traffic_room_below_zero() {
    // Null sends remain absent, while a real send expands the signed vertical scale.
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id":"network", "title":"Network", "unit":"MB/s",
        "lines":[
            {"name":"Receive", "color":"#5794f2", "values":[2,3]},
            {"name":"Send", "color":"#73bf69", "negative":true, "values":[null,8]}
        ]
    }))
    .expect("valid chart fixture");
    panel.board.mirrored = true;

    let scale = drawn_scale(&panel);

    assert!(scale.minimum <= -8.0, "{scale:?}");
    assert!(scale.maximum >= 3.0, "{scale:?}");
}
