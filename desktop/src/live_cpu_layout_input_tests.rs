use gpui::{Bounds, Pixels, TestAppContext, px};

use super::{InputDriver, InputHarness};

#[gpui::test]
fn cpu_top_places_history_selected_bars_and_heatmap_beside_each_other(cx: &mut TestAppContext) {
    // Goal: in a wide window the CPU page sets its CPU chart, its selected second's bars and its
    // heatmap beside each other, in that order.
    // Method: open the CPU page over three seconds of every reading of six Super and twelve
    // Performance CPUs, 1400 points wide, and measure the three panels.
    let mut harness = InputHarness::setup_route(cx, "cpu");
    harness.driver.resize_cpu_layout(1400.0);

    harness.driver.assert_cpu_layout_wide();

    harness.teardown();
}

#[gpui::test]
fn cpu_top_stacks_in_reference_order_below_the_wide_breakpoint(cx: &mut TestAppContext) {
    // Goal: below the wide breakpoint the CPU page stacks its CPU chart, its selected second's
    // bars and its heatmap, in that order.
    // Method: open the CPU page over three seconds of every reading, 1099 points wide, and
    // measure the three panels.
    let mut harness = InputHarness::setup_route(cx, "cpu");
    harness.driver.resize_cpu_layout(1099.0);

    harness.driver.assert_cpu_layout_stacked();

    harness.teardown();
}

#[gpui::test]
fn cpu_top_reflows_across_the_breakpoint_without_losing_its_panels(cx: &mut TestAppContext) {
    // Goal: the CPU page sets its panels side by side or stacks them each time the window
    // crosses the breakpoint, in either direction, keeping every panel.
    // Method: open the CPU page over three seconds of every reading and resize it from 1099
    // points wide to 1100 and back, measuring the three panels at each width.
    let mut harness = InputHarness::setup_route(cx, "cpu");
    harness.driver.resize_cpu_layout(1099.0);
    harness.driver.assert_cpu_layout_stacked();

    harness.driver.resize_cpu_layout(1100.0);
    harness.driver.assert_cpu_layout_wide();
    harness.driver.resize_cpu_layout(1099.0);

    harness.driver.assert_cpu_layout_stacked();
    harness.teardown();
}

impl InputDriver {
    fn resize_cpu_layout(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(2400.0)));
        self.context.run_until_parked();
    }

    fn cpu_layout_bounds(&mut self) -> [Bounds<Pixels>; 3] {
        [
            self.context.debug_bounds("live-cpu-plot").unwrap(),
            self.context.debug_bounds("cpu-selected-panel").unwrap(),
            self.context.debug_bounds("cpu-heatmap-panel").unwrap(),
        ]
    }

    fn assert_cpu_layout_wide(&mut self) {
        let [history, selected, heatmap] = self.cpu_layout_bounds();
        assert!(history.right() < selected.left());
        assert!(selected.right() < heatmap.left());
        assert_eq!(selected.top(), heatmap.top());
        assert!(selected.top() < history.top());
        assert!(history.bottom() <= selected.bottom());
        assert!(heatmap.size.width > selected.size.width);
        let chart = self
            .context
            .debug_bounds("cpu-activity-history-panel")
            .unwrap();
        assert!((selected.left() - chart.right() - px(8.0)).abs() < px(0.5));
        assert!((heatmap.left() - selected.right() - px(8.0)).abs() < px(0.5));
        assert!((chart.size.width * 0.85 - selected.size.width * 1.35).abs() < px(2.0));
        assert!((heatmap.size.width * 0.85 - selected.size.width * 1.6).abs() < px(2.0));
        let viewport = self.context.update(|window, _| window.viewport_size());
        assert!(heatmap.right() <= viewport.width);
    }

    fn assert_cpu_layout_stacked(&mut self) {
        let [history, selected, heatmap] = self.cpu_layout_bounds();
        assert!(history.bottom() < selected.top());
        assert!(selected.bottom() < heatmap.top());
        assert_eq!(selected.left(), heatmap.left());
        assert_eq!(selected.size.width, heatmap.size.width);
    }
}
