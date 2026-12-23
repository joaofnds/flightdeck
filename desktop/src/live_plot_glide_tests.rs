use std::time::{Duration, Instant};

use gpui::{Context, IntoElement, Render, prelude::*, px};

use super::*;
use crate::charts::Inspection;
use crate::data::Panel;
use crate::live_plot::{Plots, Shown};

/// What a chart's layer was last told, which the tests read in place of a screen.
#[derive(Clone, Debug, PartialEq)]
enum Told {
    Moving(Travel),
    Hidden,
    Overlaid(Overlay),
}

type Record = Rc<RefCell<Vec<Told>>>;

/// A layer that keeps what it is told.
struct FakeLayer(Record);

impl Layer for FakeLayer {
    fn place(&self, _: Place, _: Pixels) {}

    fn start(&self, _: &Scene<'_>, travel: &Travel) -> bool {
        self.0.borrow_mut().push(Told::Moving(travel.clone()));
        true
    }

    fn hide(&self) {
        self.0.borrow_mut().push(Told::Hidden);
    }

    fn overlay(&self, overlay: Overlay, _: Place) {
        self.0.borrow_mut().push(Told::Overlaid(overlay));
    }

    #[cfg(feature = "automation")]
    fn remaining(&self) -> Option<f32> {
        None
    }
}

/// A page of one chart.
struct Page {
    plots: Plots,
    /// The seconds the chart shows.
    span: u64,
    /// The plot's width, in points.
    width: f32,
    first: u64,
    /// The newest reading.
    newest: f32,
    now: Instant,
    clear: bool,
    drawn: bool,
    /// How far across the chart the pointer is.
    pointed: Option<f32>,
    tooltip: Option<Bounds<Pixels>>,
    /// Whether the page follows the newest second, which it does not until one arrives.
    following: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let following = self.following.then_some(self.now);
        self.plots.begin_frame(following, self.clear);
        let mut page = gpui::div().size_full();
        if self.drawn {
            let (plot, _) = self
                .plots
                .plot(shown((self.first, self.span), self.newest), cx);
            page = page.child(gpui::div().w(px(self.width + 8.0)).h(px(112.0)).child(plot));
        }
        self.plots.tooltip_place().set(self.tooltip);
        let pointed = self.pointed;
        let finish = self.plots.finish_frame(move || pointed);
        page.child(gpui::canvas(|_, _, _| (), move |_, (), _, cx| finish(cx)).size(px(0.0)))
    }
}

fn shown((first, span): (u64, u64), newest: f32) -> Shown {
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "live-memory", "title": "Memory", "unit": "W",
        "lines": [{"name": "Busy", "color": "#5794f2", "values": [20.0, newest]}]
    }))
    .unwrap();
    let time = TimeWindow { first, span };
    panel.window = Some(time);
    panel.positions = Some(
        [129, 130]
            .map(|second| {
                let [offset, span] = [second - first, span]
                    .map(|seconds| crate::charts::number(usize::try_from(seconds).unwrap()));
                offset / span
            })
            .to_vec(),
    );
    let inspection = Inspection {
        lower: 0,
        selected: 1,
        upper: 1,
    };

    Shown::new(Rc::new(panel), inspection, px(600.0), Some(time))
}

/// Opens the page, lays its chart out and brings the next reading, which starts a slide.
fn slide(clear: bool, cx: &mut gpui::TestAppContext) -> (gpui::Entity<Page>, Record, Instant) {
    let start = cx.executor().now();
    let record = Record::default();
    let told = Rc::clone(&record);
    let (page, context) = cx.add_window_view(|_, _| {
        let mut plots = Plots::new();
        plots.carry_with(Rc::new(move |_| Ok(Box::new(FakeLayer(Rc::clone(&told))))));
        Page {
            plots,
            span: 60,
            width: 600.0,
            first: 100,
            newest: 100.0,
            now: start,
            clear,
            drawn: true,
            pointed: None,
            tooltip: None,
            following: true,
        }
    });
    context.update(|window, cx| window.draw(cx).clear(cx));
    change(&page, context, |page| page.first = 101);

    (page, record, start)
}

fn change(
    page: &gpui::Entity<Page>,
    context: &mut gpui::VisualTestContext,
    change: impl FnOnce(&mut Page),
) {
    context.update(|window, cx| {
        page.update(cx, |page, cx| {
            change(page);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
}

fn visual(cx: &gpui::TestAppContext) -> gpui::VisualTestContext {
    gpui::VisualTestContext::from_window(cx.windows()[0], cx)
}

/// What the layer was told, in order.
fn events(record: &Record) -> Vec<&'static str> {
    let record = record.borrow();
    let names = record.iter().map(|told| match told {
        Told::Moving(_) => "moving",
        Told::Hidden => "hidden",
        Told::Overlaid(_) => "overlaid",
    });
    names.collect()
}

/// The way the layer was last sent, which the last thing it was told has to be.
fn travel(record: &Record) -> Travel {
    match record.borrow().last() {
        Some(Told::Moving(travel)) => travel.clone(),
        other => panic!("the layer was last told {other:?}"),
    }
}

fn assert_close(actual: Pixels, expected: f32) {
    assert!((f32::from(actual) - expected).abs() < 0.001, "{actual:?}");
}

#[gpui::test]
fn a_layer_carries_a_new_reading_in_and_the_window_draws_no_step(cx: &mut gpui::TestAppContext) {
    // Goal: gliding costs the window one drawing a reading. Method: bring a reading, let the
    // second pass and count the plot's renders.
    let (page, record, _) = slide(true, cx);
    let renders = cx.read_entity(&page, |page, _| page.plots.renders());

    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();

    assert_eq!(events(&record), ["moving"]);
    cx.read_entity(&page, |page, _| assert_eq!(page.plots.renders(), renders));
}

#[gpui::test]
fn a_chart_first_drawn_at_rest_glides_once_the_page_follows(cx: &mut gpui::TestAppContext) {
    // Goal: a window opened before the recording's first reading glides like any other. Method:
    // draw the chart at rest, then follow the newest second, then bring the next one.
    let start = cx.executor().now();
    let record = Record::default();
    let told = Rc::clone(&record);
    let (page, context) = cx.add_window_view(|_, _| {
        let mut plots = Plots::new();
        plots.carry_with(Rc::new(move |_| Ok(Box::new(FakeLayer(Rc::clone(&told))))));
        Page {
            plots,
            span: 60,
            width: 600.0,
            first: 100,
            newest: 100.0,
            now: start,
            clear: true,
            drawn: true,
            pointed: None,
            tooltip: None,
            following: false,
        }
    });
    context.update(|window, cx| window.draw(cx).clear(cx));

    change(&page, context, |page| page.following = true);
    change(&page, context, |page| page.first = 101);

    assert_eq!(events(&record), ["moving"]);
}

#[gpui::test]
fn a_layer_shows_a_new_high_whole_from_its_first_step(cx: &mut gpui::TestAppContext) {
    // Goal: a reading past the axis is never cut off while its layer glides. Method: bring a
    // reading far above the axis and read the limits the layer's picture was drawn between.
    let (page, record, _) = slide(true, cx);

    change(&page, &mut visual(cx), |page| {
        page.first = 102;
        page.newest = 900.0;
    });

    assert_eq!(record.borrow().len(), 2);
    let scale = cx.read_entity(&page, |page, cx| page.plots.scale("live-memory", cx));
    assert!(scale.unwrap().maximum >= 900.0, "{scale:?}");
}

#[gpui::test]
fn the_window_draws_every_step_under_a_thing_that_lies_over_the_page(
    cx: &mut gpui::TestAppContext,
) {
    // Goal: a layer never covers a menu or a cursor. Method: bring a reading while the page is
    // covered, and let part of the second pass.
    let (page, record, _) = slide(false, cx);
    let renders = cx.read_entity(&page, |page, _| page.plots.renders());

    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    visual(cx).update(|window, cx| window.draw(cx).clear(cx));

    assert_eq!(*record.borrow(), []);
    cx.read_entity(&page, |page, _| assert!(page.plots.renders() > renders));
}

#[gpui::test]
fn a_cover_that_comes_mid_slide_gives_the_chart_back_to_the_window(cx: &mut gpui::TestAppContext) {
    // Goal: the window draws the curves again the moment something lies over them. Method: cover
    // the page after a layer took its chart.
    let (page, record, start) = slide(true, cx);
    let renders = cx.read_entity(&page, |page, _| page.plots.renders());

    change(&page, &mut visual(cx), |page| {
        page.clear = false;
        page.now = start + Duration::from_millis(400);
    });

    assert_eq!(events(&record), ["moving", "hidden"]);
    cx.read_entity(&page, |page, _| {
        assert_eq!(page.plots.renders(), renders + 1);
    });
}

#[gpui::test]
fn a_chart_that_leaves_the_page_takes_its_layer_along(cx: &mut gpui::TestAppContext) {
    // Goal: no chart stays over a page that does not show it. Method: draw the page without its
    // chart in the frame after a layer took it.
    let (page, record, _) = slide(true, cx);

    change(&page, &mut visual(cx), |page| page.drawn = false);

    assert_eq!(events(&record), ["moving", "hidden"]);
}

#[gpui::test]
fn a_chart_stands_still_where_motion_is_reduced(cx: &mut gpui::TestAppContext) {
    // Goal: no chart glides for a user who asked macOS for less motion. Method: reduce motion
    // before the reading comes.
    cx.update(|cx| cx.set_reduce_motion(true));

    let (_, record, _) = slide(true, cx);

    assert_eq!(*record.borrow(), []);
}

#[gpui::test]
fn a_layer_steps_evenly_from_the_new_reading_to_rest(cx: &mut gpui::TestAppContext) {
    // Goal: the picture moves at one pace and stops where the window would draw it. Method:
    // bring a reading to a plot whose seconds stand 10 points apart.
    let (_, record, _) = slide(true, cx);

    let Travel { steps, seconds } = travel(&record);
    assert_close(px(seconds), 1.0);
    assert_eq!(steps.len(), 20);
    for (taken, step) in steps.iter().enumerate() {
        assert_close(step.distance, 10.0 - crate::charts::number(taken) / 2.0);
        assert_close(step.covered, 0.0);
    }
}

#[gpui::test]
fn a_layer_uncovers_a_finished_span_as_it_carries_it_in(cx: &mut gpui::TestAppContext) {
    // Goal: a chart too narrow for a point a second glides on a layer too, and the segment that
    // ends its newest span comes in rather than appears. Method: narrow the plot to 180 points,
    // which draws spans of two seconds 3 points a second apart, and bring the second that ends
    // the span.
    let (page, record, _) = slide(true, cx);
    change(&page, &mut visual(cx), |page| page.width = 180.0);
    record.borrow_mut().clear();

    change(&page, &mut visual(cx), |page| page.first = 102);

    assert_eq!(events(&record), ["moving"]);
    let steps = travel(&record).steps;
    assert!(steps.len() <= 20, "{}", steps.len());
    assert_close(steps[0].covered, 3.0);
    let last = steps[steps.len() - 1];
    assert!(last.covered > px(0.0), "{last:?}");
    assert!(last.covered < px(0.5), "{last:?}");
}

#[gpui::test]
fn a_cover_counts_until_it_is_dropped(cx: &mut gpui::TestAppContext) {
    let cover = cx.update(Cover::raise);
    assert!(cx.update(|cx| Cover::raised(cx)));

    drop(cover);

    assert!(!cx.update(|cx| Cover::raised(cx)));
}

/// Opens a page of an hour, a pixel of which takes several seconds to pass, on a layer.
fn slow(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Page>, Record) {
    let (page, record, _) = slide(true, cx);
    change(&page, &mut visual(cx), |page| {
        page.span = 3_600;
        page.first = 102;
    });
    // A new span stands still until the next second slides it.
    change(&page, &mut visual(cx), |page| page.first = 103);
    record.borrow_mut().clear();
    (page, record)
}

#[gpui::test]
fn a_slow_chart_keeps_its_picture_until_it_would_move_half_a_pixel(cx: &mut gpui::TestAppContext) {
    // Goal: fifteen charts of an hour cost little to leave open, since drawing their pictures
    // again each second to move them a tenth of a pixel took 3% of a core. Method: let seconds
    // pass with no new point on a plot 600 pixels wide, a third of one a second at the test's
    // two pixels a point, and count the pictures drawn.
    let (page, record) = slow(cx);

    change(&page, &mut visual(cx), |page| page.first = 104);
    assert_eq!(events(&record), [""; 0]);

    change(&page, &mut visual(cx), |page| page.first = 105);
    assert_eq!(events(&record), ["moving"]);
}

#[gpui::test]
fn a_slow_chart_draws_a_new_point_at_once(cx: &mut gpui::TestAppContext) {
    // Goal: a chart that keeps its picture never shows an old reading. Method: change the newest
    // reading in the second after the picture was drawn.
    let (page, record) = slow(cx);

    change(&page, &mut visual(cx), |page| {
        page.first = 104;
        page.newest = 60.0;
    });

    assert_eq!(events(&record), ["moving"]);
}

#[gpui::test]
fn a_slow_chart_draws_again_when_its_plot_is_resized(cx: &mut gpui::TestAppContext) {
    // Goal: a kept picture never stretches over a plot of another size. Method: widen the plot
    // in the second after the picture was drawn.
    let (page, record) = slow(cx);

    change(&page, &mut visual(cx), |page| {
        page.first = 104;
        page.width = 640.0;
    });

    assert_eq!(events(&record), ["moving"]);
}

#[gpui::test]
fn a_layer_shows_the_line_at_the_pointer_and_leaves_room_for_the_tooltip(
    cx: &mut gpui::TestAppContext,
) {
    // Goal: a chart glides on under the pointer with the pointer's line and tooltip in sight.
    // Method: point halfway across a plot 600 points wide, with a tooltip over it, once a layer
    // carries the chart.
    let (page, record, _) = slide(true, cx);
    let tooltip = Bounds::new(
        gpui::point(px(312.0), px(20.0)),
        gpui::size(px(216.0), px(80.0)),
    );

    change(&page, &mut visual(cx), |page| {
        page.pointed = Some(0.5);
        page.tooltip = Some(tooltip);
    });

    let left = crate::charts::PLOT_INSETS.left;
    assert_eq!(
        record.borrow()[1..],
        [Told::Overlaid(Overlay {
            cursor: Some(left + px(300.0)),
            tooltip: Some(tooltip),
        })]
    );
}

#[gpui::test]
fn a_layer_drops_the_line_and_the_gap_once_the_pointer_leaves(cx: &mut gpui::TestAppContext) {
    // Goal: nothing of a hover stays on a chart after it ends. Method: point at the chart, then
    // draw two frames without the pointer, the second of which has nothing to tell the layer.
    let (page, record, _) = slide(true, cx);
    change(&page, &mut visual(cx), |page| page.pointed = Some(0.5));
    record.borrow_mut().clear();

    change(&page, &mut visual(cx), |page| page.pointed = None);
    change(&page, &mut visual(cx), |_| {});

    assert_eq!(*record.borrow(), [Told::Overlaid(Overlay::default())]);
}
