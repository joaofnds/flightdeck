use gpui::TestAppContext;

use super::{InputDriver, InputHarness, OPENED_SECOND};

#[gpui::test]
fn the_window_bar_names_live_diagnostics_on_the_self_page(cx: &mut TestAppContext) {
    // Goal: a live window never says its readings are a captured file, as the prototype does.
    // Method: open the live Self-monitoring page and read the window bar's note.
    let mut harness = InputHarness::setup_route(cx, "self");
    assert!(
        harness
            .driver
            .visible("source-sidebar:Live Flightdeck diagnostics")
    );
    harness.teardown();
}

#[gpui::test]
fn the_window_bar_names_live_system_information_on_the_computer_page(cx: &mut TestAppContext) {
    // Goal: the Computer page, which reads this Mac and no recording, says so in the window bar.
    // Method: open the Computer page and read the window bar's note.
    let mut harness = InputHarness::setup_route(cx, "computer");
    assert!(
        harness
            .driver
            .visible("source-sidebar:Live system information")
    );
    harness.teardown();
}

#[gpui::test]
fn canceling_the_recording_picker_keeps_the_window_s_recording_and_held_second(
    cx: &mut TestAppContext,
) {
    // Goal: canceling File > Open Recording leaves the window on the recording it showed, still
    // holding the second it held.
    // Method: open the Energy page over a recording, hold its oldest second, open the recording
    // picker through the installed action and cancel it. Read the window's title, its window bar
    // note, its control to go back to the newest second and the second its chart shows.
    let mut harness = InputHarness::setup(cx);
    harness.driver.select_second(OPENED_SECOND - 3);
    harness.driver.render_pending();

    harness.driver.open_from_menu();
    harness.driver.cancel_directory_picker();
    harness.driver.render_pending();

    let shown = (
        harness.driver.source_title(),
        harness
            .driver
            .visible("source-sidebar:Live data from the collector"),
        harness.driver.visible("source-follow:Live"),
        harness.driver.shown_second(),
    );
    assert_eq!(
        shown,
        (
            "Flightdeck · Live".to_owned(),
            true,
            true,
            Some(OPENED_SECOND - 3)
        )
    );
    harness.teardown();
}

impl InputDriver {
    fn source_title(&mut self) -> String {
        self.context.window_title().unwrap()
    }

    fn visible(&mut self, selector: &'static str) -> bool {
        self.context.debug_bounds(selector).is_some()
    }
}
