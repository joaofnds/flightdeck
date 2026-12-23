use std::cmp::Ordering;

use gpui::{AnyElement, Context, Focusable, IntoElement, SharedString, div, prelude::*, px, rgb};
use num_traits::ToPrimitive;
use recording_files::read::Evidence;
use serde_json::Value;

use crate::charts::{BLUE, GREEN, MUTED, ORANGE, YELLOW};
use crate::live_dashboard::{LiveDashboard, Picker, toggle};
use crate::live_executables::Executable;
use crate::live_request::{AppKey, PAGE_APPS_MAX};
use crate::live_views::chrome::select;
use crate::live_views::{summary, text};

const SELECTED_APP_INDEX: usize = PAGE_APPS_MAX;
/// The most Apps the App picker lists, the first in its order of those its search names, so the
/// list stays short enough to read at a glance.
pub const APP_CHOICES_MAX: usize = 10;
const JSON_BYTES_MAX: usize = 32 * 1024;
/// The width of each of `AppColumn::ALL`, in points: the App's name as wide as the process
/// group table's, then the rest, each wide enough for its heading and the arrow that shows the
/// Apps are sorted by it.
const APP_TABLE_WIDTHS: [f32; AppColumn::ALL.len()] = [
    crate::live_panel_table::NAME_WIDTH,
    92.0,
    80.0,
    92.0,
    98.0,
    80.0,
    86.0,
    92.0,
];
/// The Disk I/O column's position among an App's reading columns, those after its name and
/// its member count, as `reading_selector` counts them.
const DISK_READING_INDEX: usize = 5;
const _: () = {
    assert!(JSON_BYTES_MAX > 2 * 4095);
    assert!(matches!(
        AppColumn::ALL[DISK_READING_INDEX + 2],
        AppColumn::Disk
    ));
};

/// What the control under the process group table is called.
pub(crate) const PROCESS_GROUPING_LABEL: &str = "About process grouping and snapshot coverage";

impl LiveDashboard {
    pub fn app_selector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.app_selector_controls(cx))
    }

    fn app_selector_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self.app_selector_label();
        let context = self.app_selector_context();
        let selector = format!("app-context:{context}");

        div()
            .flex()
            .items_center()
            .h(px(44.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .w(px(340.0))
                    .flex_shrink_0()
                    .text_size(px(13.0))
                    .child("App")
                    .child(
                        select(&label, 300.0)
                            .debug_selector(|| "app-select".to_owned())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.app_picker_press(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .ml(px(12.0))
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(rgb(MUTED))
                    .debug_selector(move || selector.clone())
                    .child(context),
            )
            .child(self.find_process_button(cx))
    }

    /// Opens the App picker, or closes it where it was open, as a press on it does.
    pub(crate) fn app_picker_press(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.picker = toggle(self.picker, Picker::App);
        self.app_list.shown = None;
        // A person opens the picker to find an App, so its search starts empty, over the first
        // ten, and takes their keystrokes at once.
        if self.picker == Some(Picker::App) {
            let Some(search) = &self.app_list.search else {
                unreachable!("create_dashboard_with sets the App search");
            };
            search.update(cx, |search, cx| search.clear(window, cx));
            window.focus(&search.focus_handle(cx), cx);
        }
        self.rebuild();
        cx.notify();
    }

    /// What the App picker names: the App the page shows, or why it shows none.
    pub(crate) fn app_selector_label(&self) -> String {
        match self.current_app() {
            Some(app) => app_name(app),
            None => {
                if self.request.app.is_some() {
                    "Selected App is not on this page".into()
                } else {
                    "Select an App".into()
                }
            }
        }
    }

    /// The prototype's line beside the App picker: how many process groups the selected
    /// second shows, and that second.
    pub(crate) fn app_selector_context(&self) -> String {
        let Some(second) = self.shown_second() else {
            return "Waiting for readings".into();
        };

        let groups = self.reading_executables().len();
        if groups == 0 {
            return "App history retained; process groups not captured at this instant.".into();
        }
        let noun = if groups == 1 {
            "process group"
        } else {
            "process groups"
        };
        format!(
            "{groups} {noun} at {}",
            crate::live_presentation::clock(second, true)
        )
    }

    /// The prototype's control under the process group table, whose note says how processes
    /// group and how much of the App this second's readings cover.
    pub fn process_grouping_about(&self) -> impl IntoElement {
        let help = self.process_grouping_help();
        let label = PROCESS_GROUPING_LABEL;

        div()
            .id("process-grouping-about")
            .debug_selector(|| label.into())
            .role(gpui::Role::Button)
            .aria_label(label)
            .focusable()
            .tab_stop(true)
            .flex()
            .items_center()
            .h(px(44.0))
            .px(px(8.0))
            .text_size(px(11.0))
            .text_color(rgb(MUTED))
            .cursor_pointer()
            .child(label)
            .tooltip(move |_, cx| {
                cx.new(|cx| crate::live_chart_view::ChartHelp::new(help.clone(), cx))
                    .into()
            })
    }

    pub(crate) fn process_grouping_help(&self) -> String {
        let mut parts = Vec::with_capacity(3);
        parts.push(
            "Process groups gather the selected App's processes by executable name, so a row \
            may stand for several processes and is not a PID. * marks a subtotal when \
            readings are incomplete."
                .to_owned(),
        );
        if let (Some(app), Some(groups)) = (self.current_app(), self.files_executables()) {
            parts.push(process_grouping_help_files(app, groups));
        }
        if let Some(page) = self.apps_page_list() {
            if page["ungrouped_members"]
                .as_u64()
                .is_some_and(|count| count > 0)
            {
                parts.push(format!(
                    "{} processes have unavailable App identity.",
                    text(&page["ungrouped_members"])
                ));
            }
        }
        parts.join(" ")
    }

    /// Where the open picker's Apps stand among the shown second's, in the order the picker
    /// lists them, leaving out an App the second does not hold, as when the rows were last
    /// listed for a second a hover showed.
    pub fn app_choice_indices(&self) -> Vec<usize> {
        let Some(shown) = &self.app_list.shown else {
            return Vec::new();
        };
        let Some(candidates) = self.app_candidates() else {
            return Vec::new();
        };

        shown
            .keys
            .iter()
            .filter_map(|key| app_candidates_index(&candidates, key))
            .collect()
    }

    /// The Apps the picker searches, each with the index `app_at` reads it at: the shown
    /// second's Apps, then the open App where they leave it out. None before the second's Apps
    /// arrive.
    fn app_candidates(&self) -> Option<Vec<(usize, &Value)>> {
        let apps = self.apps_page_list()?["apps"].as_array()?;

        let mut candidates: Vec<(usize, &Value)> = Vec::with_capacity(PAGE_APPS_MAX + 1);
        candidates.extend(apps.iter().take(PAGE_APPS_MAX).enumerate());
        if let Some(app) = self.current_app() {
            if !candidates
                .iter()
                .any(|(_, choice)| choice["key"] == app["key"])
            {
                candidates.push((SELECTED_APP_INDEX, app));
            }
        }
        assert!(candidates.len() <= PAGE_APPS_MAX + 1);
        Some(candidates)
    }

    /// The Apps the open picker lists over the shown second, or None while the picker is closed
    /// and before the second's Apps arrive, when the list stays as it was.
    pub(crate) fn app_list_next(&self) -> Option<AppChoices> {
        if self.picker != Some(Picker::App) {
            return None;
        }
        let candidates = self.app_candidates()?;

        let apps: Vec<&Value> = candidates.iter().map(|&(_, app)| app).collect();
        let positions = app_order(&apps, self.app_list.order, &self.app_list.search_text);
        let matches = AppMatches {
            search: &self.app_list.search_text,
            order: self.app_list.order,
            app_count: apps.len(),
            keys: positions
                .into_iter()
                .map(|position| &apps[position]["key"])
                .collect(),
        };
        Some(AppChoices::listed(self.app_list.shown.as_ref(), &matches))
    }

    /// Opens the App the picker highlights, as a click on its row would.
    fn app_list_open_highlighted(&mut self) {
        let Some(key) = self
            .app_list
            .shown
            .as_ref()
            .and_then(AppChoices::highlighted_key)
        else {
            return;
        };
        let Some(app) = self
            .app_candidates()
            .and_then(|candidates| app_candidates_index(&candidates, key))
            .and_then(|index| self.app_at(index))
        else {
            return;
        };
        // The App's row shows why its key cannot be read, so Return leaves the picker open on
        // it, as a click on that row does nothing either.
        let Ok(key) = app_key(app) else {
            return;
        };

        self.app_open(key);
    }

    /// Shows the App with `key` and closes the picker, as a press on the App's row does.
    pub(crate) fn app_open(&mut self, key: AppKey) {
        self.request.app = Some(key);
        self.request.executable = None;
        self.picker = None;
        self.expanded = None;
        self.submit();
        self.rebuild();
    }

    /// Moves the open picker's highlight with Down and Up and closes the picker with Escape,
    /// wherever the page's focus is, and says whether it took the key. Return reaches only the
    /// search field, which `app_search_changed` hears of. A key held with a modifier other than
    /// the one macOS sets on the arrows is left to the rest of the page.
    pub(crate) fn app_list_keyboard(&mut self, event: &gpui::KeyDownEvent) -> bool {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift {
            return false;
        }

        match event.keystroke.key.as_str() {
            "down" => {
                if let Some(shown) = &mut self.app_list.shown {
                    shown.highlight_next();
                }
            }
            "up" => {
                if let Some(shown) = &mut self.app_list.shown {
                    shown.highlight_previous();
                }
            }
            "escape" => {
                self.picker = None;
                self.rebuild();
            }
            _ => return false,
        }
        true
    }

    /// What the picker's row of the App at `index` draws, or the notice that stands for a row
    /// whose App the shown second does not hold or whose key cannot be read.
    pub(crate) fn app_row_text(&self, index: usize) -> Result<AppRow<'_>, String> {
        let Some(app) = self.app_at(index) else {
            return Err("App row unavailable".into());
        };
        let key = app_key(app)?;

        let highlighted = self
            .app_list
            .shown
            .as_ref()
            .and_then(AppChoices::highlighted_key)
            == Some(&app["key"]);
        Ok(AppRow {
            app,
            selected: self.request.app.as_ref() == Some(&key),
            key,
            highlighted,
            texts: AppColumn::ALL.map(|column| column.cell(app)),
        })
    }

    /// The picker's row of the App at `index`, which closes the table's panel when `last`.
    pub fn app_row(&self, index: usize, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let AppRow {
            app,
            key,
            selected,
            highlighted,
            texts,
        } = match self.app_row_text(index) {
            Ok(row) => row,
            Err(notice) => return unavailable(&notice),
        };
        let disk_selector = format!(
            "app-disk:{}:{}:{}",
            key.kind,
            key.bytes_hex,
            texts[DISK_READING_INDEX + 2]
        );

        let row = crate::live_panel_table::row(
            format!("app-choice-{index}"),
            last,
            &self.app_list.scroll,
        );
        let counts = AppColumn::ALL
            .into_iter()
            .map(|column| (column.heading(), column.evidence(app)));
        row_coverage(row, counts)
            .accessibility_id(format!("flightdeck.app.{}.{}", key.kind, key.bytes_hex))
            .role(gpui::Role::Button)
            .aria_label(format!(
                "{}; {} members; CPU {}",
                text(&app["display_name"]),
                texts[1],
                texts[2]
            ))
            .aria_selected(selected)
            .when(highlighted, |row| {
                // The tint lies over the panel's fill, and the edge, at 5.7:1 against the panel,
                // marks the row where the tint alone would not.
                row.relative().child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(crate::charts::alpha(BLUE, 0.15))
                        .border_l(px(3.0))
                        .border_color(rgb(BLUE))
                        .debug_selector(|| "app-highlight".into()),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.app_open(key.clone());
                cx.notify();
            }))
            .child(crate::live_panel_table::cells(
                texts,
                &APP_TABLE_WIDTHS,
                reading_selector(DISK_READING_INDEX, &disk_selector),
                crate::live_panel_table::NameCell::Button { pressed: selected },
            ))
            .into_any_element()
    }

    /// The App the page shows, as the files list it at the shown second.
    pub(crate) fn current_app(&self) -> Option<&Value> {
        let list = self.files_app_list()?;
        let requested = self.displayed_app()?;
        let apps = list["apps"].as_array()?;
        apps.iter().find(|app| app_is(app, requested))
    }

    /// The App picker's search field over its headings, each heading a button that sorts the
    /// Apps by its column, the heading of the column they are sorted by carrying an arrow. The
    /// headings close the table's panel when `last`.
    pub fn app_list_columns(&self, last: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = crate::live_panel_table::cells_row(&APP_TABLE_WIDTHS);
        for (index, (column, width)) in AppColumn::ALL.into_iter().zip(APP_TABLE_WIDTHS).enumerate()
        {
            let selector = format!("app-column:apps:{}", column.heading());
            let cell = crate::live_panel_table::column(index, width)
                .debug_selector(move || selector.clone());
            row = row.child(self.app_list_columns_button(cell, column, cx));
        }

        let count_line = self.app_list_count_line();
        let matched = self.app_list.shown.as_ref().is_none_or(AppChoices::matched);

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .h(px(44.0))
                    .text_size(px(11.0))
                    .children(self.app_list.search.clone())
                    .children(count_line.map(|line| {
                        let selector = format!("app-search-count:{line}");
                        div()
                            .min_w_0()
                            .truncate()
                            .debug_selector(move || selector.clone())
                            .text_color(rgb(MUTED))
                            .child(line)
                    })),
            )
            .when(matched, |list| {
                list.child(
                    crate::live_panel_table::header(
                        "app-columns-apps",
                        last,
                        &self.app_list.scroll,
                    )
                    .child(row),
                )
            })
    }

    /// Opens the highlighted App on Return, and otherwise lists only the Apps the search field's
    /// new text names, once the text has changed, since the field also tells of a moved cursor
    /// or selection.
    pub(crate) fn app_search_changed(
        &mut self,
        search: &gpui::Entity<crate::native_input::TextInput>,
        cx: &mut Context<Self>,
    ) {
        if search
            .update(cx, |search, _| search.submission.take())
            .is_some()
        {
            self.app_list_open_highlighted();
            cx.notify();
            return;
        }

        let text = &search.read(cx).text.content;
        if *text == self.app_list.search_text {
            return;
        }

        self.app_list.search_text.clone_from(text);
        self.rebuild();
        cx.notify();
    }

    fn app_list_columns_button(
        &self,
        cell: gpui::Div,
        column: AppColumn,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let heading = column.heading();
        let label = self.app_list_heading(column);

        cell.id(SharedString::from(format!("app-heading-{heading}")))
            .role(gpui::Role::Button)
            .aria_label(format!("Sort the Apps by {heading}"))
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.app_list_sort(column, cx)))
            .child(label)
    }

    /// What the heading of `column` reads: its name, with an arrow where the Apps are sorted by
    /// it, down for the most first.
    pub(crate) fn app_list_heading(&self, column: AppColumn) -> String {
        let heading = column.heading();
        if self.app_list.order.column != column {
            heading.to_owned()
        } else if self.app_list.order.descending {
            format!("{heading} \u{2193}")
        } else {
            format!("{heading} \u{2191}")
        }
    }

    /// The line beside the search field, how many Apps match and how many the picker lists, or
    /// none before the shown second's Apps arrive.
    pub(crate) fn app_list_count_line(&self) -> Option<String> {
        self.app_list.shown.as_ref().map(AppChoices::count_line)
    }

    /// Sorts the picker's Apps as a press on the heading of `column` does.
    pub(crate) fn app_list_sort(&mut self, column: AppColumn, cx: &mut Context<Self>) {
        self.app_list.order = self.app_list.order.clicked(column);
        self.rebuild();
        cx.notify();
    }

    fn app_at(&self, index: usize) -> Option<&Value> {
        if index == SELECTED_APP_INDEX {
            return self.current_app();
        }
        self.apps_page_list()?["apps"].get(index)
    }
}

const PROCESSES_REFUSED: &str = "macOS does not let Flightdeck read this App's processes one by \
    one, only the totals of their group, so the App has CPU, disk, power and wakeups but no \
    memory, threads or page-ins.";
const PROCESSES_LOST: &str = "The recording lost its count of this App's processes at this \
    second, since the readings that hold it are damaged.";

/// How much of `app`, as the files read it at their newest second, the files' table of its
/// process groups `groups` covers: the processes the files hold of it and those the groups count.
/// The files record no live members apart from the others and no completeness of membership, so
/// the note claims neither. Where macOS refused every process of the App, it says what that
/// leaves the App without, and where the recording lost their count, it says so.
fn process_grouping_help_files(app: &Value, groups: &[Executable]) -> String {
    let Some(members) = app["members"].as_u64() else {
        let reason = if members_refused(app) {
            PROCESSES_REFUSED
        } else {
            PROCESSES_LOST
        };
        return reason.into();
    };
    let instances = groups.iter().filter_map(|group| group.instances);
    let covered = instances.fold(0_u64, |covered, count| covered.strict_add(u64::from(count)));
    let noun = if members == 1 { "process" } else { "processes" };
    format!(
        "At this second the recording holds {members} {noun} of the App, of which the table \
        covers {covered}."
    )
}

/// How many processes the files hold of `app`, or that macOS refused each of them.
fn members_text(app: &Value) -> String {
    if members_refused(app) {
        return crate::live_executables::REFUSED.into();
    }
    text(&app["members"])
}

fn members_refused(app: &Value) -> bool {
    app["members_refused"] == true
}

/// An App's name as the prototype shows it, without the bundle's `.app` extension.
pub(crate) fn app_name(app: &Value) -> String {
    let name = text(&app["display_name"]);
    match name.strip_suffix(".app") {
        Some(stem) => stem.to_owned(),
        None => name,
    }
}

/// Whether `app`, a row of an App list, is the App of key `key`.
fn app_is(app: &Value, key: &AppKey) -> bool {
    app["key"]["kind"].as_str() == Some(key.kind.as_str())
        && app["key"]["bytes_hex"].as_str() == Some(key.bytes_hex.as_str())
}

/// The prototype's readings of the selected App at the selected second, without its Network
/// and GPU time, which Flightdeck records for no App.
pub(crate) fn app_cards(app: Option<&Value>) -> Vec<summary::Card> {
    let reading = |read: fn(&Value) -> String| app.map_or_else(|| "Unavailable".into(), read);
    let card = |label: &str, reading, measure: &str, note: &str, color| {
        let mut note = note.to_owned();
        if let Some(app) = app {
            summary::card_evidence(&app[measure]["evidence"], &mut note);
        }
        summary::Card {
            label: label.into(),
            reading,
            note,
            color,
            source: summary::Source::Built,
        }
    };
    vec![
        card(
            "CPU",
            reading(|app| value_quantity(&app["cpu_percent_one_core"], "%")),
            "cpu_ns",
            "100% = one core",
            BLUE,
        ),
        card(
            "Resident memory",
            reading(|app| AppColumn::Resident.cell(app)),
            "resident_bytes",
            "Resident; includes shared pages",
            GREEN,
        ),
        card(
            "Disk I/O",
            reading(|app| AppColumn::Disk.cell(app)),
            "disk_io_bytes",
            "Selected app",
            YELLOW,
        ),
        card(
            "Process power",
            reading(|app| value_quantity(&app["energy_watts"], "W")),
            "energy_nj",
            "Selected app",
            ORANGE,
        ),
    ]
}

/// The selector of a reading's cell: its own text, the count's prefixed so a PID reads apart
/// from a reading, or `disk` for the Disk I/O column, so a test can find that column's reading
/// in any row.
pub fn reading_selector(disk_index: usize, disk: &str) -> impl Fn(usize, &str) -> String {
    move |index, text| {
        if index == 1 {
            return format!("count:{text}");
        }
        if index == disk_index + 2 {
            return disk.to_owned();
        }
        text.to_owned()
    }
}

#[cfg(test)]
#[path = "live_app_order_tests.rs"]
mod order_tests;

pub fn memory(value: Option<u64>) -> String {
    let Some(value) = value else {
        return "Unavailable".into();
    };

    match value
        .to_f64()
        .and_then(|value| (value / 1_073_741_824.0).to_f32())
    {
        Some(value) => crate::live_projection::quantity_text(value, "GiB"),
        None => "Unavailable".into(),
    }
}

fn app_key(app: &Value) -> Result<AppKey, String> {
    crate::live_request::app_key_from_json(app)
}

/// The App picker and the selected App's cards show the same reading at a held second.
fn value_quantity(value: &Value, unit: &str) -> String {
    if value.is_null() {
        return "Unavailable".into();
    }
    match value.as_f64() {
        Some(value) => event_rate(Some(value), unit),
        None => "Invalid reading".into(),
    }
}

pub fn event_rate(value: Option<f64>, unit: &str) -> String {
    let Some(value) = value.and_then(|value| value.to_f32()) else {
        return "Unavailable".into();
    };
    // Keep quiet processes distinct from zero without writing across the next cell.
    if value > 0.0 && value < 0.001 {
        let (scale, small_unit) = match unit {
            "%" => return "<0.001%".into(),
            "W" if value < 0.000_001 => (1e9, "nW"),
            "J" if value < 0.000_001 => (1e9, "nJ"),
            "W" => (1e6, "µW"),
            "J" => (1e6, "µJ"),
            _ => (1.0, unit),
        };
        return crate::live_projection::quantity_text(value * scale, small_unit);
    }
    crate::live_projection::quantity_text(value, unit)
}

pub fn disk_rate(value: Option<f64>) -> String {
    let Some(value) = value else {
        return "Unavailable".into();
    };

    if !value.is_finite() {
        return "Unavailable".into();
    }

    if value < 0.0 {
        return "Invalid reading".into();
    }

    match (value / 1_000_000.0).to_f32() {
        Some(value) => crate::live_projection::quantity_text(value, "MB/s"),
        None => "Unavailable".into(),
    }
}

fn value_disk_rate(value: &Value) -> String {
    if value.is_null() {
        return "Unavailable".into();
    }

    match value.as_f64() {
        Some(value) => disk_rate(Some(value)),
        None => "Invalid reading".into(),
    }
}

/// Show the counts behind the short cell labels on demand, in column order.
pub(crate) fn row_coverage(
    row: gpui::Stateful<gpui::Div>,
    counts: impl Iterator<Item = (&'static str, Evidence)>,
) -> gpui::Stateful<gpui::Div> {
    let mut details = Vec::new();
    let mut partial = false;
    for (heading, evidence) in counts {
        if evidence.incomplete() {
            partial |= evidence.measured > 0;
            let text = crate::live_rankings::coverage_text(&evidence);
            details.push(format!("{heading} · {text}"));
        }
    }
    if details.is_empty() {
        return row;
    }
    if partial {
        details.insert(0, "* subtotal".to_owned());
    }
    let help = details.join("\n");
    row.aria_description(help.clone()).tooltip(move |_, cx| {
        cx.new(|cx| crate::live_chart_view::ChartHelp::new(help.clone(), cx))
            .into()
    })
}

/// Mark only measured subtotals. A cell with no value names the loss instead.
pub(crate) fn covered_cell(reading: String, evidence: &Evidence) -> String {
    if !evidence.incomplete() {
        return reading;
    }
    if evidence.measured > 0 {
        return format!("{reading} *");
    }
    if evidence.refused > 0 {
        return "Refused".into();
    }
    if evidence.missing > 0 {
        return "Missing".into();
    }
    "Dropped".into()
}

/// Only incomplete measures carry a breakdown in the list.
fn app_evidence(measure: &Value) -> Evidence {
    let counts = &measure["evidence"];
    Evidence {
        measured: measure["measured_members"].as_u64().unwrap_or_default(),
        missing: counts["missing"].as_u64().unwrap_or_default(),
        refused: counts["refused"].as_u64().unwrap_or_default(),
        dropped: counts["dropped"].as_u64().unwrap_or_default(),
    }
}

fn measure_disk_rate(app: &Value) -> String {
    let measure = &app["disk_io_bytes"];
    match measure_value(measure) {
        Ok(Some(_)) => value_disk_rate(&app["disk_io_bps"]),
        Ok(None) => "Unavailable".into(),
        Err(error) => error,
    }
}

/// A column of the Apps list, by which the list can be sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppColumn {
    Name,
    Members,
    Cpu,
    Resident,
    Footprint,
    Power,
    Energy,
    Disk,
}

impl AppColumn {
    /// The App table's columns, in the order of their cells.
    pub(crate) const ALL: [Self; 8] = [
        Self::Name,
        Self::Members,
        Self::Cpu,
        Self::Resident,
        Self::Footprint,
        Self::Power,
        Self::Energy,
        Self::Disk,
    ];

    pub(crate) fn heading(self) -> &'static str {
        match self {
            Self::Name => "App",
            Self::Members => "Members",
            Self::Cpu => "CPU %",
            Self::Resident => "Resident",
            Self::Footprint => "Footprint",
            Self::Power => "Power",
            Self::Energy => "Energy",
            Self::Disk => "Disk I/O",
        }
    }

    /// The evidence behind each reading, shared by watts and joules.
    fn evidence(self, app: &Value) -> Evidence {
        let measure = match self {
            Self::Name | Self::Members => return Evidence::default(),
            Self::Cpu => "cpu_ns",
            Self::Resident => "resident_bytes",
            Self::Footprint => "footprint_bytes",
            Self::Power | Self::Energy => "energy_nj",
            Self::Disk => "disk_io_bytes",
        };
        app_evidence(&app[measure])
    }

    /// The text of `app`'s cell in the column.
    fn cell(self, app: &Value) -> String {
        let reading = match self {
            Self::Name => return app_name(app),
            Self::Members => return members_text(app),
            Self::Cpu => value_quantity(&app["cpu_percent_one_core"], "%"),
            Self::Resident => measure_memory(&app["resident_bytes"]),
            Self::Footprint => measure_memory(&app["footprint_bytes"]),
            Self::Power => value_quantity(&app["energy_watts"], "W"),
            Self::Energy => value_quantity(&app["energy_joules"], "J"),
            Self::Disk => measure_disk_rate(app),
        };
        covered_cell(reading, &self.evidence(app))
    }

    /// The reading of `app` its cell in the column shows, or None where the cell shows none.
    fn reading(self, app: &Value) -> Option<f64> {
        match self {
            Self::Name => None,
            Self::Members => app["members"].as_f64(),
            Self::Cpu => app["cpu_percent_one_core"].as_f64(),
            Self::Resident => app_order_measure(&app["resident_bytes"]),
            Self::Footprint => app_order_measure(&app["footprint_bytes"]),
            Self::Power => app["energy_watts"].as_f64(),
            Self::Energy => app["energy_joules"].as_f64(),
            Self::Disk => match app_order_measure(&app["disk_io_bytes"]) {
                Some(_) => app["disk_io_bps"].as_f64(),
                None => None,
            },
        }
    }
}

/// What the picker's row of one App draws.
pub(crate) struct AppRow<'app> {
    /// The App as the files list it at the shown second.
    pub(crate) app: &'app Value,
    pub(crate) key: AppKey,
    /// Whether the page shows this App.
    pub(crate) selected: bool,
    /// Whether Return opens this App.
    pub(crate) highlighted: bool,
    /// The text of each cell, in the order of `AppColumn::ALL`.
    pub(crate) texts: [String; 8],
}

/// The App picker's search field, which keeps only the Apps whose name contains its text.
pub const APP_SEARCH_FIELD: crate::native_input::Field = crate::native_input::Field {
    id: "app-search",
    accessibility_id: "flightdeck.app-search",
    label: "Search Apps by name",
    placeholder: "Part of an App's name",
    hint: "Search Apps",
    width: 240.0,
    height: 29.0,
    background: crate::native_input::FIELD_BACKGROUND,
};

/// The App picker's order and search, which its headings and search field set, and the Apps it
/// lists.
#[derive(Default)]
pub struct AppList {
    /// The order a click on a heading sets.
    pub order: AppOrder,
    /// The field a person types part of an App's name into, to list only the Apps it names.
    pub search: Option<gpui::Entity<crate::native_input::TextInput>>,
    /// The search the list was last built for, the field's text since its last change, which
    /// the list's rows are built from without access to the field.
    pub search_text: String,
    /// How far the list's heading and rows are scrolled sideways. The process groups' table
    /// keeps its own, since a narrower table sharing it would hold the wider one back.
    pub scroll: gpui::ScrollHandle,
    /// The Apps the open picker lists, or None until the shown second's Apps arrive after it
    /// opened.
    pub shown: Option<AppChoices>,
}

/// The Apps the open picker lists and the one Return opens. Each listed App keeps its row while
/// the search still names it, so the row under the pointer stays the App it showed, until the
/// picker opens again or a person changes its search or order.
pub struct AppChoices {
    /// The search and order the Apps were listed for, since a new one lists them afresh.
    search: String,
    order: AppOrder,
    /// How many Apps the picker searched, and how many of them the search names.
    app_count: usize,
    match_count: usize,
    keys: Vec<Value>,
    /// The position in `keys` of the App Return opens, which Down and Up move.
    highlight_index: usize,
}

/// The keys of the Apps of the shown second that `search` names, in the list's `order`, of the
/// `app_count` Apps searched.
struct AppMatches<'a> {
    search: &'a str,
    order: AppOrder,
    app_count: usize,
    keys: Vec<&'a Value>,
}

impl AppChoices {
    /// The Apps to list for `matches`: those `previous` listed for the same search and order that
    /// are still matched, in their order, then the rest of `matches` in order while room is
    /// left. The highlight stays on its App, or on its row when that App left the list.
    fn listed(previous: Option<&AppChoices>, matches: &AppMatches<'_>) -> Self {
        assert!(matches.keys.len() <= matches.app_count);
        let previous = previous.filter(|previous| {
            previous.search == matches.search && previous.order == matches.order
        });

        let mut keys: Vec<Value> = Vec::with_capacity(APP_CHOICES_MAX);
        if let Some(previous) = previous {
            keys.extend(
                previous
                    .keys
                    .iter()
                    .filter(|key| matches.keys.contains(key))
                    .cloned(),
            );
        }
        for &key in &matches.keys {
            if keys.len() == APP_CHOICES_MAX {
                break;
            }
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        let highlight_index = previous.map_or(0, |previous| {
            let highlighted = previous.highlighted_key();
            let kept = keys.iter().position(|key| Some(key) == highlighted);
            kept.unwrap_or(previous.highlight_index.min(keys.len().saturating_sub(1)))
        });

        let listed = Self {
            search: matches.search.to_owned(),
            order: matches.order,
            app_count: matches.app_count,
            match_count: matches.keys.len(),
            keys,
            highlight_index,
        };
        assert!(listed.keys.len() <= APP_CHOICES_MAX);
        assert!(listed.keys.len() <= listed.match_count);
        if !listed.keys.is_empty() {
            assert!(listed.highlight_index < listed.keys.len());
        }
        listed
    }

    /// The key of the App Return opens, or None where the picker lists no App.
    fn highlighted_key(&self) -> Option<&Value> {
        self.keys.get(self.highlight_index)
    }

    /// Whether the search names any App, so the picker draws the table's headings.
    fn matched(&self) -> bool {
        self.match_count > 0
    }

    /// What the line beside the search says of how many Apps match and how many are listed.
    fn count_line(&self) -> String {
        let listed_count = self.keys.len();
        if self.search.is_empty() {
            return count_line_of(self.app_count, "", listed_count);
        }
        if self.match_count == 0 {
            return format!("No App's name contains \u{201c}{}\u{201d}", self.search);
        }
        let verb = if self.match_count == 1 {
            " matches"
        } else {
            " match"
        };
        count_line_of(self.match_count, verb, listed_count)
    }

    fn highlight_next(&mut self) {
        if self.highlight_index + 1 < self.keys.len() {
            self.highlight_index += 1;
        }
    }

    fn highlight_previous(&mut self) {
        self.highlight_index = self.highlight_index.saturating_sub(1);
    }
}

/// `count` Apps with `verb` after them, and how many are listed where that is fewer.
fn count_line_of(count: usize, verb: &str, listed_count: usize) -> String {
    let apps = if count == 1 { "App" } else { "Apps" };
    if listed_count < count {
        format!("{count} {apps}{verb}, {listed_count} listed")
    } else {
        format!("{count} {apps}{verb}")
    }
}

/// The index `app_at` reads the App with `key` at, among `candidates`.
fn app_candidates_index(candidates: &[(usize, &Value)], key: &Value) -> Option<usize> {
    candidates
        .iter()
        .find(|(_, app)| app["key"] == *key)
        .map(|&(index, _)| index)
}

/// The order the Apps list shows its Apps in: by a column, the least or the most first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppOrder {
    pub column: AppColumn,
    pub descending: bool,
}

impl Default for AppOrder {
    fn default() -> Self {
        Self {
            column: AppColumn::Cpu,
            descending: true,
        }
    }
}

impl AppOrder {
    /// The order after a click on `column`'s heading. The column sorted by turns around, and
    /// another column starts with names from A and readings from the most, which is what a
    /// person looking for the busiest App wants first.
    pub fn clicked(self, column: AppColumn) -> Self {
        if column == self.column {
            return Self {
                column,
                descending: !self.descending,
            };
        }

        Self {
            column,
            descending: column != AppColumn::Name,
        }
    }
}

/// The positions in `apps` of the Apps whose name, as the list shows it without ".app",
/// contains `search`: those whose name starts with it first, then those with a word that starts
/// with it, then the rest, each group in `order`. Names compare in lowercase. An App with no
/// reading in the column sorts last in its group either way, and Apps that tie sort by name,
/// then by position.
pub fn app_order(apps: &[&Value], order: AppOrder, search: &str) -> Vec<usize> {
    assert!(apps.len() <= PAGE_APPS_MAX + 1);

    let search = search.to_lowercase();
    let mut keys = Vec::with_capacity(apps.len());
    for (position, app) in apps.iter().enumerate() {
        let name = app_name(app).to_lowercase();
        if let Some(place) = app_order_place(&name, &search) {
            keys.push(AppOrderKey {
                place,
                reading: order.column.reading(app),
                name,
                position,
            });
        }
    }
    keys.sort_by(|first, second| app_order_compare(first, second, order));

    keys.into_iter().map(|key| key.position).collect()
}

struct AppOrderKey {
    place: AppMatchPlace,
    reading: Option<f64>,
    name: String,
    position: usize,
}

/// Where a name holds the search, best first, so the App a search names lists before a busier
/// App that only contains the text. A word starts after any character that is not a letter or a
/// digit. Every name starts with an empty search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum AppMatchPlace {
    Start,
    Word,
    Inside,
}

/// Where `name` holds `search`, both lowercase, or None where it does not hold it.
fn app_order_place(name: &str, search: &str) -> Option<AppMatchPlace> {
    if name.starts_with(search) {
        return Some(AppMatchPlace::Start);
    }

    let mut place = None;
    for (index, _) in name.match_indices(search) {
        let before = name[..index].chars().next_back();
        if before.is_some_and(|character| !character.is_alphanumeric()) {
            return Some(AppMatchPlace::Word);
        }
        place = Some(AppMatchPlace::Inside);
    }
    place
}

/// A measured sum's known value, or None where no member was measured, the sum overflowed or
/// the sum is malformed, each of which its cell already shows.
fn app_order_measure(value: &Value) -> Option<f64> {
    match measure_value(value) {
        Ok(Some(known)) => known.to_f64(),
        Ok(None) | Err(_) => None,
    }
}

fn app_order_compare(first: &AppOrderKey, second: &AppOrderKey, order: AppOrder) -> Ordering {
    let by_reading = match (first.reading, second.reading) {
        (Some(first), Some(second)) => app_order_directed(first.total_cmp(&second), order),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let by_name = if order.column == AppColumn::Name {
        app_order_directed(first.name.cmp(&second.name), order)
    } else {
        first.name.cmp(&second.name)
    };

    first
        .place
        .cmp(&second.place)
        .then(by_reading)
        .then(by_name)
        .then(first.position.cmp(&second.position))
}

fn app_order_directed(ordering: Ordering, order: AppOrder) -> Ordering {
    if order.descending {
        ordering.reverse()
    } else {
        ordering
    }
}

fn measure_memory(value: &Value) -> String {
    match measure_value(value) {
        Ok(value) => memory(value),
        Err(error) => error,
    }
}

fn measure_value(value: &Value) -> Result<Option<u64>, String> {
    let measured = value["measured_members"]
        .as_u64()
        .ok_or("Missing measured coverage")?;
    let overflowed = value["overflowed"]
        .as_bool()
        .ok_or("Missing overflow state")?;
    if overflowed {
        return Ok(None);
    }
    if measured == 0 {
        return Ok(None);
    }
    counter(&value["known"])
}

fn counter(value: &Value) -> Result<Option<u64>, String> {
    if value.is_null() {
        return Ok(None);
    }

    value
        .as_u64()
        .map(Some)
        .ok_or_else(|| "Invalid exact counter".into())
}

fn unavailable(message: &str) -> AnyElement {
    div()
        .text_size(px(11.0))
        .text_color(rgb(MUTED))
        .child(message.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    use serde_json::json;

    crate::live_request::app_key_tests::captured_app_key_tests!(app_key);

    #[test]
    fn refuses_a_counter_written_as_text() {
        // Goal: an App's counter is the integer the reader sent or a refusal, never a number
        // parsed from text. Method: read a counter holding its digits in a string.
        assert!(counter(&json!("5")).is_err());
    }

    #[test]
    fn app_identity_includes_the_key_kind() {
        // Equal raw bytes from a different identity domain are a different App.
        let app = json!({"key":{"kind":"bundle","bytes_hex":"41"}});
        let requested = AppKey {
            kind: "executable".into(),
            bytes_hex: "41".into(),
        };
        assert!(!app_is(&app, &requested));
    }
}
