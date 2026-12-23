use gpui::{TestAppContext, px, size};
use serde_json::{Value, json};

use super::{ControlDriver, ControlHarness};
use crate::control::failure;

/// The Everything page in a window wide enough to arrange it.
fn wide(cx: &mut TestAppContext) -> ControlHarness {
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.context.simulate_resize(size(px(1320.0), px(900.0)));
    driver.draw_every_reading_to(10_000);
    driver.result("navigate everything");
    harness
}

fn place(driver: &mut ControlDriver, id: &str) -> Value {
    let page = driver.page();
    let rows = page["rows"].as_array().unwrap();
    let board = rows.iter().find(|row| row["kind"] == "board").unwrap();
    let modules = board["modules"].as_array().unwrap();
    let module = modules.iter().find(|module| module["show"] == id);
    module.cloned().unwrap_or_default()
}

#[gpui::test]
fn edit_sizes_a_module_as_named(cx: &mut TestAppContext) {
    // Goal: a command arranges a dashboard as the pointer does, and says where the module landed.
    // Method: make a module taller, and read the reply and the page.
    let mut harness = wide(cx);
    let driver = &mut harness.driver;
    driver.result("edit begin");

    let reply = driver.result("edit size board-cores 3 9");

    let landed = json!({"column": 4, "row": 12, "columns": 3, "rows": 9});
    assert_eq!(reply, json!({"place": landed, "notice": null}));
    assert_eq!(place(driver, "board-cores")["rows"], 9);
    harness.teardown();
}

#[gpui::test]
fn edit_presses_a_module_the_change_before_left_gliding(cx: &mut TestAppContext) {
    // Goal: commands sent one after another each reach the module they name.
    // Method: push a module down with one drag and size it before it has glided there.
    let mut harness = wide(cx);
    let driver = &mut harness.driver;
    driver.result("edit begin");
    driver.result("edit drag board-memory 3 12");

    let reply = driver.result("edit size board-cores 4 8");

    assert_eq!(reply["place"]["columns"], 4);
    assert_eq!(reply["place"]["rows"], 8);
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_edit_under_way(cx: &mut TestAppContext) {
    // Goal: a check reads which module has the keyboard and what undo would take back.
    // Method: choose a module, remove another, and read the page during the edit and after.
    let mut harness = wide(cx);
    let driver = &mut harness.driver;
    driver.result("edit begin");
    driver.result("edit remove apps");
    driver.result("edit focus board-cores");

    let edit = driver.page()["edit"].clone();

    assert_eq!(edit["selected"], "board-cores");
    assert_eq!(edit["undoes"], 1);
    driver.result("edit cancel");
    assert_eq!(driver.page()["edit"], Value::Null);
    assert_eq!(place(driver, "apps")["column"], 7);
    harness.teardown();
}

#[gpui::test]
fn edit_adds_a_graph_once(cx: &mut TestAppContext) {
    // Goal: a command that can change nothing says so.
    // Method: add a graph twice.
    let mut harness = wide(cx);
    let driver = &mut harness.driver;
    driver.result("edit begin");
    driver.result("edit add board-threads");

    let reply = driver.send("edit add board-threads");

    let refused = failure("board-threads is already on the dashboard");
    assert_eq!(reply, Some(refused));
    harness.teardown();
}

#[gpui::test]
fn edit_refuses_before_it_begins(cx: &mut TestAppContext) {
    let mut harness = wide(cx);

    let reply = harness.driver.send("edit remove apps");

    let refused = failure("no edit is under way, which edit begin starts");
    assert_eq!(reply, Some(refused));
    harness.teardown();
}

#[gpui::test]
fn edit_refuses_a_page_nobody_arranges(cx: &mut TestAppContext) {
    let mut harness = wide(cx);
    harness.driver.result("navigate cpu");

    let reply = harness.driver.send("edit begin");

    let refused = failure("this page has no arrangement to edit, or its edit began");
    assert_eq!(reply, Some(refused));
    harness.teardown();
}
