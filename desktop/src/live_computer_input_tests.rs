use gpui::{TestAppContext, px};
use recording_files::facts::Facts;
use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness, OPENED_SECOND};
use crate::live_dashboard::files_chart::computer_tests::{OTHER_MAC, THIS_MAC, append_ticks};

impl InputHarness {
    /// Opens the Computer page, 1200 px wide, over a recording of three seconds of a run whose
    /// facts are `facts`, ending the second before the window's clock.
    fn setup_computer(cx: &mut TestAppContext, facts: &Facts<'_>) -> Self {
        let recording = Self::recording();
        append_ticks(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            facts,
            OPENED_SECOND - 3,
        );

        let harness = Self::open_over(cx, "computer", recording);
        harness
            .driver
            .context
            .simulate_resize(gpui::size(px(1200.0), px(2000.0)));
        harness.driver.context.run_until_parked();
        harness
    }
}

#[gpui::test]
fn computer_model_card_shows_the_prototype_specifications_above_the_reference(
    cx: &mut TestAppContext,
) {
    // Goal: the model card reads as the prototype's, with no system details below it.
    // Method: record this Mac's facts and read each rendered specification and section.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    for reading in [
        "computer-model:MacBook Pro",
        "computer-generation:16-inch · 2026",
        "computer-spec:Model identifier:Mac17,8",
        "computer-spec:Chip:Apple M5 Pro",
        "computer-spec:CPU:18 cores",
        "computer-spec:GPU:20 cores",
        "computer-spec:Memory:64 GiB unified memory",
        "computer-schematic-reference",
    ] {
        assert!(harness.driver.reading_is_visible(reading), "{reading}");
    }
    assert!(!harness.driver.reading_is_visible("computer-system-details"));
    harness.driver.assert_computer_sections_ordered();
    harness.driver.assert_computer_model_reference_layout();
    harness.teardown();
}

#[gpui::test]
fn computer_reference_shows_the_prototype_assembly_and_airflow_legend(cx: &mut TestAppContext) {
    // Goal: the open schematic reference names its reference assembly and the airflow scale.
    // Method: record this Mac's facts and read the reference's heading and legend stops.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    for reading in [
        "computer-reference-assembly:MacBook Pro 16″ · 2026 · Apple M5 Pro · Mac17,8 · A3428",
        "computer-airflow-stop:50 °C",
        "computer-airflow-stop:70 °C",
        "computer-airflow-stop:90 °C",
    ] {
        assert!(harness.driver.reading_is_visible(reading), "{reading}");
    }
    harness.teardown();
}

impl InputDriver {
    fn assert_computer_sections_ordered(&mut self) {
        let model = self
            .context
            .debug_bounds("computer-specifications")
            .unwrap();
        let reference = self
            .context
            .debug_bounds("computer-schematic-reference")
            .unwrap();
        assert!(model.bottom() <= reference.top());
    }
}

#[gpui::test]
fn computer_specifications_fit_a_narrow_view(cx: &mut TestAppContext) {
    // Goal: a narrow window keeps every specification inside the model card.
    // Method: resize below the card's width and compare each reading with the card's bounds.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    harness
        .driver
        .context
        .simulate_resize(gpui::size(px(620.0), px(2400.0)));
    harness.driver.context.run_until_parked();

    harness.driver.assert_computer_sections_ordered();
    harness
        .driver
        .assert_computer_specification_fits("computer-spec:Chip:Apple M5 Pro");
    harness
        .driver
        .assert_computer_specification_fits("computer-spec:Memory:64 GiB unified memory");
    harness.teardown();
}

#[gpui::test]
fn a_different_computer_model_keeps_its_reported_identity_without_a_guessed_generation(
    cx: &mut TestAppContext,
) {
    // Goal: another Mac shows what it reports and no title or generation guessed for it.
    // Method: record another Mac's facts, which name no known model, and read the card.
    let mut harness = InputHarness::setup_computer(cx, &OTHER_MAC);

    for reading in [
        "computer-model:This Mac",
        "computer-spec:Model identifier:Mac16,6",
        "computer-spec:Chip:Apple M4 Max",
        "computer-spec:CPU:14 cores",
        "computer-spec:Memory:36 GiB unified memory",
    ] {
        assert!(harness.driver.reading_is_visible(reading), "{reading}");
    }
    assert!(
        !harness
            .driver
            .reading_is_visible("computer-generation:16-inch · 2026")
    );
    harness.teardown();
}

impl InputDriver {
    fn assert_computer_model_reference_layout(&mut self) {
        let panel = self
            .context
            .debug_bounds("computer-specifications")
            .unwrap();
        assert!(panel.size.width <= px(760.0));
        let heading = self
            .context
            .debug_bounds("computer-model:MacBook Pro")
            .unwrap();
        assert!(heading.size.height <= px(24.0));
        let label = self
            .context
            .debug_bounds("computer-spec-label:Chip")
            .unwrap();
        let reading = self
            .context
            .debug_bounds("computer-spec:Chip:Apple M5 Pro")
            .unwrap();
        assert_eq!(label.top(), reading.top());
        assert!(label.right() < reading.left());
    }

    fn assert_computer_specification_fits(&mut self, selector: &'static str) {
        let panel = self
            .context
            .debug_bounds("computer-specifications")
            .unwrap();
        let reading = self.context.debug_bounds(selector).expect(selector);
        assert!(panel.left() <= reading.left());
        assert!(reading.right() <= panel.right());
    }
}

#[gpui::test]
fn computer_reference_inline_link_opens_its_source_when_clicked(cx: &mut TestAppContext) {
    // Goal: a linked run in the reference text opens its source, as the prototype's links do.
    // Method: click the first characters of the paragraph that opens with Apple's service view.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    harness
        .driver
        .click_computer_reference_start("computer-reference-paragraph:1");

    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://support.apple.com/en-us/125827")
    );
    harness.teardown();
}

#[gpui::test]
fn computer_reference_plain_text_opens_nothing_when_clicked(cx: &mut TestAppContext) {
    // Goal: only linked runs open a source. Method: click the start of the first paragraph,
    // which links nothing.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    harness
        .driver
        .click_computer_reference_start("computer-reference-paragraph:0");

    assert!(cx.opened_url().is_none());
    harness.teardown();
}

impl InputDriver {
    fn click_computer_reference_start(&mut self, paragraph: &'static str) {
        let bounds = self.context.debug_bounds(paragraph).unwrap();
        let position = bounds.origin + gpui::point(px(12.0), px(6.0));
        self.context.simulate_mouse_down(
            position,
            gpui::MouseButton::Left,
            gpui::Modifiers::none(),
        );
        self.context
            .simulate_mouse_up(position, gpui::MouseButton::Left, gpui::Modifiers::none());
        self.context.run_until_parked();
    }
}

#[gpui::test]
fn computer_header_names_its_snapshot_source_without_time_controls(cx: &mut TestAppContext) {
    // Goal: the Computer header reads as the prototype's, a source and no time selection,
    // since the page shows no recorded second. Method: open Computer and read the header.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    assert!(
        harness
            .driver
            .reading_is_visible("source-status:System snapshot")
    );
    assert!(!harness.driver.reading_is_visible("time-range"));
    assert!(!harness.driver.reading_is_visible("reading-selected"));
    harness.teardown();
}

#[gpui::test]
fn computer_header_keeps_its_source_as_far_down_as_on_a_page_with_time_controls(
    cx: &mut TestAppContext,
) {
    // Goal: the source pill sits where it does beside the prototype's range picker, 44 px
    // tall. Method: open Computer and measure the header's controls.
    let mut harness = InputHarness::setup_computer(cx, &THIS_MAC);

    let controls = harness.driver.context.debug_bounds("reading-controls");
    assert_eq!(controls.unwrap().size.height, px(44.0));
    harness.teardown();
}
