use super::*;
use crate::charts::board::BoardForm;
use gpui::px;
use std::time::{Duration, Instant};

struct Pair {
    plots: Plots,
    lines: [Shown; 2],
    now: Instant,
}

impl Render for Pair {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.plots.begin_frame(Some(self.now), false);
        let mut page = gpui::div().size_full();
        for line in &self.lines {
            let shown = Shown::new(
                Rc::clone(&line.panel),
                line.inspection,
                line.width,
                line.time,
            );
            let (plot, _) = self.plots.plot(shown, cx);
            page = page.child(gpui::div().w(px(300.0)).h(px(100.0)).child(plot));
        }
        page
    }
}

#[gpui::test]
fn the_next_frame_includes_time_spent_drawing_the_dashboard(cx: &mut gpui::TestAppContext) {
    // At 2x the minute charts need a frame every 50 ms. Spend the first
    // 10 ms laying out the page and check both axes at the first deadline.
    let start = cx.executor().now();
    let ids = ["live-memory", "live-energy"];
    let (page, context) = cx.add_window_view(|_, _| Pair {
        plots: Plots::new(),
        lines: ids.map(|id| resource_plot(id, BoardForm::Lines, 100)),
        now: start,
    });
    context.update(|window, cx| window.draw(cx).clear(cx));
    context.executor().advance_clock(Duration::from_millis(10));

    context.update(|window, cx| {
        page.update(cx, |page, cx| {
            page.lines = ids.map(|id| resource_plot(id, BoardForm::Lines, 101));
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    context.executor().advance_clock(Duration::from_millis(40));

    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        let views = page.read(cx).plots.clock.views.borrow();
        for id in ids {
            let frame = views[id].view.read(cx).rendered;
            assert_eq!(frame.offset(px(600.0)), px(9.5), "{id}");
        }
    });
}

#[gpui::test]
fn redraw_of_one_plot_stays_with_its_neighbor_between_timer_ticks(cx: &mut gpui::TestAppContext) {
    // Render a slide, recolor one line between frames and check both cached plots before
    // and after the shared timer tells them to draw the next step.
    let start = Instant::now();
    let ids = ["live-memory", "live-energy"];
    let (page, context) = cx.add_window_view(|_, _| Pair {
        plots: Plots::new(),
        lines: ids.map(|id| resource_plot(id, BoardForm::Lines, 100)),
        now: start,
    });
    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        page.update(cx, |page, cx| {
            page.lines = ids.map(|id| resource_plot(id, BoardForm::Lines, 101));
            cx.notify();
        });
    });
    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        page.update(cx, |page, cx| {
            page.now += Duration::from_millis(200);
            Rc::make_mut(&mut page.lines[0].panel).lines[0].color = "#ff9830".to_owned();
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
                        remaining,
                        time_left: remaining,
                    },
                    "{id}"
                );
            }
            clock.advance(start + Duration::from_millis(500), cx);
        });
    }
}

#[gpui::test]
fn a_slide_resumes_at_the_current_time_after_every_line_left(cx: &mut gpui::TestAppContext) {
    // Let the last timer fire over two timelines, then scroll back before the next tick.
    let start = Instant::now();
    let lines =
        |first| ["live-memory", "live-energy"].map(|id| resource_plot(id, BoardForm::Lines, first));
    let (page, context) = cx.add_window_view(|_, _| Pair {
        plots: Plots::new(),
        lines: lines(100),
        now: start,
    });
    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        let clock = Rc::clone(&page.read(cx).plots.clock);
        let draw = |now, lines, window: &mut Window, cx: &mut App| {
            page.update(cx, |page, cx| {
                page.now = now;
                page.lines = lines;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        };
        draw(start, lines(101), window, cx);
        let states = ["live-memory-pressure", "live-thermal"].map(|id| {
            resource_plot(
                id,
                BoardForm::States(vec![crate::charts::states::StateRow::MemoryPressure]),
                101,
            )
        });
        draw(start, states, window, cx);
        clock.advance(start + Duration::from_millis(50), cx);
        let back = start + Duration::from_millis(750);
        draw(back, lines(101), window, cx);

        let plot = clock.views.borrow()["live-memory"].view.read(cx);
        assert_eq!(plot.rendered.offset(px(600.0)), px(2.5));
        let next = clock.timer.borrow().as_ref().unwrap().0;
        assert!(next > back && next < start + Duration::from_secs(1));
    });
}

#[gpui::test]
fn a_line_entering_mid_slide_stays_with_its_neighbor_at_an_early_tick(
    cx: &mut gpui::TestAppContext,
) {
    // Replace one plot mid-slide. Compare the painted time axes at the same peak
    // second before and after a new reading arrives ahead of the pending timer.
    let start = Instant::now();
    let ids = ["live-memory", "live-energy"];
    let (page, context) = cx.add_window_view(|_, _| Pair {
        plots: Plots::new(),
        lines: ids.map(|id| resource_plot(id, BoardForm::Lines, 100)),
        now: start,
    });
    context.update(|window, cx| {
        window.draw(cx).clear(cx);
        page.update(cx, |page, cx| {
            page.lines = ids.map(|id| resource_plot(id, BoardForm::Lines, 101));
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let clock = Rc::clone(&page.read(cx).plots.clock);
        let ids = ["live-memory", "live-cpu"];
        let early = start + Duration::from_millis(875);
        clock.advance(early, cx);
        page.update(cx, |page, cx| {
            page.now = early;
            page.lines[1] = resource_plot(ids[1], BoardForm::Lines, 101);
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let peak = |cx: &App| {
            ids.map(|id| {
                let plot = clock.views.borrow()[id].view.read(cx);
                let axis = charts::plot_bounds(plot.measured.at(clock.now.get()));
                axis.origin.x + axis.size.width * plot.shown.panel.positions.as_ref().unwrap()[1]
            })
        };
        let before = peak(cx);
        assert_eq!(before[0], before[1]);
        let pending = clock.timer.borrow().as_ref().unwrap().0;
        page.update(cx, |page, cx| {
            page.now += Duration::from_millis(5);
            page.lines = ids.map(|id| resource_plot(id, BoardForm::Lines, 102));
            cx.notify();
        });
        window.draw(cx).clear(cx);

        let after = peak(cx);
        assert_eq!(after[0], after[1]);
        assert!(after[0] < before[0]);
        assert!(before[0] - after[0] < px(0.03));
        assert!(clock.timer.borrow().as_ref().unwrap().0 > pending);
    });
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
            plots.begin_frame(Some(start), false);
            for id in lines {
                let shown = resource_plot(id, BoardForm::Lines, first);
                drop(plots.plot(shown, cx));
            }
            drop(plots.plot(
                resource_plot("live-thermal", BoardForm::States(Vec::new()), first),
                cx,
            ));
        }

        plots.clock.advance(start + Duration::from_millis(500), cx);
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

/// A minute from second `first` of a line that reads 1 at second 129, beside one that reads 900 at
/// second `peak` where the minute begins or ends there.
fn peaking_plot(id: &str, peak: i32, first: i32) -> Shown {
    let mut shown = resource_plot(id, BoardForm::Lines, first.to_u64().unwrap());
    let panel = Rc::make_mut(&mut shown.panel);
    let mut high = panel.lines[0].clone();
    high.color = "#ff0000".into();
    high.name = "Peak".into();
    panel.lines[0].values = vec![None, Some(1.0), None];
    panel.positions = Some(vec![
        0.0,
        (129 - first).to_f32().unwrap() / 60.0,
        59.0 / 60.0,
    ]);
    high.values = vec![None, None, None];
    if peak == first {
        high.values[0] = Some(900.0);
    } else if peak == first + 59 {
        high.values[2] = Some(900.0);
    }
    panel.lines.push(high);
    shown.inspection.upper = 2;
    shown
}

#[gpui::test]
fn history_moves_smoothly_when_a_peak_enters_or_leaves(cx: &mut gpui::TestAppContext) {
    // A peak arrives at second 160 on one plot and leaves at second 100
    // on the other. Track the painted height of second 129 through both.
    let start = cx.executor().now();
    let lines = |first| {
        [("growing", 160), ("shrinking", 100)].map(|(id, peak)| peaking_plot(id, peak, first))
    };
    let (page, context) = cx.add_window_view(|_, _| Pair {
        plots: Plots::new(),
        lines: lines(100),
        now: start,
    });
    let heights = |window: &mut Window, cx: &mut App| {
        window.draw(cx).clear(cx);
        let mut dots: Vec<_> = window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.background == gpui::Background::from(gpui::rgb(0x0057_94f2)))
            .map(|quad| quad.bounds.center().y.as_f32())
            .collect();
        assert_eq!(dots.len(), 2);
        // The growing plot stands above the shrinking one, whichever was painted first.
        dots.sort_by(f32::total_cmp);
        [dots[0], dots[1]]
    };
    context.update(|window, cx| {
        let before = heights(window, cx);
        page.update(cx, |page, cx| {
            page.lines = lines(101);
            cx.notify();
        });
        let arrival = heights(window, cx);
        let clock = Rc::clone(&page.read(cx).plots.clock);
        let mut frame = |millis| {
            clock.advance(start + Duration::from_millis(millis), cx);
            heights(window, cx)
        };
        let early = frame(16);
        let halfway = frame(180);
        let after = frame(500);

        assert!(after[0] - before[0] > 80.0, "{before:?} {after:?}");
        assert!(before[1] - after[1] > 80.0);
        for i in 0..2 {
            assert!((arrival[i] - before[i]).abs() < 0.01);
            assert!((early[i] - before[i]).abs() < 2.0);
            assert!((halfway[i] - before[i].midpoint(after[i])).abs() < 1.0);
        }
    });
}

fn resource_plot(id: &str, form: BoardForm, first: u64) -> Shown {
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": id, "title": id, "unit": "%",
        "lines": [{"name": "Busy", "color": "#5794f2", "values": [20.0, 100.0]}]
    }))
    .unwrap();
    panel.board.form = form;
    let time = TimeWindow { first, span: 60 };
    panel.window = Some(time);
    panel.positions = Some(
        [129, 130]
            .map(|second| (second - first).to_f32().unwrap() / 60.0)
            .to_vec(),
    );
    Shown::new(
        Rc::new(panel),
        Inspection {
            lower: 0,
            selected: 1,
            upper: 1,
        },
        px(300.0),
        Some(time),
    )
}

#[test]
fn a_new_mean_gets_enough_frames_to_enter_the_plot() {
    // At 2x a ten-second span moves ten physical pixels on its first tick.
    // The following tick moves only one.
    let delay = |first| {
        let mut line = resource_plot("live-cpu", BoardForm::Lines, first);
        Rc::make_mut(&mut line.panel).window = Some(TimeWindow { first, span: 900 });
        Frame::Slide {
            span: 900,
            remaining: 1.0,
            time_left: 1.0,
        }
        .delay(&line.panel, px(450.0), 2.0)
    };

    assert_eq!(delay(100), Some(Duration::from_millis(50)));
    assert_eq!(delay(101), Some(Duration::from_millis(250)));
}

#[test]
fn redraws_follow_the_distance_a_tick_moves_on_screen() {
    // At twice the scale a minute moves ten pixels, five minutes two and an hour a fraction.
    let line = resource_plot("live-cpu", BoardForm::Lines, 101);
    let delays = [(1200.0, 60), (300.0, 60), (300.0, 300), (300.0, 3600)].map(|(width, span)| {
        Frame::Slide {
            span,
            remaining: 1.0,
            time_left: 1.0,
        }
        .delay(&line.panel, px(width), 2.0)
    });

    assert_eq!(
        delays,
        [40, 20, 6, 2].map(|steps| Some(Duration::from_secs_f64(1.0 / f64::from(steps))))
    );
    assert_eq!(Frame::Still.delay(&line.panel, px(300.0), 2.0), None);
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

    let motion = Motion::between(before, after, start, None).unwrap();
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

    assert!(Motion::between(before, after, Instant::now(), None).is_none());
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
    let motion = Motion::between(before, after, start, None).unwrap();

    let offsets = [2.0, 5.0, 10.0, 13.0].map(|speed| {
        let width = px(speed * 60.0);
        [0, 500, 1000].map(|ms| {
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

#[test]
#[cfg(feature = "automation")]
fn hover_aims_inside_the_visible_part_of_a_sliding_second() {
    // At 1.75 seconds of travel the penultimate second has only its first quarter in view.
    let axis = TimeWindow {
        first: 100,
        span: 60,
    };
    let frame = Frame::Slide {
        span: 60,
        remaining: 1.75,
        time_left: 1.0,
    };
    let fraction = frame.hover_fraction(axis, 158).unwrap();
    assert_eq!(axis.second_at(fraction), Some(158));
    let width = px(300.0);
    assert!(width * fraction + frame.offset(width) < width);
    assert_eq!(frame.hover_fraction(axis, 159), None);
    assert_eq!(frame.hover_fraction(axis, 157), axis.fraction_of(157));
}

#[test]
fn a_five_minute_plot_keeps_moving_up_to_the_next_tick() {
    // Follow an old peak through the final eighth of a second and into the next slide.
    let start = Instant::now();
    let window = |first| TimeWindow { first, span: 300 };
    let next = start + Duration::from_secs(1);
    let first = Motion::between(window(100), window(101), start, None).unwrap();
    let second = Motion::between(window(101), window(102), next, Some(first)).unwrap();
    let step = Duration::from_millis(125);
    let width = px(300.0);

    let late = start + Duration::from_millis(875);
    assert_eq!(first.frame(late).offset(width), px(0.125));
    assert_eq!(first.frame(next), Frame::Still);
    assert_eq!(second.frame(next).offset(width), px(1.0));
    assert_eq!(second.frame(next + step).offset(width), px(0.875));
}

#[test]
fn live_keeps_an_even_speed_through_a_day_of_uneven_tick_arrivals() {
    // Deliver each second up to a quarter second early. Check the axis at each
    // midpoint and where it would stop without another reading.
    let start = Instant::now();
    let window = |first| TimeWindow { first, span: 60 };
    let mut previous = None;
    for tick in 0..86_400 {
        let scheduled = start + Duration::from_secs(tick);
        let early = Duration::from_millis((tick * 137) % 251);
        let arrival = scheduled.checked_sub(early).unwrap();

        let motion = Motion::between(window(tick), window(tick + 1), arrival, previous).unwrap();
        let halfway = motion.frame(scheduled + Duration::from_millis(500));
        let end = motion.frame(scheduled + Duration::from_secs(1));

        assert_eq!(halfway.offset(px(600.0)), px(5.0), "tick {tick}");
        assert_eq!(end, Frame::Still, "tick {tick}");
        previous = Some(motion);
    }
}

#[test]
fn delayed_readings_arriving_together_carry_at_most_one_tick() {
    // Deliver three successive readings at once and check how far the axis travels.
    let start = Instant::now();
    let window = |first| TimeWindow { first, span: 300 };
    let mut previous = None;
    for first in 100..103 {
        previous = Motion::between(window(first), window(first + 1), start, previous);
    }

    let slide = previous.unwrap();
    assert_eq!(slide.frame(start).offset(px(300.0)), px(2.0));
    let late = slide.frame(start + Duration::from_millis(875));
    assert_eq!(
        late.delay(
            &resource_plot("live-cpu", BoardForm::Lines, 101).panel,
            px(30.0),
            2.0
        ),
        Some(Duration::from_millis(125))
    );
    assert_eq!(slide.frame(start + Duration::from_secs(1)), Frame::Still);
}
