//! Goal: the edge charts share moves only for a reason its user can see.
//! Method: each test gives an edge what the page says of its charts, one frame after another, and
//! compares where it stands.
use std::time::Duration;

use super::*;
use crate::charts::content::tests::panel_of;

const WALL: u64 = 1_796_119_200;
/// A plot this wide has room for a point every second of a minute.
const WIDE: Pixels = px(600.0);

/// What a page of `span` seconds whose newest reading is of the second before `newest` says of its
/// charts at `now`, when the clock reads `newest`.
fn begin(motion: Motion, (now, newest): (Instant, u64), span: u64) -> Begin {
    Begin {
        now,
        wall: seconds_f64(newest),
        window: Some(TimeWindow {
            first: newest - span,
            span,
        }),
        read: newest - 2 * span..newest,
        stride_seconds: 1,
        motion,
        picked: None,
        widths: BTreeMap::from([("wide".to_owned(), WIDE)]),
        layered: false,
        scale: 2.0,
    }
}

fn edge(last: Option<&Edge>, begin: &Begin) -> Edge {
    let window = begin.window.unwrap();
    let point = charts::plot_span_seconds(window.span, WIDE, begin.stride_seconds);
    Edge::of(last, begin, window, point).unwrap()
}

#[test]
fn charts_that_stop_stay_where_they_were() {
    // Goal: a pause and a press on a chart shift nothing. Method: stop the charts part way through
    // a second, and draw another frame a second later.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 60));
    let later = now + Duration::from_millis(400);
    let stood = gliding.right(later);

    let stops = edge(Some(&gliding), &begin(Motion::Stands, (later, WALL), 60));
    let next = now + Duration::from_millis(1400);
    let stands = edge(Some(&stops), &begin(Motion::Stands, (next, WALL), 60));

    assert!(stood < seconds_f64(WALL));
    assert_eq!(stops.right(later).to_bits(), stood.to_bits());
    assert_eq!(stands.right(next).to_bits(), stood.to_bits());
}

#[test]
fn a_second_picked_past_an_end_of_the_charts_moves_them_as_far_as_that_second() {
    // Goal: a step past an edge brings one second in and no more. Method: pick the second after the
    // right edge, then the one before the left edge.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 60));
    let picks = |picked: u64| {
        let stands = begin(Motion::Stands, (now, WALL), 60);
        let picked = Begin {
            picked: Some(picked),
            ..stands
        };
        edge(Some(&gliding), &picked).right(now) - seconds_f64(WALL)
    };

    // The charts of a minute trail the clock by two and a half seconds.
    assert!((gliding.right(now) - seconds_f64(WALL) + 2.5).abs() < 0.05);
    assert_eq!(picks(WALL - 1).to_bits(), 0.0_f64.to_bits());
    assert_eq!(picks(WALL - 64).to_bits(), (-4.0_f64).to_bits());
}

#[test]
fn a_range_picked_while_the_charts_stand_shows_all_of_it() {
    // Goal: the charts end where the range the user picked does. Method: pick one that ended
    // earlier, and one of another length.
    let now = Instant::now();
    let stands = edge(None, &begin(Motion::Stands, (now, WALL), 60));

    let earlier = edge(Some(&stands), &begin(Motion::Stands, (now, WALL - 9), 60));
    let shorter = edge(Some(&stands), &begin(Motion::Stands, (now, WALL), 30));

    assert_eq!(
        earlier.right(now).to_bits(),
        seconds_f64(WALL - 9).to_bits()
    );
    assert_eq!(shorter.right(now).to_bits(), seconds_f64(WALL).to_bits());
}

#[test]
fn charts_without_motion_stand_at_the_newest_second() {
    // Goal: a user who asks for no motion waits for no reading. Method: draw a frame a second, and
    // read where the edge stands within one.
    let now = Instant::now();
    let first = edge(None, &begin(Motion::Steps, (now, WALL), 60));
    let next = now + Duration::from_secs(1);

    let second = edge(Some(&first), &begin(Motion::Steps, (next, WALL + 1), 60));

    let within = now + Duration::from_millis(900);
    assert_eq!(first.right(within).to_bits(), seconds_f64(WALL).to_bits());
    assert_eq!(
        second.right(next).to_bits(),
        seconds_f64(WALL + 1).to_bits()
    );
}

/// Plots whose page has the chart `wide` and a small one, which has room for four points of a
/// minute.
fn unequal(now: Instant) -> Plots {
    let mut page = begin(Motion::Glides, (now, WALL), 60);
    page.widths.insert("small".to_owned(), px(16.0));
    let mut plots = Plots::new();
    plots.begin_frame(&page);
    plots
}

#[test]
fn a_chart_waits_for_its_own_points_and_no_longer() {
    // Goal: a large chart shows the newest seconds beside a small one, whose points stand for
    // more. Method: put a chart with a point every fifteen seconds beside one with a point a
    // second, and read how far each trails the clock.
    let now = Instant::now();
    let plots = unequal(now);

    let trail = |key| seconds_f64(WALL) - plots.axis(key, now).unwrap().right;

    assert!((trail("wide") - 2.5).abs() < 0.1, "{}", trail("wide"));
    assert!(
        (15.0..=18.0).contains(&trail("small")),
        "{}",
        trail("small")
    );
    assert_eq!(plots.newest(now), Some(WALL - 3));
}

#[test]
fn charts_with_different_edges_step_at_the_same_instants() {
    // Goal: macOS puts the window together once for a step of every chart. Method: compare when
    // the two edges of a page step.
    let now = Instant::now();
    let plots = unequal(now);

    let steps = |key| {
        let way = &plots.edge(key).unwrap().way;
        let instants = way.steps.iter().map(|(seconds, _)| *seconds);
        instants.take(20).collect::<Vec<_>>()
    };

    assert_eq!(steps("wide").len(), 20);
    for (wide, small) in steps("wide").iter().zip(steps("small")) {
        assert!((wide - small).abs() < 1e-4, "{wide} {small}");
    }
}

#[test]
fn a_first_curve_comes_in_on_its_own_scale() {
    // Goal: a chart that waited for its readings never shows them stretched on the way to their
    // scale, and one whose readings outgrow its scale still glides to the next. Method: draw a
    // chart without a reading, then with some that need a taller scale, then with taller ones.
    let panel = |reading: Option<f32>| {
        let mut panel = panel_of(&serde_json::json!({
            "id": "cpu", "title": "CPU", "unit": "%",
            "lines": [{"name": "Busy", "color": "#4080c0", "values": vec![reading; 60]}],
        }));
        panel.window = Some(TimeWindow {
            first: WALL - 60,
            span: 60,
        });
        panel
    };
    let mut plots = Plots::new();
    plots.begin_frame(&begin(Motion::Glides, (Instant::now(), WALL), 60));
    let eases = |reading: Option<f32>| {
        plots.plot(&Shown {
            panel: Rc::new(panel(reading)),
            look: Look::Page,
            size: size(WIDE, px(100.0)),
        });
        let charts = plots.charts.borrow();
        charts["cpu"].plotted.as_ref().unwrap().easing.is_some()
    };

    assert!(!eases(None));
    assert!(!eases(Some(900.0)));
    assert!(eases(Some(5000.0)));
}
