use gpui::{TestAppContext, px};

use super::{InputDriver, InputHarness};

#[gpui::test]
fn holding_a_second_keeps_the_page_where_the_user_scrolled(cx: &mut TestAppContext) {
    // Goal: holding a second never moves the page, though every chart then draws that second.
    // Method: scroll Everything down, pause, and read how far down the page is.
    let mut harness = InputHarness::setup_route(cx, "everything");
    harness.driver.resize_window(1320.0, 700.0);
    harness.driver.scroll_down(px(600.0));

    harness.driver.pause();

    assert!(harness.driver.requested_second().is_some());
    assert_eq!(harness.driver.scrolled(), px(600.0));
    harness.teardown();
}

#[gpui::test]
fn narrowing_the_window_keeps_the_page_from_its_top(cx: &mut TestAppContext) {
    // Goal: resizing the window never sends the page back to its top.
    // Method: scroll Everything down, narrow the window, and read how far down the page is.
    let mut harness = InputHarness::setup_route(cx, "everything");
    harness.driver.resize_window(1320.0, 700.0);
    harness.driver.scroll_down(px(600.0));

    harness.driver.resize_window(900.0, 700.0);

    assert_eq!(harness.driver.scrolled(), px(600.0));
    harness.teardown();
}

impl InputDriver {
    fn scroll_down(&mut self, distance: gpui::Pixels) {
        self.scroll_by(distance);
        assert_eq!(self.scrolled(), distance);
    }

    /// Scrolls the page down by `distance`, or up where that is below zero.
    pub(super) fn scroll_by(&mut self, distance: gpui::Pixels) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.list.scroll_by(distance);
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// How far down the page the top of the viewport is.
    fn scrolled(&self) -> gpui::Pixels {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.list.logical_scroll_top().offset_in_item
        })
    }
}
