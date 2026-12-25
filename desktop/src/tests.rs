use gpui::px;

use crate::charts::Scale;
use crate::charts::content::tests::whole;
use crate::data::Panel;
use crate::live_plot::Look;

/// The scale of a chart as `json` describes it, whose two readings are of two seconds in a row.
fn drawn_scale(mut json: serde_json::Value, mirrored: bool) -> Scale {
    json["positions"] = serde_json::json!([0.25, 0.75]);
    let mut panel: Panel = serde_json::from_value(json).expect("valid chart fixture");
    panel.window = Some(crate::charts::TimeWindow {
        first: 1000,
        span: 2,
    });
    panel.board.mirrored = mirrored;
    whole((&panel, Look::Page), px(300.0)).scale.unwrap()
}

#[test]
fn keeps_installed_memory_independent_of_stacked_categories() {
    // Installed RAM is a reference, so it must not be added to the memory stack.
    let memory = serde_json::json!({
        "id":"memory", "title":"Memory", "unit":"GiB", "stack":true,
        "lines":[
            {"name":"App", "color":"#5794f2", "values":[12,14]},
            {"name":"Wired", "color":"#ff9830", "values":[4,6]},
            {"name":"Installed", "color":"#ccccdc", "stack":false, "values":[48,48]}
        ]
    });

    let scale = drawn_scale(memory, false);

    assert!((48.0..68.0).contains(&scale.maximum), "{scale:?}");
}

#[test]
fn gives_outgoing_traffic_room_below_zero() {
    // Null sends remain absent, while a real send expands the signed vertical scale.
    let network = serde_json::json!({
        "id":"network", "title":"Network", "unit":"MB/s",
        "lines":[
            {"name":"Receive", "color":"#5794f2", "values":[2,3]},
            {"name":"Send", "color":"#73bf69", "negative":true, "values":[null,8]}
        ]
    });

    let scale = drawn_scale(network, true);

    assert!(scale.minimum <= -8.0, "{scale:?}");
    assert!(scale.maximum >= 3.0, "{scale:?}");
}
