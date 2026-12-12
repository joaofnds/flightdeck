use gpui::{TestAppContext, px};

use super::{InputDriver, InputHarness};

#[gpui::test]
fn folding_the_section_of_the_hovered_chart_shows_the_newest_readings(cx: &mut TestAppContext) {
    // Goal: folding away the chart the pointer is over lets go of its hover, so the page reads
    // the newest second again rather than a second no chart on screen names.
    // Method: open Energy over the older power and the newest, move over the older second on the
    // power breakdown, fold its section from the keyboard, then move the pointer to the sidebar.
    let mut harness = InputHarness::setup_energy_breakdown(cx);
    harness.driver.focus_expanded_energy_section();
    harness
        .driver
        .hover_previous_second_on("live-power-breakdown-plot");
    assert!(harness.driver.has_section_chart_hover());

    harness.driver.press("space");

    assert!(!harness.driver.has_section_chart_hover());
    assert!(
        harness
            .driver
            .reading_is_visible("chart-reading:live-energy:15 W")
    );
    harness.driver.move_section_pointer_to_sidebar();
    assert!(
        harness
            .driver
            .reading_is_visible("chart-reading:live-energy:15 W")
    );
    harness.teardown();
}

macro_rules! offscreen_disclosure_case {
    ($name:ident, $route:literal, $section:literal, $content:literal, $refresh:ident) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: retain a virtualized key handler. Method: focus, scroll away, refresh, type.
            let mut harness = InputHarness::setup_sections(cx, $route);
            harness.driver.click_section($section);
            harness.driver.click_section($section);
            assert!(harness.driver.reading_is_visible($content));
            harness.driver.scroll_disclosure_out_of_view();
            harness.driver.$refresh();

            harness.driver.press("space");
            harness.driver.press("enter");
            harness.driver.press("space");
            harness.driver.return_to_disclosure();

            assert!(!harness.driver.reading_is_visible($content));
            harness.driver.press("enter");
            assert!(harness.driver.reading_is_visible($content));
            harness.teardown();
        }
    };
}

offscreen_disclosure_case!(
    standalone_disclosure_keeps_its_key_handler_outside_overdraw,
    "energy",
    "section:energy-context",
    "live-power-breakdown-plot",
    redraw_section_frame
);
offscreen_disclosure_case!(
    standalone_disclosure_keeps_its_key_handler_after_an_offscreen_live_update,
    "energy",
    "section:energy-context",
    "live-power-breakdown-plot",
    collect_three_later_seconds
);
offscreen_disclosure_case!(
    nested_disclosure_keeps_its_key_handler_outside_overdraw,
    "memory",
    "section:memory-quantities",
    "overview-context:memory-wired:2.8 GiB",
    redraw_section_frame
);
offscreen_disclosure_case!(
    nested_disclosure_keeps_its_key_handler_after_an_offscreen_live_update,
    "memory",
    "section:memory-quantities",
    "overview-context:memory-wired:2.8 GiB",
    collect_three_later_seconds
);

impl InputDriver {
    fn focus_expanded_energy_section(&mut self) {
        self.click_section("section:energy-context");
        self.click_section("section:energy-context");
    }

    fn has_section_chart_hover(&self) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.chart_hover.is_some()
        })
    }

    fn move_section_pointer_to_sidebar(&mut self) {
        self.hover_position(gpui::point(px(20.0), px(300.0)));
        self.context.run_until_parked();
    }

    fn scroll_disclosure_out_of_view(&mut self) {
        self.context
            .simulate_resize(gpui::size(px(1320.0), px(350.0)));
        self.context.run_until_parked();
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
            cx.notify();
        });
        self.context.run_until_parked();
    }

    fn return_to_disclosure(&mut self) {
        self.context
            .simulate_resize(gpui::size(px(1320.0), px(6500.0)));
        self.context.run_until_parked();
    }

    fn redraw_section_frame(&mut self) {
        self.view.update(&mut self.context, |_, cx| cx.notify());
        self.context.run_until_parked();
    }
}
