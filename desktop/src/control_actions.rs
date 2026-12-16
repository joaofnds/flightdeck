//! What a person does on a page, by name. Each command here calls what the control's own press
//! calls, so a test or an agent opens a picker or sorts a table without finding the control on
//! the screen.

use gpui::{App, Entity, Window};
use serde_json::Value;

use super::page::app_key_word;
use super::word;
use crate::live_app_views::{APP_CHOICES_MAX, AppColumn};
use crate::live_dashboard::{LiveDashboard, Picker};
use crate::live_request::AppKey;
use crate::live_tables::PROCESS_GROUP_CHOICES_MAX;

/// Carries out the action `words` name, or the pointer input they name where they name no action.
pub(super) fn execute(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    match words.first().copied().unwrap_or("") {
        "picker" => {
            let picker = picker_word(word(words, 1)?)?;
            dashboard.update(cx, |dashboard, cx| {
                execute_picker(dashboard, picker, window, cx);
            });
            Ok(Value::Null)
        }
        "sort-apps" => execute_sort_apps(words, dashboard, cx),
        "search-apps" => execute_search_apps(words, dashboard, window, cx),
        "open-app" => execute_open_app(word(words, 1)?, dashboard, cx),
        "pick-process-group" => execute_pick_process_group(words, dashboard, cx),
        _ => super::pointer(words, window, cx),
    }
}

/// Presses the heading of the App table's column that `words` name.
fn execute_sort_apps(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let column = app_column_word(word(words, 1)?)?;
    app_picker_open(dashboard.read(cx))?;

    dashboard.update(cx, |dashboard, cx| dashboard.app_list_sort(column, cx));
    Ok(Value::Null)
}

/// Leaves the open App picker's search field holding the words after the command's own, a space
/// between each, or empty where none follow.
fn execute_search_apps(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let dashboard = dashboard.read(cx);
    app_picker_open(dashboard)?;
    let Some(search) = dashboard.app_list.search.clone() else {
        unreachable!("create_dashboard_with sets the App search");
    };

    let text = words.get(1..).unwrap_or_default().join(" ");
    search.update(cx, |search, cx| search.replace(&text, window, cx));
    Ok(Value::Null)
}

/// Presses the open App picker's row of the App whose key reads `key`, as page answers it.
fn execute_open_app(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    app_picker_open(dashboard.read(cx))?;
    let Some(app) = execute_open_app_listed(dashboard.read(cx), key) else {
        return Err(format!("the App picker lists no App {key}"));
    };

    dashboard.update(cx, |dashboard, cx| {
        dashboard.app_open(app);
        cx.notify();
    });
    Ok(Value::Null)
}

/// The App among the open picker's rows whose key reads `key`.
fn execute_open_app_listed(dashboard: &LiveDashboard, key: &str) -> Option<AppKey> {
    let indices = dashboard.app_choice_indices();
    assert!(indices.len() <= APP_CHOICES_MAX);

    indices
        .into_iter()
        .filter_map(|index| dashboard.app_row_text(index).ok())
        .map(|row| row.key)
        .find(|app| app_key_word(app) == key)
}

/// Presses the Process group picker's choice of the group whose key the words after the
/// command's own spell, a space between each, or its choice of every group for the word all.
fn execute_pick_process_group(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let key = words.get(1..).unwrap_or_default().join(" ");
    if key.is_empty() {
        return Err("pick-process-group needs a group's key or all".into());
    }
    let group = if key == "all" {
        None
    } else {
        let groups = dashboard.read(cx).reading_executables().iter();
        let mut choices = groups.take(PROCESS_GROUP_CHOICES_MAX);
        if !choices.any(|group| group.key == key) {
            return Err(format!("the page lists no process group {key}"));
        }
        Some(key)
    };

    dashboard.update(cx, |dashboard, cx| dashboard.process_group_pick(group, cx));
    Ok(Value::Null)
}

/// The App table's column `word` names.
fn app_column_word(word: &str) -> Result<AppColumn, String> {
    match word {
        "app" => Ok(AppColumn::Name),
        "members" => Ok(AppColumn::Members),
        "cpu" => Ok(AppColumn::Cpu),
        "resident" => Ok(AppColumn::Resident),
        "footprint" => Ok(AppColumn::Footprint),
        "power" => Ok(AppColumn::Power),
        "energy" => Ok(AppColumn::Energy),
        "disk" => Ok(AppColumn::Disk),
        _ => Err(format!(
            "column must be app, members, cpu, resident, footprint, power, energy or disk, \
             not {word}"
        )),
    }
}

/// Refuses an action on the App picker's choices while the page does not show them.
fn app_picker_open(dashboard: &LiveDashboard) -> Result<(), String> {
    if dashboard.picker == Some(Picker::App) {
        Ok(())
    } else {
        Err("the App picker is closed; open it with picker app".into())
    }
}

/// The picker `word` names, or none for the word that closes whichever is open.
fn picker_word(word: &str) -> Result<Option<Picker>, String> {
    match word {
        "app" => Ok(Some(Picker::App)),
        "process-group" => Ok(Some(Picker::ProcessGroup)),
        "none" => Ok(None),
        _ => Err(format!(
            "picker must be app, process-group or none, not {word}"
        )),
    }
}

/// Leaves `picker` open, or none open, by the press on a picker that gets there. A press on a
/// picker closes the other one, so one press opens any picker.
fn execute_picker(
    dashboard: &mut LiveDashboard,
    picker: Option<Picker>,
    window: &mut Window,
    cx: &mut gpui::Context<LiveDashboard>,
) {
    if dashboard.picker == picker {
        return;
    }

    match picker.or(dashboard.picker) {
        Some(Picker::App) => dashboard.app_picker_press(window, cx),
        Some(Picker::ProcessGroup) => dashboard.process_group_picker_press(cx),
        None => unreachable!("the open picker differs from the one asked for, so one is named"),
    }
    assert_eq!(dashboard.picker, picker);
}
