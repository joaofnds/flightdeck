use gpui::TestAppContext;

use super::InputHarness;
use super::process_history::{open_example, open_search};
use crate::live_dashboards::pages;

#[gpui::test]
fn command_and_a_digit_turn_to_the_page_whose_tab_stands_there(cx: &mut TestAppContext) {
    // Goal: the keyboard reaches each page in one press, from another page and from Settings.
    // Method: press Command with the place of each tab, the last tab first, then open Settings and
    // press Command-1.
    let mut harness = InputHarness::setup(cx);
    harness.driver.activate_window();
    let routes: Vec<_> = pages().map(|(_, route)| route).collect();

    for (place, route) in routes.iter().enumerate().rev() {
        harness.driver.press(&format!("cmd-{}", place + 1));
        assert_eq!(harness.driver.settings_resource_request().route, *route);
    }
    harness.driver.press("cmd-,");
    assert!(harness.driver.reading_is_visible("settings-page"));

    harness.driver.press("cmd-1");

    assert!(!harness.driver.reading_is_visible("settings-page"));
    assert_eq!(harness.driver.settings_resource_request().route, routes[0]);
    harness.teardown();
}

#[gpui::test]
fn a_page_key_works_from_a_search_field_and_after_the_page_took_it_away(cx: &mut TestAppContext) {
    // Goal: the keyboard goes on turning pages wherever it was typing.
    // Method: search the table of Everything, press the key of a page without that table, and
    // then the key of another.
    let mut harness = InputHarness::setup(cx);
    harness.driver.activate_window();
    let routes: Vec<_> = pages().map(|(_, route)| route).collect();
    harness.driver.press("cmd-2");
    harness.driver.press("cmd-f");
    harness.driver.context.simulate_input("st");
    harness.driver.context.run_until_parked();

    harness.driver.press("cmd-6");
    assert_eq!(harness.driver.settings_resource_request().route, routes[5]);
    harness.driver.press("cmd-1");

    assert_eq!(harness.driver.settings_resource_request().route, routes[0]);
    harness.teardown();
}

#[gpui::test]
fn the_key_of_the_page_under_the_processes_leads_back_to_it(cx: &mut TestAppContext) {
    // Goal: the key does what a press on the page's tab does while the processes lie over it.
    // Method: open the processes from the table and press the key of the page they came from.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    driver.activate_window();
    let route = driver.settings_resource_request().route;
    let place = pages().position(|(_, page)| page == route).unwrap();
    open_search(driver);

    driver.press(&format!("cmd-{}", place + 1));

    driver.view.read_with(&driver.context, |page, _| {
        assert!(!page.inspecting_processes());
        assert_eq!(page.request.route, route);
    });
    harness.teardown();
}
