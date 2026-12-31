use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    Context, FocusHandle, ScrollAnchor, ScrollHandle, SharedString, Window, anchored, deferred,
    div, prelude::*, px, rgb,
};
use num_traits::ToPrimitive;

use crate::chart_axes::{TimeWindow, clock_dated};
use crate::data::{Line, LineExtremes, NamedReading, Panel, Peak};
use crate::live_board::{Keyed, MODULE_RADIUS, digits_even, ink};
use crate::live_board_bar::today_or;
use crate::live_board_format::{ChartFormat, grouped, reads_little};
use crate::live_board_table::rows_fade;
use crate::live_controls::{Ground, Lit, NameCut, action};
use crate::live_dashboard::LiveDashboard;
use crate::live_let_go::HIGHEST_LET_GO;
use crate::live_projection::{BOARD_PANELS_MAX, CHART_LINES_MAX};
use crate::live_still::Still;
use crate::time_range::Range;

use super::board_view::{keyed, line_color, line_state, lines_in_order, swatch_area};
#[cfg(feature = "automation")]
use super::{chart_line_incomplete, chart_line_value};

pub(crate) struct ChartInspector {
    panel_id: String,
    summaries: Vec<SampleSummary>,
    /// The lines the table has a row for, from the top down.
    lines: Vec<usize>,
    /// Which Apps keep their row while the pointer is among them.
    still: Still<Range, String>,
    /// What the keyboard scrolls, since GPUI brings no focused element into view itself.
    scroll: ScrollHandle,
    close_stop: ChartDataStop,
    /// The control that holds each row's maximum, by what tells the row from the others.
    maximum_stops: BTreeMap<String, ChartDataStop>,
}

impl ChartInspector {
    /// Puts the rows of `panel`, the chart the table reads over `range` in `format`, in order, but
    /// those the pointer keeps where they are.
    fn arrange(&mut self, (panel, format): (&Panel, ChartFormat), range: Range) {
        self.still.settle(Instant::now(), range);
        self.lines = chart_data_lines((panel, format), &self.summaries, &self.still);
        let lines = self.lines.iter().map(|&line| &panel.lines[line]);
        self.still.keep(lines.map(chart_data_key));
    }
}

/// One control of the dialog the keyboard reaches.
#[derive(Clone)]
struct ChartDataStop {
    focus: FocusHandle,
    anchor: ScrollAnchor,
}

struct SampleSummary {
    mean: Option<f32>,
    maximum: Option<SampleMaximum>,
    /// Whether the row has readings whose highest nobody has looked up.
    maximum_awaited: bool,
    available: u32,
    /// Available samples with only some of their contributors measured.
    partial: u32,
    total: u32,
}

impl SampleSummary {
    /// Whether a second of the range has no reading of the row.
    fn misses(&self) -> bool {
        self.available < self.total
    }

    /// Whether the row read nothing but zero in the whole range, as an App does that ended before
    /// it.
    fn idle(&self) -> bool {
        self.mean == Some(0.0)
    }
}

/// The highest a row reached, and the reading that read it where the chart names its readings.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SampleMaximum {
    value: f64,
    place: Option<Peak>,
    partial: bool,
}

/// One row of the table, which a line of the chart has.
pub(crate) struct ChartDataRow {
    line: usize,
    /// The text of each cell, in the order of `CHART_DATA_HEADINGS`.
    pub(crate) cells: [String; 6],
    color: u32,
    /// The reading the row's maximum names, which its control holds.
    pub(crate) place: Option<Peak>,
    /// How many of the row's readings only some of their processes gave.
    #[cfg(feature = "automation")]
    pub(crate) partial: u32,
}

impl ChartDataRow {
    /// Whether a cell of the row reads only some of its parts.
    fn marked(&self) -> bool {
        self.cells[1..]
            .iter()
            .any(|cell| cell.starts_with(CHART_DATA_PARTIAL_MARK))
    }
}

/// The heading of each column of the table. The heading of the second says which second it reads.
pub(crate) const CHART_DATA_HEADINGS: [&str; 6] = [
    "Line", "Selected", "Average", "Highest", "Read at", "Readings",
];
/// How wide each column past the first is.
const CHART_DATA_COLUMN_WIDTH: f32 = 112.0;
/// How wide the dialog is, where the window has the room.
const CHART_DATA_WIDTH: f32 = 860.0;
/// What stands before a reading of only some of its parts.
const CHART_DATA_PARTIAL_MARK: char = '≥';
const CHART_DATA_PARTIAL_NOTE: &str =
    "≥ marks a total that some processes gave no reading for, so it was at least this much.";

/// Why a row of the table has no highest reading. Only the seconds of a range tell the highest of
/// what adds several owners up, since the spans keep each owner's own.
#[derive(Clone, Copy)]
enum HighestLeftOut {
    /// The range is over an hour, whose seconds are too many to read.
    Long,
    /// The recording let go of seconds of the range.
    LetGo,
}

impl HighestLeftOut {
    /// What stands for the highest reading.
    fn cell(self) -> &'static str {
        match self {
            Self::Long => CHART_DATA_NOT_LOOKED_UP,
            Self::LetGo => CHART_DATA_NOT_KEPT,
        }
    }

    /// What the table says over its rows.
    fn note(self) -> &'static str {
        match self {
            Self::Long => HIGHEST_LONG,
            Self::LetGo => HIGHEST_LET_GO,
        }
    }
}

const CHART_DATA_NOT_LOOKED_UP: &str = "Not looked up";
const CHART_DATA_NOT_KEPT: &str = "Not kept";
const HIGHEST_LONG: &str = "Zoom to an hour or less to find the highest of every row.";

/// The column of a row that reads the second the page shows.
const CHART_DATA_SELECTED_COLUMN: usize = 1;
/// The last column of a row, which counts its readings.
const CHART_DATA_READINGS_COLUMN: usize = 5;
const _: () = assert!(CHART_DATA_READINGS_COLUMN + 1 == CHART_DATA_HEADINGS.len());
/// The column of a row that says when its maximum was read, and holds that reading.
const CHART_DATA_READ_AT_COLUMN: usize = 4;

impl LiveDashboard {
    pub(crate) fn open_chart_inspector(
        &mut self,
        panel: &Rc<Panel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scroll = ScrollHandle::new();
        let close_stop = ChartDataStop {
            focus: cx.focus_handle(),
            anchor: ScrollAnchor::for_handle(scroll.clone()),
        };
        window.focus(&close_stop.focus, cx);
        let view = self.view_window();
        let mut inspector = ChartInspector {
            panel_id: panel.id.clone(),
            summaries: self.chart_inspector_summaries(panel, view),
            lines: Vec::new(),
            still: Still::default(),
            maximum_stops: BTreeMap::new(),
            scroll,
            close_stop,
        };
        let format = self.board_chart_format(panel);
        inspector.arrange((panel, format), self.displayed_range());
        self.chart_inspector = Some(inspector);
        cx.notify();
    }

    /// The id of the chart whose Data table is open, none while none is.
    pub(crate) fn chart_inspector_panel_id(&self) -> Option<&str> {
        let inspector = self.chart_inspector.as_ref()?;

        Some(&inspector.panel_id)
    }

    /// Sums up the chart of the open table again, and closes a table whose chart the page has not
    /// any more.
    pub(crate) fn refresh_chart_inspector(&mut self) {
        let Some(mut inspector) = self.chart_inspector.take() else {
            return;
        };

        if let Some(panel) = chart_inspector_panel(&self.panels, &inspector.panel_id) {
            inspector.summaries = self.chart_inspector_summaries(panel, self.view_window());
        }
        self.chart_inspector = Some(inspector);
        self.chart_inspector_arrange();
    }

    /// As `chart_summaries`, each line at the average the heading and the key of the chart give it,
    /// which counts the seconds of the range the plot has no whole point for.
    fn chart_inspector_summaries(
        &self,
        panel: &Panel,
        view: Option<TimeWindow>,
    ) -> Vec<SampleSummary> {
        let mut summaries = chart_summaries(panel, view);
        for (line, summary) in summaries.iter_mut().enumerate() {
            summary.mean = self.board_average(panel, line).or(summary.mean);
        }
        summaries
    }

    /// Tells the open table whether the pointer is in use `among` its rows, which keeps them where
    /// they are, or left them.
    fn chart_inspector_pointed(&mut self, among: bool) {
        let Some(inspector) = &mut self.chart_inspector else {
            return;
        };

        if among {
            inspector.still.pointer_moved(Instant::now());
        } else {
            inspector.still.pointer_left();
        }
        self.chart_inspector_arrange();
    }

    /// Puts the rows of the open table in order, or closes it where the page has not its chart.
    fn chart_inspector_arrange(&mut self) {
        let inspector = self.chart_inspector.take();
        self.chart_inspector = inspector.and_then(|mut inspector| {
            let panel = chart_inspector_panel(&self.panels, &inspector.panel_id)?;
            let format = self.board_chart_format(panel);
            inspector.arrange((panel, format), self.displayed_range());
            Some(inspector)
        });
    }

    /// Gives every row of the open table a control of its own, which stays the row's while the
    /// lines of the chart change places, and goes with it. The keys would otherwise be on another
    /// row.
    pub(crate) fn chart_inspector_stops_keep(&mut self, cx: &mut Context<Self>) {
        let Some(inspector) = &mut self.chart_inspector else {
            return;
        };
        let Some(panel) = chart_inspector_panel(&self.panels, &inspector.panel_id) else {
            return;
        };

        let mut stops = std::mem::take(&mut inspector.maximum_stops);
        for &line in &inspector.lines {
            let key = chart_data_key(&panel.lines[line]);
            let stop = stops.remove(key).unwrap_or_else(|| ChartDataStop {
                focus: cx.focus_handle(),
                anchor: ScrollAnchor::for_handle(inspector.scroll.clone()),
            });
            inspector.maximum_stops.insert(key.clone(), stop);
        }
    }

    pub(crate) fn chart_inspector_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let inspector = self.chart_inspector.as_ref()?;
        let panel = chart_inspector_panel(&self.panels, &inspector.panel_id)?;
        let dialog = self.chart_inspector_dialog(panel, inspector, cx);

        Some(
            div()
                .id("chart-data-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .bg(gpui::rgba(0x00_00_00_88))
                .child(dialog),
        )
    }

    fn chart_inspector_dialog(
        &self,
        panel: &Panel,
        inspector: &ChartInspector,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dialog = div()
            .id("chart-data-dialog")
            .role(gpui::Role::Dialog)
            .aria_label(format!("{} data", panel.title))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_chart_inspector(window, cx);
                    window.prevent_default();
                }
                if event.keystroke.key == "tab" {
                    this.chart_inspector_tab(event.keystroke.modifiers.shift, window, cx);
                    window.prevent_default();
                }
                cx.stop_propagation();
            }))
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&inspector.scroll)
            .p(px(16.0))
            .font_features(digits_even())
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(rgb(ink::TEXT))
            .child(self.chart_inspector_heading(panel, &inspector.close_stop, cx))
            .children(
                panel
                    .help
                    .clone()
                    .map(|help| div().mt(px(4.0)).text_color(rgb(ink::LABEL)).child(help)),
            )
            .children(
                self.chart_inspector_notes()
                    .into_iter()
                    .map(|note| div().mt(px(4.0)).text_color(rgb(ink::LABEL)).child(note)),
            )
            .child(self.chart_inspector_table(panel, inspector, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(CHART_DATA_WIDTH))
            .max_h(px((f32::from(self.viewport_size.height) - 48.0).max(120.0)))
            .rounded(px(MODULE_RADIUS))
            .shadow_lg()
            .border_1()
            .border_color(rgb(ink::EDGE))
            .bg(rgb(ink::MODULE))
            .child(dialog)
            .child(rows_fade(inspector.scroll.clone()))
    }

    /// What the open table says of the readings its rows leave out, each a line of its own.
    pub(crate) fn chart_inspector_notes(&self) -> Vec<String> {
        let Some(inspector) = &self.chart_inspector else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        let mut summaries = inspector.summaries.iter();
        if summaries.any(|summary| summary.maximum_awaited) {
            let left_out = self.chart_inspector_left_out();
            notes.extend(left_out.map(|left_out| left_out.note().to_owned()));
        }
        let panel = chart_inspector_panel(&self.panels, &inspector.panel_id);
        if panel.is_some_and(|panel| owners_share_losses(panel)) {
            notes.extend(chart_data_loss_note(&inspector.summaries));
            notes.extend(chart_data_gap_note(&inspector.summaries));
        }
        notes
    }

    /// Why no read finds the highest reading of a row left without one, none where one is on its
    /// way.
    fn chart_inspector_left_out(&self) -> Option<HighestLeftOut> {
        if self.files_highest_let_go() {
            return Some(HighestLeftOut::LetGo);
        }
        let view = self.view_window()?;
        (view.span > crate::time_range::LOADED_SECONDS).then_some(HighestLeftOut::Long)
    }

    /// The columns of the open table that say something, by their place in `CHART_DATA_HEADINGS`.
    /// A range that ends where the user put its end shows no second, and the count of a row's
    /// readings matters only where one is missing.
    fn chart_inspector_columns(&self, inspector: &ChartInspector) -> Vec<usize> {
        let panel = chart_inspector_panel(&self.panels, &inspector.panel_id);
        let noted = panel.is_some_and(|panel| owners_share_losses(panel))
            && chart_data_gap_note(&inspector.summaries).is_some();
        let misses = !noted && inspector.summaries.iter().any(SampleSummary::misses);
        let says = |column: &usize| match *column {
            CHART_DATA_SELECTED_COLUMN => !self.board_averages(),
            CHART_DATA_READINGS_COLUMN => misses,
            _ => true,
        };
        (0..CHART_DATA_HEADINGS.len()).filter(says).collect()
    }

    /// The second the table's second column reads, as its heading says it.
    pub(crate) fn chart_inspector_selected(&self) -> String {
        let second = self
            .reading_target()
            .map(|target| target.second)
            .or_else(|| self.shown_second());
        second.map_or_else(
            || CHART_DATA_HEADINGS[CHART_DATA_SELECTED_COLUMN].into(),
            |second| format!("At {}", clock_dated(second, today_or(second), true)),
        )
    }

    fn chart_inspector_heading(
        &self,
        panel: &Panel,
        close_stop: &ChartDataStop,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(panel.title.clone()),
                    )
                    .children(
                        self.chart_inspector_range(panel)
                            .map(|range| div().text_color(rgb(ink::LABEL)).child(range)),
                    ),
            )
            .child(
                action("Close")
                    .debug_selector(|| "chart-data-close".into())
                    .aria_label("Close chart data")
                    .track_focus(&close_stop.focus)
                    .anchor_scroll(Some(close_stop.anchor.clone()))
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        if ["enter", "space"].contains(&event.keystroke.key.as_str()) {
                            this.close_chart_inspector(window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_chart_inspector(window, cx);
                    })),
            )
    }

    /// The range the table reads, with the unit its readings leave out.
    fn chart_inspector_range(&self, panel: &Panel) -> Option<String> {
        let range = self.board_range_text()?;
        let unit = self.board_format(&panel.id).column_unit();
        Some(match unit {
            Some(unit) => format!("{range}, in {unit}"),
            None => range,
        })
    }

    pub(crate) fn close_chart_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chart_inspector = None;
        self.focus_inspection(window, cx);
        cx.notify();
    }

    /// Gives the keys to the open table, whether one is open. A row can go away under them.
    pub(crate) fn chart_inspector_focus(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(inspector) = &self.chart_inspector else {
            return false;
        };
        window.focus(&inspector.close_stop.focus, cx);
        true
    }

    /// Moves the focus to the dialog's next control, or its previous one when `backward`, staying
    /// within the dialog, and scrolls it to the dialog's top left corner, as far as there is table
    /// to scroll. Only a scroll container's direct children give their place, so a control already
    /// in view moves too.
    fn chart_inspector_tab(&self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.chart_inspector_stops();
        if stops.is_empty() {
            return;
        }
        let count = stops.len();
        let focused_index = stops
            .iter()
            .position(|stop| stop.focus.is_focused(window))
            .unwrap_or(0);
        let next_index = if backward {
            (focused_index + count - 1) % count
        } else {
            (focused_index + 1) % count
        };

        window.focus(&stops[next_index].focus, cx);
        stops[next_index].anchor.scroll_to(window, cx);
    }

    /// The controls of the dialog in the order the keyboard reaches them.
    fn chart_inspector_stops(&self) -> Vec<ChartDataStop> {
        let Some(inspector) = &self.chart_inspector else {
            return Vec::new();
        };

        let mut stops = vec![inspector.close_stop.clone()];
        let Some(panel) = chart_inspector_panel(&self.panels, &inspector.panel_id) else {
            return stops;
        };
        for &line in &inspector.lines {
            let maximum = inspector.summaries[line].maximum;
            if maximum.is_none_or(|maximum| maximum.place.is_none()) {
                continue;
            }
            // A row that came since the last frame is none the keys can reach yet.
            let stop = inspector
                .maximum_stops
                .get(chart_data_key(&panel.lines[line]));
            stops.extend(stop.cloned());
        }

        stops
    }

    /// Lets go of the dialog and holds the reading `place` names on every page. A hold stays in the
    /// window the charts show, and the table was drawn before this event, so a reading that window
    /// has since left holds nothing.
    pub(crate) fn chart_inspector_hold(
        &mut self,
        place: Peak,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_chart_inspector(window, cx);
        let in_view = self
            .view_window()
            .is_some_and(|view| view.contains(place.wall_second));
        if !in_view {
            return;
        }

        self.pointer = crate::live_hover::controller::PointerPlace::AtPick;
        self.pin_target(crate::live_hover::Target::of_peak(&place), cx);
    }

    /// The control of the row of `cells` that says when its maximum was read and holds that
    /// reading.
    fn chart_inspector_maximum(
        panel: &Panel,
        cells: &[String; 6],
        place: Peak,
        stop: &ChartDataStop,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let name = &cells[0];
        let read_at = cells[CHART_DATA_READ_AT_COLUMN].clone();
        let selector = format!("chart-maximum:{}:{name}", panel.id);

        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(|| selector)
            .role(gpui::Role::Button)
            .aria_label(format!(
                "Hold the highest reading of {name}, read at {read_at}"
            ))
            .flex()
            .items_center()
            .justify_end()
            .min_h(px(24.0))
            .px(px(8.0))
            .mr(px(-8.0))
            .rounded(px(5.0))
            .bg(rgb(ink::RAISED))
            .focusable()
            .tab_stop(true)
            .focus_visible(crate::charts::focus_ring)
            .lit(Ground::Raised)
            .track_focus(&stop.focus)
            .anchor_scroll(Some(stop.anchor.clone()))
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    if ["enter", "space"].contains(&event.keystroke.key.as_str()) {
                        this.chart_inspector_hold(place, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.chart_inspector_hold(place, window, cx);
            }))
            .child(read_at)
    }

    fn chart_inspector_table(
        &self,
        panel: &Panel,
        inspector: &ChartInspector,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut headings = CHART_DATA_HEADINGS.map(String::from);
        headings[CHART_DATA_SELECTED_COLUMN] = self.chart_inspector_selected();
        let rows = self.chart_inspector_rows(panel, inspector);
        let marked = rows.iter().any(ChartDataRow::marked);
        let columns = &self.chart_inspector_columns(inspector);
        let rows = rows.into_iter().map(|row| {
            let stop = &inspector.maximum_stops[chart_data_key(&panel.lines[row.line])];
            Self::chart_inspector_table_row((panel, columns), row, stop, cx)
        });
        let rows: Vec<_> = rows.collect();

        div()
            .id("chart-data-table")
            .on_mouse_move(cx.listener(|page, _: &gpui::MouseMoveEvent, _, _| {
                page.chart_inspector_pointed(true);
            }))
            .on_scroll_wheel(cx.listener(|page, _: &gpui::ScrollWheelEvent, _, _| {
                page.chart_inspector_pointed(true);
            }))
            .on_hover(cx.listener(|page, hovered: &bool, _, cx| {
                if !hovered {
                    page.chart_inspector_pointed(false);
                    cx.notify();
                }
            }))
            .min_w(px(CHART_DATA_COLUMN_WIDTH * 6.0))
            .mt(px(8.0))
            .child(chart_data_row((headings, columns), None, None).text_color(rgb(ink::LABEL)))
            .children(rows)
            .children(marked.then(|| {
                div()
                    .mt(px(8.0))
                    .text_color(rgb(ink::LABEL))
                    .child(CHART_DATA_PARTIAL_NOTE)
            }))
    }

    /// One row of the table, with the control that holds its maximum where it names a reading.
    fn chart_inspector_table_row(
        (panel, columns): (&Panel, &[usize]),
        row: ChartDataRow,
        stop: &ChartDataStop,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let maximum = row
            .place
            .map(|place| Self::chart_inspector_maximum(panel, &row.cells, place, stop, cx));

        chart_data_row((row.cells, columns), Some(row.color), maximum)
            .border_t_1()
            .border_color(rgb(ink::HAIRLINE))
    }

    /// What the table of `panel` says, a row for each of its lines.
    fn chart_inspector_rows(&self, panel: &Panel, inspector: &ChartInspector) -> Vec<ChartDataRow> {
        let format = self.board_chart_format(panel);
        let index = self.chart_inspection_index(panel);
        // A reading on its way has nothing said of it.
        let left_out = self.chart_inspector_left_out();
        inspector
            .lines
            .iter()
            .map(|&line| {
                let summary = &inspector.summaries[line];
                let (value, partial) = self.chart_inspector_shown_second(panel, line, index);
                let partial = partial && !owners_share_losses(panel);
                let selected = chart_data_reading((panel, line, format), value, partial);
                let of = (panel, line, format);
                ChartDataRow {
                    line,
                    color: line_color(panel, line, value),
                    cells: chart_data_cells(of, selected, (summary, left_out)),
                    place: summary.maximum.and_then(|maximum| maximum.place),
                    #[cfg(feature = "automation")]
                    partial: summary.partial,
                }
            })
            .collect()
    }

    /// What `line` of `panel` read at the second the page shows, and whether some of what adds up
    /// to it was not read. The newest second reads as itself over a long range too, whose last
    /// point stands for minutes.
    fn chart_inspector_shown_second(
        &self,
        panel: &Panel,
        line: usize,
        index: Option<usize>,
    ) -> (Option<f32>, bool) {
        let now = self.files_board_now(&panel.id, &panel.lines[line].name);
        let newest = now.and_then(|now| Some((now, now.values.len().checked_sub(1)?)));
        newest.map_or_else(
            || self.chart_line_shown(panel, line, index),
            |(now, newest)| (now.values[newest], now.partial_at(newest)),
        )
    }

    /// The open Data table: its chart and what its table says, or none while none is open.
    #[cfg(feature = "automation")]
    pub(crate) fn chart_inspector_shown(&self) -> Option<(&Panel, Vec<ChartDataRow>)> {
        let inspector = self.chart_inspector.as_ref()?;
        let panel = chart_inspector_panel(&self.panels, &inspector.panel_id)?;

        Some((panel, self.chart_inspector_rows(panel, inspector)))
    }

    /// The columns of the open Data table, by their place in `CHART_DATA_HEADINGS`, and the unit
    /// its readings leave out, none where each says its own or no table is open.
    #[cfg(feature = "automation")]
    pub(crate) fn chart_inspector_columns_shown(&self) -> (Vec<usize>, Option<&'static str>) {
        let Some(inspector) = &self.chart_inspector else {
            return (Vec::new(), None);
        };
        let unit = self.board_format(&inspector.panel_id).column_unit();
        (self.chart_inspector_columns(inspector), unit)
    }

    /// What `line` of `panel` reads at its point `index`, each with its unit.
    #[cfg(feature = "automation")]
    pub(crate) fn chart_point_reading(&self, panel: &Panel, line: usize, index: usize) -> String {
        let format = self.board_chart_format(panel);
        let index = Some(index);
        let partial = chart_line_incomplete(panel, line, index);
        let say = |value| line_state(panel, line, value).unwrap_or_else(|| format.reading(value));
        chart_data_reading_least(say, chart_line_value(panel, line, index), partial)
    }

    /// Lays `tooltip` over the page beside the pointer, or beside the cursor at `fraction` of
    /// its plot where a key moved it.
    pub(super) fn tooltip_overlay(&self, fraction: f32, tooltip: gpui::Div) -> gpui::Div {
        // The padding keeps the pointer clear of the tooltip on whichever side it flips to.
        let tooltip = div()
            .p(px(TOOLTIP_POINTER_GAP))
            .child(tooltip.rounded(px(TOOLTIP_RADIUS)));
        let mut overlay = anchored().child(tooltip);
        if let Some(pointer) = self.chart_pointer {
            overlay = overlay.position(pointer);
        }

        div()
            .absolute()
            .top(crate::charts::PLOT_INSETS.top)
            .left(gpui::relative(fraction))
            .child(deferred(overlay))
    }
}

const TOOLTIP_POINTER_GAP: f32 = 12.0;
const TOOLTIP_RADIUS: f32 = 8.0;
/// Whether the lines of `panel` are Apps or processes a second can have lost a reading of without
/// saying whose. Such a loss marks every line alike, so the table says once how many seconds had
/// one.
fn owners_share_losses(panel: &Panel) -> bool {
    panel.board.owners.count > 1
}

/// What the table says of the seconds that lost a reading of a process, none where none did.
fn chart_data_loss_note(summaries: &[SampleSummary]) -> Option<String> {
    let lost = summaries.iter().max_by_key(|summary| summary.partial)?;
    let partial = grouped(lost.partial.into());
    let available = grouped(lost.available.into());
    let readings = match lost.partial {
        0 => return None,
        every if every == lost.available => "Every reading leaves".into(),
        1 => format!("1 of the {available} readings leaves"),
        _ => format!("{partial} of the {available} readings leave"),
    };
    Some(format!(
        "{readings} out a process macOS gave no answer for, so an App may have used a little more."
    ))
}

/// What the table says once of the readings every row is without, none where none is missing or the
/// rows miss different ones, which their own column then counts.
fn chart_data_gap_note(summaries: &[SampleSummary]) -> Option<String> {
    let first = summaries.first()?;
    let alike = |summary: &SampleSummary| {
        summary.available == first.available && summary.total == first.total
    };
    if !first.misses() || !summaries.iter().all(alike) {
        return None;
    }
    let missing = first.total - first.available;
    let are = if missing == 1 { "is" } else { "are" };
    Some(format!(
        "{} of the {} readings {are} missing.",
        grouped(missing.into()),
        grouped(first.total.into())
    ))
}

/// The lines of `panel` the table has a row for, from the top down: those of a stack of Apps with
/// the whole first, then the Apps that did something in the range, the one with the highest mean
/// first but where `still` keeps them, and what no App of them accounts for, and those of any other
/// chart as its key names them.
fn chart_data_lines(
    (panel, format): (&Panel, ChartFormat),
    summaries: &[SampleSummary],
    still: &Still<Range, String>,
) -> Vec<usize> {
    let owners = panel.board.owners.count;
    if !matches!(keyed(panel), Keyed::Stacked(_)) {
        return lines_in_order(panel);
    }
    let whole = panel.lines.len() - 1;
    let mut apps: Vec<usize> = (0..owners).filter(|&app| !summaries[app].idle()).collect();
    // An App nobody read comes after one that read nothing.
    let mean = |app: usize| summaries[app].mean.unwrap_or(f32::NEG_INFINITY);
    apps.sort_by(|&left, &right| mean(right).total_cmp(&mean(left)));
    let says = |app: usize| format.in_column(summaries[app].mean);
    still.arrange(&mut apps, says, |app| chart_data_key(&panel.lines[app]));
    let first = std::iter::once(whole);

    first.chain(apps).chain(owners..whole).collect()
}

/// What tells the row of `line` from the others while they change places.
fn chart_data_key(line: &Line) -> &String {
    line.legend_id.as_ref().unwrap_or(&line.name)
}

/// What the Data table's row of `line` of `panel` says, beside what its selected second reads.
/// The mean of a state's number is no state, so a chart of states gives none.
fn chart_data_cells(
    (panel, line, format): (&Panel, usize, ChartFormat),
    selected: String,
    (summary, left_out): (&SampleSummary, Option<HighestLeftOut>),
) -> [String; 6] {
    let of = (panel, line, format);
    let marked = !owners_share_losses(panel);
    let mean = if line_state(panel, line, None).is_some() {
        String::new()
    } else {
        chart_data_reading(of, summary.mean, marked && summary.partial > 0)
    };
    let highest = summary.maximum;
    let value = highest.and_then(|highest| highest.value.to_f32());
    let highest_reading = if summary.maximum_awaited {
        // One on its way has nothing said of it.
        left_out.map_or("", HighestLeftOut::cell).into()
    } else {
        let partial = highest.is_some_and(|highest| highest.partial);
        chart_data_reading(of, value, marked && partial)
    };

    [
        panel.lines[line].name.clone(),
        selected,
        mean,
        highest_reading,
        chart_data_read_at(highest),
        format!(
            "{} of {}",
            grouped(summary.available.into()),
            grouped(summary.total.into())
        ),
    ]
}

/// What `line` of `panel` reads at `value`, a sum of only some of its parts where `partial`.
fn chart_data_reading(
    (panel, line, format): (&Panel, usize, ChartFormat),
    value: Option<f32>,
    partial: bool,
) -> String {
    let say = |value| line_state(panel, line, value).unwrap_or_else(|| format.in_column(value));
    chart_data_reading_least(say, value, partial)
}

/// What `say` says of `value`, marked as the least it can have been where `partial`.
fn chart_data_reading_least(
    say: impl Fn(Option<f32>) -> String,
    value: Option<f32>,
    partial: bool,
) -> String {
    let reading = say(value);
    if value.is_none() || !partial {
        return reading;
    }

    // "At least less than a tenth" says nothing, so a total that small is at least zero.
    let least = if reading.starts_with('<') {
        say(Some(0.0))
    } else {
        reading
    };
    format!("{CHART_DATA_PARTIAL_MARK} {least}")
}

/// When `maximum` was read, to the second, with its day where that is not today, since the range on
/// screen may reach across midnight or lie on another day.
fn chart_data_read_at(maximum: Option<SampleMaximum>) -> String {
    maximum
        .and_then(|maximum| maximum.place)
        .map_or_else(String::new, |place| {
            clock_dated(place.wall_second, today_or(place.wall_second), true)
        })
}

/// The first `columns` cells of a row of the table, whose name stands beside its line's `color` and
/// whose column of when its maximum was read is `maximum` where it has one.
fn chart_data_row(
    (cells, columns): ([String; 6], &[usize]),
    color: Option<u32>,
    mut maximum: Option<gpui::Stateful<gpui::Div>>,
) -> gpui::Div {
    let line = &cells[0];
    let name = div()
        .debug_selector(|| format!("chart-data-line:{line}"))
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.0))
        .children(color.map(swatch_area))
        .child(div().min_w_0().name_cut().child(line.clone()));
    let readings = columns.iter().filter(|column| **column > 0);
    let readings = readings.map(|&column| {
        let reading = &cells[column];
        let cell = div()
            .w(px(CHART_DATA_COLUMN_WIDTH))
            .flex()
            .flex_shrink_0()
            .justify_end()
            .debug_selector(|| {
                let heading = CHART_DATA_HEADINGS[column];
                format!("chart-data:{line}:{heading}:{reading}")
            });
        let hold = maximum
            .take_if(|_| column == CHART_DATA_READ_AT_COLUMN)
            .map(IntoElement::into_any_element);
        cell.child(hold.unwrap_or_else(|| chart_data_cell(reading).into_any_element()))
    });

    div()
        .flex()
        .items_center()
        .min_h(px(32.0))
        .child(name)
        .children(readings.collect::<Vec<_>>())
}

/// A reading of the table, whose mark is quieter than its number, as is one that says little.
fn chart_data_cell(reading: &str) -> gpui::Div {
    let (mark, number) = match reading.strip_prefix(CHART_DATA_PARTIAL_MARK) {
        Some(number) => (Some(CHART_DATA_PARTIAL_MARK.to_string()), number),
        None => (None, reading),
    };
    let number = number.trim_start().to_owned();
    let says_why = [CHART_DATA_NOT_LOOKED_UP, CHART_DATA_NOT_KEPT].contains(&&*number);
    let quiet = says_why || reads_little(&number);

    div()
        .flex()
        .gap(px(4.0))
        .when(quiet, |cell| cell.text_color(rgb(ink::LABEL)))
        .children(mark.map(|mark| div().text_color(rgb(ink::LABEL)).child(mark)))
        .child(number)
}

/// The chart of `panels` a table with `panel_id` reads.
fn chart_inspector_panel<'panels>(
    panels: &'panels [Rc<Panel>],
    panel_id: &str,
) -> Option<&'panels Rc<Panel>> {
    panels
        .iter()
        .take(BOARD_PANELS_MAX)
        .find(|panel| panel.id == panel_id)
}

/// What each line of `panel` read on the chart. A chart keeps readings on either side of its
/// window, for its first point's mean and so that a narrowed range keeps each reading's index. Its
/// mean and its count keep to the readings the plot paints, and its maximum to the readings in
/// `view`, the window the charts show, since that is what a hold can name.
fn chart_summaries(panel: &Panel, view: Option<TimeWindow>) -> Vec<SampleSummary> {
    panel
        .lines
        .iter()
        .take(CHART_LINES_MAX)
        .map(|line| {
            assert!(line.values.len() <= crate::data::LIVE_SAMPLE_LIMIT);
            let mut sum = 0.0_f64;
            let mut maximum = None;
            let mut available = 0_u32;
            let mut partial = 0_u32;
            let mut total = 0_u32;
            // A stacked line's reach belongs to the whole stack, not to this row.
            let extremes = line
                .extremes
                .as_ref()
                .filter(|_| !crate::charts::stacked(panel, line))
                .or(line.layer.as_ref());
            let values = line.values.iter().take(crate::data::LIVE_SAMPLE_LIMIT);
            for (index, value) in values.enumerate() {
                let on_plot = chart_summaries_on_plot(panel, index);
                let value = value.filter(|value| on_plot && value.is_finite());
                let incomplete = line.partial_at(index);
                if on_plot {
                    total += 1;
                }
                if let Some(value) = value {
                    sum += f64::from(value);
                    available += 1;
                    partial += u32::from(incomplete);
                }
                // A summary's own reading is already included in its exact high.
                // The rounded chart value can otherwise beat the actual reading.
                let own = value.filter(|_| line.machine.is_none());
                let reading = chart_data_highest(panel, extremes, index, own, view, incomplete);
                maximum = chart_data_higher(maximum, reading);
            }
            maximum = match &line.owner {
                Some(owner) => chart_data_named(None, owner.peak.as_ref(), view),
                None => chart_data_named(maximum, line.edge_peak.as_ref(), view),
            };
            // No App stands behind an empty Other apps to name a peak, and its zero is measured.
            if maximum.is_none() && available > 0 && sum == 0.0 {
                maximum = Some(SampleMaximum {
                    value: 0.0,
                    place: None,
                    partial: partial > 0,
                });
            }
            let mean = if available == 0 {
                None
            } else {
                (sum / f64::from(available)).to_f32()
            };
            SampleSummary {
                mean,
                maximum,
                maximum_awaited: line.owner.is_some() && maximum.is_none() && available > 0,
                available,
                partial,
                total,
            }
        })
        .collect()
}

/// Whether the plot of `panel` paints its reading at `index`. A chart with no clock paints them
/// all.
fn chart_summaries_on_plot(panel: &Panel, index: usize) -> bool {
    match &panel.positions {
        Some(positions) if panel.window.is_some() => positions
            .get(index)
            .is_some_and(|position| crate::time_range::on_plot(*position)),
        _ => true,
    }
}

/// The higher of `value` and what `extremes` name at `index`, and the reading that read it, among
/// the readings in `view`. A reach can name a reading past the point that stands for it, so each
/// answers for its own place. A chart that names no readings has only its sample to go by.
fn chart_data_highest(
    panel: &Panel,
    extremes: Option<&LineExtremes>,
    index: usize,
    value: Option<f32>,
    view: Option<TimeWindow>,
    partial: bool,
) -> Option<SampleMaximum> {
    let in_view = |peak: &Peak| view.is_some_and(|view| view.contains(peak.wall_second));
    let place = panel
        .places
        .as_ref()
        .and_then(|places| places.get(index).copied());
    let own = value
        .filter(|_| place.is_none_or(|place| in_view(&place)))
        .map(|value| SampleMaximum {
            value: f64::from(value),
            place,
            partial,
        });
    let reach = extremes
        .and_then(|extremes| extremes.at(index))
        .filter(|reach| in_view(&reach.peak))
        .map(|reach| SampleMaximum {
            value: reach.high,
            place: Some(reach.peak),
            partial,
        });

    if reach.is_some_and(|reading| reading.place == place) {
        return reach;
    }

    chart_data_higher(reach, own)
}

/// A peak from an exact lookup can precede or follow the plotted readings.
/// Compare in time order so the first of two tied readings keeps the hold.
fn chart_data_named<Value: Copy + Into<f64>>(
    maximum: Option<SampleMaximum>,
    reading: Option<&NamedReading<Value>>,
    view: Option<TimeWindow>,
) -> Option<SampleMaximum> {
    let Some(reading) =
        reading.filter(|reading| view.is_some_and(|view| view.contains(reading.place.wall_second)))
    else {
        return maximum;
    };

    let named = Some(SampleMaximum {
        value: reading.value.into(),
        place: Some(reading.place),
        partial: reading.partial,
    });
    if maximum
        .and_then(|peak| peak.place)
        .is_some_and(|place| place < reading.place)
    {
        chart_data_higher(maximum, named)
    } else {
        chart_data_higher(named, maximum)
    }
}

/// The higher of `highest` and `reading`, the first of two that tie.
fn chart_data_higher(
    highest: Option<SampleMaximum>,
    reading: Option<SampleMaximum>,
) -> Option<SampleMaximum> {
    match (highest, reading) {
        (Some(highest), Some(reading)) if reading.value > highest.value => Some(reading),
        (highest, reading) => highest.or(reading),
    }
}

#[cfg(test)]
mod tests {
    use crate::chart_axes::{TimeWindow, clock, clock_dated, other_day};
    use crate::data::{LineReach, Panel, Peak};
    use crate::live_board_bar::today_or;
    use crate::live_board_format::{ChartFormat, Format};
    use crate::live_still::Still;

    use super::{
        HighestLeftOut, SampleMaximum, SampleSummary, chart_data_cells, chart_data_gap_note,
        chart_data_lines, chart_data_loss_note, chart_data_read_at, chart_data_reading,
        chart_summaries,
    };

    /// A reading of no run, read at `second`.
    fn place_at(second: u64) -> Peak {
        Peak {
            wall_second: second,
            run: [0; 16],
            part: 0,
            tick: 0,
        }
    }

    /// A window that holds the wall seconds `reaching_panel` names.
    const REACHING_VIEW: Option<TimeWindow> = Some(TimeWindow {
        first: 8_900,
        span: 200,
    });

    fn highest(summary: &SampleSummary) -> Option<f64> {
        summary.maximum.map(|maximum| maximum.value)
    }

    fn read_at(maximum: Option<SampleMaximum>) -> Option<u64> {
        maximum
            .and_then(|maximum| maximum.place)
            .map(|place| place.wall_second)
    }

    /// A panel of one line, its second sample said to reach 95 at wall second 9,000.
    fn reaching_panel(stack: bool) -> crate::data::Panel {
        let mut panel: crate::data::Panel = serde_json::from_value(serde_json::json!({
            "id": "cpu", "title": "CPU", "unit": "%", "stack": stack,
            "lines": [{"name": "All cores", "color": "#5794f2", "values": [10.0, 20.0]}]}))
        .unwrap();
        panel.lines[0].extremes = Some(
            vec![
                None,
                Some(LineReach {
                    high: 95.0,
                    peak: place_at(9_000),
                }),
            ]
            .into(),
        );

        panel
    }

    /// How a graph of the whole Mac says readings in `format`.
    fn of_the_mac(format: Format) -> ChartFormat {
        ChartFormat {
            format,
            alone: false,
        }
    }

    #[test]
    fn a_partial_zero_reads_as_at_least_that_much_and_counts_in_its_row() {
        // Goal: a zero from only some contributors is distinguishable from measured inactivity.
        // Method: inspect a line with a measured zero and a refused contribution at one tick.
        let mut panel = clocked_panel(1000, &[Some(0.0)]);
        panel.lines[0].partial.push(0);

        let summaries = chart_summaries(&panel, panel.window);
        let cells = chart_data_cells(
            (&panel, 0, of_the_mac(Format::Percent)),
            String::new(),
            (&summaries[0], None),
        );

        assert_eq!(cells[2], "≥ 0%");
        assert_eq!(cells[3], "≥ 0%");
        assert_eq!(cells[5], "1 of 1");
        assert_eq!(summaries[0].partial, 1);
    }

    #[test]
    fn a_stack_of_apps_says_once_that_it_lost_readings() {
        // Goal: the table of a stack of Apps reads clean, the whole Mac over the Apps that did
        // something, and still says that readings are missing. An App nobody read stays, since
        // it is not known to have done nothing.
        // Method: three Apps, one of them at zero and one never read, with one second that lost a
        // process.
        let mut panel = clocked_panel(1000, &[Some(10.0), Some(30.0)]);
        let line = |name: &str, values: [Option<f32>; 2]| {
            let mut line = panel.lines[0].clone();
            line.name = name.into();
            line.values = values.to_vec().into();
            line.partial.push(1);
            line
        };
        let lines = vec![
            line("bun", [Some(10.0), Some(30.0)]),
            line("ended", [Some(0.0), Some(0.0)]),
            line("unread", [None, None]),
            line("Whole Mac", [Some(20.0), Some(40.0)]),
        ];
        panel.lines = lines.into();
        panel.lines.last_mut().unwrap().stack = Some(false);
        panel.board.owners.count = 3;

        let summaries = chart_summaries(&panel, panel.window);
        let bun = (&panel, 0, of_the_mac(Format::Percent));
        let cells = chart_data_cells(bun, String::new(), (&summaries[0], None));

        assert_eq!(
            chart_data_lines(
                (&panel, of_the_mac(Format::Percent)),
                &summaries,
                &Still::default()
            ),
            [3, 0, 2]
        );
        assert_eq!(cells[2], "20%");
        assert_eq!(cells[3], "30%");
        let note = chart_data_loss_note(&summaries).unwrap();
        assert!(
            note.starts_with("1 of the 2 readings leaves out a process"),
            "{note}"
        );
        assert_eq!(chart_data_loss_note(&summaries[2..3]), None);
        // Each row misses its own readings, which its last cell counts.
        assert_eq!(chart_data_gap_note(&summaries), None);
    }

    #[test]
    fn a_stack_of_apps_lists_the_largest_first_and_what_is_left_last() {
        // Goal: the App that used the most is read first, wherever its layer stands, and what no
        // App of the graph accounts for is not among them, however large. Apps that read alike
        // stay in the order they had.
        // Method: three Apps, the largest the highest layer and the others a hundredth apart,
        // under more of the others, once as the table opens and once where it listed the other
        // of the two first.
        let mut panel = clocked_panel(1000, &[None, None]);
        let line = |name: &str, value: f32| {
            let mut line = panel.lines[0].clone();
            line.name = name.into();
            line.values = vec![Some(value); 2].into();
            line
        };
        let lines = vec![
            line("zsh", 5.01),
            line("bun", 5.0),
            line("rustc", 20.0),
            line("Other apps", 30.0),
            line("Rest of the Mac", 2.0),
            line("Whole Mac", 62.0),
        ];
        panel.lines = lines.into();
        panel.lines.last_mut().unwrap().stack = Some(false);
        panel.board.owners.count = 3;

        let summaries = chart_summaries(&panel, panel.window);

        let names = |still: &Still<_, _>| {
            let of = (&panel, of_the_mac(Format::Percent));
            let lines = chart_data_lines(of, &summaries, still).into_iter();
            let names: Vec<&str> = lines.map(|line| &*panel.lines[line].name).collect();
            names.join(", ")
        };

        let mut still = Still::default();
        assert_eq!(
            names(&still),
            "Whole Mac, rustc, zsh, bun, Other apps, Rest of the Mac"
        );
        still.keep([&"bun".into(), &"zsh".into()]);
        assert_eq!(
            names(&still),
            "Whole Mac, rustc, bun, zsh, Other apps, Rest of the Mac"
        );
    }

    #[test]
    fn a_reading_every_row_is_without_is_said_once() {
        // Goal: a second nobody read is counted over the table rather than on each of its rows.
        // Method: two lines without the same one of three readings, then the same two of them, then
        // with all of them.
        let summaries = |readings: [Option<f32>; 3]| {
            let mut panel = clocked_panel(1000, &readings);
            let line = panel.lines[0].clone();
            panel.lines.push(line);
            chart_summaries(&panel, panel.window)
        };

        let one = chart_data_gap_note(&summaries([Some(1.0), None, Some(1.0)]));
        let two = chart_data_gap_note(&summaries([None, None, Some(1.0)]));
        let whole = chart_data_gap_note(&summaries([Some(1.0); 3]));

        assert_eq!(one.as_deref(), Some("1 of the 3 readings is missing."));
        assert_eq!(two.as_deref(), Some("2 of the 3 readings are missing."));
        assert_eq!(whole, None);
    }

    #[test]
    fn a_small_partial_reading_is_at_least_zero() {
        // Goal: no reading is "at least less than" something. Method: read a small value whole and
        // as a total of only some of its parts, and one large enough to show.
        let panel = clocked_panel(1000, &[Some(0.0)]);
        let reading = |value, partial| {
            chart_data_reading((&panel, 0, of_the_mac(Format::Watts)), Some(value), partial)
        };

        assert_eq!(reading(0.02, false), "<0.1");
        assert_eq!(reading(0.02, true), "≥ 0");
        assert_eq!(reading(0.2, true), "≥ 0.2");
    }

    #[test]
    fn a_partial_sample_changes_the_mean_but_leaves_a_complete_peak_alone() {
        // Goal: the maximum reports its own coverage even when the mean includes subtotals.
        // Method: inspect a partial zero followed by a fully measured 20% and a gap.
        let mut panel = clocked_panel(1000, &[Some(0.0), Some(20.0), None]);
        panel.lines[0].partial.push(0);

        let summaries = chart_summaries(&panel, panel.window);
        let cells = chart_data_cells(
            (&panel, 0, of_the_mac(Format::Percent)),
            String::new(),
            (&summaries[0], None),
        );

        assert_eq!(cells[2], "≥ 10%");
        assert_eq!(cells[3], "20%");
        assert_eq!(cells[5], "2 of 3");
        assert_eq!(summaries[0].partial, 1);
    }

    #[test]
    fn a_data_row_says_what_a_line_reached_and_when() {
        // Goal: the Data table is the route to a peak, so its row reads the maximum and the second
        // that read it.
        // Method: a line whose sample reaches past what it draws, and read its row.
        let panel = reaching_panel(false);
        let summaries = chart_summaries(&panel, REACHING_VIEW);

        let cells = chart_data_cells(
            (&panel, 0, of_the_mac(Format::Percent)),
            String::new(),
            (&summaries[0], None),
        );

        assert_eq!(cells[3], "95%");
        assert_eq!(cells[4], clock_dated(9_000, today_or(9_000), true));
    }

    #[test]
    fn a_data_row_names_the_day_a_line_reached_its_highest_where_that_is_not_today() {
        // Goal: a time that a range across midnight holds twice, or of a range on another day, is
        // not taken for one of today's.
        // Method: read when a line reached its highest in 1970, and again as if it had just now.
        let mut highest = chart_summaries(&reaching_panel(false), REACHING_VIEW)[0].maximum;
        let day = other_day(9_000, today_or(9_000)).unwrap();
        let old = chart_data_read_at(highest);
        let now = today_or(0);
        let place = highest.as_mut().unwrap().place.as_mut().unwrap();
        place.wall_second = now;

        assert_eq!(old, format!("{day} {}", clock(9_000, true)));
        assert_eq!(chart_data_read_at(highest), clock(now, true));
    }

    #[test]
    fn a_line_s_highest_reading_from_the_files_says_when_it_was_read_and_offers_its_hold() {
        // Goal: the Data table says when a line's highest reading was read and offers to hold it,
        // whether the panel names it by its second alone or the files name it by its run, part and
        // tick, which leave the boot out (TASK-224.7 scenario 6).
        // Method: the same line said to reach 95 at wall second 9,000, once by the panel's second
        // alone and once by a reading of the files, and read each summary's maximum.
        let worker = reaching_panel(false);
        let mut files = reaching_panel(false);
        let name = recording_files::read::ReadingName {
            wall_second: 9_000,
            run: [1; 16],
            part: 0,
            tick: 1,
        };
        files.lines[0].extremes = Some(
            vec![
                None,
                Some(LineReach {
                    high: 95.0,
                    peak: name,
                }),
            ]
            .into(),
        );

        let maxima = [worker, files].map(|panel| chart_summaries(&panel, REACHING_VIEW)[0].maximum);

        let held = maxima.map(|maximum| maximum.and_then(|maximum| maximum.place));
        assert_eq!(maxima.map(read_at), [Some(9_000), Some(9_000)]);
        assert_eq!(held[0].map(|place| place.wall_second), Some(9_000));
        assert_eq!(held[1], Some(name));
    }

    #[test]
    fn an_app_s_highest_that_nobody_looked_up_is_not_called_missing() {
        // Goal: an App with readings never says it has none because its highest was not found, and
        // says why nobody found it.
        // Method: a line of an App without a highest, with readings over a range too long to read,
        // over one let go of and while a read looks for it, and a line with none.
        let mut read = reaching_panel(false);
        read.lines[0].owner = Some(crate::data::OwnerData::default());
        let mut unread = read.clone();
        unread.lines[0].values.fill(None);
        let highest_of = |panel: &Panel, left_out| {
            let summaries = chart_summaries(panel, REACHING_VIEW);
            let of = (panel, 0, of_the_mac(Format::Percent));
            chart_data_cells(of, String::new(), (&summaries[0], left_out))[3].clone()
        };

        let long = highest_of(&read, Some(HighestLeftOut::Long));
        let let_go = highest_of(&read, Some(HighestLeftOut::LetGo));
        let on_its_way = highest_of(&read, None);
        let missing = highest_of(&unread, Some(HighestLeftOut::Long));

        assert_eq!(
            [long, let_go, on_its_way, missing],
            ["Not looked up", "Not kept", "", "No reading"]
        );
    }

    #[test]
    fn a_samples_maximum_is_the_highest_reading_it_covers_and_when_that_was_read() {
        // Goal: a chart's table of statistics gives the peak its mean hides and when it was read,
        // and leaves the mean a mean.
        // Method: a sample that reaches past its own mean, and read the summary.
        let summaries = chart_summaries(&reaching_panel(false), REACHING_VIEW);

        assert_eq!(highest(&summaries[0]), Some(95.0));
        assert_eq!(read_at(summaries[0].maximum), Some(9_000));
        assert_eq!(summaries[0].mean, Some(15.0));
    }

    #[test]
    fn a_sample_that_ties_its_reach_holds_the_reading_the_reach_names() {
        // Goal: a reach names the very reading that reached it, so where a sample reads the same a
        // hold goes to the reading the reach names.
        // Method: a sample reading what its reach reached, each naming its own second.
        let mut panel = reaching_panel(false);
        panel.lines[0].values[1] = Some(95.0);
        panel.places = Some([8_950, 8_960].map(place_at).into());

        let summaries = chart_summaries(&panel, REACHING_VIEW);

        assert_eq!(read_at(summaries[0].maximum), Some(9_000));
    }

    #[test]
    fn a_line_that_reads_its_highest_twice_holds_the_earlier_reading() {
        // Goal: of two readings that tie, the table gives the first it came to, so a table drawn
        // again over the same readings keeps naming the same second.
        // Method: a line reading the same highest at two seconds.
        let panel = clocked_panel(1000, &[Some(9.0), Some(9.0), Some(1.0)]);

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(read_at(summaries[0].maximum), Some(1000));
    }

    #[test]
    fn a_chart_with_no_window_names_no_reading_to_hold() {
        // Goal: a hold keeps to the window the charts show, so with none there is nothing a maximum
        // could hold and no reach names one.
        // Method: a line whose reach would pass its samples, and no window.
        let summaries = chart_summaries(&reaching_panel(false), None);

        assert_eq!(highest(&summaries[0]), Some(20.0));
        assert_eq!(read_at(summaries[0].maximum), None);
    }

    #[test]
    fn a_reach_under_a_samples_own_reading_leaves_that_reading_the_maximum() {
        // Goal: a stretch's reach leaves out the reading a chart draws, so the higher of the two
        // is what the line reached, and picking it holds that reading rather than the reach's.
        // Method: a sample that reads past what its reach names, and read the summary.
        let mut panel = reaching_panel(false);
        panel.lines[0].values[1] = Some(99.0);
        panel.places = Some([8_950, 8_960].map(place_at).into());

        let summaries = chart_summaries(&panel, REACHING_VIEW);

        assert_eq!(highest(&summaries[0]), Some(99.0));
        assert_eq!(read_at(summaries[0].maximum), Some(8_960));
    }

    #[test]
    fn a_sample_with_no_reading_of_its_own_still_gives_how_far_it_reaches() {
        // Goal: a stretch whose first second has no rate still reached a peak, so the table gives
        // that peak, and the mean keeps to the samples that have a value.
        // Method: the sample that reaches past the others with no value of its own.
        let mut panel = reaching_panel(false);
        panel.lines[0].values[1] = None;

        let summaries = chart_summaries(&panel, REACHING_VIEW);

        assert_eq!(highest(&summaries[0]), Some(95.0));
        assert_eq!(read_at(summaries[0].maximum), Some(9_000));
        assert_eq!(summaries[0].mean, Some(10.0));
    }

    #[test]
    fn a_stacked_lines_maximum_is_its_own_and_not_the_total_of_its_stack() {
        // Goal: a stack's top line names how far the stack reaches, which is no reading of that
        // line, so its row keeps to its own samples.
        // Method: the same line in a stack, and read the summary.
        let summaries = chart_summaries(&reaching_panel(true), REACHING_VIEW);

        assert_eq!(highest(&summaries[0]), Some(20.0));
        assert_eq!(read_at(summaries[0].maximum), None);
    }

    #[test]
    fn a_guide_line_of_a_stacked_chart_keeps_its_own_reach() {
        // Goal: a line drawn over a stack rather than in it, as installed memory is, reads for
        // itself.
        // Method: the same line taken out of the stack, and read the summary.
        let mut panel = reaching_panel(true);
        panel.lines[0].stack = Some(false);

        let summaries = chart_summaries(&panel, REACHING_VIEW);

        assert_eq!(highest(&summaries[0]), Some(95.0));
    }

    /// A chart of `values` a second apart from 1,000, across the 900 seconds from `first`, each
    /// naming its reading.
    fn clocked_panel(first: u64, values: &[Option<f32>]) -> crate::data::Panel {
        let mut panel: crate::data::Panel = serde_json::from_value(serde_json::json!({
            "id": "cpu", "title": "CPU", "unit": "%",
            "lines": [{"name": "All cores", "color": "#5794f2", "values": values}]}))
        .unwrap();
        let window = TimeWindow { first, span: 900 };
        let seconds = (0..values.len()).map(|index| 1000 + u64::try_from(index).unwrap());
        panel.window = Some(window);
        panel.positions = Some(
            seconds
                .clone()
                .map(|second| {
                    let offset = f64::from(u32::try_from(second).unwrap())
                        - f64::from(u32::try_from(first).unwrap());
                    num_traits::ToPrimitive::to_f32(&((offset + 0.5) / 900.0)).unwrap()
                })
                .collect(),
        );
        panel.places = Some(seconds.map(place_at).collect());
        panel
    }

    #[test]
    fn a_peak_of_one_second_is_its_lines_maximum_at_every_offset() {
        // Goal: a spike one second long is its line's maximum in the table at whatever second of
        // a minute it falls.
        // Method: a steady line with one peak at each second of a minute, and read each summary.
        for peak in 0..60_usize {
            let mut values = vec![Some(10.0); 900];
            values[peak] = Some(95.0);
            let panel = clocked_panel(1000, &values);

            let summaries = chart_summaries(&panel, panel.window);

            assert_eq!(highest(&summaries[0]), Some(95.0), "peak {peak}");
            assert_eq!(
                read_at(summaries[0].maximum),
                Some(1000 + u64::try_from(peak).unwrap()),
                "peak {peak}"
            );
        }
    }

    #[test]
    fn a_panel_that_names_no_readings_gives_a_maximum_and_nothing_to_hold() {
        // Goal: a hold names a reading, so a chart that names none says what it reached and offers
        // no control.
        // Method: a chart with a clock and no places, and read the summary.
        let mut panel = clocked_panel(1000, &[Some(1.0), Some(9.0), Some(2.0)]);
        panel.places = None;

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(highest(&summaries[0]), Some(9.0));
        assert_eq!(read_at(summaries[0].maximum), None);
    }

    #[test]
    fn a_reading_before_the_window_counts_in_no_summary() {
        // Goal: the table says it reads the samples in the visible chart, and a chart holds
        // readings before its window for its first point's mean, so a peak there is no maximum
        // to hold.
        // Method: a window that starts two seconds after a higher reading, and read the summary.
        let panel = clocked_panel(1002, &[Some(95.0), Some(5.0), Some(7.0)]);

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(highest(&summaries[0]), Some(7.0));
        assert_eq!(read_at(summaries[0].maximum), Some(1002));
        assert_eq!(summaries[0].mean, Some(6.0));
        assert_eq!(summaries[0].available, 2);
        assert_eq!(summaries[0].total, 2);
    }

    #[test]
    fn a_reading_after_the_window_counts_in_no_summary() {
        // Goal: a narrowed range keeps the readings past it, and narrowing is how a second spike
        // is found, so a higher reading past the window must not hide the one inside it.
        // Method: a window whose last second is 1,000, a reading the plot paints a hair beyond it
        // and one further on, and read the summary.
        let panel = clocked_panel(101, &[Some(7.0), Some(95.0), Some(96.0)]);

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(highest(&summaries[0]), Some(7.0));
        assert_eq!(read_at(summaries[0].maximum), Some(1000));
        assert_eq!(summaries[0].mean, Some(51.0));
        assert_eq!(summaries[0].available, 2);
        assert_eq!(summaries[0].total, 2);
    }

    #[test]
    fn a_reading_a_hair_before_the_window_is_no_maximum_to_hold() {
        // Goal: the plot paints a reading a hair before its window, and a hold on it would move
        // the charts, which keep the window they showed when the hold began.
        // Method: a higher reading in the second before the window, and read the summary.
        let panel = clocked_panel(1001, &[Some(9.0), Some(5.0)]);

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(highest(&summaries[0]), Some(5.0));
        assert_eq!(read_at(summaries[0].maximum), Some(1001));
        assert_eq!(summaries[0].mean, Some(7.0));
    }

    #[test]
    fn a_reach_that_names_a_reading_past_the_window_is_no_maximum() {
        // Goal: a stretch can start inside the window and peak after it, and a hold there would
        // leave the window the charts show.
        // Method: a point inside the window whose reach names a reading past its last second.
        let mut panel = clocked_panel(1000, &[Some(10.0), Some(20.0)]);
        panel.lines[0].extremes = Some(
            vec![
                Some(LineReach {
                    high: 95.0,
                    peak: place_at(2_000),
                }),
                None,
            ]
            .into(),
        );

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(highest(&summaries[0]), Some(20.0));
        assert_eq!(read_at(summaries[0].maximum), Some(1001));
    }

    #[test]
    fn a_reach_that_began_before_the_window_gives_its_peak_inside_it() {
        // Goal: a stretch stands where its first second is, so a window that starts inside it
        // leaves its point off the plot and still holds its peak.
        // Method: a point before the window whose reach names a reading inside it.
        let mut panel = clocked_panel(1003, &[Some(10.0), Some(10.0), Some(10.0), Some(12.0)]);
        panel.lines[0].extremes = Some(
            vec![
                Some(LineReach {
                    high: 95.0,
                    peak: place_at(1_005),
                }),
                None,
                None,
                None,
            ]
            .into(),
        );

        let summaries = chart_summaries(&panel, panel.window);

        assert_eq!(highest(&summaries[0]), Some(95.0));
        assert_eq!(read_at(summaries[0].maximum), Some(1_005));
    }
}
