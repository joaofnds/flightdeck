//! What a page shows, as data. The socket's `page` command answers the readings each module of the
//! page draws, so a test or an agent reads a chart or a table without the screen.

use std::rc::Rc;

use gpui::App;
use recording_files::apps::KeyKind;
use serde_json::{Value, json};

use crate::charts::board::BoardForm;
use crate::data::Panel;
use crate::live_chart_view::inspector::CHART_DATA_HEADINGS;
use crate::live_dashboard::{LiveDashboard, Move};
use crate::live_projection::{AppKeyed, CHART_LINES_MAX};
use crate::live_request::app_key_bytes_hex;
use crate::live_settings::settings_progress_text;

/// The points one chart's answer lists, as many as a chart holds.
const POINTS_MAX: usize = crate::data::LIVE_SAMPLE_LIMIT;

impl LiveDashboard {
    /// The page as the window shows it now: where it stands in time, the notices over it, then
    /// each of its modules, null while something else stands in the page's place.
    pub(crate) fn page_report(&self, cx: &App) -> Value {
        let window = self.view_window();
        let board = match page_covered(self) {
            Some(_) => Value::Null,
            None => self.board_report(),
        };
        let (card_when, card_unit) = self.board_tooltip_times_shown(cx);

        json!({
            "route": self.request.route,
            "status": self.status(),
            "error": self.page_error(cx),
            "notice": self.native.notice,
            "recording": page_report_recording(cx),
            "range": self.board_range_label(),
            "range_minutes": window.map(|window| window.span.div_ceil(60)),
            "range_moves": self.page_report_moves(),
            "condense": self.board.condense.word(),
            "updates": self.files_between_report(),
            "strip": self.strip_report(),
            "edit": self.edit_report(),
            "first_second": window.map(|window| window.first),
            "last_second": window.map(|window| window.first + window.span - 1),
            "shown_second": self.shown_second(),
            "held_second": self.pinned_second(),
            "hover_second": self.chart_hover.as_ref().map(|hover| hover.second),
            "hover_card": self.board_tooltip_shown(cx),
            "hover_card_when": card_when,
            "hover_card_unit": card_unit,
            "hover_averages": self.board_tooltip_averages_shown(cx),
            "hover_highest": self.board_tooltip_highest_shown(),
            "explained": crate::live_purpose::view::card_shown(cx)
                .and_then(|said| {
                    let (name, says) = said.split_first()?;
                    Some(json!({"name": name, "says": says}))
                }),
            "selecting": self.drag.as_ref().and_then(|drag| self.drag_words(&drag.chart)),
            "board": board,
            "table": self.page_report_table(),
            "settings": self.page_report_settings(cx),
            "process": self.process_report(),
        })
    }

    /// The moves through time that lead anywhere from here on a board, by the words the `range`
    /// command takes, null on a page without them.
    fn page_report_moves(&self) -> Value {
        if !self.board_shown() {
            return Value::Null;
        }
        let steps = Move::ALL.into_iter();
        steps
            .filter(|step| self.time_move_leads(*step))
            .map(Move::word)
            .collect()
    }

    /// What Settings shows, null while it is closed: the period the recording keeps its readings
    /// for, in the words the page gives it and as the amount and the unit its controls name, with
    /// what stands under the setting's name, the question and the notice, then what the page says
    /// of the last cleanup, the room the recording takes, what this run recorded and lost, and the
    /// version, each null where the page draws none. How far each stage of this run got stands
    /// beside what it recorded, for a check, since the page leaves it out.
    fn page_report_settings(&self, cx: &App) -> Value {
        if !self.settings.open {
            return Value::Null;
        }

        let retention = self.settings_retention_shown();
        json!({
            "retention": {
                "period": retention.as_ref().map(|shown| shown.period.as_str()),
                "amount": retention.as_ref().map(|shown| shown.amount),
                "unit": retention.as_ref().map(|shown| shown.unit),
                "changeable": self.settings_retention_changeable(),
                "says": self.settings_retention_description(),
                "question": self.settings_retention_question(),
                "notice": self.settings_retention_notice(),
                "cleanup": self.settings_cleanup(cx),
            },
            "process_history": self.history_report(cx),
            "process_history_says": self.history_report_says(cx),
            "space": self.settings.space.stated(),
            "progress": self.settings_progress(cx).map(page_report_progress),
            "version": crate::live_settings::version(),
        })
    }

    /// The open Data table: its chart, the line under its heading, its help, what it says of the
    /// highest readings it leaves out, the unit its readings leave out, its headings and each row,
    /// with the second the row's highest reading was read at, which its control holds. Null while
    /// no table is open.
    fn page_report_table(&self) -> Value {
        let Some((panel, table)) = self.chart_inspector_shown() else {
            return Value::Null;
        };
        let (columns, unit) = self.chart_inspector_columns_shown();
        let headings = columns.iter().map(|column| CHART_DATA_HEADINGS[*column]);
        let headings: Vec<_> = headings.collect();

        let rows: Vec<Value> = table
            .iter()
            .map(|row| {
                let cells = columns.iter().map(|column| &row.cells[*column]);
                json!({
                    "cells": cells.collect::<Vec<_>>(),
                    "partial_readings": row.partial,
                    "highest_second": row.place.map(|place| place.wall_second),
                    "highest_tick": row.place.map(|place| json!({
                        "second": place.wall_second,
                        "run": place.run,
                        "part": place.part,
                        "tick": place.tick,
                    })),
                })
            })
            .collect();
        json!({
            "chart": panel.id,
            "title": panel.title,
            "selected": self.chart_inspector_selected(),
            "help": panel.help,
            "notes": self.chart_inspector_notes(),
            "unit": unit,
            "headings": headings,
            "rows": rows,
        })
    }
}

fn page_report_progress(report: &collector::files::told::Progress) -> Value {
    let [recorded, lost] = settings_progress_text(report);

    json!({
        "recorded": recorded,
        "lost": lost,
        "sampled": report.sampled,
        "appended": report.appended,
        "durable": report.durable,
        "sealed": report.sealed,
        // Rounds up, so a wait under a millisecond is not called none.
        "backlog_ms": report.backlog_ns.div_ceil(1_000_000),
        "lost_ticks": report.lost_ticks,
        "lost_values": report.lost_values,
    })
}

impl LiveDashboard {
    /// Every point the chart named `id` draws across the range: the seconds each stands for and
    /// each line's reading there, in the order of `lines`. A point of a chart the files did not
    /// draw answers no seconds.
    pub(crate) fn chart_report(&self, id: &str) -> Result<Value, String> {
        let panel = chart_shown(self, id)?;

        let lines = || panel.lines.iter().take(CHART_LINES_MAX);
        let count = lines().map(|line| line.values.len()).max().unwrap_or(0);
        let points: Vec<Value> = (0..count.min(POINTS_MAX))
            .map(|index| self.chart_report_point(panel, index))
            .collect();
        let names: Vec<&str> = lines().map(|line| line.name.as_str()).collect();
        Ok(json!({
            "id": panel.id,
            "title": panel.title,
            "form": chart_report_form(panel),
            "lines": names,
            "points": points,
        }))
    }

    fn chart_report_point(&self, panel: &Panel, index: usize) -> Value {
        let seconds = if !panel.board.form.states().is_empty() {
            chart_report_cell_seconds(panel, index)
        } else if self.files_drew(panel) {
            self.files_point_span(index)
        } else {
            None
        };
        let readings: Vec<String> = (0..panel.lines.len().min(CHART_LINES_MAX))
            .map(|line| self.chart_point_reading(panel, line, index))
            .collect();

        json!({
            "first_second": seconds.as_ref().map(|seconds| seconds.start),
            "last_second": seconds.as_ref().map(|seconds| seconds.end - 1),
            "readings": readings,
        })
    }
}

/// The chart named `id` among those the page draws, none while the window draws none of them.
pub(super) fn chart_shown<'panels>(
    dashboard: &'panels LiveDashboard,
    id: &str,
) -> Result<&'panels Rc<Panel>, String> {
    if let Some(refusal) = page_covered(dashboard) {
        return Err(refusal.into());
    }
    let mut panels = dashboard.board_panels_shown().into_iter();
    panels
        .find(|panel| panel.id == id)
        .ok_or_else(|| format!("the page shows no chart {id}"))
}

/// The wall seconds cell `index` of the chart of states `panel` fills: from the second its position
/// lies in, for as long as one of its readings covers there. None where the chart has no such
/// cell or spans no time.
fn chart_report_cell_seconds(panel: &Panel, index: usize) -> Option<std::ops::Range<u64>> {
    let position = *panel.positions.as_deref()?.get(index)?;
    let first = panel.window?.second_at(position)?;
    let covered = match panel.thinning {
        Some(thinning) if first < thinning.detail_first => thinning.seconds,
        _ => panel.reading_seconds,
    };

    Some(first..first + covered)
}

/// What a chart makes of its lines, which says how its answer reads.
fn chart_report_form(panel: &Panel) -> &'static str {
    match panel.board.form {
        BoardForm::Lines => "lines",
        BoardForm::States(_) => "states",
        BoardForm::Cores(_) => "cores",
    }
}

/// What the window draws of its recording over the page: the notice, and whether the Retry
/// recording control stands beside it. Null while the recording has nothing to say of itself.
fn page_report_recording(cx: &App) -> Value {
    match crate::live_launch::collector_notice(cx) {
        Some((notice, retry)) => json!({"notice": notice, "retry": retry}),
        None => Value::Null,
    }
}

/// Why the window draws none of the page's modules, in the words that refuse an action on them, or
/// none where it draws them. Settings stands in the page's place while it is open, and the
/// process search does while Settings is closed.
pub(super) fn page_covered(dashboard: &LiveDashboard) -> Option<&'static str> {
    if dashboard.settings.open {
        Some("the window shows Settings in the page's place; leave it with navigate")
    } else if dashboard.inspecting_processes() {
        Some("the window shows the process search in the page's place; leave it with process apps")
    } else {
        None
    }
}

/// An App's key as one word, its kind before the hexadecimal text of its bytes.
pub(crate) fn app_key_word((kind, bytes): &AppKeyed) -> String {
    let kind = match kind {
        KeyKind::Bundle => "bundle",
        KeyKind::Executable => "executable",
        KeyKind::Ungrouped => "ungrouped",
        KeyKind::Process | KeyKind::Started => {
            unreachable!("only a question names either, and no App is one")
        }
    };
    format!("{kind}:{}", app_key_bytes_hex(bytes))
}
