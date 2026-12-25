//! The board, which draws each module where the layout places it and leaves out those scrolled out
//! of view, so a tall board costs what its visible part costs.
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, KeyDownEvent, Pixels, SharedString, Stateful,
    Window, div, point, prelude::*, px, rgb, size,
};
use num_traits::ToPrimitive;
use serde_json::Value;

use super::edit_view::REMOVE_ROOM;
use super::{ChartLook, chart_cursor, chart_line_value};
use crate::chart_axes::clock;
use crate::charts;
use crate::charts::board::BoardForm;
use crate::charts::condense::{self, Condense};
use crate::charts::facts::line_mean;
use crate::charts::trend::{SpanRead, span_read};
use crate::data::Panel;
use crate::live_board::{
    FACTS_HEIGHT, Frame, Grid, KEY_BESIDE_WIDTH, KEY_ROW, Key, Keyed, MODULE_PADDING,
    MODULE_RADIUS, Module, TIME_HEIGHT, frame, ink, names_fit, tall, text_width,
};
use crate::live_board_bar::board_span_text;
use crate::live_board_format::{ChartFormat, Format, reads_little};
use crate::live_dashboard::{LOADING, LiveDashboard};
use crate::live_dashboards::Shipped;
use crate::live_graphs::{Drawing, Graph, NamedReading};
use crate::live_plot::Look;
use crate::live_projection::{AppKeyed, BOARD_PANELS_MAX};
use crate::time_range::Range;

/// How far past the window's edge a module is drawn, so one scrolled in is never blank.
const VIEW_MARGIN: f32 = 60.0;
/// How tall the word in place of a dashboard's modules stands.
const EMPTY_HEIGHT: f32 = 320.0;
const LABEL_LINE: f32 = 16.0;
/// A line of a row's name and its reading, which stand closer.
const ROWS_LINE: f32 = 14.0;
const LABEL_GAP: f32 = 6.0;
const TOOLTIP_WIDTH: f32 = 216.0;
/// How wide a tooltip's column of averages stands, room for its title and what parts the two.
const TOOLTIP_AVERAGE_WIDTH: f32 = 80.0;
const HEADING_GAP: f32 = 8.0;
const TITLE_PADDING: f32 = 5.0;
const KEY_ROW_GAP: f32 = 8.0;
/// The line over the row of facts.
const FACTS_BORDER: f32 = 1.0;
const SWATCH_GAP: f32 = 5.0;
const SWATCH_WIDTH: f32 = 8.0;
const SWATCH_LINE_WIDTH: f32 = 10.0;
const KEY_TEXT_SIZE: f32 = 11.0;
const TITLE_SIZE: f32 = 13.0;
/// What stands between a name and its reading.
const READING_GAP: f32 = 8.0;
const READING_SIZE: f32 = 12.0;
/// What stands in place of the readings of a process that had not started or had exited.
const NOT_RUNNING: &str = "Not running";
/// What a part of a module that shows only under the pointer follows.
const MODULE_GROUP: &str = "board-module";
/// The most lines a board's chart draws.
const LINES_MAX: usize = 16;
/// What macOS calls the performance levels of the newest Macs, the fastest first.
const LEVELS: [&str; 2] = ["Super", "Performance"];

/// What a chart's module says beside its plot.
struct ChartText {
    /// The whole chart's reading, none where each line has its own in the key.
    reading: Option<String>,
    keys: Vec<KeyText>,
    /// What macOS says of the same resource that the chart does not draw, as the row under the
    /// chart gives it.
    facts: Option<Vec<(String, String)>>,
}

struct KeyText {
    name: String,
    color: u32,
    reading: String,
    /// The App it names, none for a line of the Mac, of several Apps or of programs.
    app: Option<AppKeyed>,
}

impl LiveDashboard {
    pub(crate) fn board_shown(&self) -> bool {
        Shipped::of(&self.request.route).is_some()
            && !self.settings.open
            && !self.inspecting_processes()
    }

    /// Shows `dashboard` in place of the one the page shows. Its charts wait for a read, as those
    /// of a page just turned to do.
    #[cfg(feature = "automation")]
    pub(crate) fn board_show(
        &mut self,
        dashboard: crate::live_graphs::Dashboard,
        cx: &mut Context<Self>,
    ) {
        self.edit_finish(crate::live_dashboard::Ending::Done);
        self.board.dashboard = dashboard;
        self.files_chart_unread();
        self.submit();
        cx.notify();
    }

    /// Notes how far the page is scrolled and how much of it shows before its list draws the
    /// board, since the list cannot be asked while it draws.
    pub(crate) fn board_measure_scroll(&mut self) {
        self.board.scrolled = self.list.logical_scroll_top().offset_in_item;
        self.board.view = self.list.viewport_bounds().size.height;
    }

    pub(crate) fn board(&self, cx: &mut Context<Self>) -> AnyElement {
        let top = self.board.scrolled - px(VIEW_MARGIN);
        let bottom = self.board.scrolled + self.viewport_size.height + px(VIEW_MARGIN);
        let visible = |bounds: Bounds<Pixels>| bounds.bottom() > top && bounds.top() < bottom;
        // While the user arranges the modules, one out of view stays in the keyboard's way.
        let mut modules = self.board_bounds(cx);
        modules.retain(|(_, bounds)| self.edit().is_some() || visible(*bounds));
        let empty = self.board_empty_notice();

        div()
            .id("board")
            .debug_selector(|| "row:board".into())
            .relative()
            .w_full()
            .h(self.edit_height())
            .font_features(gpui::FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
            .text_size(px(12.0))
            .line_height(px(LABEL_LINE))
            .text_color(rgb(ink::TEXT))
            .children(self.edit_behind(cx))
            .children(empty)
            .children(
                modules.into_iter().map(|(module, bounds)| {
                    self.board_module(module, (bounds, visible(bounds)), cx)
                }),
            )
            .into_any_element()
    }

    /// Where each module is drawn, the one the pointer holds last, over the others.
    fn board_bounds(&self, cx: &Context<Self>) -> Vec<(Module, Bounds<Pixels>)> {
        let modules = self.board_modules();
        let grid = self.board_grid(&modules);
        let modules = modules.into_iter();
        let Some(edit) = self.edit() else {
            return modules
                .map(|(module, place)| (module, grid.bounds(place)))
                .collect();
        };
        let now = cx.background_executor().now();
        let mut bounds: Vec<_> = modules
            .map(|(module, _)| {
                let bounds = self.edit_bounds(&module, now);
                (module, bounds)
            })
            .collect();
        bounds.sort_by_key(|(module, _)| edit.holds(module).is_some());
        bounds
    }

    /// What a dashboard without modules says in their place.
    fn board_empty_notice(&self) -> Option<Div> {
        if !self.board.dashboard.modules.is_empty() || self.simple_shown() {
            return None;
        }
        let text = if self.edit().is_some() {
            "Add a graph from the list at the right"
        } else {
            "This dashboard is empty. Edit it to add graphs."
        };
        let area = Bounds::new(
            point(px(0.0), px(0.0)),
            size(self.board_width(), px(EMPTY_HEIGHT)),
        );
        Some(board_notice(text, area))
    }

    fn board_module(
        &self,
        module: Module,
        (bounds, visible): (Bounds<Pixels>, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = match &module {
            Module::Chart(id) => id.clone(),
            Module::Apps => "board-apps".into(),
            Module::Parts => "simple-parts-module".into(),
            Module::Answer => "simple-answer".into(),
            Module::Flow => "board-flow".into(),
            Module::Happened => "board-happened".into(),
            Module::ThisMac => "board-this-mac".into(),
            Module::Sensors => "board-sensors".into(),
        };
        let shell = div()
            .id(name.clone())
            .debug_selector(move || format!("board-module:{name}"))
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .group(MODULE_GROUP)
            .rounded(px(MODULE_RADIUS))
            .overflow_hidden();
        // The list and the sentence stand on the window itself.
        if module == Module::Parts {
            return shell
                .child(self.simple_parts(bounds.size, cx))
                .into_any_element();
        }
        if module == Module::Answer {
            return shell
                .child(self.simple_answer(bounds.size))
                .into_any_element();
        }

        let shell = self.edit_lifted(shell.bg(rgb(ink::MODULE)), &module);
        let over = self.edit_over(&module, cx);
        if !visible {
            return shell.children(over).into_any_element();
        }
        match module {
            Module::Parts | Module::Answer => unreachable!("neither has a panel of its own"),
            Module::Apps => shell.child(self.board_table(bounds.size.width, cx)),
            Module::Flow => shell.child(self.flow(bounds.size, cx)),
            Module::Happened => shell.child(self.happened(bounds.size, cx)),
            Module::ThisMac => shell.child(self.this_mac(bounds.size.width, cx)),
            Module::Sensors => shell.child(self.sensors(bounds.size.width, cx)),
            Module::Chart(id) => match self.board_panel(&id) {
                Some(panel) => shell.children(self.board_chart(panel, bounds.size, cx)),
                None => shell,
            },
        }
        .children(over)
        .into_any_element()
    }

    pub(super) fn board_panel(&self, id: &str) -> Option<&Rc<Panel>> {
        self.panels
            .iter()
            .take(BOARD_PANELS_MAX)
            .find(|panel| panel.id == id)
    }

    /// How the graph `id` gives its readings.
    pub(super) fn board_format(&self, id: &str) -> Format {
        self.board_graph(id).units().format
    }

    /// How `panel` says its readings.
    pub(super) fn board_chart_format(&self, panel: &Panel) -> ChartFormat {
        ChartFormat {
            format: self.board_format(&panel.id),
            alone: panel.board.alone,
        }
    }

    fn board_graph(&self, id: &str) -> &Graph {
        let Some(graph) = self.board_graphs().graph(id) else {
            unreachable!("a board draws no graph {id}");
        };
        graph
    }

    /// Whether the module of the graph `id` stands tall enough on `grid` to say more than a small
    /// one does.
    fn board_tall(&self, id: &str, grid: Grid) -> bool {
        let modules = self.board_modules();
        let mut places = modules.iter();
        places.any(|(module, place)| {
            let shown = matches!(module, Module::Chart(chart) if chart == id);
            shown && tall(grid.bounds(*place).size.height)
        })
    }

    /// Whether a module in the same row and as tall as graph `id` names its lines
    /// between its heading and its plot.
    fn board_row_keyed(&self, id: &str) -> bool {
        let modules = self.board_modules();
        let of = |module: &Module, id: &str| matches!(module, Module::Chart(chart) if chart == id);
        let Some((_, place)) = modules.iter().find(|(module, _)| of(module, id)) else {
            return false;
        };

        let beside = modules
            .iter()
            .filter(|(_, other)| (other.row, other.rows) == (place.row, place.rows));
        let mut charts = beside.filter_map(|(module, place)| match module {
            Module::Chart(id) => Some((self.board_panel(id)?, *place)),
            _ => None,
        });
        let grid = self.board_grid(&modules);
        charts.any(|(panel, place)| {
            let module = grid.bounds(place).size;
            frame(module, keyed(panel), false).key == Key::Row
        })
    }

    /// What stands in the plot of `panel` in place of lines, none where they need no word.
    pub(super) fn board_chart_notice(&self, panel: &Panel) -> Option<&str> {
        if let Drawing::Refused(reason) = &self.board_graph(&panel.id).drawing {
            return Some(reason);
        }
        if self.board_awaits(&panel.id) {
            return self.board_waits_long().then_some(LOADING);
        }

        if !self.board_unread(panel) {
            return None;
        }
        let absent = panel.lines.iter().any(|line| !line.absent.is_empty());
        Some(if absent { NOT_RUNNING } else { "No readings" })
    }

    fn board_chart(
        &self,
        panel: &Rc<Panel>,
        module: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let ChartLook {
            index,
            cursor,
            inspection,
            time,
        } = self.chart_look(panel);
        let mut text = self.board_chart_text(panel, index);
        let mut frame = frame(module, keyed(panel), text.facts.is_some());
        if self.board_row_keyed(&panel.id) {
            frame = frame.level_with_key_row();
        }
        let levels = self.board_levels_beside((panel, frame.plot), index);
        if !levels.is_empty() {
            text.reading = None;
        }

        let mut shown =
            crate::live_plot::Shown::new(Rc::clone(panel), inspection, frame.plot.size.width, time);
        // A plot with the room labels more of its axis than the ends.
        let grid = self.board_grid(&self.board_modules());
        if self.simple_shown() || self.board_tall(&panel.id, grid) {
            shown.look = Look::Tall;
        }
        shown.edge = self.plots.left_edge(&shown, cx);
        let (plot, measured) = self.plots.plot(shown, cx);
        let area = plot_area(frame.plot);
        let chart = div()
            .absolute()
            .left(area.left())
            .top(area.top())
            .w(area.size.width)
            .h(area.size.height)
            .child(plot)
            .child(chart_cursor(
                Rc::clone(&measured),
                cursor,
                self.chart_hover.clone(),
            ))
            .children(self.board_tooltip((panel, measured.rest()), (index, cursor), cx));
        // A chart being arranged is not read, so neither the pointer nor the keyboard stops at it.
        let chart = if self.edit().is_some() {
            chart.into_any_element()
        } else {
            self.chart_events(chart, measured, panel, cx)
                .into_any_element()
        };
        let heading = self.board_chart_heading(panel, &text, (&frame, module.width), cx);
        let facts = text.facts.as_deref().map(board_facts);

        let mut parts = vec![heading.into_any_element(), chart];
        let axis = self.board_axis((panel, &levels), (frame.plot, module.width), cx);
        parts.extend(axis.map(IntoElement::into_any_element));
        let keys = (text.keys.as_slice(), keyed(panel));
        let key = self.board_key(&panel.id, keys, (&frame, module.width), cx);
        parts.extend(key.map(IntoElement::into_any_element));
        parts.extend(facts.map(IntoElement::into_any_element));
        if let Some(notice) = self.board_chart_notice(panel) {
            parts.push(board_notice(notice, frame.plot).into_any_element());
        }
        parts
    }

    /// What stands left of the plot of `panel`: the names of its rows, or the limits of its values,
    /// none where it draws no line.
    fn board_axis(
        &self,
        (panel, levels): (&Panel, &[(&str, String)]),
        (plot, module_width): (Bounds<Pixels>, Pixels),
        cx: &Context<Self>,
    ) -> Option<Div> {
        if matches!(keyed(panel), Keyed::States | Keyed::Cores) {
            return Some(board_rows((panel, levels), plot));
        }
        if panel.lines.is_empty() {
            return None;
        }
        let scale = self.plots.scale(&panel.id, cx)?;
        let format = self.board_format(&panel.id);
        Some(board_limits((panel, format), scale, (plot, module_width)))
    }

    /// The heading of a chart's module `width` wide. Its title opens the chart's Data table, except
    /// while the modules are arranged, when a button that removes the module stands at its end.
    fn board_chart_heading(
        &self,
        panel: &Rc<Panel>,
        text: &ChartText,
        (frame, width): (&Frame, Pixels),
        cx: &Context<Self>,
    ) -> Div {
        if self.edit().is_none() {
            let heading = heading_row().child(Self::board_title(panel, cx));
            return board_heading(heading, (panel, text), (frame, width));
        }

        let heading = module_heading(&panel.title)
            .right(px(REMOVE_ROOM))
            .overflow_hidden();
        board_heading(heading, (panel, text), (frame, width - px(REMOVE_ROOM)))
    }

    /// The title of `panel`, which opens its Data table.
    fn board_title(panel: &Rc<Panel>, cx: &Context<Self>) -> Stateful<Div> {
        let open = |panel: &Rc<Panel>| {
            let panel = Rc::clone(panel);
            move |page: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                page.open_chart_inspector(&panel, window, cx);
            }
        };
        let (pressed, keyed) = (open(panel), open(panel));
        let name = format!("board-title:{}", panel.id);
        heading_title(&panel.title)
            .id(SharedString::from(name.clone()))
            .debug_selector(move || name)
            .role(gpui::Role::Button)
            .aria_label(format!("Data of {}", panel.title))
            .px(px(TITLE_PADDING))
            .mx(px(-TITLE_PADDING))
            .rounded(px(5.0))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .hover(|style| style.bg(rgb(ink::SELECTED)))
            .on_click(cx.listener(move |page, _, window, cx| pressed(page, window, cx)))
            .on_key_down(cx.listener(move |page, event: &KeyDownEvent, window, cx| {
                if ["enter", "space"].contains(&event.keystroke.key.as_str()) {
                    keyed(page, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
    }

    /// Whether the recording holds nothing of what `panel` draws, once the files were read. A Mac
    /// without a battery has no battery reading, and an empty plot alone would not say so.
    fn board_unread(&self, panel: &Panel) -> bool {
        self.files_summary().is_some()
            && self.files_drew(panel)
            && !panel.lines.is_empty()
            && panel
                .lines
                .iter()
                .all(|line| line.values.iter().all(Option::is_none))
    }

    /// What `line` of `panel` reads beside the plot: its point at `index`, the newest second where
    /// the page follows it and a point is the mean of many, or the mean of a range that names no
    /// moment.
    pub(crate) fn board_value(
        &self,
        panel: &Panel,
        line: usize,
        index: Option<usize>,
    ) -> Option<f32> {
        if self.board_averages() {
            return line_mean(panel, line);
        }
        let name = &panel.lines.get(line)?.name;
        match self.files_board_now(&panel.id, name) {
            Some(now) => now.values.last().copied().flatten(),
            None => self.chart_line_shown(panel, line, index).0,
        }
    }

    /// Whether `line` of `panel` has no reading where `board_value` looks because the process it
    /// draws alone was not running then.
    fn board_absent(&self, panel: &Panel, line: usize, index: Option<usize>) -> bool {
        let Some(series) = panel.lines.get(line).filter(|_| panel.board.alone) else {
            return false;
        };
        if self.board_averages() {
            return !series.absent.is_empty() && series.values.iter().all(Option::is_none);
        }
        if let Some(now) = self.files_board_now(&panel.id, &series.name) {
            let newest = now.values.len().checked_sub(1);
            return newest.is_some_and(|newest| now.absent_at(newest));
        }
        if let Some(apart) = self.files_board_apart(&panel.id, &series.name) {
            return apart.absent;
        }
        index.is_some_and(|index| series.absent_at(index))
    }

    fn board_chart_text(&self, panel: &Panel, index: Option<usize>) -> ChartText {
        let format = self.board_chart_format(panel);
        let keyed = keyed(panel);
        let value = |line| self.board_value(panel, line, index);
        let reading = match keyed {
            _ if panel.lines.is_empty() || self.board_awaits(&panel.id) => None,
            Keyed::Alone => Some(format.reading(value(0))),
            Keyed::Singled if self.board_absent(panel, 0, index) => {
                Some(self.board_whole_when(panel, NOT_RUNNING.into()))
            }
            Keyed::Singled => Some(self.board_whole(panel, value(0))),
            Keyed::Stacked(layers) => Some(self.board_whole(panel, value(layers))),
            Keyed::Cores => Some(self.board_levels_reading(panel, index)),
            Keyed::Layered | Keyed::Mirrored | Keyed::Crossing(_) | Keyed::States => None,
        };
        let named = match keyed {
            Keyed::Alone | Keyed::Cores => 0,
            Keyed::Singled => 1,
            Keyed::Stacked(layers) => layers,
            // A state has no mean over a range that names no second.
            Keyed::States if self.board_averages() => 0,
            Keyed::Layered | Keyed::Mirrored | Keyed::Crossing(_) | Keyed::States => {
                panel.lines.len()
            }
        };
        let keys = panel.lines.iter().take(named).enumerate();
        let mut keys: Vec<_> = keys
            .map(|(line, series)| {
                let value = value(line);
                let state = line_state(panel, line, value);
                KeyText {
                    name: series.name.clone(),
                    color: line_color(panel, line, value),
                    reading: state.unwrap_or_else(|| format.short(value)),
                    app: self.board_app_at(&panel.id, line).cloned(),
                }
            })
            .collect();
        // The line to read first draws last, so that it stands over the others.
        if matches!(keyed, Keyed::Crossing(_)) {
            keys.reverse();
        }
        ChartText {
            reading,
            keys,
            // They are the whole Mac's, which a graph of one App doesn't draw.
            facts: self
                .board_chart_facts(self.board_graph(&panel.id))
                .filter(|_| !self.simple_shown() && keyed != Keyed::Singled),
        }
    }

    /// What the row under `graph` says of the second or the range its readings are of, none for a
    /// graph without one.
    fn board_chart_facts(&self, graph: &Graph) -> Option<Vec<(String, String)>> {
        if graph.facts.is_empty() {
            return None;
        }
        let summary = self.shown_summary();
        let averages = if self.board_averages() {
            self.files_board_facts_range(graph)
        } else {
            None
        };
        let at_second = &summary["facts"][&graph.id];
        let facts = graph.facts.iter().enumerate().map(|(index, fact)| {
            let units = fact.reading.units;
            let value = match &averages {
                Some(averages) => averages[index],
                None => at_second[index].as_f64(),
            };
            let value = value.and_then(|value| (value / f64::from(units.divisor)).to_f32());
            (fact_name(fact, summary), units.format.fact(value))
        });
        Some(facts.collect())
    }

    /// How busy the cores of each performance level were, after its name.
    fn board_levels_read<'a>(
        &self,
        panel: &'a Panel,
        index: Option<usize>,
    ) -> Vec<(&'a str, String)> {
        let levels = core_levels(panel);
        let mut first = 0;
        let means = levels.iter().map(|level| {
            let cores = first..first + level.cores;
            first = cores.end;
            let read: Vec<f32> = cores
                .filter_map(|core| self.board_value(panel, core, index))
                .collect();
            let count = read.len().to_f32().filter(|count| *count > 0.0);
            let mean = count.map(|count| read.iter().sum::<f32>() / count);
            (level.name.as_str(), Format::Percent.short(mean))
        });
        means.collect()
    }

    /// What each performance level reads under its name beside its rows in `plot`, none where they
    /// stand too low for two lines and the heading has the readings.
    fn board_levels_beside<'a>(
        &self,
        (panel, plot): (&'a Panel, Bounds<Pixels>),
        index: Option<usize>,
    ) -> Vec<(&'a str, String)> {
        if self.board_awaits(&panel.id) || !levels_tall(panel, plot) {
            return Vec::new();
        }
        self.board_levels_read(panel, index)
    }

    /// The readings of the performance levels in one line, as `Super 40%, Performance 13%`.
    fn board_levels_reading(&self, panel: &Panel, index: Option<usize>) -> String {
        let read = self.board_levels_read(panel, index).into_iter();
        let read = read.map(|(name, reading)| format!("{name} {reading}"));
        read.collect::<Vec<_>>().join(", ")
    }

    /// The reading of the whole Mac or of the one singled out, against all the Mac has where that
    /// has an end.
    fn board_whole(&self, panel: &Panel, value: Option<f32>) -> String {
        let format = self.board_chart_format(panel);
        if value.is_none() {
            return format.reading(value);
        }

        let reading = match panel.board.all {
            Some(all) => {
                let all = format.format.limit(all.top, true);
                format!("{} of {all}", format.short(value))
            }
            None => format.reading(value),
        };
        self.board_whole_when(panel, reading)
    }

    /// `reading`, which the heading of `panel` gives, with when it was taken.
    fn board_whole_when(&self, panel: &Panel, reading: String) -> String {
        // Only a graph arranged large says when. One a tall window alone makes large has others as
        // large around it, which would all repeat the same second.
        if self.board_tall(&panel.id, Grid::of(self.board_width())) {
            return format!("{reading} {}", self.board_when());
        }
        reading
    }

    /// The names of a chart's lines in one row under its heading.
    fn board_key_row(
        &self,
        chart: &str,
        (keys, keyed): (&[KeyText], Keyed),
        width: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let shape = swatch_of(keyed);
        let swatch = match shape {
            Swatch::Area => SWATCH_WIDTH,
            Swatch::Line => SWATCH_LINE_WIDTH,
        };
        let room = f32::from(width) - 2.0 * MODULE_PADDING + KEY_ROW_GAP;
        let text = |text: &str| text_width(text, KEY_TEXT_SIZE);
        let names: Vec<f32> = keys.iter().map(|key| text(&key.name)).collect();
        let beside = swatch + SWATCH_GAP + KEY_ROW_GAP;
        let read = keys.iter().map(|key| text(&key.reading) + SWATCH_GAP);
        let read: Vec<f32> = read.map(|reading| reading + beside).collect();
        // A short chart by App has room for the names alone. The tooltip has the readings too, and
        // a line has its name nowhere else, so the readings go before a name does.
        let read = names_fit(&names, &read, room);
        let readings = !matches!(keyed, Keyed::Stacked(_) | Keyed::Singled) && read.0 == keys.len();
        let (shown, name_max) = if readings {
            read
        } else {
            names_fit(&names, &vec![beside; names.len()], room)
        };
        let name_max = px(name_max);

        div()
            .absolute()
            .left(px(MODULE_PADDING))
            .right(px(MODULE_PADDING))
            .top(px(30.0))
            .h(px(LABEL_LINE))
            .flex()
            .gap(px(KEY_ROW_GAP))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(KEY_TEXT_SIZE))
            .children(keys[..shown].iter().map(|key| {
                if readings {
                    key_with_reading(chart, key, (shape, name_max)).into_any_element()
                } else {
                    let inline = key_inline(key, (shape, name_max));
                    self.board_single_press(inline, key_press(key), cx)
                }
            }))
    }

    fn board_key(
        &self,
        chart: &str,
        (keys, keyed): (&[KeyText], Keyed),
        (frame, width): (&Frame, Pixels),
        cx: &Context<Self>,
    ) -> Option<Div> {
        let rows = |wide: Pixels| {
            keys.iter().map(move |key| {
                let named =
                    named_reading((&key.name, key.color, Swatch::Area), key.reading.clone())
                        .debug_selector(|| key_selector(chart, key))
                        .w(wide)
                        .h(px(KEY_ROW));
                self.board_single_press(named, key_press(key), cx)
            })
        };
        match frame.key {
            Key::None => None,
            Key::Row => Some(self.board_key_row(chart, (keys, keyed), width, cx)),
            Key::Below { columns } => {
                let gap = 16.0;
                let gaps = gap * f32::from(columns - 1);
                let column = (width - px(2.0 * MODULE_PADDING + gaps)) / f32::from(columns);
                Some(
                    div()
                        .absolute()
                        .left(px(MODULE_PADDING))
                        .right(px(MODULE_PADDING - 1.0))
                        .top(frame.plot.bottom() + px(TIME_HEIGHT))
                        .flex()
                        .flex_wrap()
                        .gap_x(px(gap))
                        .children(rows(column)),
                )
            }
            Key::Beside => Some(
                div()
                    .absolute()
                    .right(px(MODULE_PADDING))
                    .top(frame.plot.top() - px(LABEL_LINE / 2.0))
                    .w(px(KEY_BESIDE_WIDTH))
                    .children(rows(px(KEY_BESIDE_WIDTH))),
            ),
        }
    }

    /// Whether the user points at a second or picked one. A range picked or a pause names none,
    /// so the table then keeps the means over the range.
    pub(crate) fn board_second_named(&self) -> bool {
        self.preview.is_some() || self.displayed_pin().is_some()
    }

    /// Whether the readings beside the charts are averages over the range: it ends where the user
    /// put its end, and they named no second of it. A pause has the second it stopped at.
    fn board_averages(&self) -> bool {
        matches!(self.displayed_range(), Range::Between { .. })
            && !self.board_second_named()
            && !self.following_live_charts()
    }

    /// When the readings beside the charts were taken.
    pub(super) fn board_when(&self) -> String {
        if self.board_averages() {
            return "on average".into();
        }
        if !self.board_second_named() && self.following_live_charts() {
            return "now".into();
        }
        if let Some(span) = self.files_pointed_span() {
            return format!("on average, {}", board_span_text(&span));
        }
        self.shown_second()
            .map_or_else(String::new, |second| format!("at {}", clock(second, true)))
    }

    /// When This Mac's facts and its sensors were read. Over a long range they follow the pointer
    /// once it rests.
    pub(super) fn board_readouts_when(&self) -> String {
        if !self.board_second_named() {
            return self.board_when();
        }
        match self.readouts_second() {
            None if self.following_live_charts() => "now".into(),
            read => {
                let read = read.or_else(|| self.files_newest_second());
                read.map_or_else(String::new, |second| format!("at {}", clock(second, true)))
            }
        }
    }

    /// What a screen reader reads of a board's chart, and a command replies with.
    pub(super) fn board_chart_reading(&self, panel: &Panel, index: Option<usize>) -> String {
        let text = self.board_chart_text(panel, index);
        let keys = text.keys.into_iter();
        let keys = keys.map(|key| format!("{} {}", key.name, key.reading));
        text.reading
            .into_iter()
            .chain(keys)
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The lines of `panel`, painted at `bounds`, a tooltip lists: the one the pointer is on, then
    /// the others from the uppermost down. Of the cores it names only the one the pointer is on,
    /// or the busiest where a key moved the cursor.
    fn board_tooltip_lines(
        &self,
        (panel, bounds): (&Panel, Bounds<Pixels>),
        index: Option<usize>,
        cx: &gpui::App,
    ) -> Vec<usize> {
        let lines = 0..panel.lines.len().min(LINES_MAX);
        let mut listed: Vec<usize> = match keyed(panel) {
            Keyed::Cores => {
                let plot = charts::plot_bounds(bounds);
                let levels = core_levels(panel);
                let pointed = self
                    .chart_pointer
                    .and_then(|pointer| charts::cores::core_at(plot, levels, pointer.y));
                let busy = |core: &usize| chart_line_value(panel, *core, index).unwrap_or(0.0);
                let busiest = (0..panel.lines.len()).max_by(|a, b| busy(a).total_cmp(&busy(b)));
                pointed.or(busiest).into_iter().collect()
            }
            Keyed::States => lines.collect(),
            // The rows stand as the layers do, the whole over the layers it is made of.
            _ => lines.rev().collect(),
        };
        let now = cx.background_executor().now();
        let pointed = self
            .chart_pointer
            .and_then(|pointer| self.plots.pointed_line(&panel.id, pointer, now, cx));
        if let Some(pointed) = pointed {
            listed.sort_by_key(|line| *line != pointed);
        }
        listed
    }

    /// The lines a tooltip of `panel`, painted at `bounds`, lists from the top down, each with
    /// its reading of `index` and, on a chart that draws means, its mean around `second`.
    fn board_tooltip_rows(
        &self,
        (panel, bounds): (&Panel, Bounds<Pixels>),
        (index, second): (Option<usize>, u64),
        cx: &gpui::App,
    ) -> Vec<TooltipRow> {
        let format = self.board_chart_format(panel);
        let lines = self.board_tooltip_lines((panel, bounds), index, cx);
        let rows = lines.into_iter().map(|line| {
            let value = self.chart_line_shown(panel, line, index).0;
            let reading = if self.board_absent(panel, line, index) {
                NOT_RUNNING.into()
            } else {
                line_state(panel, line, value).unwrap_or_else(|| format.in_column(value))
            };
            let average = self.board_tooltip_average((panel, line), second, cx);
            let average = average.map(|read| (read.seconds, format.in_column(Some(read.mean))));
            TooltipRow {
                line,
                value,
                reading,
                average,
            }
        });
        rows.collect()
    }

    /// The rows of the tooltip the page shows, from the top down, none while it shows none.
    #[cfg(feature = "automation")]
    pub(crate) fn board_tooltip_shown(&self, cx: &gpui::App) -> Option<Vec<String>> {
        let panel = self.board_tooltip_panel()?;
        let bounds = self.plots.rest(&panel.id, cx)?;
        let index = self.chart_inspection_index(panel);
        let at = (index, self.reading_target()?.second);
        let rows = self.board_tooltip_rows((panel, bounds), at, cx);
        let named = |row: &TooltipRow| format!("{} {}", panel.lines[row.line].name, row.reading);
        Some(rows.iter().map(named).collect())
    }

    /// The averages the tooltip the page shows gives beside its rows, under their title, none
    /// where it gives none.
    #[cfg(feature = "automation")]
    pub(crate) fn board_tooltip_averages_shown(&self, cx: &gpui::App) -> Option<Value> {
        let panel = self.board_tooltip_panel()?;
        let bounds = self.plots.rest(&panel.id, cx)?;
        let index = self.chart_inspection_index(panel);
        let at = (index, self.reading_target()?.second);
        let rows = self.board_tooltip_rows((panel, bounds), at, cx);
        let title = tooltip_averages_title(&rows)?;
        let averages = rows.iter().map(|row| {
            let average = row.average.as_ref();
            average.map(|(_, average)| average.as_str())
        });
        Some(serde_json::json!({"title": title, "rows": averages.collect::<Vec<_>>()}))
    }

    /// When the readings of the tooltip the page shows were taken, and what stands once over its
    /// rows, none while the page shows none.
    #[cfg(feature = "automation")]
    pub(crate) fn board_tooltip_times_shown(&self) -> (Option<String>, Option<String>) {
        let shown = self.board_tooltip_panel().zip(self.reading_target());
        let times = shown.map(|(panel, target)| self.board_tooltip_times(panel, target.second));
        let (when, over) = times.unzip();
        (when, over.flatten())
    }

    /// The chart whose tooltip the page shows, none while it shows none.
    #[cfg(feature = "automation")]
    fn board_tooltip_panel(&self) -> Option<&Rc<Panel>> {
        let id = self.reading_target_source()?;
        self.panels.iter().find(|panel| panel.id == id.as_ref())
    }

    /// What the tooltip the page shows says of the highest reading under it, none where it says
    /// nothing of it.
    #[cfg(feature = "automation")]
    pub(crate) fn board_tooltip_highest_shown(&self, cx: &gpui::App) -> Option<String> {
        let panel = self.board_tooltip_panel()?;
        self.board_tooltip_highest(panel, self.reading_target()?.second, cx)
    }

    fn board_tooltip(
        &self,
        (panel, bounds): (&Panel, Bounds<Pixels>),
        (index, fraction): (Option<usize>, Option<f32>),
        cx: &gpui::App,
    ) -> Option<Div> {
        if self.reading_target_source().map(SharedString::as_ref) != Some(panel.id.as_str()) {
            return None;
        }

        let second = self.reading_target()?.second;
        let rows = self.board_tooltip_rows((panel, bounds), (index, second), cx);
        let averages = tooltip_averages_title(&rows);
        let wider = averages.as_ref().map_or(0.0, |_| TOOLTIP_AVERAGE_WIDTH);
        let tooltip = div()
            .debug_selector(|| format!("chart-tooltip:{}", panel.id))
            .w(px(TOOLTIP_WIDTH + wider))
            .p(px(10.0))
            .shadow_md()
            .bg(rgb(ink::RAISED))
            .border_1()
            .border_color(rgb(ink::EDGE))
            .child(self.board_tooltip_title(panel, second, averages.as_deref()))
            .children(
                rows.into_iter()
                    .map(|row| tooltip_row(panel, row, averages.is_some())),
            )
            .children(
                self.board_tooltip_highest(panel, second, cx)
                    .map(|text| tooltip_note((panel, "highest"), text)),
            );

        self.tooltip_overlay(fraction?, tooltip).into()
    }

    /// The time the readings of a tooltip at `second` are of, and what stands over them: the unit
    /// they leave out, and that they are averages where they are of more than that second.
    fn board_tooltip_times(&self, panel: &Panel, second: u64) -> (String, Option<String>) {
        let unit = self.board_format(&panel.id).column_unit();
        let Some(span) = self.files_pointed_span() else {
            return (clock(second, true), unit.map(str::to_owned));
        };
        // The point of a graph of states is the highest of its seconds.
        let states = matches!(keyed(panel), Keyed::States);
        let over = unit.map_or_else(|| "average".into(), |unit| format!("average {unit}"));
        (board_span_text(&span), (!states).then_some(over))
    }

    /// A tooltip's top row: when its readings at `second` were taken, over them the unit they
    /// leave out, and over the averages what they are.
    fn board_tooltip_title(&self, panel: &Panel, second: u64, averages: Option<&str>) -> Div {
        let small = || div().text_size(px(11.0)).text_color(rgb(ink::LABEL));
        let (when, unit) = self.board_tooltip_times(panel, second);
        let averages = averages.map(|title| {
            let selector = format!("chart-tooltip-averages:{}:{title}", panel.id);
            small()
                .debug_selector(move || selector)
                .w(px(TOOLTIP_AVERAGE_WIDTH))
                .flex_shrink_0()
                .text_right()
                .child(title.to_owned())
        });
        div()
            .pb(px(6.0))
            .flex()
            .items_baseline()
            .child(
                div()
                    .flex_1()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(when),
            )
            .children(unit.map(|unit| small().flex_shrink_0().child(unit)))
            .children(averages)
    }

    /// Where line `line` of `panel` stands around `second` and over how many seconds it averages
    /// there. A tooltip's rows give the readings of the second, or over a long range of a stretch
    /// shorter than the line draws, which a line passes by where those beside it read otherwise.
    /// None where the rows are that mean, or the line draws something else.
    fn board_tooltip_average(
        &self,
        (panel, line): (&Panel, usize),
        second: u64,
        cx: &gpui::App,
    ) -> Option<SpanRead> {
        if panel.board.condense != Condense::Average {
            return None;
        }
        if matches!(keyed(panel), Keyed::States | Keyed::Cores) {
            return None;
        }
        let width = self.plots.last_width(&panel.id, cx)?;
        let newest = self.files_newest_second()?;
        span_read((panel, line), width, (newest, second))
    }

    /// The highest reading the drawn point around `second` averages, and when it was read, for the
    /// line a tooltip's notes speak of, since each line of a chart of many reached its own at
    /// another second. It leaves out the unit the rows leave out.
    fn board_tooltip_highest(&self, panel: &Panel, second: u64, cx: &gpui::App) -> Option<String> {
        let line = tooltip_line(panel)?;
        let width = self.plots.last_width(&panel.id, cx)?;
        let format = self.board_chart_format(panel);
        if panel.board.condense == Condense::BusiestStretch
            && let Some(seconds) = condense::stretch_seconds(panel, width)
        {
            let stretch = condense::stretch_at((panel, line), width, second)?;
            let reading = format.in_column(Some(stretch.value));
            let (name, from) = (stretch_name(seconds), clock(stretch.seconds.start, true));
            return Some(format!("Busiest {name} here {reading} from {from}"));
        }
        let newest = self.files_newest_second()?;
        let seconds = charts::point_seconds(panel, width)?;
        let (value, read_at) = if self.files_read_spans() {
            let first = second / seconds * seconds; // floors to the span the point is the mean of
            self.files_span_highest(panel.lines.get(line)?.machine?, &(first..first + seconds))?
        } else {
            span_read((panel, line), width, (newest, second))?.highest?
        };
        let (span, reading) = (seconds_text(seconds), format.in_column(Some(value)));
        let read_at = clock(read_at, true);
        Some(format!("Highest in {span} {reading} at {read_at}"))
    }

    /// The charts that have a module on the page, in the order they were read.
    #[cfg(feature = "automation")]
    pub(crate) fn board_panels_shown(&self) -> Vec<&Rc<Panel>> {
        let modules = self.board_modules();
        let shown = |panel: &&Rc<Panel>| {
            let mut modules = modules.iter();
            modules.any(|(module, _)| matches!(module, Module::Chart(id) if *id == panel.id))
        };
        let panels = self.panels.iter().take(BOARD_PANELS_MAX);

        panels.filter(shown).collect()
    }

    /// What each module shows, for a command that reads the page.
    #[cfg(feature = "automation")]
    pub(crate) fn board_report(&self, cx: &gpui::App) -> Value {
        let charts = self
            .board_panels_shown()
            .into_iter()
            .map(|panel| {
                let text = self.board_chart_text(panel, self.chart_inspection_index(panel));
                let keys = text
                    .keys
                    .iter()
                    .map(|key| serde_json::json!({"name": key.name, "reading": key.reading}));
                let width = self.plots.last_width(&panel.id, cx);
                let colors = text.keys.iter().map(|key| format!("#{:06x}", key.color));
                let facts = text.facts.iter().flatten().map(
                    |(label, reading)| serde_json::json!({"label": label, "reading": reading}),
                );
                serde_json::json!({
                    "id": panel.id,
                    "title": panel.title,
                    "reading": text.reading,
                    "lines": keys.collect::<Vec<_>>(),
                    "colors": colors.collect::<Vec<_>>(),
                    "facts": facts.collect::<Vec<_>>(),
                    "awaited": self.board_awaits(&panel.id),
                    "points": width.and_then(|width| averages_text(panel, width)),
                    "notice": self.board_chart_notice(panel),
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "modules": crate::live_graphs::arrangement(&self.board.dashboard.modules)["modules"],
            "charts": charts,
            "apps": self.board_table_report(),
            "singled": self.board_singled_report(),
            "flow": self.flow_report(),
            "happened": self.happened_report(),
            "this_mac": self.this_mac_report(),
            "sensors": self.sensors_report(),
            "simple": self.simple_report(),
        })
    }
}

/// The line of `panel` a tooltip's notes speak of: its only line, or the whole its layers add up
/// to. None on a chart of many, which each have their own.
fn tooltip_line(panel: &Panel) -> Option<usize> {
    match keyed(panel) {
        Keyed::Alone | Keyed::Singled => Some(0),
        Keyed::Stacked(layers) => Some(layers),
        _ => None,
    }
}

/// One line of a chart as its tooltip lists it.
struct TooltipRow {
    line: usize,
    value: Option<f32>,
    /// What the second under the pointer read.
    reading: String,
    /// Over how many seconds the chart averages the line there, and that average.
    average: Option<(u64, String)>,
}

/// What stands over the averages of `rows`, none where no row has one.
fn tooltip_averages_title(rows: &[TooltipRow]) -> Option<String> {
    let mut averages = rows.iter().filter_map(|row| row.average.as_ref());
    let (seconds, _) = averages.next()?;
    Some(format!("{} average", seconds_text(*seconds)))
}

/// A tooltip's `row` of `panel`, with room for its average where the tooltip gives averages. They
/// stand quieter, since the second's own readings are what the tooltip is of.
fn tooltip_row(panel: &Panel, row: TooltipRow, averages_given: bool) -> Div {
    let series = &panel.lines[row.line];
    let color = line_color(panel, row.line, row.value);
    let reading = &row.reading;
    let selector = format!("chart-tooltip-row:{}:{}:{reading}", panel.id, series.name);
    let average = row.average.map(|(_, average)| {
        let selector = format!(
            "chart-tooltip-average:{}:{}:{average}",
            panel.id, series.name
        );
        div().debug_selector(move || selector).child(average)
    });
    let beside = averages_given.then(|| {
        div()
            .w(px(TOOLTIP_AVERAGE_WIDTH - READING_GAP))
            .flex_shrink_0()
            .text_right()
            .text_color(rgb(ink::LABEL))
            .children(average)
    });
    named_reading((&series.name, color, swatch_of(keyed(panel))), row.reading)
        .debug_selector(move || selector)
        .h(px(20.0))
        .children(beside)
}

/// A line of `text` under a tooltip's rows, which a test finds by `note` and the text.
fn tooltip_note((panel, note): (&Panel, &str), text: String) -> Div {
    let selector = format!("chart-tooltip-{note}:{}:{text}", panel.id);
    div()
        .debug_selector(move || selector)
        .pt(px(4.0))
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
        .child(text)
}

/// The state line `line` of `panel` is in, in macOS's own word, none on a chart of lines.
pub(super) fn line_state(panel: &Panel, line: usize, state: Option<f32>) -> Option<String> {
    let row = panel.board.form.states().get(line)?;
    let shown = row.shown(state);
    Some(shown.map_or("No reading", |(word, _)| word).into())
}

/// The color that stands for line `line` of `panel`, that of its state on a chart of states.
pub(super) fn line_color(panel: &Panel, line: usize, state: Option<f32>) -> u32 {
    let row = panel.board.form.states().get(line);
    match row {
        Some(row) => row.shown(state).map_or(ink::NO_APP, |(_, color)| color),
        None if keyed(panel) == Keyed::Cores => {
            state.map_or(ink::NO_APP, charts::cores::core_color)
        }
        None => charts::color(&panel.lines[line].color),
    }
}

/// How many lines `panel` names, and how it draws them. A stack's last line is the whole its
/// layers add up to, which the heading reads.
pub(super) fn keyed(panel: &Panel) -> Keyed {
    let mirrored = panel.board.mirrored;
    match &panel.board.form {
        BoardForm::States(_) => return Keyed::States,
        BoardForm::Cores(_) => return Keyed::Cores,
        BoardForm::Lines => {}
    }
    if panel.board.alone {
        return Keyed::Singled;
    }
    match panel.lines.len() {
        0 | 1 => Keyed::Alone,
        _ if mirrored => Keyed::Mirrored,
        lines if panel.lines[lines - 1].stack == Some(false) => Keyed::Stacked(lines - 1),
        _ if panel.stack == Some(true) => Keyed::Layered,
        lines => Keyed::Crossing(lines),
    }
}

/// The name `fact` has, or that of the performance level it reads, before the Mac gives one too.
fn fact_name(fact: &NamedReading, summary: &Value) -> String {
    match (&fact.name, fact.reading.level()) {
        (Some(name), _) => name.clone(),
        (None, Some(level)) => {
            let name = summary["performance_levels"][level]["name"].as_str();
            name.unwrap_or(LEVELS[level]).to_owned()
        }
        (None, None) => unreachable!("a fact the Mac doesn't name has a name"),
    }
}

/// The box the plot draws in, which keeps room above and right of the plot for its strokes.
pub(super) fn plot_area(plot: Bounds<Pixels>) -> Bounds<Pixels> {
    let insets = charts::PLOT_INSETS;
    Bounds::new(
        point(plot.left() - insets.left, plot.top() - insets.top),
        size(
            plot.size.width + insets.left + insets.right,
            plot.size.height + insets.top + insets.bottom,
        ),
    )
}

/// `heading`, which the title of `panel` starts, and what the chart reads after it.
fn board_heading(
    heading: Div,
    (panel, text): (&Panel, &ChartText),
    (frame, room): (&Frame, Pixels),
) -> Div {
    let heading = heading.children(text.reading.clone().map(|reading| {
        let selector = format!("board-reading:{}:{reading}", panel.id);
        div()
            .debug_selector(move || selector)
            .min_w_0()
            .truncate()
            .text_color(rgb(ink::VALUE))
            .child(reading)
    }));
    let trailing = div()
        .ml_auto()
        .flex()
        .flex_shrink_0()
        .text_size(px(KEY_TEXT_SIZE));
    let averages = averages_text(panel, frame.plot.size.width);
    let averages = averages.filter(|averages| averages_fit(panel, text, (averages, room)));
    // The same words on every graph at once are noise, and only a reader of one needs them.
    heading.child(
        trailing
            .text_color(rgb(ink::LABEL))
            .invisible()
            .group_hover(MODULE_GROUP, Styled::visible)
            .children(averages.map(|text| div().child(text))),
    )
}

/// Whether `averages` stands beside the title and the reading of `panel` in a module `width` wide.
/// It gives way where it does not, since the reading says more.
fn averages_fit(panel: &Panel, text: &ChartText, (averages, width): (&str, Pixels)) -> bool {
    let reading = text.reading.as_deref().unwrap_or_default();
    let taken = text_width(&panel.title, TITLE_SIZE)
        + text_width(reading, READING_SIZE)
        + text_width(averages, KEY_TEXT_SIZE);
    let gaps = 2.0 * HEADING_GAP + 2.0 * MODULE_PADDING;
    taken + gaps <= f32::from(width)
}

/// A module's heading, which its title starts.
pub(crate) fn module_heading(title: &str) -> Div {
    heading_row().child(heading_title(title))
}

/// The row at the top of a module that its heading stands in.
pub(crate) fn heading_row() -> Div {
    div()
        .absolute()
        .left(px(MODULE_PADDING))
        .right(px(MODULE_PADDING))
        .top(px(6.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .gap(px(HEADING_GAP))
        .whitespace_nowrap()
}

fn heading_title(title: &str) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(TITLE_SIZE))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(title.to_owned())
}

/// How long each point of `panel` on a plot `width` wide stands for and what of it the point
/// shows, so a reading averaged over half a minute is not taken for the second it is drawn at.
fn averages_text(panel: &Panel, width: Pixels) -> Option<String> {
    if panel.lines.is_empty() || matches!(keyed(panel), Keyed::States | Keyed::Cores) {
        return None;
    }

    let seconds = charts::point_seconds(panel, width)?;
    if seconds == 1 {
        return Some("every second".into());
    }
    let span = seconds_text(seconds);
    let Some(stretch) = condense::stretch_seconds(panel, width) else {
        return Some(format!("{span} averages"));
    };
    let highest = match panel.board.condense {
        Condense::HighestSecond => "highest",
        Condense::Average | Condense::BusiestStretch => "busiest",
    };
    Some(format!("{highest} {} in {span}", stretch_name(stretch)))
}

fn seconds_text(seconds: u64) -> String {
    match seconds {
        seconds if seconds.is_multiple_of(3600) => format!("{} h", seconds / 3600),
        seconds if seconds.is_multiple_of(60) => format!("{} min", seconds / 60),
        seconds => format!("{seconds} s"),
    }
}

/// What a stretch of `seconds` is called after "the busiest".
fn stretch_name(seconds: u64) -> String {
    match seconds {
        1 => "second".into(),
        60 => "minute".into(),
        3600 => "hour".into(),
        seconds => seconds_text(seconds),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Swatch {
    Area,
    Line,
}

fn swatch_of(keyed: Keyed) -> Swatch {
    match keyed {
        Keyed::Crossing(_) | Keyed::Alone => Swatch::Line,
        Keyed::Singled
        | Keyed::Stacked(_)
        | Keyed::Layered
        | Keyed::Mirrored
        | Keyed::States
        | Keyed::Cores => Swatch::Area,
    }
}

/// The swatch of what `color` fills, as in a table.
pub(super) fn swatch_area(color: u32) -> Div {
    swatch(color, Swatch::Area)
}

fn swatch(color: u32, shape: Swatch) -> Div {
    if shape == Swatch::Line {
        return div()
            .flex_shrink_0()
            .w(px(SWATCH_LINE_WIDTH))
            .h(px(2.0))
            .rounded(px(1.0))
            .bg(rgb(color));
    }

    div()
        .flex_shrink_0()
        .size(px(SWATCH_WIDTH))
        .rounded(px(2.0))
        .bg(rgb(color))
        // A dark layer needs an outline to be found on the module's own dark.
        .when(color == ink::NO_APP, |swatch| {
            swatch.border_1().border_color(rgb(ink::LABEL))
        })
}

fn key_inline(key: &KeyText, (shape, name_max): (Swatch, Pixels)) -> Div {
    let selector = format!("board-key:{}:{}", key.name, key.reading);
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(SWATCH_GAP))
        .child(swatch(key.color, shape))
        .child(
            div()
                .max_w(name_max)
                .truncate()
                .text_color(rgb(ink::LABEL))
                .child(key.name.clone()),
        )
}

/// What a press on `key` is known by, and the App it singles out.
fn key_press(key: &KeyText) -> (String, &str, Option<AppKeyed>) {
    (
        format!("board-key-{}", key.name),
        &key.name,
        key.app.clone(),
    )
}

/// What a test finds the reading of `key` in the key of `chart` by.
fn key_selector(chart: &str, key: &KeyText) -> String {
    format!("board-key-reading:{chart}:{}:{}", key.name, key.reading)
}

fn key_with_reading(chart: &str, key: &KeyText, look: (Swatch, Pixels)) -> Div {
    let reading = div()
        .flex_shrink_0()
        .text_color(rgb(ink::VALUE))
        .child(key.reading.clone());
    key_inline(key, look)
        .debug_selector(|| key_selector(chart, key))
        .child(reading)
}

/// A name with its color at the left of a row and its reading at the right.
fn named_reading((name, color, shape): (&str, u32, Swatch), reading: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(READING_GAP))
        .child(swatch(color, shape))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(ink::VALUE))
                .child(name.to_owned()),
        )
        .child(
            div()
                .flex_shrink_0()
                .when(reads_little(&reading), |quiet| {
                    quiet.text_color(rgb(ink::LABEL))
                })
                .child(reading),
        )
}

fn board_facts(facts: &[(String, String)]) -> Div {
    div()
        .absolute()
        .left(px(MODULE_PADDING))
        .right(px(MODULE_PADDING))
        .bottom_0()
        .h(px(FACTS_HEIGHT))
        .flex()
        // A fact that does not fit wraps out of sight whole.
        .flex_wrap()
        .gap_x(px(12.0))
        .overflow_hidden()
        .whitespace_nowrap()
        .border_t_1()
        .border_color(rgb(ink::HAIRLINE))
        .text_size(px(11.0))
        .children(facts.iter().map(|(label, reading)| {
            let selector = format!("board-fact:{label}:{reading}");
            div()
                .debug_selector(move || selector)
                .h(px(FACTS_HEIGHT - FACTS_BORDER))
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(div().text_color(rgb(ink::LABEL)).child(label.clone()))
                .child(div().text_color(rgb(ink::VALUE)).child(reading.clone()))
        }))
}

/// The performance levels the rows of `panel` stand in, none where they are not of cores.
fn core_levels(panel: &Panel) -> &[charts::cores::CoreLevel] {
    panel.board.form.core_levels()
}

/// The names of the rows of `panel`, at the left of each, and what each names.
fn board_rows_named(panel: &Panel, plot: Bounds<Pixels>) -> Vec<(&str, Bounds<Pixels>)> {
    let levels = core_levels(panel);
    if levels.is_empty() {
        let count = panel.lines.len();
        let rows = panel.lines.iter().enumerate();
        return rows
            .map(|(row, line)| {
                (
                    line.name.as_str(),
                    charts::states::row_bounds(plot, row, count),
                )
            })
            .collect();
    }

    let mut first = 0;
    let named = levels.iter().map(|level| {
        let last = first + level.cores - 1;
        let top = charts::cores::core_bounds(plot, levels, first);
        let bottom = charts::cores::core_bounds(plot, levels, last);
        first = last + 1;
        (level.name.as_str(), top.union(&bottom))
    });
    named.collect()
}

/// Whether the rows of each performance level in `plot` stand tall enough for its reading under its
/// name, never for a chart of anything else.
fn levels_tall(panel: &Panel, plot: Bounds<Pixels>) -> bool {
    !core_levels(panel).is_empty()
        && board_rows_named(panel, plot)
            .iter()
            .all(|(_, rows)| rows.size.height >= px(2.0 * ROWS_LINE))
}

/// The names of the rows of a chart that has them, at the left of each, with what each performance
/// level reads under its name where `levels` gives it.
fn board_rows((panel, levels): (&Panel, &[(&str, String)]), plot: Bounds<Pixels>) -> Div {
    let line = if levels.is_empty() {
        LABEL_LINE
    } else {
        ROWS_LINE
    };
    let lines = if levels.is_empty() { 1.0 } else { 2.0 };
    let named = board_rows_named(panel, plot).into_iter().enumerate();
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .text_size(px(11.0))
        .line_height(px(line))
        .text_color(rgb(ink::LABEL))
        .children(named.map(|(row, (name, bounds))| {
            div()
                .absolute()
                .left(px(MODULE_PADDING))
                .top(bounds.center().y - px(lines * line / 2.0))
                .child(name.to_owned())
                .children(levels.get(row).map(|(_, reading)| {
                    let selector = format!("board-level:{name}:{reading}");
                    div()
                        .debug_selector(move || selector)
                        .text_size(px(READING_SIZE))
                        .text_color(rgb(ink::VALUE))
                        .child(reading.clone())
                }))
        }))
}

/// The limits of the value axis, against the plot's left edge.
fn board_limits(
    (panel, format): (&Panel, Format),
    scale: charts::Scale,
    (plot, module_width): (Bounds<Pixels>, Pixels),
) -> Div {
    let mirrored = panel.board.mirrored;
    let outermost = |value: f32| {
        let last = scale.maximum - scale.step / 2.0;
        value > last || (mirrored && value < scale.minimum + scale.step / 2.0)
    };
    // A chart that draws both ways has its zero in the middle, which its line already shows.
    let labelled = scale.ticks().filter(|value| !mirrored || outermost(*value));
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
        .children(labelled.map(|value| {
            let line = plot.top() + plot.size.height * (1.0 - scale.fraction(value));
            div()
                .absolute()
                .whitespace_nowrap()
                .right(module_width - plot.left() + px(LABEL_GAP))
                .top(line - px(LABEL_LINE / 2.0))
                .child(format.limit(value, outermost(value)))
        }))
}

pub(crate) fn board_notice(text: &str, area: Bounds<Pixels>) -> Div {
    div()
        .absolute()
        .left(area.left())
        .top(area.top())
        .w(area.size.width)
        .h(area.size.height)
        .flex()
        .items_center()
        .justify_center()
        .text_center()
        .text_color(rgb(ink::VALUE))
        // Only a child narrower than its text wraps it.
        .child(div().max_w_full().child(text.to_owned()))
}
