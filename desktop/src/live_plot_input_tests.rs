use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{Bounds, Pixels, TestAppContext, px};

use super::{InputDriver, InputHarness};
use crate::charts::picture::tests::spaces;
use crate::live_plot::Studio;
use crate::live_plot::stage::{Scene, Stage};
use crate::live_plot::time::Way;

#[gpui::test]
fn clicking_the_gutter_cannot_move_a_hold(cx: &mut TestAppContext) {
    // Pin the previous second in the fixture, then click beyond the right edge of its axis.
    let mut harness = InputHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.pin_previous_second();
    let pinned = driver.pinned_second().unwrap();
    let plot = driver.plot_bounds("board-power-plot");
    let position = gpui::point(plot.right() + px(4.0), plot.center().y);
    driver
        .context
        .simulate_click(position, gpui::Modifiers::none());
    driver.context.run_until_parked();

    assert_eq!(driver.pinned_second(), Some(pinned));
    harness.teardown();
}

#[gpui::test]
fn a_redraw_with_nothing_new_draws_no_chart_again(cx: &mut TestAppContext) {
    // Goal: drawing the page again builds no chart's plot again when nothing a chart shows
    // changed. Method: draw the whole of Everything, notify the page with nothing changed, and
    // count the page's renders and the plots' renders.
    let mut harness = InputHarness::setup_route(cx, "everything");
    harness.driver.show_the_whole_page();
    let drawn = harness.driver.draws();
    assert!(drawn.plots > 0);

    harness.driver.redraw_the_page();

    assert!(harness.driver.draws().page > drawn.page);
    assert_eq!(harness.driver.draws().plots, drawn.plots);
    harness.teardown();
}

#[gpui::test]
fn hovering_a_line_chart_draws_no_chart_again(cx: &mut TestAppContext) {
    // Goal: a hover draws the cursor and the readouts over the plots already drawn, since a
    // line chart draws the same readings whatever second is selected. Method: draw Heat and
    // power, move the pointer onto an earlier second of its chart, and count the plots' renders.
    let mut harness = InputHarness::setup(cx);
    let drawn = harness.driver.draws();

    harness.driver.hover_previous_second();

    assert!(harness.driver.draws().page > drawn.page);
    assert_eq!(harness.driver.draws().plots, drawn.plots);
    harness.teardown();
}

#[gpui::test]
fn a_later_reading_draws_the_charts_again(cx: &mut TestAppContext) {
    // Goal: a held plot never shows older readings than the page holds. Method: draw Heat and
    // power over three seconds, append the next three as a restarted collector writes
    // them, let the clock pass them, and count the plots' renders.
    let mut harness = InputHarness::setup(cx);
    let drawn = harness.driver.draws();

    harness.driver.collect_three_later_seconds();

    assert!(harness.driver.draws().plots > drawn.plots);
    harness.teardown();
}

#[gpui::test]
fn a_wider_window_draws_the_charts_again(cx: &mut TestAppContext) {
    // Goal: a held plot is drawn again at its new size when its card changes width. Method:
    // draw Heat and power, widen the window, and count the plots' renders.
    let mut harness = InputHarness::setup(cx);
    let drawn = harness.driver.draws();

    harness.driver.widen_the_window();

    assert!(harness.driver.draws().plots > drawn.plots);
    harness.teardown();
}

#[gpui::test]
fn leaving_a_page_lets_go_of_its_plots(cx: &mut TestAppContext) {
    // Goal: the page holds the readings of the charts it draws and no others, since each held
    // plot keeps its panel. Method: draw the whole of Everything, go to Heat and power and draw it
    // again, since a frame lets go of the plots the frame before it did not draw, and count the
    // plots the page holds against the charts it draws.
    let mut harness = InputHarness::setup_route(cx, "everything");
    harness.driver.show_the_whole_page();
    let overview = harness.driver.plots_held();

    harness.driver.go_to("power-dashboard");
    harness.driver.redraw_the_page();
    let drawn = harness.driver.charts_drawn();

    assert!(drawn > 0);
    assert!(harness.driver.plots_held() < overview);
    assert_eq!(harness.driver.plots_held(), drawn);
    harness.teardown();
}

/// What the layers under the window were last told to show, by chart.
type Shown = Rc<RefCell<BTreeMap<String, Layer>>>;

#[derive(Clone, Debug, PartialEq)]
struct Layer {
    version: u64,
    way: Way,
    plot: Bounds<Pixels>,
}

/// Keeps what it is told to show, in the place of macOS's layers.
struct Told(Shown);

impl Stage for Told {
    fn present(&mut self, scene: &Scene<'_>) {
        let layer = |actor: &crate::live_plot::stage::Actor<'_>| {
            let plotted = actor.plotted.as_ref()?;
            let layer = Layer {
                version: plotted.version,
                way: (**plotted.way).clone(),
                plot: actor.plot,
            };
            Some((actor.key.to_owned(), layer))
        };
        *self.0.borrow_mut() = scene.actors.iter().filter_map(layer).collect();
    }

    #[cfg(feature = "automation")]
    fn stands(&self, _: &str) -> Option<f64> {
        None
    }
}

/// Everything over a minute, on layers that keep what they are told once the page stands still.
fn layered(cx: &mut TestAppContext) -> (InputHarness, Shown) {
    layered_route(cx, "everything")
}

/// The page `route` in the same way.
fn layered_route(cx: &mut TestAppContext, route: &str) -> (InputHarness, Shown) {
    let mut harness = InputHarness::setup_gliding(cx, route);
    harness
        .driver
        .show_range(crate::time_range::Range::minutes(1));
    let shown = Shown::default();
    let studio = Studio {
        stage: Some(Box::new(Told(Rc::clone(&shown)))),
        spaces: spaces(),
    };
    let driver = &mut harness.driver;
    driver.view.update(&mut driver.context, |page, cx| {
        page.plots.draw_with(studio);
        cx.notify();
    });
    driver.context.run_until_parked();
    (harness, shown)
}

#[gpui::test]
fn a_menu_over_the_charts_changes_nothing_of_how_they_move(cx: &mut TestAppContext) {
    // Goal: the charts glide on under anything that opens over them. Method: open the list of what
    // a point shows, point at an item of it and close it, and compare what the layers are told.
    let (mut harness, shown) = layered(cx);
    let before = shown.borrow().clone();
    assert!(before.contains_key("board-cpu"));

    harness.driver.click_control("board-condense");
    let open = shown.borrow().clone();
    assert!(harness.driver.reading_is_visible("board-condense-menu"));
    harness.driver.press("down");
    harness.driver.press("escape");

    assert_eq!(open, before);
    assert_eq!(*shown.borrow(), before);
    harness.teardown();
}

#[gpui::test]
fn a_new_reading_moves_no_chart_off_its_way(cx: &mut TestAppContext) {
    // Goal: the second a reading comes in looks like any other. Method: pass three seconds, and
    // compare how far the charts move within each tenth of them.
    let (mut harness, shown) = layered(cx);
    let driver = &mut harness.driver;
    let stands = |driver: &InputDriver| {
        let now = driver.context.executor().now();
        shown.borrow()["board-cpu"].way.at(now)
    };
    let mut stood = vec![stands(driver)];

    for _ in 0..3 {
        driver.glide_a_second(|driver| stood.push(stands(driver)));
    }

    for pair in stood.windows(2) {
        // The chart moves in steps of a pixel or a few.
        let moved = pair[1] - pair[0];
        assert!((moved - 0.1).abs() < 0.05, "{moved}: {stood:?}");
    }
    harness.teardown();
}

#[gpui::test]
fn a_new_reading_leaves_the_charts_to_the_layers(cx: &mut TestAppContext) {
    // Goal: a chart that only goes on costs the window no frame of its own, second after second.
    // Method: pass three seconds in tenths, and read what the charts are drawn on after each.
    let (mut harness, _) = layered(cx);
    let mut layers = vec![harness.driver.layers_draw()];

    for _ in 0..3 {
        let driver = &mut harness.driver;
        driver.glide_a_second(|driver| layers.push(driver.layers_draw()));
    }

    assert!(layers.len() > 3);
    assert!(layers.iter().all(|drawn| *drawn), "{layers:?}");
    harness.teardown();
}

#[gpui::test]
fn a_chart_of_another_range_comes_with_the_words_of_its_frame(cx: &mut TestAppContext) {
    // Goal: the window draws the first frame of a range whole, since macOS would show a layer's
    // chart before the words beside it. Method: ask for a quarter hour, read what the charts of the
    // very next frame are drawn on, and again once the page has settled.
    let (mut harness, _) = layered(cx);
    let versions = harness.driver.draws().plots;

    let driver = &mut harness.driver;
    driver.context.executor().set_block_on_ticks(1_000..=1_000);
    driver.view.update(&mut driver.context, |page, cx| {
        page.set_range(crate::time_range::Range::minutes(15), cx);
    });
    let changed = driver.draws().plots > versions;
    let first = driver.layers_draw();
    driver.context.run_until_parked();
    let settled = driver.layers_draw();

    assert!(changed);
    assert!(!first);
    assert!(settled);
    harness.teardown();
}

#[gpui::test]
fn a_scroll_draws_no_chart_again(cx: &mut TestAppContext) {
    // Goal: a scroll starts and ends without a stall, since the window and the layers show one
    // drawing of each chart. A page that drew its charts again for each of the two stopped for four
    // of the screen's refreshes as a scroll began. Method: let the layers show Everything, scroll
    // by less than the next chart is away, and count the drawings once the layers show it again.
    let (mut harness, _) = layered(cx);
    let driver = &mut harness.driver;
    let (drawn, held) = (driver.drawings(), driver.plots_held());
    assert!(driver.layers_draw());

    driver.scroll_by(px(20.0));

    assert_eq!(driver.plots_held(), held);
    assert!(driver.layers_draw());
    assert_eq!(driver.drawings(), drawn);
    harness.teardown();
}

#[gpui::test]
fn a_chart_that_scrolls_back_into_view_is_not_drawn_again(cx: &mut TestAppContext) {
    // Goal: no scroll stalls where a chart comes back, since a stack of Apps takes longer to draw
    // than the screen shows a frame. Method: scroll the first chart of Heat and power out of view
    // and back, and count the drawings from when it was gone.
    let (mut harness, shown) = layered_route(cx, "power-dashboard");
    let driver = &mut harness.driver;
    driver.resize_window(1320.0, 500.0);
    assert!(shown.borrow().contains_key("board-power"));

    driver.scroll_by(px(1500.0));
    let gone = !shown.borrow().contains_key("board-power");
    let drawn = driver.drawings();
    driver.scroll_by(px(-1500.0));

    assert!(gone);
    assert!(shown.borrow().contains_key("board-power"));
    assert_eq!(driver.drawings(), drawn);
    harness.teardown();
}

#[gpui::test]
fn the_layers_let_go_of_a_page_the_user_left(cx: &mut TestAppContext) {
    // Goal: no chart of one page shows through another. Method: go to another page and to Settings,
    // and read which charts the layers are told to show.
    let (mut harness, shown) = layered(cx);
    assert!(shown.borrow().contains_key("board-disk"));

    harness.driver.go_to("power-dashboard");
    harness.driver.redraw_the_page();

    let keys: Vec<String> = shown.borrow().keys().cloned().collect();
    let drawn = harness.driver.charts_drawn();
    assert_eq!(keys.len(), drawn, "{keys:?}");
    assert!(!shown.borrow().contains_key("board-disk"));
    harness.teardown();
}

/// How many times the page rendered, and how many times a chart of it changed what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Draws {
    page: u64,
    plots: u64,
}

impl InputDriver {
    fn draws(&self) -> Draws {
        self.view.read_with(&self.context, |dashboard, _| Draws {
            page: dashboard.renders,
            plots: dashboard.plots.versions(),
        })
    }

    /// Whether the layers alone drew the charts of the last frame.
    fn layers_draw(&self) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            !dashboard.plots.window_draws()
        })
    }

    /// How many times a chart was drawn.
    fn drawings(&self) -> u64 {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.plots.drawings())
    }

    fn plots_held(&self) -> usize {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.plots.held())
    }

    /// How many of the page's graphs the last frame drew.
    fn charts_drawn(&mut self) -> usize {
        let ids = self.view.read_with(&self.context, |dashboard, _| {
            let ids: Vec<String> = dashboard
                .panels
                .iter()
                .map(|panel| panel.id.clone())
                .collect();
            ids
        });
        ids.into_iter()
            .filter(|id| {
                let selector: &'static str = Box::leak(format!("{id}-plot").into_boxed_str());
                self.context.debug_bounds(selector).is_some()
            })
            .count()
    }

    fn go_to(&mut self, route: &str) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.navigate(route, cx);
        });
        self.context.run_until_parked();
    }

    /// Notifies the page with nothing changed, so it draws again from what it holds.
    fn redraw_the_page(&mut self) {
        self.view.update(&mut self.context, |_, cx| cx.notify());
        self.context.run_until_parked();
    }

    fn show_the_whole_page(&mut self) {
        self.context
            .simulate_resize(gpui::size(px(1536.0), px(5000.0)));
        self.context.run_until_parked();
    }

    fn widen_the_window(&mut self) {
        let size = self.context.update(|window, _| window.viewport_size());
        self.context
            .simulate_resize(gpui::size(size.width + px(200.0), size.height));
        self.context.run_until_parked();
    }
}
