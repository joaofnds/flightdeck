use gpui::{Bounds, Modifiers, Pixels, TestAppContext, px};

use super::{InputDriver, InputHarness};

/// The labels of Overview's summary cards, in the order the grid lays them out.
const OVERVIEW_CARDS: [&str; 6] = [
    "CPU",
    "GPU",
    "Memory pressure",
    "System power",
    "Disk read",
    "Receive",
];

#[gpui::test]
fn a_click_on_an_overview_summary_card_opens_nothing(cx: &mut TestAppContext) {
    // Goal: a click on a summary card changes nothing, since only the sidebar navigates.
    // Method: click the CPU card of Overview and read the route.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_summary_grid(1320.0);

    harness.driver.click_summary_card("CPU");

    harness.driver.assert_summary_destination("overview");
    harness.teardown();
}

#[gpui::test]
fn overview_summary_uses_four_equal_bounded_columns_at_medium_width(cx: &mut TestAppContext) {
    // Measure all installed cards, including the partial second row, at the reference width.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_summary_grid(840.0);

    harness.driver.assert_summary_grid_columns(4);

    harness.teardown();
}

#[gpui::test]
fn overview_summary_reflows_through_two_four_and_all_card_columns(cx: &mut TestAppContext) {
    // Cross both exact breakpoints with the same readings and equal grid tracks.
    let mut harness = InputHarness::setup_route(cx, "overview");

    harness.driver.resize_summary_grid(639.0);
    harness.driver.assert_summary_grid_columns(2);
    harness.driver.resize_summary_grid(640.0);
    harness.driver.assert_summary_grid_columns(4);
    harness.driver.resize_summary_grid(1099.0);
    harness.driver.assert_summary_grid_columns(4);
    harness.driver.resize_summary_grid(1100.0);
    harness.driver.assert_summary_grid_columns(6);
    harness.driver.resize_summary_grid(639.0);

    harness.driver.assert_summary_grid_columns(2);
    harness.teardown();
}

#[gpui::test]
fn summary_cards_keep_reference_padding_reading_height_and_note_spacing(cx: &mut TestAppContext) {
    // Read the actual content bounds inside the installed CPU summary card.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_summary_grid(1800.0);
    let card = harness.driver.summary_card_bounds("CPU");
    let label = harness
        .driver
        .context
        .debug_bounds("summary-label:CPU")
        .unwrap();
    let value = harness
        .driver
        .context
        .debug_bounds("summary-value:CPU")
        .unwrap();
    let note = harness
        .driver
        .context
        .debug_bounds("summary-note:CPU")
        .unwrap();

    assert_eq!(label.left() - card.left(), px(13.0));
    assert_eq!(label.top() - card.top(), px(13.0));
    assert_eq!(card.right() - label.right(), px(13.0));
    assert_eq!(value.top() - label.bottom(), px(3.0));
    assert_eq!(value.size.height, px(30.0));
    assert_eq!(note.top() - value.bottom(), px(3.0));
    assert_eq!(note.size.height, px(16.0));
    assert_eq!(card.bottom() - note.bottom(), px(13.0));
    harness.teardown();
}

#[gpui::test]
fn a_wide_cpu_summary_fills_four_equal_tracks(cx: &mut TestAppContext) {
    // The four CPU readings fill the same content width as Overview's six readings.
    let mut harness = InputHarness::setup_route(cx, "cpu");
    harness.driver.resize_summary_grid(1320.0);
    let cards = ["CPU", "Performance cores", "Super cores", "Load average"]
        .map(|label| harness.driver.summary_card_bounds(label));
    let viewport = harness
        .driver
        .context
        .update(|window, _| window.viewport_size());

    assert_eq!(cards[0].left(), px(188.0));
    assert_eq!(cards[3].right(), viewport.width - px(24.0));
    for card in cards {
        assert_eq!(card.top(), cards[0].top());
        assert!((card.size.width - cards[0].size.width).abs() <= px(1.0));
    }
    for pair in cards.windows(2) {
        assert_eq!(pair[1].left() - pair[0].right(), px(8.0));
    }
    harness.teardown();
}

impl InputDriver {
    fn resize_summary_grid(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(3500.0)));
        self.context.run_until_parked();
    }

    fn overview_summary_bounds(&mut self) -> [Bounds<Pixels>; 6] {
        OVERVIEW_CARDS.map(|label| self.summary_card_bounds(label))
    }

    /// The bounds of the summary card labelled `label`, whose selector names the reading it
    /// shows.
    fn summary_card_bounds(&mut self, label: &str) -> Bounds<Pixels> {
        let reading = self.view.read_with(&self.context, |dashboard, _| {
            let cards = dashboard.summary_cards();
            let card = cards.iter().find(|card| card.label == label).expect(label);
            card.reading.clone()
        });
        // The test context finds an element only by a selector that lives as long as the test.
        let selector = String::leak(format!("summary-card:{label}:{reading}"));
        self.context.debug_bounds(selector).expect(selector)
    }

    fn assert_summary_grid_columns(&mut self, columns: usize) {
        let cards = self.overview_summary_bounds();
        assert_eq!(
            cards
                .iter()
                .take_while(|card| card.top() == cards[0].top())
                .count(),
            columns
        );
        let viewport = self.context.update(|window, _| window.viewport_size());
        for card in cards {
            assert!((card.size.width - cards[0].size.width).abs() <= px(1.0));
            assert!(card.left() >= px(188.0));
            assert!(card.right() <= viewport.width - px(24.0));
        }
        assert_eq!(cards[1].left() - cards[0].right(), px(8.0));
        if columns < cards.len() {
            assert_eq!(cards[columns].left(), cards[0].left());
            assert_eq!(cards[columns].top() - cards[0].bottom(), px(8.0));
        }
    }
}

impl InputDriver {
    fn click_summary_card(&mut self, label: &str) {
        let bounds = self.summary_card_bounds(label);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    fn assert_summary_destination(&self, route: &str) {
        self.view.read_with(&self.context, |dashboard, _| {
            assert_eq!(dashboard.request.route, route);
        });
    }
}
