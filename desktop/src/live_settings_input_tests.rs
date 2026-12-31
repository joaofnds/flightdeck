use gpui::{Modifiers, TestAppContext};

use super::{InputDriver, InputHarness};
use crate::live_request::Request;
use crate::live_updates::Updates;

#[gpui::test]
fn settings_remains_reachable_in_a_short_window(cx: &mut TestAppContext) {
    // Goal: a short window still opens Settings and leads back from them.
    // Method: shrink the window and press the bar's Settings control twice at each height.
    let mut harness = InputHarness::setup(cx);
    for height in [500.0, 200.0] {
        harness
            .driver
            .context
            .simulate_resize(gpui::size(gpui::px(900.0), gpui::px(height)));
        harness.driver.context.run_until_parked();
        let bounds = harness
            .driver
            .context
            .debug_bounds("board-settings")
            .unwrap();
        assert!(bounds.origin.y >= gpui::px(0.0));
        assert!(bounds.bottom() <= gpui::px(height));

        harness.driver.click_settings_control("board-settings");
        assert!(harness.driver.reading_is_visible("settings-page"));

        harness.driver.click_settings_control("board-settings");
        assert!(!harness.driver.reading_is_visible("settings-page"));
    }
    harness.teardown();
}

#[gpui::test]
fn settings_keeps_the_resource_request_and_returns_to_the_same_page(cx: &mut TestAppContext) {
    // Goal: Settings stays out of the reader. Method: open it and return through a tab.
    let mut harness = InputHarness::setup(cx);
    let request = harness.driver.settings_resource_request();

    harness.driver.click_settings_control("board-settings");

    assert!(harness.driver.reading_is_visible("settings-page"));
    assert!(!harness.driver.reading_is_visible("row:board"));
    assert!(!harness.driver.reading_is_visible("time-range"));
    assert_eq!(harness.driver.settings_resource_request(), request);
    harness
        .driver
        .click_settings_control("board-tab-power-dashboard");
    assert!(!harness.driver.reading_is_visible("settings-page"));
    assert!(harness.driver.reading_is_visible("row:board"));
    assert_eq!(harness.driver.settings_resource_request(), request);
    harness.teardown();
}

#[gpui::test]
fn command_comma_opens_settings_from_the_current_resource(cx: &mut TestAppContext) {
    // Goal: the app shortcut opens Settings. Method: dispatch the installed keyboard binding.
    let mut harness = InputHarness::setup(cx);
    harness.driver.activate_window();
    let request = harness.driver.settings_resource_request();

    harness.driver.press("cmd-,");

    assert!(harness.driver.reading_is_visible("settings-page"));
    assert_eq!(harness.driver.settings_resource_request(), request);
    harness
        .driver
        .click_settings_control("board-tab-memory-dashboard");
    assert!(!harness.driver.reading_is_visible("settings-page"));
    assert_eq!(
        harness.driver.settings_resource_request().route,
        "memory-dashboard"
    );
    harness.teardown();
}

#[gpui::test]
fn tab_reaches_a_control_after_settings_take_away_the_one_that_had_the_keyboard(
    cx: &mut TestAppContext,
) {
    // Goal: the keyboard goes on working where Settings replace the control it was at.
    // Method: tab past the seven pages to a control only a graph page has, open Settings, and
    // press Tab.
    let mut harness = InputHarness::setup(cx);
    harness.driver.activate_window();
    for _ in 0..8 {
        harness.driver.dispatch_tab();
    }
    assert!(harness.driver.a_control_has_focus());

    harness.driver.press("cmd-,");
    assert!(harness.driver.reading_is_visible("settings-page"));
    assert!(!harness.driver.a_control_has_focus());

    harness.driver.dispatch_tab();
    assert!(harness.driver.a_control_has_focus());
    harness.teardown();
}

#[gpui::test]
fn escape_leaves_settings_opened_after_a_second_was_picked(cx: &mut TestAppContext) {
    // Goal: the keys reach Settings where the graphs had them. Method: pick a second on a graph,
    // which gives the graphs the arrow keys, open Settings by key and press Escape.
    let mut harness = InputHarness::setup(cx);
    harness.driver.activate_window();
    let second = harness.driver.previous_second_position();
    harness
        .driver
        .context
        .simulate_click(second, Modifiers::none());
    harness.driver.context.run_until_parked();
    assert!(harness.driver.inspection_has_focus());
    harness.driver.press("cmd-,");
    assert!(harness.driver.reading_is_visible("settings-page"));

    harness.driver.press("escape");

    assert!(!harness.driver.reading_is_visible("settings-page"));
    harness.teardown();
}

#[gpui::test]
fn the_application_settings_action_opens_the_page(cx: &mut TestAppContext) {
    // Goal: the native menu opens Settings. Method: dispatch the menu's installed action.
    let mut harness = InputHarness::setup(cx);

    harness
        .driver
        .context
        .dispatch_action(crate::application_menus::OpenSettings);

    assert!(harness.driver.reading_is_visible("settings-page"));
    harness.teardown();
}

#[gpui::test]
fn settings_set_how_often_the_window_updates(cx: &mut TestAppContext) {
    // Goal: the user sets the rate in Settings.
    // Method: press each rate's control and read the one the page keeps.
    let mut harness = InputHarness::setup(cx);
    harness.driver.click_settings_control("board-settings");

    for (control, updates) in [
        ("updates:4", Updates::FourTimes),
        ("updates:2", Updates::Twice),
        ("updates:1", Updates::Once),
    ] {
        harness.driver.click_settings_control(control);

        let view = &harness.driver.view;
        let kept = view.read_with(&harness.driver.context, |page, _| page.updates);
        assert_eq!(kept, updates);
    }
    harness.teardown();
}

impl InputDriver {
    pub(super) fn release_settings_key(&mut self, key: &str) {
        self.context.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        self.context.run_until_parked();
    }

    pub(super) fn click_settings_control(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).expect(selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    pub(super) fn settings_resource_request(&self) -> Request {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.request.clone())
    }
}
