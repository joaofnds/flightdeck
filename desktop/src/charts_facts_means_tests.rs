use std::rc::Rc;

use super::LineMeans;
use crate::charts::TimeWindow;
use crate::data::Panel;

/// A chart of two seconds with one line, which reads `values` in them.
fn chart(values: [f32; 2]) -> Rc<Panel> {
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "power", "title": "Power", "unit": "W", "positions": [0.25, 0.75],
        "lines": [{"name": "Whole Mac", "color": "#ffffff", "values": values}]
    }))
    .unwrap();
    panel.window = Some(TimeWindow { first: 60, span: 2 });
    Rc::new(panel)
}

#[test]
fn a_chart_changed_where_it_stands_gives_the_mean_of_what_it_shows_now() {
    // Goal: a page never shows the mean a chart had before it changed. Method: ask for a mean,
    // change the chart through its only owner, as a change of view does, and ask again.
    let mut means = LineMeans::default();
    let mut panel = chart([1.0, 3.0]);
    assert_eq!(means.mean(&panel, 0), Some(2.0));

    Rc::make_mut(&mut panel).lines[0].values = vec![Some(5.0), Some(7.0)];

    assert_eq!(means.mean(&panel, 0), Some(6.0));
}

#[test]
fn each_chart_a_drag_draws_gives_its_own_mean() {
    // Goal: a chart that takes the place of one let go never gives the old one's mean, and what is
    // kept does not grow with a drag. Method: draw a hundred charts, each once the one before it is
    // let go, so that the allocator may hand its memory on.
    let mut means = LineMeans::default();

    for value in 0..100_u8 {
        let value = f32::from(value);
        let panel = chart([value, value]);
        assert_eq!(means.mean(&panel, 0), Some(value));
    }

    assert_eq!(means.charts.len(), 1);
}

#[test]
fn a_line_a_chart_does_not_have_has_no_mean() {
    // Goal: a line past the last reads as not recorded. Method: ask for the second line of a chart
    // of one, before and after its means are kept.
    let mut means = LineMeans::default();
    let panel = chart([1.0, 3.0]);

    assert_eq!(means.mean(&panel, 1), None);
    assert_eq!(means.mean(&panel, 1), None);
}
