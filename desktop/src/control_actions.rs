//! What a person does on a page, by name. Each command here calls what the control's own press
//! calls, so a test or an agent opens a picker or sorts a table without finding the control on
//! the screen.

use std::io::Read;
use std::rc::Rc;

use gpui::{App, Bounds, Entity, Pixels, Point, Window, point, px};
use serde_json::Value;

use super::page::{
    LINES_MAX, ROWS_MAX, app_key_word, chart_shown, row_ranking_indexes, rows_covered,
};
use super::word;
use crate::charts;
use crate::live_app_views::{APP_CHOICES_MAX, AppColumn};
use crate::live_board::Column as BoardColumn;
use crate::live_chart_view::chart_legend_key;
use crate::live_dashboard::{LiveDashboard, Picker, Row};
use crate::live_hover::Target;
use crate::live_projection::{AppKeyed, Opened};
use crate::live_range::CLICK_TRAVEL_MAX;
use crate::live_rankings::RANKS_MAX;
use crate::live_request::AppKey;
use crate::live_sections::Section;
use crate::live_settings::ANIMATE_FANS_DEFAULT;
use crate::live_settings_retention::RetentionUnit;
use crate::live_tables::PROCESS_GROUP_CHOICES_MAX;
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
        "animate-fans" => execute_animate_fans(word(words, 1)?, dashboard, window, cx),
        "hover" if words.get(1).copied() == Some("none") => {
            let position = window.mouse_position();
            let (x, y) = (f32::from(position.x), f32::from(position.y));
            super::pointer(&["exit", &x.to_string(), &y.to_string()], window, cx)
        }
        "process" => execute_process(words, dashboard, window, cx),
        "retention" => execute_retention(word(words, 1)?, dashboard, cx),
        "retry-recording" => execute_retry_recording(cx),
        "settings" => {
            dashboard.update(cx, LiveDashboard::open_settings);
            Ok(Value::Null)
        }
        "drag-range" | "hold" | "hold-highest" | "hover" | "line" | "list" | "open-app"
        | "open-program" | "open-ranked-app" | "pick-process-group" | "picker" | "search-apps"
        | "section" | "single-out" | "sort-apps" | "step" | "table" => {
            if let Some(refusal) = rows_covered(dashboard.read(cx)) {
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
        "drag-range" => execute_drag_range(words, dashboard, cx),
        "hold" => {
            let second = second_shown(dashboard.read(cx), word(words, 1)?)?;
            dashboard.update(cx, |dashboard, cx| dashboard.pin_second(second, cx));
            Ok(Value::Null)
        }
        "hold-highest" => execute_hold_highest(words, dashboard, window, cx),
        "hover" => execute_hover(words, dashboard, window, cx),
        "line" => execute_line(words, dashboard, cx),
        "list" => {
            let programs = match word(words, 1)? {
                "apps" => false,
                "programs" => true,
                other => return Err(format!("a table lists apps or programs, not {other}")),
            };
            if !dashboard.read(cx).board_shown() {
                return Err("the page shown has no table of Apps".into());
            }
            dashboard.update(cx, |dashboard, cx| dashboard.board_list(programs, cx));
            Ok(Value::Null)
        }
        "open-app" => execute_open_app(word(words, 1)?, dashboard, cx),
        "open-program" => execute_open_program(word(words, 1)?, dashboard, cx),
        "single-out" => execute_single_out(word(words, 1)?, dashboard, cx),
        "open-ranked-app" => execute_open_ranked_app(word(words, 1)?, dashboard, cx),
        "pick-process-group" => execute_pick_process_group(words, dashboard, cx),
        "picker" => {
            let name = word(words, 1)?;
            let picker = picker_word(name)?;
            if !execute_picker_shown(dashboard.read(cx), picker) {
                return Err(format!("the page shows no picker {name}"));
            }
            dashboard.update(cx, |dashboard, cx| {
                execute_picker(dashboard, picker, window, cx);
            });
            Ok(Value::Null)
        }
        "search-apps" => execute_search_apps(words, dashboard, window, cx),
        "section" => execute_section(words, dashboard, window, cx),
        "sort-apps" => execute_sort_apps(words, dashboard, cx),
        "step" => execute_step(words, dashboard, window, cx),
        "table" => execute_table(word(words, 1)?, dashboard, window, cx),
        action => unreachable!("execute passes on only an action on the page, not {action}"),
    }
}

/// Leaves Animate fans on or off, by a press on its switch where it is not so already, or
/// presses the control that resets it for the word reset.
fn execute_animate_fans(
    state: &str,
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    if !matches!(state, "on" | "off" | "reset") {
        return Err(format!(
            "Animate fans is left on or off, or reset, not {state}"
        ));
    }
    settings_open(dashboard.read(cx))?;
    if state == "reset" {
        return execute_animate_fans_reset(dashboard, window, cx);
    }

    let enabled = state == "on";
    dashboard.update(cx, |dashboard, cx| {
        if dashboard.settings.animate_fans != enabled {
            dashboard.toggle_animate_fans(cx);
        }
        assert_eq!(dashboard.settings.animate_fans, enabled);
    });
    Ok(Value::Null)
}

/// Presses the control that resets Animate fans, which the page shows only away from the default.
fn execute_animate_fans_reset(
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    if dashboard.read(cx).settings.animate_fans == ANIMATE_FANS_DEFAULT {
        return Err("Animate fans is at its default, so the page shows no reset".into());
    }

    dashboard.update(cx, |dashboard, cx| {
        dashboard.restore_fan_animation(window, cx);
    });
    Ok(Value::Null)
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

    dashboard.update(cx, |dashboard, cx| match press {
        RetentionPress::Less => dashboard.keep_readings_for_less(cx),
        RetentionPress::More => dashboard.keep_readings_for_longer(cx),
        RetentionPress::Unit(unit) => dashboard.keep_readings_in(unit, cx),
    });
    Ok(Value::Null)
}

/// A control of the retention period: the one before its amount, the one after it, or a unit's.
enum RetentionPress {
    Less,
    More,
    Unit(RetentionUnit),
}

/// The control of the retention period that `word` names.
fn retention_press_word(word: &str) -> Result<RetentionPress, String> {
    match word {
        "less" => Ok(RetentionPress::Less),
        "more" => Ok(RetentionPress::More),
        "minutes" => Ok(RetentionPress::Unit(RetentionUnit::Minutes)),
        "hours" => Ok(RetentionPress::Unit(RetentionUnit::Hours)),
        "days" => Ok(RetentionPress::Unit(RetentionUnit::Days)),
        _ => Err(format!(
            "retention takes less, more, minutes, hours or days, not {word}"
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
    let Some((_, table)) = dashboard.read(cx).chart_inspector_shown(cx) else {
        return Err("no Data table is open; open one with table PANEL_ID".into());
    };
    let mut rows = table.lines.iter().chain(&table.total);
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

/// Moves the pointer over the requested second on the chart the window drew.
fn execute_hover(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let id = word(words, 1)?;
    let shown = dashboard.read(cx);
    let second = second_shown(shown, word(words, 2)?)?;
    let position = execute_hover_position(shown, id, second, window, cx)?;

    let (x, y) = (f32::from(position.x), f32::from(position.y));
    super::execute_move(
        &["move", &x.to_string(), &y.to_string()],
        dashboard,
        window,
        cx,
    )
}

/// The point of the window inside the visible part of `second` on the chart `id`, and
/// halfway down it. Refuses a chart whose plot the window does not draw there, as one the page
/// has below what the window shows, and names the row to bring into view.
fn execute_hover_position(
    dashboard: &LiveDashboard,
    id: &str,
    second: u64,
    window: &Window,
    cx: &App,
) -> Result<Point<Pixels>, String> {
    let mut rows = dashboard.rows.iter().take(ROWS_MAX);
    let Some(row) = rows.find(|row| row.owns_plot(id)) else {
        return Err(format!("the page shows no chart {id}"));
    };
    let outside = || {
        format!(
            "the window does not draw the chart {id}; bring it into view with reveal {}",
            row.layout_key()
        )
    };
    let (bounds, axis, frame) = dashboard.plots.measured(id, cx).ok_or_else(outside)?;
    let fraction = frame
        .hover_fraction(axis, second)
        .ok_or_else(|| format!("the chart {id} has not drawn second {second} yet"))?;
    let plot = charts::plot_bounds(bounds);
    let position = point(plot.origin.x + plot.size.width * fraction, plot.center().y);
    let viewport = Bounds::new(Point::default(), window.viewport_size());
    viewport
        .contains(&position)
        .then_some(position)
        .ok_or_else(outside)
}

/// Leaves a line of a chart hidden or shown, by a press on its legend entry where it is not so
/// already. The words give the chart's id, the state, and then the line's name, a space between
/// each of its words.
fn execute_line(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let id = word(words, 1)?;
    let hidden = match word(words, 2)? {
        "hidden" => true,
        "shown" => false,
        state => return Err(format!("a line is left hidden or shown, not {state}")),
    };
    let name = words.get(3..).unwrap_or_default().join(" ");
    let panel = chart_shown(dashboard.read(cx), id)?;
    let mut lines = panel.lines.iter().take(LINES_MAX);
    let Some(index) = lines.position(|line| line.name == name) else {
        return Err(format!("the chart {id} draws no line {name}"));
    };

    let key = chart_legend_key(panel, index);
    dashboard.update(cx, |dashboard, cx| {
        if dashboard.hidden.contains(&key) != hidden {
            dashboard.toggle_chart_legend(&key, cx);
        }
        assert_eq!(dashboard.hidden.contains(&key), hidden);
    });
    Ok(Value::Null)
}

/// Presses a control of the process search. The second word names it: find opens the search
/// from Apps or a dashboard's table, of presses the table's row of the process whose key the next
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
    if press == "find" {
        if !execute_process_offered(dashboard.read(cx)) {
            return Err("the page shows no Find process control".into());
        }
        dashboard.update(cx, |dashboard, cx| dashboard.find_processes(window, cx));
        return Ok(Value::Null);
    }
    if press == "of" {
        if let Some(refusal) = rows_covered(dashboard.read(cx)) {
            return Err(refusal.into());
        }
        let Some(process) = dashboard.read(cx).board_process(&text) else {
            return Err(format!("the page lists no process {text}"));
        };
        dashboard.update(cx, |dashboard, cx| {
            dashboard.find_every_process(Some(process), window, cx);
        });
        return Ok(Value::Null);
    }

    dashboard.update(cx, |dashboard, cx| {
        dashboard.process_press(press, &text, window, cx)
    })?;
    Ok(Value::Null)
}

/// Whether the page shows what opens the search of every process.
fn execute_process_offered(dashboard: &LiveDashboard) -> bool {
    if rows_covered(dashboard).is_some() || !dashboard.find_process_shown() {
        return false;
    }
    if dashboard.board_shown() {
        return dashboard.board_table_stands();
    }
    let mut rows = dashboard.rows.iter().take(ROWS_MAX);
    rows.any(|row| matches!(row, Row::AppSelector))
}

/// Presses Retry recording, which the window shows beside the notice of a recording that
/// stopped.
fn execute_retry_recording(cx: &mut App) -> Result<Value, String> {
    let shown = matches!(crate::live_launch::collector_status(cx), Some((_, true)));
    if !shown {
        return Err("the window shows no Retry recording control".into());
    }

    crate::live_launch::retry_collector(cx);
    Ok(Value::Null)
}

/// Leaves the section `words` name open or closed, by a press on its heading where it is not so
/// already.
fn execute_section(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let id = word(words, 1)?;
    let open = match word(words, 2)? {
        "open" => true,
        "closed" => false,
        state => return Err(format!("a section is left open or closed, not {state}")),
    };
    let Some(section) = execute_section_shown(dashboard.read(cx), id) else {
        return Err(format!("the page shows no section {id}"));
    };

    dashboard.update(cx, |dashboard, cx| {
        if dashboard.sections.expanded(section) != open {
            dashboard.toggle_section(section, window, cx);
        }
        assert_eq!(dashboard.sections.expanded(section), open);
    });
    Ok(Value::Null)
}

/// The section with `id` whose heading the page shows.
fn execute_section_shown(dashboard: &LiveDashboard, id: &str) -> Option<Section> {
    assert!(dashboard.rows.len() <= ROWS_MAX);

    dashboard.rows.iter().find_map(|row| match row {
        Row::Disclosure(section) if section.id() == id => Some(*section),
        _ => None,
    })
}

/// Steps along the charts as the keys on a chart do: back and forward show the second before and
/// after the one shown, as Left and Right do, hold holds the second a step shows, as Enter does,
/// and end leaves it, as Escape does.
fn execute_step(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let press = word(words, 1)?;
    match press {
        "back" | "forward" => {
            if dashboard.read(cx).plots.drawn_ids().is_empty() {
                return Err("the window draws no chart to step along".into());
            }
        }
        "end" | "hold" => {
            if dashboard.read(cx).chart_stepped_second().is_none() {
                return Err("the charts show no step".into());
            }
        }
        _ => {
            return Err(format!(
                "unknown step {press:?}; use back, forward, hold or end"
            ));
        }
    }

    dashboard.update(cx, |dashboard, cx| match press {
        "back" => dashboard.chart_accessible_step(-1, window, cx),
        "forward" => dashboard.chart_accessible_step(1, window, cx),
        "hold" => dashboard.chart_step_select(cx),
        _ => dashboard.end_reading_preview(cx),
    });
    Ok(Value::Null)
}

/// Opens the Data table of the chart with `id`, as a press on the chart's Data button does, or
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

/// Presses the heading that `words` name of the board's table of Apps or of the open App picker.
fn execute_sort_apps(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    if dashboard.read(cx).board_shown() {
        let column = board_column_word(word(words, 1)?)?;
        dashboard.update(cx, |dashboard, cx| dashboard.board_sort(column, cx));
        return Ok(Value::Null);
    }

    let column = app_column_word(word(words, 1)?)?;
    app_picker_open(dashboard.read(cx))?;

    dashboard.update(cx, |dashboard, cx| dashboard.app_list_sort(column, cx));
    Ok(Value::Null)
}

/// Leaves the search field of the board's table, or of the open App picker, holding the words after
/// the command's own, a space between each, or empty where none follow.
fn execute_search_apps(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut App,
) -> Result<Value, String> {
    let dashboard = dashboard.read(cx);
    let search = if dashboard.board_shown() {
        dashboard.board.table.find.clone()
    } else {
        app_picker_open(dashboard)?;
        dashboard.app_list.search.clone()
    };
    let Some(search) = search else {
        unreachable!("create_dashboard_with sets both searches");
    };

    let text = words.get(1..).unwrap_or_default().join(" ");
    search.update(cx, |search, cx| search.replace(&text, window, cx));
    Ok(Value::Null)
}

/// Presses the row of the App whose key reads `key`, as page answers it, in the board's table of
/// Apps or in the open App picker.
fn execute_open_app(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    if dashboard.read(cx).board_shown() {
        let app = board_app_listed(dashboard.read(cx), key)?;
        dashboard.update(cx, |dashboard, cx| {
            dashboard.board_open(&Opened::App(app), cx);
        });
        return Ok(Value::Null);
    }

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

/// Presses the name of the App whose key reads `key` in the board's table, or what lets the one
/// singled out go.
fn execute_single_out(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    if !dashboard.read(cx).board_shown() || dashboard.read(cx).simple_shown() {
        return Err("the page shown singles out no App".into());
    }
    if key == "none" {
        let let_go = dashboard.update(cx, LiveDashboard::board_single_end);
        return let_go
            .then_some(Value::Null)
            .ok_or_else(|| "no App is singled out".into());
    }
    let app = board_app_listed(dashboard.read(cx), key)?;
    dashboard.update(cx, |dashboard, cx| dashboard.board_single_out(&app, cx));
    Ok(Value::Null)
}

/// The App of the board's table whose key reads `key`.
fn board_app_listed(dashboard: &LiveDashboard, key: &str) -> Result<AppKeyed, String> {
    let table = dashboard.files_board_table();
    let app = table.and_then(|table| {
        let mut apps = table.apps.iter();
        apps.find(|app| app_key_word(&app.page_key()) == key)
    });
    app.map(|app| app.key.clone())
        .ok_or_else(|| format!("the board lists no App {key}"))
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

/// Presses the row of the App whose key reads `key` in a ranking card the page shows, which
/// shows that App on Apps at the second the ranking read.
fn execute_open_ranked_app(
    key: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let Some((app, target)) = execute_open_ranked_app_listed(dashboard.read(cx), key) else {
        return Err(format!("the page ranks no App {key}"));
    };

    dashboard.update(cx, |dashboard, cx| {
        dashboard.open_ranked_app(&app, &target, cx);
    });
    Ok(Value::Null)
}

/// The App among the page's ranking cards whose key reads `key`, with the second the rankings
/// read.
fn execute_open_ranked_app_listed(
    dashboard: &LiveDashboard,
    key: &str,
) -> Option<(AppKey, Target)> {
    let (rankings, target) = dashboard.ranking_reading().ok()?;
    let rows = dashboard.rows.iter().take(ROWS_MAX);
    let mut indexes = rows.flat_map(row_ranking_indexes);
    let app = indexes.find_map(|index| {
        let entries = rankings.metrics[index].entries.iter().take(RANKS_MAX);

        entries
            .map(|entry| &entry.app.key)
            .find(|app| app_key_word(app) == key)
    })?;

    Some((app.clone(), target))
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

/// The column `word` names of the board's table of Apps.
fn board_column_word(word: &str) -> Result<BoardColumn, String> {
    match word {
        "app" => Ok(BoardColumn::Name),
        "cpu" => Ok(BoardColumn::Processor),
        "memory" => Ok(BoardColumn::Memory),
        "disk" => Ok(BoardColumn::Disk),
        "power" => Ok(BoardColumn::Power),
        "processes" => Ok(BoardColumn::Processes),
        _ => Err(format!(
            "column must be app, cpu, memory, disk, power or processes, not {word}"
        )),
    }
}

/// The App picker's column `word` names.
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

/// Whether a row of the page shows the control that opens `picker`. The control that closes the
/// open picker is the one that opened it, so the page shows it wherever one is open.
fn execute_picker_shown(dashboard: &LiveDashboard, picker: Option<Picker>) -> bool {
    let mut rows = dashboard.rows.iter().take(ROWS_MAX);

    match picker {
        Some(Picker::App) => rows.any(|row| matches!(row, Row::AppSelector)),
        Some(Picker::ProcessGroup) => rows.any(|row| matches!(row, Row::ProcessGroupBar)),
        None => true,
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
