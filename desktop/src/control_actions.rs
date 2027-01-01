//! What a person does on a page, by name. Each command here calls what the control's own press
//! calls, so a test or an agent opens a picker or sorts a table without finding the control on
//! the screen.

use std::io::Read;
use std::rc::Rc;

use gpui::{App, Bounds, Entity, Pixels, Point, Window, point, px};
use serde_json::Value;

use super::page::{app_key_word, chart_shown, page_covered};
use super::word;
use crate::charts::condense::Condense;
use crate::live_board::Column as BoardColumn;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::{AppKeyed, Opened, TableList};
use crate::live_range::CLICK_TRAVEL_MAX;
use crate::live_settings_retention::RetentionUnit;
use crate::live_updates::Updates;
use crate::time_range::SHORTEST_SECONDS;

/// The longest description of a dashboard read, many times what one of every graph takes.
const DASHBOARD_BYTES_MAX: u64 = 64 << 10;

/// Carries out the action `words` name, or the pointer input they name where they name no action.
/// Refuses an action on the page while Settings or the process search stands in its place, since
/// the window then draws no control of the page for a press to reach.
pub(super) fn execute(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    match words.first().copied().unwrap_or("") {
        "hover" if words.get(1).copied() == Some("none") => {
            let position = window.mouse_position();
            let (x, y) = (f32::from(position.x), f32::from(position.y));
            super::pointer(&["exit", &x.to_string(), &y.to_string()], window, cx)
        }
        "process" => execute_process(words, dashboard, window, cx),
        "process-history" => dashboard.update(cx, |page, cx| {
            page.history_command(words, cx)?;
            Ok(Value::Null)
        }),
        "retention" => execute_retention(word(words, 1)?, dashboard, cx),
        "retry-recording" => execute_retry_recording(cx),
        "updates" => {
            let word = word(words, 1)?;
            let updates = word.parse().ok().and_then(Updates::of_per_second);
            let updates = updates.ok_or_else(|| format!("updates takes 1, 2 or 4, not {word}"))?;
            dashboard.update(cx, |page, cx| page.updates_choose(updates, cx));
            Ok(Value::Null)
        }
        "settings" => {
            dashboard.update(cx, LiveDashboard::open_settings);
            Ok(Value::Null)
        }
        "condense" | "drag-range" | "hold" | "hold-highest" | "hover" | "list" | "open-app"
        | "open-program" | "search-apps" | "single-out" | "sort-apps" | "step" | "table" => {
            if let Some(refusal) = page_covered(dashboard.read(cx)) {
                return Err(refusal.into());
            }

            execute_page(words, dashboard, window, cx)
        }
        _ => super::pointer(words, window, cx),
    }
}

/// Opens the recording at the path `line` names after the command's word, as the user's choice
/// of that folder in the Open panel does, and answers the window's refusal where none opened.
/// The path is the rest of the line, so it may hold spaces. It must be absolute, since the app
/// would resolve any other from its own working folder and not the sender's.
pub(super) fn open_recording(
    line: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<gpui::Task<Result<(), String>>, String> {
    let path = line.trim().strip_prefix("open-recording").unwrap_or("");
    let path = std::path::Path::new(path.trim());
    if !path.is_absolute() {
        return Err("open-recording needs an absolute path".into());
    }

    dashboard.update(cx, |dashboard, cx| {
        if dashboard.native.busy() {
            return Err(crate::native_workflows::RECORDING_OPENING.into());
        }

        Ok(dashboard.begin_recording(path.to_owned(), cx))
    })
}

/// Shows the dashboard the file at the path `line` names after the command's word describes, or
/// answers why it can't. The path is absolute and the rest of the line, as `open_recording`'s is.
pub(super) fn show_dashboard(
    line: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let path = line.trim().strip_prefix("dashboard").unwrap_or("");
    let path = std::path::Path::new(path.trim());
    if !path.is_absolute() {
        return Err("dashboard needs an absolute path".into());
    }

    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(DASHBOARD_BYTES_MAX + 1).read_to_string(&mut text))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if u64::try_from(text.len()).is_ok_and(|bytes| bytes > DASHBOARD_BYTES_MAX) {
        return Err(format!(
            "a dashboard's description has at most {DASHBOARD_BYTES_MAX} bytes"
        ));
    }

    let described = crate::live_graphs::Dashboard::beside_shipped(&text)?;
    dashboard.update(cx, |dashboard, cx| dashboard.board_show(described, cx));
    Ok(Value::Null)
}

/// Carries out the action on a control of the page that `words` name.
fn execute_page(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    match words.first().copied().unwrap_or("") {
        "condense" => {
            let word = word(words, 1)?;
            let way = Condense::of_word(word)
                .ok_or_else(|| format!("condense takes average, busiest or highest, not {word}"))?;
            if !dashboard.read(cx).board_shown() {
                return Err("the page shown has no graphs".into());
            }
            dashboard.update(cx, |dashboard, cx| dashboard.board_condense(way, cx));
            Ok(Value::Null)
        }
        "drag-range" => execute_drag_range(words, dashboard, cx),
        "hold" => {
            let second = second_shown(dashboard.read(cx), word(words, 1)?)?;
            dashboard.update(cx, |dashboard, cx| dashboard.pin_second(second, cx));
            Ok(Value::Null)
        }
        "hold-highest" => execute_hold_highest(words, dashboard, window, cx),
        "hover" => execute_hover(words, dashboard, window, cx),
        "list" => {
            let list = match word(words, 1)? {
                "apps" => TableList::Apps,
                "programs" => TableList::Programs,
                "processes" => TableList::Processes,
                other => {
                    return Err(format!(
                        "a table lists apps, programs or processes, not {other}"
                    ));
                }
            };
            table_stands(dashboard.read(cx))?;
            dashboard.update(cx, |dashboard, cx| dashboard.board_list(list, cx));
            Ok(Value::Null)
        }
        "open-app" => execute_open_app(word(words, 1)?, dashboard, cx),
        "open-program" => execute_open_program(word(words, 1)?, dashboard, cx),
        "single-out" => execute_single_out(word(words, 1)?, dashboard, cx),
        "search-apps" => execute_search_apps(words, dashboard, window, cx),
        "sort-apps" => execute_sort_apps(words, dashboard, cx),
        "step" => execute_step(words, dashboard, window, cx),
        "table" => execute_table(word(words, 1)?, dashboard, window, cx),
        action => unreachable!("execute passes on only an action on the page, not {action}"),
    }
}

/// Presses the control of the retention period that `word` names, which Settings shows over the
/// recording Flightdeck writes and over none it opened.
fn execute_retention(
    word: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let press = retention_press_word(word)?;
    let shown = dashboard.read(cx);
    settings_open(shown)?;
    if !shown.settings_retention_changeable() {
        return Err("Settings changes nothing in a recording Flightdeck opened".into());
    }
    let answers = matches!(press, RetentionPress::Delete | RetentionPress::Keep);
    if answers && shown.settings_retention_question().is_none() {
        return Err(format!("Settings asks nothing that {word} answers"));
    }

    dashboard.update(cx, |dashboard, cx| match press {
        RetentionPress::Less => dashboard.keep_readings_for_less(cx),
        RetentionPress::More => dashboard.keep_readings_for_longer(cx),
        RetentionPress::Unit(unit) => dashboard.keep_readings_in(unit, cx),
        RetentionPress::Delete => dashboard.retention_delete(cx),
        RetentionPress::Keep => dashboard.retention_keep(cx),
    });
    Ok(Value::Null)
}

/// A control of the retention period: the one before its amount, the one after it, a unit's, or an
/// answer to whether to delete readings.
enum RetentionPress {
    Less,
    More,
    Unit(RetentionUnit),
    Delete,
    Keep,
}

/// The control of the retention period that `word` names.
fn retention_press_word(word: &str) -> Result<RetentionPress, String> {
    match word {
        "less" => Ok(RetentionPress::Less),
        "more" => Ok(RetentionPress::More),
        "minutes" => Ok(RetentionPress::Unit(RetentionUnit::Minutes)),
        "hours" => Ok(RetentionPress::Unit(RetentionUnit::Hours)),
        "days" => Ok(RetentionPress::Unit(RetentionUnit::Days)),
        "delete" => Ok(RetentionPress::Delete),
        "keep" => Ok(RetentionPress::Keep),
        _ => Err(format!(
            "retention takes less, more, minutes, hours, days, delete or keep, not {word}"
        )),
    }
}

/// Shows the stretch between two seconds of a chart, as a press on the one, a drag and a release
/// on the other do. The words give the chart's id and the two seconds.
fn execute_drag_range(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let shown = dashboard.read(cx);
    let chart = chart_shown(shown, word(words, 1)?)?.id.clone();
    let from = second_shown(shown, word(words, 2)?)?;
    let to = second_shown(shown, word(words, 3)?)?;
    let seconds = from.abs_diff(to) + 1;
    if seconds < SHORTEST_SECONDS {
        return Err(format!(
            "a range shows at least {SHORTEST_SECONDS} seconds, not {seconds}"
        ));
    }

    // A release this near its press is a click, which holds a second, so the release stands
    // farther off than a click travels.
    let pressed_at = Point::default();
    let released_at = point(CLICK_TRAVEL_MAX * 2.0, px(0.0));
    dashboard.update(cx, |dashboard, cx| {
        dashboard.drag_begin_at(&chart, (Some(from), pressed_at), cx);
        dashboard.drag_end_at(&chart, (Some(to), released_at), cx);
    });
    Ok(Value::Null)
}

/// Presses the control of the open Data table's row that says when its highest reading was
/// read. The words after the command's own give the row's name, a space between each.
fn execute_hold_highest(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let name = words.get(1..).unwrap_or_default().join(" ");
    let Some((_, table)) = dashboard.read(cx).chart_inspector_shown() else {
        return Err("no Data table is open; open one with table PANEL_ID".into());
    };
    let mut rows = table.iter();
    let Some(row) = rows.find(|row| row.cells[0] == name) else {
        return Err(format!("the Data table has no row {name}"));
    };
    let Some(place) = row.place else {
        return Err(format!("the row {name} names no reading to hold"));
    };

    dashboard.update(cx, |dashboard, cx| {
        dashboard.chart_inspector_hold(place, window, cx);
    });
    Ok(Value::Null)
}

/// Moves the pointer over the requested second on the chart the window drew, halfway up it or
/// at the height asked for.
fn execute_hover(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let id = word(words, 1)?;
    let shown = dashboard.read(cx);
    let second = second_shown(shown, word(words, 2)?)?;
    let height = if words.len() > 3 {
        super::number(words, 3)?
    } else {
        50.0
    };
    if !(0.0..100.0).contains(&height) {
        return Err(format!("the height {height} is not from 0 up to 100"));
    }
    let position = execute_hover_position(shown, id, (second, height), window, cx)?;

    let (x, y) = (f32::from(position.x), f32::from(position.y));
    super::execute_move(
        &["move", &x.to_string(), &y.to_string()],
        dashboard,
        window,
        cx,
    )
}

/// The point of the window inside the visible part of `second` on the chart `id`, and `height`
/// percent of the way up it. Refuses a chart whose plot the window does not draw there, as one
/// the page has below what the window shows.
fn execute_hover_position(
    dashboard: &LiveDashboard,
    id: &str,
    (second, height): (u64, f32),
    window: &Window,
    cx: &App,
) -> Result<Point<Pixels>, String> {
    chart_shown(dashboard, id)?;
    let outside = || format!("the window does not draw the chart {id}; scroll to it");
    let plot = dashboard.plots.placed(id).ok_or_else(outside)?;
    let axis = dashboard.plots.axis(id, cx.background_executor().now());
    let fraction = axis
        .and_then(|axis| axis.fraction_of(second))
        .ok_or_else(|| format!("the chart {id} does not show second {second}"))?;
    let position = point(
        plot.left() + plot.size.width * fraction,
        plot.bottom() - plot.size.height * (height / 100.0),
    );
    let viewport = Bounds::new(Point::default(), window.viewport_size());
    viewport
        .contains(&position)
        .then_some(position)
        .ok_or_else(outside)
}

/// Presses a control of the process search. The second word names it: find opens the search
/// from the table of Apps, of presses the table's row of the process whose key the next
/// word gives, search leaves its field holding the words after it, open presses the row of the
/// result whose key the next word gives, and any other word presses the control page answers
/// under that word.
fn execute_process(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let press = word(words, 1)?;
    let text = words.get(2..).unwrap_or_default().join(" ");
    if matches!(press, "find" | "details") {
        if let Some(refusal) = page_covered(dashboard.read(cx)) {
            return Err(refusal.into());
        }
    }
    if press == "find" {
        table_stands(dashboard.read(cx))?;
        dashboard.update(cx, |dashboard, cx| {
            dashboard.find_every_process(None, window, cx);
        });
        return Ok(Value::Null);
    }
    if press == "details" {
        let shown = dashboard.update(cx, |dashboard, cx| {
            dashboard.board_single_details(window, cx)
        });
        return shown
            .then_some(Value::Null)
            .ok_or_else(|| "no process is singled out".into());
    }

    dashboard.update(cx, |dashboard, cx| {
        dashboard.process_press(press, &text, window, cx)
    })?;
    Ok(Value::Null)
}

/// Presses Retry recording, which the window shows beside the notice of a recording that
/// stopped.
fn execute_retry_recording(cx: &mut App) -> Result<Value, String> {
    let shown = matches!(crate::live_launch::collector_notice(cx), Some((_, true)));
    if !shown {
        return Err("the window shows no Retry recording control".into());
    }

    crate::live_launch::retry_collector(cx);
    Ok(Value::Null)
}

/// Steps along the charts as the keys on a chart do: back and forward hold the second before and
/// after the one shown, as Left and Right do.
fn execute_step(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let delta = match word(words, 1)? {
        "back" => -1,
        "forward" => 1,
        step => return Err(format!("unknown step {step:?}; use back or forward")),
    };
    if dashboard.read(cx).plots.drawn_ids().is_empty() {
        return Err("the window draws no chart to step along".into());
    }

    dashboard.update(cx, |dashboard, cx| {
        dashboard.chart_accessible_step(delta, window, cx);
    });
    Ok(Value::Null)
}

/// Opens the Data table of the chart with `id`, as a press on the chart's title does, or
/// closes the open one for the word none, as a press on its Close button does.
fn execute_table(
    id: &str,
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    if id == "none" {
        dashboard.update(cx, |dashboard, cx| {
            if dashboard.chart_inspector.is_some() {
                dashboard.close_chart_inspector(window, cx);
            }
        });
        return Ok(Value::Null);
    }
    let panel = Rc::clone(chart_shown(dashboard.read(cx), id)?);

    dashboard.update(cx, |dashboard, cx| {
        dashboard.open_chart_inspector(&panel, window, cx);
    });
    Ok(Value::Null)
}

/// Presses the heading that `words` name of the table of Apps.
fn execute_sort_apps(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    table_stands(dashboard.read(cx))?;
    let word = word(words, 1)?;
    let column = board_column_word(word)?;
    if !dashboard.read(cx).board_table_sorts_by(column) {
        return Err(format!("the list shown has no column {word}"));
    }

    dashboard.update(cx, |dashboard, cx| dashboard.board_sort(column, cx));
    Ok(Value::Null)
}

/// Leaves the search field of the table holding the words after the command's own, a space between
/// each, or empty where none follow.
fn execute_search_apps(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let dashboard = dashboard.read(cx);
    table_stands(dashboard)?;
    let Some(search) = dashboard.board.table.find.clone() else {
        unreachable!("create_dashboard_with sets the search");
    };

    let text = words.get(1..).unwrap_or_default().join(" ");
    search.update(cx, |search, cx| search.replace(&text, window, cx));
    Ok(Value::Null)
}

/// Opens the table's row of the App whose key reads `key`, as page answers it, into what ran in it,
/// or closes it.
fn execute_open_app(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let app = board_app_listed(dashboard.read(cx), key)?;
    dashboard.update(cx, |dashboard, cx| {
        dashboard.board_open(&Opened::App(app), cx);
    });
    Ok(Value::Null)
}

/// Opens the table's row of the program whose key reads `key` into its processes, or closes it.
fn execute_open_program(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let shown = dashboard.read(cx);
    let program = shown.board_shown().then(|| shown.board_program(key));
    let Some(program) = program.flatten() else {
        return Err(format!("the page lists no program {key}"));
    };
    dashboard.update(cx, |dashboard, cx| dashboard.board_open(&program, cx));
    Ok(Value::Null)
}

/// Presses the row of the App or the process whose key reads `key` in the board's table, or what
/// lets the one singled out go.
fn execute_single_out(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    if !dashboard.read(cx).board_shown() || dashboard.read(cx).simple_shown() {
        return Err("the page shown singles nothing out".into());
    }
    if key == "none" {
        let let_go = dashboard.update(cx, LiveDashboard::board_single_end);
        return let_go
            .then_some(Value::Null)
            .ok_or_else(|| "nothing is singled out".into());
    }
    let app = match dashboard.read(cx).board_process(key) {
        Some(process) => process,
        None => board_app_listed(dashboard.read(cx), key)?,
    };
    dashboard.update(cx, |dashboard, cx| dashboard.board_single_out(&app, cx));
    Ok(Value::Null)
}

/// The App of the board's table whose key reads `key`.
fn board_app_listed(dashboard: &LiveDashboard, key: &str) -> Result<AppKeyed, String> {
    let table = dashboard.files_board_table();
    let app = table.and_then(|table| {
        let mut apps = table.apps.iter();
        apps.find(|app| app_key_word(&app.key) == key)
    });
    app.map(|app| app.key.clone())
        .ok_or_else(|| format!("the board lists no App {key}"))
}

/// The column `word` names of the board's table of Apps.
fn board_column_word(word: &str) -> Result<BoardColumn, String> {
    match word {
        "app" => Ok(BoardColumn::Name),
        "cpu" => Ok(BoardColumn::Processor),
        "memory" => Ok(BoardColumn::Memory),
        "disk" => Ok(BoardColumn::Disk),
        "network" => Ok(BoardColumn::Network),
        "power" => Ok(BoardColumn::Power),
        "processes" => Ok(BoardColumn::Processes),
        "pid" => Ok(BoardColumn::Pid),
        _ => Err(format!(
            "column must be app, cpu, memory, disk, power, processes or pid, not {word}"
        )),
    }
}

/// Refuses an action on the table of Apps where the page shows none.
fn table_stands(dashboard: &LiveDashboard) -> Result<(), String> {
    if dashboard.board_table_stands() {
        Ok(())
    } else {
        Err("the page shown has no table of Apps".into())
    }
}

/// The second `word` reads, where it lies in the range the charts show.
fn second_shown(dashboard: &LiveDashboard, word: &str) -> Result<u64, String> {
    let second: u64 = word
        .parse()
        .map_err(|error: std::num::ParseIntError| error.to_string())?;
    let Some(window) = dashboard.view_window() else {
        return Err("the page shows no second yet".into());
    };
    if !window.contains(second) {
        let last = window.first + window.span - 1;
        return Err(format!(
            "the charts show seconds {} to {last}, not {second}",
            window.first
        ));
    }

    Ok(second)
}

/// Refuses an action on a setting while the window shows a page other than Settings.
fn settings_open(dashboard: &LiveDashboard) -> Result<(), String> {
    if dashboard.settings.open {
        Ok(())
    } else {
        Err("Settings is closed; open it with settings".into())
    }
}
