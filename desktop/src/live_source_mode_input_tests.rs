use gpui::TestAppContext;

use super::{InputDriver, InputHarness, OPENED_SECOND};

#[gpui::test]
fn canceling_the_recording_picker_keeps_the_window_s_recording_and_held_second(
    cx: &mut TestAppContext,
) {
    // Goal: canceling File > Open Recording leaves the window on the recording it showed, still
    // holding the second it held.
    // Method: open Heat and power over a recording, hold its oldest second, open the recording
    // picker through the installed action and cancel it. Read the window's title, the held second
    // and the second its chart shows.
    let mut harness = InputHarness::setup(cx);
    harness.driver.select_second(OPENED_SECOND - 3);
    harness.driver.render_pending();

    harness.driver.open_from_menu();
    harness.driver.cancel_directory_picker();
    harness.driver.render_pending();

    let shown = (
        harness.driver.source_title(),
        harness.driver.requested_second(),
        harness.driver.shown_second(),
    );
    let oldest = Some(OPENED_SECOND - 3);
    assert_eq!(shown, ("Flightdeck · Live".to_owned(), oldest, oldest));
    harness.teardown();
}

impl InputDriver {
    fn source_title(&mut self) -> String {
        self.context.window_title().unwrap()
    }
}
