use std::rc::Rc;

use gpui::px;

use super::LineMeans;
use crate::charts::TimeWindow;
use crate::charts::facts::{LineFacts, line_facts};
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

    Rc::make_mut(&mut panel).lines[0].values = vec![Some(5.0), Some(7.0)].into();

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

#[test]
fn a_line_comes_to_what_its_chart_shows_at_the_width_asked_for() {
    // Goal: words beside a chart tell of the chart as it is now, at the width it has now.
    // Method: ask at one width, at a width too narrow to draw the two seconds apart, and after
    // the chart changed, and compare each with what the chart itself comes to.
    let mut means = LineMeans::default();
    let mut panel = chart([1.0, 3.0]);
    let (wide, narrow) = (px(400.0), px(1.0));
    let at = |width| line_facts(&chart([1.0, 3.0]), 0, width);
    assert_ne!(at(wide).highest, at(narrow).highest);

    for width in [wide, wide, narrow] {
        assert_eq!(means.facts(&panel, 0, width), at(width));
    }
    Rc::make_mut(&mut panel).lines[0].values = vec![Some(5.0), Some(7.0)].into();

    assert_eq!(means.facts(&panel, 0, narrow).mean, Some(6.0));
    assert_eq!(means.facts(&panel, 1, narrow), LineFacts::default());
}

#[test]
fn a_line_is_worked_out_once_for_every_frame_of_its_chart() {
    // Goal: a frame that changes nothing of a chart does not go through its readings again.
    // Method: ask twice, and look at whether what is kept stayed where it was.
    let mut means = LineMeans::default();
    let panel = chart([1.0, 3.0]);
    let place = |means: &LineMeans| means.charts[0].facts.as_ref().unwrap().1.as_ptr();

    means.facts(&panel, 0, px(400.0));
    let kept = place(&means);
    means.mean(&panel, 0);
    means.facts(&panel, 0, px(400.0));

    assert_eq!(place(&means), kept);
    assert_eq!(means.charts.len(), 1);
}
