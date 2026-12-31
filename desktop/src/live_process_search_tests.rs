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

/// Takes away the permission to read each of the recording's files.
fn refuse_files(driver: &InputDriver) {
    for file in std::fs::read_dir(driver.shown_recording()).unwrap() {
        let unreadable = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(file.unwrap().path(), unreadable).unwrap();
    }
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
fn a_list_the_window_cuts_fades_where_it_goes_on_and_each_search_starts_at_its_top(
    cx: &mut TestAppContext,
) {
    // Goal: a row cut by the window's edge reads as one to scroll to, the last one never does, and
    // the busiest process a search finds is in view.
    // Method: list three processes in a window with room for less than two, turn the wheel to the
    // last of them, then search for a text that all three match.
    const FIRST: &str = "process-member:worker:10:1:10";
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    let tall = driver.context.debug_bounds(FIRST).unwrap();
    driver.resize_window(1200.0, f32::from(tall.bottom()) + 30.0);
    let top = driver.context.debug_bounds(FIRST).unwrap();
    let mut fades = vec![driver.context.debug_bounds("rows-fade").is_some()];

    driver.scroll_at(top.center(), -400.0);
    driver.context.run_until_parked();
    let scrolled = driver.context.debug_bounds(FIRST).unwrap();
    fades.push(driver.context.debug_bounds("rows-fade").is_some());
    type_at_once(driver, "er");
    driver.context.run_until_parked();
    let searched = driver.context.debug_bounds(FIRST).unwrap();
    fades.push(driver.context.debug_bounds("rows-fade").is_some());

    assert_eq!(fades, [true, false, true]);
    assert!(scrolled.top() < top.top());
    assert_eq!(searched, top);
    harness.teardown();
}

#[gpui::test]
fn a_card_that_opens_says_that_it_reads_only_once_that_takes_long(cx: &mut TestAppContext) {
    // Goal: a word never flickers in the card of a process that is read at once.
    // Method: open the card of a result, and tick the window just before the wait is long, at it,
    // and once the process is read.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    driver
        .view
        .update_in(&mut driver.context, |page, window, cx| {
            page.process_open(0, window, cx);
        });
    let card = |driver: &InputDriver| {
        let page = &driver.view;
        page.read_with(&driver.context, |page, _| {
            page.process_report()["detail"].clone()
        })
    };

    time_passes(driver, Duration::from_millis(499));
    let brief = card(driver);
    time_passes(driver, Duration::from_millis(1));
    let long = [card(driver), shown(driver)[1].clone()];
    driver.context.run_until_parked();

    assert_eq!(brief, json!({"notice": null}));
    let reading = json!({"notice": "Reading process counters…"});
    assert_eq!(long, [reading, json!("3 processes, the busiest first")]);
    assert_eq!(card(driver)["title"], "worker · PID 10");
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
fn escape_empties_the_search_and_then_goes_back(cx: &mut TestAppContext) {
    // Goal: the user gets every process back without deleting a name letter by letter, as in the
    // table of Apps.
    // Method: search for the one process of three named helper, then press Escape twice.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    type_at_once(driver, "helper");
    driver.context.run_until_parked();
    let found = shown(driver)[2].clone();

    driver.press("escape");
    let emptied = shown(driver)[2].clone();
    driver.press("escape");

    assert_eq!([found, emptied], [json!([12]), json!([10, 11, 12])]);
    let inspecting = |page: &LiveDashboard, _: &gpui::App| page.inspecting_processes();
    assert!(!driver.view.read_with(&driver.context, inspecting));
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
    refuse_files(driver);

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

#[gpui::test]
fn a_process_asked_of_a_failed_search_is_refused_with_the_failure(cx: &mut TestAppContext) {
    // Goal: a command learns that the search failed, not that the process was absent.
    // Method: have a search fail as its files refuse to be read, then ask it for a process.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    refuse_files(driver);
    type_at_once(driver, "helper");
    driver.context.run_until_parked();

    let refused = driver
        .view
        .update_in(&mut driver.context, |page, window, cx| {
            page.process_press("open", "1:1", window, cx)
        });

    assert_eq!(
        refused,
        Err("the search failed: macOS cannot read the recording: permission denied.".into())
    );
    harness.teardown();
}

#[gpui::test]
fn enter_pressed_before_the_results_are_found_follows_the_first_of_them(cx: &mut TestAppContext) {
    // Goal: a name typed and entered in one go leads to its process, however long the search
    // takes, and never to one of those listed before.
    // Method: type a name and press Enter before the recording is read, and see what the graphs
    // follow meanwhile and once it is.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);
    let followed = |driver: &InputDriver| {
        driver.view.read_with(&driver.context, |page, _| {
            let (kind, key) = page.board_singled()?;
            let process = recording_files::read::OwnerProcess::of(*kind, key)?;
            Some(process.pid)
        })
    };

    type_at_once(driver, "helper");
    driver.context.update(|window, cx| {
        let enter = gpui::Keystroke::parse("enter").unwrap();
        assert!(window.dispatch_keystroke(enter, cx));
    });
    let meanwhile = (shown(driver)[2].clone(), followed(driver));
    driver.context.run_until_parked();

    assert_eq!(meanwhile, (json!([10, 11, 12]), None));
    assert_eq!(followed(driver), Some(12));
    harness.teardown();
}

#[gpui::test]
fn enter_over_a_text_no_process_matches_is_over_once_that_is_known(cx: &mut TestAppContext) {
    // Goal: a result listed later never leaves the page on its own for an Enter of before.
    // Method: enter a name no process has, then type one of them.
    let mut harness = open_example(cx);
    let driver = &mut harness.driver;
    open_search(driver);

    driver.context.simulate_input("nobody");
    driver.context.simulate_keystrokes("enter");
    let none = shown(driver);
    type_at_once(driver, "helper");
    driver.context.run_until_parked();

    assert_eq!(none[1], "No process matches");
    assert_eq!(shown(driver)[2], json!([12]));
    harness.teardown();
}
