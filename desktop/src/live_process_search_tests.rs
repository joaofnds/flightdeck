//! What the search of every process shows while it searches for a text just typed.
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use gpui::TestAppContext;
use serde_json::{Value, json};

use super::InputDriver;
use super::process_history::{open_example, open_search};
use crate::live_dashboard::LiveDashboard;

const SEARCHING: &str = "Searching the recording…";

/// Leaves the search field holding `text`, and draws the window before the recording is read.
fn type_at_once(driver: &mut InputDriver, text: &str) {
    driver
        .view
        .update_in(&mut driver.context, |page, window, cx| {
            page.process_press("search", text, window, cx).unwrap();
        });
}

/// Moves the clock on by `passed` and ticks the window, while what it reads goes on.
fn time_passes(driver: &mut InputDriver, passed: Duration) {
    let scheduler = driver.context.dispatcher.scheduler();
    scheduler.clock().advance(passed);
    driver
        .view
        .update(&mut driver.context, LiveDashboard::files_chart_tick);
}

/// What the page says of the search, the line over its results, and the PIDs they list.
fn shown(driver: &InputDriver) -> [Value; 3] {
    let report = driver
        .view
        .read_with(&driver.context, |page, _| page.process_report());
    let results = report["results"].as_array().unwrap().iter();
    let results = results.map(|result| result["pid"].clone()).collect();
    [
        report["notice"].clone(),
        report["caption"].clone(),
        Value::Array(results),
    ]
}

#[gpui::test]
fn the_results_stay_until_those_of_the_text_typed_are_found(cx: &mut TestAppContext) {
    // Goal: the page never blanks at a letter typed, and says that it searches only once that
    // takes long.
    // Method: search for the one process of three named helper, and read the page at once, just
    // before the wait is long, at it, and once it is over.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    let before = shown(driver);

    type_at_once(driver, "helper");
    let mut meanwhile = vec![shown(driver)];
    time_passes(driver, Duration::from_millis(499));
    meanwhile.push(shown(driver));
    time_passes(driver, Duration::from_millis(1));
    let long = shown(driver);
    driver.context.run_until_parked();

    let all = [
        Value::Null,
        json!("3 processes, the busiest first"),
        json!([10, 11, 12]),
    ];
    assert_eq!(before, all);
    assert_eq!(meanwhile, [all.clone(), all.clone()]);
    assert_eq!(long, [Value::Null, json!(SEARCHING), all[2].clone()]);
    assert_eq!(
        shown(driver),
        [Value::Null, json!("1 process"), json!([12])]
    );
    harness.teardown();
}

#[gpui::test]
fn a_search_that_opens_says_that_it_searches_only_once_that_takes_long(cx: &mut TestAppContext) {
    // Goal: a word never flickers on the page of a search that answers at once.
    // Method: open the search, and tick the window just before the wait is long and at it.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    driver
        .view
        .update_in(&mut driver.context, |page, window, cx| {
            page.find_every_process(None, window, cx);
        });

    time_passes(driver, Duration::from_millis(499));
    let brief = shown(driver);
    time_passes(driver, Duration::from_millis(1));
    let long = shown(driver);

    assert_eq!(brief, [Value::Null, Value::Null, json!([])]);
    assert_eq!(long, [json!(SEARCHING), Value::Null, json!([])]);
    harness.teardown();
}

#[gpui::test]
fn a_text_typed_and_taken_back_never_leaves_the_page_searching(cx: &mut TestAppContext) {
    // Goal: the line over the results counts them again once they are those searched for.
    // Method: let the search for a name take long, then empty the field again.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    type_at_once(driver, "helper");
    time_passes(driver, Duration::from_millis(500));
    assert_eq!(shown(driver)[1], SEARCHING);

    type_at_once(driver, "");
    let back = shown(driver);
    driver.context.run_until_parked();

    assert_eq!(back[1], "3 processes, the busiest first");
    assert_eq!(shown(driver), back);
    harness.teardown();
}

#[gpui::test]
fn a_search_that_fails_shows_nothing_another_text_found(cx: &mut TestAppContext) {
    // Goal: the processes of another text never pass for the answer to a search that failed.
    // Method: take away the permission to read each of the recording's files once a search listed
    // three processes, then search for a name.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    let recording = driver.shown_recording();
    for file in std::fs::read_dir(recording).unwrap() {
        let unreadable = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(file.unwrap().path(), unreadable).unwrap();
    }

    type_at_once(driver, "helper");
    driver.context.run_until_parked();
    let failed = shown(driver);

    assert_eq!(
        failed,
        [
            json!("macOS cannot read the recording: permission denied."),
            Value::Null,
            json!([])
        ]
    );
    harness.teardown();
}
