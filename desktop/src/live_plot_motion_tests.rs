use super::*;
use gpui::px;
use std::time::{Duration, Instant};

struct Pair {
    plots: Plots,
    lines: [Shown; 2],
    now: Instant,
}

impl Render for Pair {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.plots.begin_frame(Some(self.now));
        let mut page = gpui::div().size_full();
        for line in &self.lines {
            let shown = Shown::new(
                Rc::clone(&line.panel),
                line.inspection,
                Rc::clone(&line.hidden),
                line.time,
            );
            let (plot, _) = self.plots.plot(shown, cx);
            page = page.child(gpui::div().w(px(300.0)).h(px(100.0)).child(plot));
        }
        page
    }
}

#[gpui::test]
fn redraw_of_one_legend_stays_with_its_neighbor_between_timer_ticks(cx: &mut gpui::TestAppContext) {
    // Render a slide, hide one line between frames and check both cached plots before
    // and after the shared timer tells them to draw the next step.
    let start = Instant::now();
    let ids = ["live-memory", "live-energy"];
    let (page, context) = cx.add_window_view(|_, _| Pair {
        plots: Plots::new(),
        lines: ids.map(|id| resource_plot(id, "line", 100)),
        now: start,
    });
    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        page.update(cx, |page, cx| {
            page.lines = ids.map(|id| resource_plot(id, "line", 101));
            cx.notify();
        });
    });
    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        page.update(cx, |page, cx| {
            page.now += Duration::from_millis(200);
            page.lines[0].hidden = Rc::new(vec!["Busy".to_owned()]);
            cx.notify();
        });
    });
    for remaining in [1.0, 0.5] {
        context.update(|window, cx| {
            window.draw(cx).clear(cx);
            let clock = Rc::clone(&page.read(cx).plots.clock);
            for id in ids {
                let plot = clock.views.borrow()[id].view.read(cx);
                assert_eq!(
                    plot.rendered,
                    Frame::Slide {
                        span: 60,
                        remaining
                    },
                    "{id}"
                );
            }
            clock.advance(start + Duration::from_millis(400), cx);
        });
    }
}

#[gpui::test]
fn live_resource_lines_move_the_same_fraction_of_a_second_together(cx: &mut gpui::TestAppContext) {
    // Advance a dashboard by one second. Halfway through, compare the distance traveled
    // on narrow and wide plots, including the charts behind an App.
    let start = Instant::now();
    let mut plots = Plots::new();
    let lines = [
        "live-cpu",
        "live-gpu-activity",
        "live-memory",
        "live-storage-throughput",
        "live-power",
        "live-energy",
        "live-app-resident",
        "live-process-groups-disk",
        "live-power-apps",
    ];

    cx.update(|cx| {
        for first in [100, 101] {
            plots.begin_frame(Some(start));
            for id in lines {
                let shown = resource_plot(id, "line", first);
                drop(plots.plot(shown, cx));
            }
            drop(plots.plot(resource_plot("live-thermal", "timeline", first), cx));
        }

        plots.clock.advance(start + Duration::from_millis(400), cx);
        let views = plots.clock.views.borrow();
        for id in lines {
            let plot = views[id].view.read(cx);
            let frame = plot
                .motion
                .map_or(Frame::Still, |motion| motion.frame(plots.clock.now.get()));
            assert_eq!(frame.offset(px(300.0)), px(2.5), "{id}");
            assert_eq!(frame.offset(px(600.0)), px(5.0), "{id}");
        }
        assert!(views["live-thermal"].view.read(cx).motion.is_none());
    });
}

fn resource_plot(id: &str, kind: &str, first: u64) -> Shown {
    let panel = serde_json::from_value(serde_json::json!({
        "id": id, "kind": kind, "title": id, "unit": "%",
        "lines": [{"name": "Busy", "color": "#5794f2", "values": [20.0, 100.0]}]
    }))
    .unwrap();
    Shown::new(
        Rc::new(panel),
        Inspection {
            lower: 0,
            selected: 1,
            upper: 1,
        },
        Rc::default(),
        Some(TimeWindow { first, span: 60 }),
    )
}

#[test]
fn redraws_follow_the_distance_a_tick_moves_on_screen() {
    // At twice the scale a one-minute plot moves ten pixels. Fifteen minutes moves under one.
    let short = Frame::Slide {
        span: 60,
        remaining: 1.0,
    };
    let long = Frame::Slide {
        span: 900,
        remaining: 1.0,
    };

    assert_eq!(short.delay(px(300.0), 2.0), Some(Duration::from_millis(40)));
    assert_eq!(long.delay(px(300.0), 2.0), Some(Duration::from_millis(400)));
    assert_eq!(Frame::Still.delay(px(300.0), 2.0), None);
}

#[test]
fn a_range_change_reveals_the_new_scale_without_sliding_an_old_peak() {
    // Narrow to a minute and check that only the emphasis changes during the transition.
    let start = Instant::now();
    let before = TimeWindow {
        first: 100,
        span: 900,
    };
    let after = TimeWindow {
        first: 940,
        span: 60,
    };

    let motion = Motion::between(before, after, start).unwrap();
    let first = motion.frame(start);

    assert_ne!(first, Frame::Still);
    assert_eq!(first.offset(px(480.0)), px(0.0));
    assert_eq!(
        motion.frame(start + Duration::from_millis(250)),
        Frame::Still
    );
}

#[test]
fn a_gap_skips_straight_to_the_new_reading() {
    // A missed tick leaves a gap instead of playing through the missing seconds.
    let before = TimeWindow {
        first: 100,
        span: 60,
    };
    let after = TimeWindow {
        first: 102,
        ..before
    };

    assert!(Motion::between(before, after, Instant::now()).is_none());
}

#[test]
fn a_live_tick_slides_one_second_of_the_axis_at_each_speed() {
    // Move one tick across four widths and check where an old peak stands halfway and at rest.
    let start = Instant::now();
    let before = TimeWindow {
        first: 100,
        span: 60,
    };
    let after = TimeWindow {
        first: 101,
        ..before
    };
    let motion = Motion::between(before, after, start).unwrap();

    let offsets = [2.0, 5.0, 10.0, 13.0].map(|speed| {
        let width = px(speed * 60.0);
        [0, 400, 800].map(|ms| {
            motion
                .frame(start + Duration::from_millis(ms))
                .offset(width)
        })
    });

    assert_eq!(
        offsets,
        [
            [px(2.0), px(1.0), px(0.0)],
            [px(5.0), px(2.5), px(0.0)],
            [px(10.0), px(5.0), px(0.0)],
            [px(13.0), px(6.5), px(0.0)],
        ]
    );
}
