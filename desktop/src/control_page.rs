//! What a page shows, as data. The socket's `page` command answers every row of the page in the
//! window's order, each with the readings its view draws, so a test or an agent reads a chart, a
//! table or a card without the screen.

use std::rc::Rc;

use gpui::App;
use serde_json::{Value, json};

use crate::data::Panel;
use crate::hardware_layout::CALLOUTS;
use crate::live_app_charts::Metric;
use crate::live_app_views::AppColumn;
use crate::live_chart_view::inspector::{CHART_DATA_HEADINGS, CHART_DATA_NO_LINE};
use crate::live_chart_view::{AbsentChart, chart_legend_key};
use crate::live_dashboard::{LiveDashboard, Move, Picker, Row};
use crate::live_presentation::Quantity;
use crate::live_rankings::view as rankings_view;
use crate::live_sections::Section;
use crate::live_settings::{
    ANIMATE_FANS_DEFAULT, animation_value, settings_motion_text, settings_progress_text,
};
use crate::live_settings_retention::settings_retention_cleanup_text;
use crate::live_tables::{ALL_PROCESS_GROUPS, PROCESS_GROUP_CHOICES_MAX};

/// The rows one answer lists, matching the dashboard's own row bound.
pub(super) const ROWS_MAX: usize = 4096;
/// The lines one chart's answer lists, as many as its legend shows.
pub(super) const LINES_MAX: usize = 16;
/// The charts of a page the chart command looks through.
const PANELS_MAX: usize = 256;
/// The points one chart's answer lists, as many as a chart holds.
const POINTS_MAX: usize = crate::data::LIVE_SAMPLE_LIMIT;
/// The charts one row's answer lists, as many as the widest row draws side by side.
const ROW_CHARTS_MAX: usize = 3;

impl LiveDashboard {
    /// The page as the window shows it now: where it stands in time, the notices over it, then
    /// each of its rows.
    pub(crate) fn page_report(&self, cx: &App) -> Value {
        let window = self.view_window();
        let rows = match rows_covered(self) {
            Some(_) => Vec::new(),
            None => self.page_report_rows(),
        };

        json!({
            "route": self.request.route,
            "status": self.status(),
            "error": self.page_error(cx),
            "notice": self.native.notice,
            "recording": page_report_recording(cx),
            "range": self.range_label(),
            "range_minutes": self.range_custom_minutes(),
            "range_resets": self.range_resets(),
            "range_moves": self.page_report_moves(),
            "strip": self.strip_report(),
            "edit": self.edit_report(),
            "first_second": window.map(|window| window.first),
            "last_second": window.map(|window| window.first + window.span - 1),
            "shown_second": self.shown_second(),
            "held_second": self.pinned_second(),
            "hover_second": self.chart_hover.as_ref().map(|hover| hover.second),
            "step_second": self.chart_stepped_second(),
            "rows": rows,
            "table": self.page_report_table(cx),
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

    /// What Settings shows, null while it is closed: whether the fans move, whether the control
    /// that resets it shows, and the period the recording keeps its readings for, in the words the
    /// page gives it and as the amount and the unit its controls name, each with the notice under
    /// it, then what the page says of the last cleanup and the two lines it draws of the live
    /// recording of this run, each null where the page draws none.
    fn page_report_settings(&self, cx: &App) -> Value {
        if !self.settings.open {
            return Value::Null;
        }

        let animate_fans = self.settings.animate_fans;
        let retention = self.settings_retention_shown();
        json!({
            "animate_fans": {
                "reading": animation_value(animate_fans),
                "resets": animate_fans != ANIMATE_FANS_DEFAULT,
                "notice": self.settings.notice,
            },
            "motion": settings_motion_text(),
            "retention": {
                "period": retention.as_ref().map(|shown| shown.period.as_str()),
                "amount": retention.as_ref().map(|shown| shown.amount),
                "unit": retention.as_ref().map(|shown| shown.unit),
                "changeable": self.settings_retention_changeable(),
                "notice": self.settings_retention_notice(),
                "cleanup": crate::live_launch::collector_cleanup(cx)
                    .map(settings_retention_cleanup_text),
            },
            "progress": crate::live_launch::collector_progress(cx).map(settings_progress_text),
        })
    }

    /// The open Data table: its chart, the line under its heading, its help, its headings and
    /// each row, the stack's whole last, with the second the row's highest reading was read at,
    /// which its control holds. Null while no table is open.
    fn page_report_table(&self, cx: &App) -> Value {
        let Some((panel, table)) = self.chart_inspector_shown(cx) else {
            return Value::Null;
        };

        let notice = table.lines.is_empty().then_some(CHART_DATA_NO_LINE);
        let rows: Vec<Value> = table
            .lines
            .iter()
            .chain(&table.total)
            .map(|row| {
                json!({
                    "cells": row.cells,
                    "detail": row.detail,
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
            "headings": CHART_DATA_HEADINGS,
            "notice": notice,
            "rows": rows,
        })
    }

    /// Each row of the page, in the page's order.
    fn page_report_rows(&self) -> Vec<Value> {
        let rows = self.rows.iter().take(ROWS_MAX).enumerate();

        rows.filter(|(_, row)| !matches!(row, Row::Spacer(_)))
            .map(|(index, row)| self.page_report_row(index, row))
            .collect()
    }

    /// One row: its place in the page's list, its key, its kind and what its view draws.
    fn page_report_row(&self, index: usize, row: &Row) -> Value {
        let mut report = self.page_report_row_content(row);
        assert!(report.is_object());

        report["index"] = json!(index);
        report["key"] = json!(row.layout_key());
        report["kind"] = json!(page_report_row_kind(row));
        let rankings = row_ranking_indexes(row);
        if !rankings.is_empty() {
            let cards = rankings.into_iter();
            report["rankings"] = cards.map(|index| self.page_report_ranking(index)).collect();
        }

        report
    }

    /// What the view of `row` draws.
    fn page_report_row_content(&self, row: &Row) -> Value {
        match row {
            Row::Board => self.board_report(),
            Row::Summary => json!({"cards": self.page_report_cards()}),
            Row::Charts { panels, .. } | Row::ContextCharts { panels, .. } => {
                json!({"charts": self.page_report_charts(panels.iter())})
            }
            Row::Heading(title) => {
                json!({"title": title, "note": crate::live_views::heading_note(title)})
            }
            Row::Disclosure(section) => self.page_report_disclosure(*section),
            Row::OverviewStatus => self.page_report_overview_status(),
            Row::Temperature {
                sensor_key,
                label,
                panel,
                ..
            } => {
                let quantities = self.temperature_quantities(sensor_key, label);
                self.page_report_card(panel.as_ref(), quantities)
            }
            Row::BatteryState(panel) => {
                self.page_report_card(panel.as_ref(), self.battery_details_quantities())
            }
            Row::GpuDriverDetails(panel) => {
                self.page_report_card(panel.as_ref(), self.gpu_driver_quantities())
            }
            Row::SystemContext(panel) => {
                self.page_report_card(panel.as_ref(), self.system_context_quantities())
            }
            Row::EnergyCooling { fans, thermal } => {
                self.page_report_cooling(fans.as_ref(), thermal.as_ref())
            }
            Row::SMCTemperatureSummary => self.page_report_smc_temperature_summary(),
            Row::SMCTemperatures(first) => self.page_report_smc_temperatures(*first),
            Row::MemoryQuantities => {
                json!({"readings": page_report_quantities(self.memory_quantities_readings())})
            }
            Row::OverviewRankings(_) => json!({}),
            Row::OverviewAppHistories(slots) => self.page_report_app_histories(slots),
            Row::OverviewAnalysis(panel) => self.page_report_analysis(panel.as_ref()),
            Row::MemoryAttribution(panel) => self.page_report_memory_attribution(panel.as_ref()),
            Row::AppAttribution(metric, panel) => {
                self.page_report_app_attribution(*metric, panel.as_ref())
            }
            Row::CPUTop(panel) => self.page_report_cpu_top(panel.as_ref()),
            Row::CPUActivity => json!({"cores": self.page_report_cores()}),
            Row::CPUHistory => json!({"history": self.page_report_history()}),
            Row::Hardware => self.page_report_hardware(),
            Row::AppSelector => self.page_report_app_selector(),
            Row::ProcessGroupBar => self.page_report_process_group_bar(),
            Row::ProcessGroupingAbout => json!({
                "label": crate::live_app_views::PROCESS_GROUPING_LABEL,
                "help": self.process_grouping_help(),
            }),
            Row::ExecutableColumns => {
                json!({"headings": crate::live_executables::table_headings()})
            }
            Row::Executable(index) => self.page_report_executable(*index),
            Row::Inventory => self.page_report_inventory(),
            Row::AppColumns => self.page_report_app_columns(),
            Row::App(index) => self.page_report_app(*index),
            Row::Spacer(_) => unreachable!("a spacer shows nothing, so the page lists none"),
        }
    }

    fn page_report_cards(&self) -> Vec<Value> {
        self.summary_cards()
            .iter()
            .map(|card| json!({"label": card.label, "reading": card.reading, "note": card.note}))
            .collect()
    }

    fn page_report_disclosure(&self, section: Section) -> Value {
        json!({
            "section": section.id(),
            "title": section.title(),
            "expanded": self.sections.expanded(section),
        })
    }

    fn page_report_charts<'panels>(
        &self,
        panels: impl Iterator<Item = &'panels Rc<Panel>>,
    ) -> Vec<Value> {
        panels
            .take(ROW_CHARTS_MAX)
            .map(|panel| self.page_report_chart(panel))
            .collect()
    }

    /// One chart's card: its heading, the reading it names at the shown second, and each line of
    /// its legend with that line's reading there.
    fn page_report_chart(&self, panel: &Panel) -> Value {
        let index = self.chart_inspection_index(panel);
        let lines: Vec<Value> = panel
            .lines
            .iter()
            .take(LINES_MAX)
            .enumerate()
            .map(|(line_index, line)| {
                json!({
                    "name": line.name,
                    "reading": self.chart_line_reading(panel, line_index, index),
                    "hidden": self.hidden.contains(&chart_legend_key(panel, line_index)),
                })
            })
            .collect();

        json!({
            "id": panel.id,
            "title": panel.title,
            "kind": panel.kind,
            "unit": panel.unit,
            "reading": self.chart_headline(panel, index),
            "caption": panel.caption,
            "lines": lines,
        })
    }

    /// The chart of `panel`, or where the row has none, the notice the window shows in the
    /// place of the chart `absent`.
    fn page_report_chart_or(
        &self,
        panel: Option<&Rc<Panel>>,
        absent: &AbsentChart,
        notice: &str,
    ) -> Value {
        match panel {
            Some(panel) => self.page_report_chart(panel),
            None => json!({"id": absent.id, "title": absent.title, "notice": notice}),
        }
    }

    /// A row that sets a card of labelled readings beside the chart of `panel`, where it has
    /// one.
    fn page_report_card(&self, panel: Option<&Rc<Panel>>, quantities: Vec<Quantity>) -> Value {
        json!({
            "charts": self.page_report_charts(panel.into_iter()),
            "readings": page_report_quantities(quantities),
        })
    }

    fn page_report_overview_status(&self) -> Value {
        let panels = self.overview_status_panels();
        let states = self.overview_states().map(|state| {
            json!({
                "label": state.label,
                "reading": state.reading,
                "changed": state.changed,
            })
        });

        json!({
            "states": states,
            "charts": self.page_report_charts(panels.into_iter().flatten()),
            "readings": page_report_quantities(self.overview_cooling_quantities()),
        })
    }

    fn page_report_cooling(&self, fans: Option<&Rc<Panel>>, thermal: Option<&Rc<Panel>>) -> Value {
        json!({
            "charts": self.page_report_charts(fans.into_iter().chain(thermal)),
            "readings": page_report_quantities(self.energy_cooling_quantities()),
        })
    }

    fn page_report_smc_temperature_summary(&self) -> Value {
        let sample = self.files_temperatures();
        json!({
            "note": self.smc_temperature_note(),
            "age_ns": sample.map(|sample| sample.age_ns),
            "complete": sample.map(|sample| sample.complete),
        })
    }

    fn page_report_smc_temperatures(&self, first: usize) -> Value {
        let readings: Vec<_> = self
            .smc_temperature_cells(first)
            .map(|(key, reading, celsius)| {
                json!({"label": key, "reading": reading, "celsius": celsius})
            })
            .collect();
        json!({"readings": readings})
    }

    /// The ranking card of the measure at `index` among the rankings' metrics: the Apps it
    /// lists in its order, or the notice that stands for them, and what it says of readings it
    /// could not take whole.
    fn page_report_ranking(&self, index: usize) -> Value {
        let metric = crate::live_rankings::RANKED_METRICS[index];
        let measure = rankings_view::metric_name(metric);
        let rankings = match self.ranking_reading() {
            Ok((rankings, _)) => rankings,
            Err(error) => {
                return json!({
                    "measure": measure, "notice": error, "coverage": null, "entries": [],
                });
            }
        };

        let ranking = &rankings.metrics[index];
        let notice = ranking
            .entries
            .is_empty()
            .then(|| rankings_view::ranking_empty_text(ranking, rankings.app_count));
        let entries: Vec<Value> = ranking
            .entries
            .iter()
            .take(crate::live_rankings::RANKS_MAX)
            .map(|entry| {
                json!({
                    "app": rankings_view::ranking_name(&entry.app.name),
                    "key": app_key_word(&entry.app.key),
                    "reading": rankings_view::entry_reading(metric, entry),
                    "coverage": crate::live_rankings::coverage_text(&entry.evidence),
                })
            })
            .collect();
        json!({
            "measure": measure,
            "notice": notice,
            "coverage": rankings_view::ranking_coverage(ranking),
            "entries": entries,
        })
    }

    fn page_report_app_histories(&self, slots: &[usize]) -> Value {
        let charts: Vec<Value> = slots
            .iter()
            .take(ROW_CHARTS_MAX)
            .map(|slot| {
                let (id, title) = crate::live_app_charts::overview_app_history_slot(*slot);
                self.page_report_chart_or(
                    self.overview_app_histories_panel(id),
                    &AbsentChart { id, title },
                    crate::live_app_charts::HISTORY_UNAVAILABLE,
                )
            })
            .collect();

        json!({"charts": charts})
    }

    fn page_report_analysis(&self, panel: Option<&Rc<Panel>>) -> Value {
        let readings = self.overview_utilization();
        let absent = crate::live_views::utilization::ABSENT;
        let utilization: Vec<Value> = readings
            .utilizations
            .iter()
            .map(|share| json!({"name": share.name, "reading": share.reading(absent)}))
            .collect();

        json!({
            "utilization": utilization,
            "memory_pressure": readings.pressure,
            "thermal_state": readings.thermal,
            "charts": self.page_report_charts(panel.into_iter()),
        })
    }

    fn page_report_memory_attribution(&self, panel: Option<&Rc<Panel>>) -> Value {
        let absent = AbsentChart {
            id: crate::live_app_charts::RESIDENT_PANEL_ID,
            title: crate::live_app_charts::RESIDENT_TITLE,
        };
        let notice = crate::live_app_charts::RESIDENT_UNAVAILABLE;

        json!({
            "charts": [self.page_report_chart_or(panel, &absent, notice)],
        })
    }

    fn page_report_app_attribution(&self, metric: Metric, panel: Option<&Rc<Panel>>) -> Value {
        let absent = AbsentChart {
            id: metric.panel_id(),
            title: metric.title(),
        };
        let notice = crate::live_app_charts::ATTRIBUTION_UNAVAILABLE;

        json!({
            "charts": [self.page_report_chart_or(panel, &absent, notice)],
        })
    }

    fn page_report_cpu_top(&self, panel: Option<&Rc<Panel>>) -> Value {
        let notice = match panel {
            Some(_) => None,
            None => Some(crate::live_views::cpu_top_view::HISTORY_UNAVAILABLE),
        };

        json!({
            "charts": self.page_report_charts(panel.into_iter()),
            "notice": notice,
            "cores": self.page_report_cores(),
            "history": self.page_report_history(),
        })
    }

    /// The bars of the logical CPUs at the shown second: each core level's name with how many
    /// CPUs it holds, then each CPU's busy share, or the notice that stands for them.
    fn page_report_cores(&self) -> Value {
        let Some(activity) = self.cpu_activity_drawn() else {
            let notice = crate::live_cpu::ACTIVITY_UNAVAILABLE;
            return json!({"notice": notice, "groups": [], "cpus": []});
        };

        let levels = self.performance_levels();
        let groups: Vec<Value> = crate::live_cpu::core_groups(activity.cpus.len(), levels.as_ref())
            .iter()
            .map(|group| json!({"title": group.title, "cpus": group.cpus}))
            .collect();
        let cpus: Vec<Value> = activity
            .cpus
            .iter()
            .take(crate::live_cpu::CPUS_MAX)
            .map(|cpu| json!({"cpu": cpu.cpu, "busy_percent": cpu.busy_percent}))
            .collect();
        json!({"notice": null, "groups": groups, "cpus": cpus})
    }

    /// The heatmap of the logical CPUs over time: how many CPUs and observations it draws and
    /// what it reads where it is inspected, or the notice that stands for it.
    fn page_report_history(&self) -> Value {
        let Some(history) = self.cpu_history_drawn() else {
            let notice = crate::live_cpu_history::view::HISTORY_UNAVAILABLE;
            return json!({"notice": notice, "cpus": 0, "observations": 0, "reading": null});
        };

        json!({
            "notice": null,
            "cpus": history.cpus().len(),
            "observations": history.observation_count(),
            "reading": self.cpu_history_value(history),
        })
    }

    /// The App picker: the App it names, the line beside it, whether its choices are open and
    /// whether Find process shows beside it.
    fn page_report_app_selector(&self) -> Value {
        json!({
            "label": self.app_selector_label(),
            "context": self.app_selector_context(),
            "open": self.picker == Some(Picker::App),
            "find_process": self.find_process_shown(),
        })
    }

    /// The open App picker's search, the line beside it and each heading of its table.
    fn page_report_app_columns(&self) -> Value {
        let headings = AppColumn::ALL.map(|column| self.app_list_heading(column));

        json!({
            "search": self.app_list.search_text,
            "count": self.app_list_count_line(),
            "headings": headings,
        })
    }

    /// The open App picker's row of the App at `index`: its key and name, whether the page shows
    /// it, whether Return opens it and each column's reading, or the notice that stands for a
    /// row with no App to show.
    fn page_report_app(&self, index: usize) -> Value {
        let row = match self.app_row_text(index) {
            Ok(row) => row,
            Err(notice) => return json!({"notice": notice}),
        };

        let headings = AppColumn::ALL.map(AppColumn::heading);
        let readings: Vec<Value> = headings
            .into_iter()
            .zip(&row.texts)
            .skip(1)
            .map(|(label, reading)| json!({"label": label, "reading": reading}))
            .collect();
        json!({
            "notice": null,
            "app": app_key_word(&row.key),
            "name": row.texts[0],
            "selected": row.selected,
            "highlighted": row.highlighted,
            "readings": readings,
        })
    }

    /// The Process group picker: the group it names, the line beside it, whether its choices
    /// are open and the choices it lists while they are.
    fn page_report_process_group_bar(&self) -> Value {
        let open = self.picker == Some(Picker::ProcessGroup);
        let mut choices: Vec<&str> = Vec::new();
        if open {
            let groups = self.reading_executables().iter();
            choices.push(ALL_PROCESS_GROUPS);
            choices.extend(
                groups
                    .take(PROCESS_GROUP_CHOICES_MAX)
                    .map(|group| group.name.as_str()),
            );
        }

        json!({
            "selected": self.process_group_selected(),
            "state": self.process_group_state(),
            "open": open,
            "choices": choices,
        })
    }

    /// The process group table's row of the group at `index`: its name, how many processes it
    /// stands for, whether the histories show it and each column's reading, or the notice that
    /// stands for a group the shown second does not hold.
    fn page_report_executable(&self, index: usize) -> Value {
        let Some(group) = self.reading_executables().get(index) else {
            return json!({"notice": crate::live_executables::ROW_UNAVAILABLE});
        };

        let readings: Vec<Value> = crate::live_executables::COLUMNS
            .into_iter()
            .zip(group.metrics())
            .map(|(label, reading)| json!({"label": label, "reading": reading}))
            .collect();
        json!({
            "notice": null,
            "group": group.key,
            "name": group.name,
            "instances": group.instances,
            "selected": self.executable_row_selected(group),
            "readings": readings,
        })
    }

    /// The Computer page's card: the Mac it describes and each specification.
    fn page_report_inventory(&self) -> Value {
        let card = crate::live_views::computer_view::model_card_text(self);
        let readings: Vec<Value> = card
            .specifications
            .iter()
            .map(|(label, reading)| json!({"label": label, "reading": reading}))
            .collect();

        json!({"title": card.title, "note": card.generation, "readings": readings})
    }

    /// The figure of the Mac: macOS's thermal state above it, what it writes beside each
    /// component, and what kept a reading from it.
    fn page_report_hardware(&self) -> Value {
        let (readings, failures) = self.live_hardware_readings();
        let callouts: Vec<Value> = CALLOUTS
            .into_iter()
            .map(|callout| {
                let (reading, note) = crate::hardware::label_values(callout, &readings);
                json!({"title": callout.title(), "reading": reading, "note": note})
            })
            .collect();
        let failures: Vec<String> = failures.into_iter().flatten().collect();

        json!({
            "thermal_state": readings.thermal,
            "callouts": callouts,
            "failures": failures,
            "animation_failure": self.hardware_state.animation_failure(),
        })
    }
}

impl LiveDashboard {
    /// Every point the chart named `id` draws across the range: the seconds each stands for and
    /// each line's reading there, in the order of `lines`. A point of a chart the files did not
    /// draw answers no seconds.
    pub(crate) fn chart_report(&self, id: &str) -> Result<Value, String> {
        let panel = chart_shown(self, id)?;

        let lines = || panel.lines.iter().take(LINES_MAX);
        let count = lines().map(|line| line.values.len()).max().unwrap_or(0);
        let points: Vec<Value> = (0..count.min(POINTS_MAX))
            .map(|index| self.chart_report_point(panel, index))
            .collect();
        let names: Vec<&str> = lines().map(|line| line.name.as_str()).collect();
        Ok(json!({
            "id": panel.id,
            "title": panel.title,
            "kind": panel.kind,
            "unit": panel.unit,
            "lines": names,
            "points": points,
        }))
    }

    fn chart_report_point(&self, panel: &Panel, index: usize) -> Value {
        let seconds = if panel.kind == "timeline" {
            chart_report_cell_seconds(panel, index)
        } else if self.files_drew(panel) {
            self.files_point_span(index)
        } else {
            None
        };
        let readings: Vec<String> = (0..panel.lines.len().min(LINES_MAX))
            .map(|line| self.chart_sample_reading(panel, line, Some(index)))
            .collect();

        json!({
            "first_second": seconds.as_ref().map(|seconds| seconds.start),
            "last_second": seconds.as_ref().map(|seconds| seconds.end - 1),
            "readings": readings,
        })
    }
}

/// The chart named `id` among those a row of the page draws, which leaves out a chart the page
/// holds inside a folded section, and every chart while the window draws none of the rows.
pub(super) fn chart_shown<'panels>(
    dashboard: &'panels LiveDashboard,
    id: &str,
) -> Result<&'panels Rc<Panel>, String> {
    if let Some(refusal) = rows_covered(dashboard) {
        return Err(refusal.into());
    }
    if dashboard.panels.len() > PANELS_MAX {
        return Err(format!("the page holds more than {PANELS_MAX} charts"));
    }
    let mut rows = dashboard.rows.iter().take(ROWS_MAX);
    if !rows.any(|row| row.owns_plot(id)) {
        return Err(format!("the page shows no chart {id}"));
    }

    let mut panels = dashboard.panels.iter();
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

/// The name of the kind of `row`, which says what its answer holds.
fn page_report_row_kind(row: &Row) -> &'static str {
    match row {
        Row::Board => "board",
        Row::Summary => "summary",
        Row::OverviewStatus => "overview-status",
        Row::Temperature { .. } => "temperature",
        Row::BatteryState(_) => "battery-state",
        Row::GpuDriverDetails(_) => "gpu-driver-details",
        Row::OverviewRankings(_) => "overview-rankings",
        Row::OverviewAppHistories(_) => "overview-app-histories",
        Row::OverviewAnalysis(_) => "overview-analysis",
        Row::MemoryAttribution(_) => "memory-attribution",
        Row::MemoryQuantities => "memory-quantities",
        Row::AppAttribution(_, _) => "app-attribution",
        Row::AppSelector => "app-selector",
        Row::ProcessGroupBar => "process-group-bar",
        Row::ProcessGroupingAbout => "process-grouping-about",
        Row::AppColumns => "app-columns",
        Row::ExecutableColumns => "executable-columns",
        Row::CPUTop(_) => "cpu-top",
        Row::CPUActivity => "cpu-activity",
        Row::CPUHistory => "cpu-history",
        Row::SystemContext(_) => "system-context",
        Row::Charts { .. } => "charts",
        Row::ContextCharts { .. } => "context-charts",
        Row::EnergyCooling { .. } => "energy-cooling",
        Row::SMCTemperatureSummary => "smc-temperature-summary",
        Row::SMCTemperatures(_) => "smc-temperatures",
        Row::Heading(_) => "heading",
        Row::Disclosure(_) => "disclosure",
        Row::Hardware => "hardware",
        Row::App(_) => "app",
        Row::Executable(_) => "executable",
        Row::Inventory => "inventory",
        Row::Spacer(_) => "spacer",
    }
}

/// Each labelled reading of a card, in the card's order.
fn page_report_quantities(quantities: Vec<Quantity>) -> Vec<Value> {
    quantities
        .into_iter()
        .map(|(_, label, reading)| json!({"label": label, "reading": reading}))
        .collect()
}

/// What the window draws of its recording over the page: the notice, and whether the Retry
/// recording control stands beside it. Null while the recording has nothing to say of itself.
fn page_report_recording(cx: &App) -> Value {
    match crate::live_launch::collector_status(cx) {
        Some((notice, retry)) => json!({"notice": notice, "retry": retry}),
        None => Value::Null,
    }
}

/// Why the window draws none of the page's rows, in the words that refuse an action on them, or
/// none where it draws them. Settings stands in the page's place while it is open, and the
/// process search does while Settings is closed.
pub(super) fn rows_covered(dashboard: &LiveDashboard) -> Option<&'static str> {
    if dashboard.settings.open {
        Some("the window shows Settings in the page's place; leave it with navigate")
    } else if dashboard.inspecting_processes() {
        Some("the window shows the process search in the page's place; leave it with process apps")
    } else {
        None
    }
}

/// The rankings' metrics whose cards `row` shows, each by its index among them, none for a row
/// with no ranking card.
pub(super) fn row_ranking_indexes(row: &Row) -> Vec<usize> {
    match row {
        Row::OverviewRankings(slots) => slots
            .iter()
            .take(rankings_view::OVERVIEW_SLOT_COUNT)
            .map(|slot| rankings_view::OVERVIEW_SLOTS[*slot])
            .collect(),
        Row::MemoryAttribution(_) => vec![rankings_view::RESIDENT_RANKING_INDEX],
        Row::AppAttribution(metric, _) => vec![metric.ranking_index()],
        _ => Vec::new(),
    }
}

/// An App's key as one word, its kind before the hexadecimal text of its bytes.
pub(crate) fn app_key_word(key: &crate::live_request::AppKey) -> String {
    format!("{}:{}", key.kind, key.bytes_hex)
}
