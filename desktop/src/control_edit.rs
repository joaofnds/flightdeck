//! The edit of a dashboard by name: each command presses, drags or calls what the pointer or a
//! key does on the page, so an arrangement can be made without finding a module on the screen.
use gpui::{App, Entity, Pixels, Point, Window};
use serde_json::{Value, json};

use super::{drag_between, drag_hold, word};
use crate::live_board::Module;
use crate::live_board_arrange::Grip;
use crate::live_dashboard::{Ending, LiveDashboard};

pub(super) fn execute(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let action = word(words, 1)?;
    let page = dashboard.read(cx);
    if action == "begin" {
        if !page.edit_allowed() || page.edit().is_some() {
            return Err("this page has no arrangement to edit, or its edit began".into());
        }
        dashboard.update(cx, LiveDashboard::edit_begin);
        return Ok(Value::Null);
    }
    if page.edit().is_none() || !page.board_shown() {
        return Err("no edit is under way, which edit begin starts".into());
    }

    match action {
        "done" => dashboard.update(cx, |page, cx| end(page, Ending::Done, cx)),
        "cancel" => dashboard.update(cx, |page, cx| end(page, Ending::Cancel, cx)),
        "undo" => dashboard.update(cx, LiveDashboard::edit_undo),
        "reset" => dashboard.update(cx, LiveDashboard::edit_reset),
        "add" | "remove" | "focus" | "drag" | "hold" | "size" => {
            return execute_module(action, words, dashboard, window, cx);
        }
        other => return Err(format!("edit does not take {other}")),
    }
    Ok(Value::Null)
}

fn end(page: &mut LiveDashboard, ending: Ending, cx: &mut gpui::Context<LiveDashboard>) {
    page.edit_finish(ending);
    cx.notify();
}

fn execute_module(
    action: &str,
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let id = word(words, 2)?;
    let page = dashboard.read(cx);
    let Some(module) = page.board.dashboard.graphs.module(id) else {
        return Err(format!("nothing to show is called {id}"));
    };
    let placed = page.edit_place(&module).is_some();
    if placed == (action == "add") {
        let state = if placed { "already" } else { "not" };
        return Err(format!("{id} is {state} on the dashboard"));
    }

    match action {
        "add" => dashboard.update(cx, |page, cx| page.edit_add(&module, window, cx)),
        "remove" => dashboard.update(cx, |page, cx| page.edit_remove(&module, window, cx)),
        "focus" => dashboard.update(cx, |page, cx| page.edit_choose(&module, window, cx)),
        _ => {
            let [from, to] = path(&module, words, dashboard, window, cx)?;
            if action == "hold" {
                drag_hold(from, to, window, cx);
            } else {
                drag_between(from, to, window, cx);
            }
        }
    }
    let notice = page_notice(dashboard, cx);
    let place = dashboard.read(cx).edit_place(&module);
    Ok(json!({"place": place.map(place_report), "notice": notice}))
}

fn page_notice(dashboard: &Entity<LiveDashboard>, cx: &App) -> Option<String> {
    dashboard.read(cx).edit()?.notice.clone()
}

/// Where the pointer presses `module` and where it lets go, to leave it where `words` say. It
/// presses the body to move it and the corner to size it.
fn path(
    module: &Module,
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<[Point<Pixels>; 2], String> {
    let cells = |index| {
        let cells: Result<u16, _> = word(words, index)?.parse();
        cells.map_err(|_| "expected columns and rows".to_owned())
    };
    let to = [cells(3)?, cells(4)?];
    let grip = if word(words, 1)? == "size" {
        Grip::Size
    } else {
        Grip::Move
    };
    // A module is pressed where it is seen, so the page scrolls to it before the press.
    dashboard.update(cx, |page, cx| {
        page.edit_glide_end();
        page.edit_choose(module, window, cx);
    });
    window.draw(cx).clear(cx);
    Ok(dashboard.read(cx).edit_path(module, (grip, to)))
}

pub(super) fn place_report(place: crate::live_board::Place) -> Value {
    json!({
        "column": place.column,
        "row": place.row,
        "columns": place.columns,
        "rows": place.rows,
    })
}

impl LiveDashboard {
    /// The edit under way, null while none is.
    pub(super) fn edit_report(&self) -> Value {
        let Some(edit) = self.edit() else {
            return Value::Null;
        };
        let selected = edit.modules().find(|module| edit.selects(module));
        json!({
            "selected": selected.map(crate::live_graphs::module_id),
            "undoes": edit.undoes(),
            "notice": edit.notice,
        })
    }
}
