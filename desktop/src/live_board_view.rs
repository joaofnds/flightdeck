//! The board, which draws each module where the layout places it and leaves out those scrolled out
//! of view, so a tall board costs what its visible part costs.
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, KeyDownEvent, Pixels, SharedString, Stateful,
    Window, div, point, prelude::*, px, rgb, size,
};
use num_traits::ToPrimitive;
use recording_files::read::By;
use serde_json::Value;

use super::drawer_view::TILE_PLOT_WIDTH;
use super::edit_view::REMOVE_ROOM;
use super::simple_view::mini_width;
use super::{ChartLook, chart_line_value, chart_marks};
use crate::chart_axes::{clock, clock_dated};
use crate::charts;
use crate::charts::board::BoardForm;
use crate::charts::condense::{self, Condense};
use crate::charts::facts::line_mean;
use crate::charts::rest::rest_of;
use crate::charts::trend::{SpanRead, span_read};
use crate::data::Panel;
use crate::live_board::{
    FACTS_HEIGHT, Frame, Grid, Key, Keyed, MODULE_PADDING, MODULE_RADIUS, Module, digits_even,
    frame, ink, tall, text_width,
};
use crate::live_board_bar::{board_span_text, clock_on_day, today_or};
use crate::live_board_format::{Format, limit_label};
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::{LOADING, LiveDashboard, Wanted};
use crate::live_dashboards::Shipped;
use crate::live_graphs::{Drawing, Graph, LEVELS_UNNAMED, NamedReading, Split};
use crate::live_let_go::{Kept, PROCESSES_LET_GO, SPLIT_LET_GO};
use crate::live_plot::{Look, Shown};
use crate::live_projection::BOARD_PANELS_MAX;
use crate::live_purpose::view::Explained;
use crate::live_simple::Part;
use crate::live_simple::flow::NOT_RECORDED;
use crate::live_split_recorded::SplitRecorded;
use crate::live_words::words;
use crate::time_range::Range;

#[path = "live_board_asked.rs"]
mod asked;
#[path = "live_board_key.rs"]
mod board_key;
#[path = "live_board_rows.rs"]
mod board_rows;
#[path = "live_board_heading.rs"]
mod heading;
use asked::ASKED_FOR;
pub(super) use board_key::swatch_area;
use board_key::{
    KeyText, SWATCH_GAP, SWATCH_LINE_WIDTH, Swatch, named_reading, swatch_line, swatch_of,
};
pub(super) use board_rows::lines_in_order;
use board_rows::{Row, card_rows, key_rows};
use heading::HeadingText;

/// How far past the window's edge a module is drawn, so one scrolled in is never blank.
const VIEW_MARGIN: f32 = 60.0;
/// How tall the word in place of a dashboard's modules stands.
const EMPTY_HEIGHT: f32 = 320.0;
const LABEL_LINE: f32 = 16.0;
/// A line of a row's name and its reading, which stand closer.
const ROWS_LINE: f32 = 13.0;
const LABEL_GAP: f32 = 6.0;
const TOOLTIP_WIDTH: f32 = 216.0;
/// The most a tooltip of one App or process grows to, for the whole of its name.
const TOOLTIP_WIDTH_ALONE_MAX: f32 = 420.0;
/// How wide a tooltip's column of averages stands, room for its title and what parts the two.
const TOOLTIP_AVERAGE_WIDTH: f32 = 80.0;
pub(crate) const HEADING_GAP: f32 = 8.0;
const TITLE_PADDING: f32 = 5.0;
/// The line over the row of facts.
const FACTS_BORDER: f32 = 1.0;
/// The text of a module where nothing sets another.
pub(crate) const BOARD_TEXT_SIZE: f32 = 12.0;
const KEY_TEXT_SIZE: f32 = 11.0;
pub(crate) const TITLE_SIZE: f32 = 13.0;
/// What stands between a name and its reading.
const READING_GAP: f32 = 8.0;
const READING_SIZE: f32 = 12.0;
/// What stands in place of the readings of a process that had not started or had exited.
const NOT_RUNNING: &str = "Not running";
/// What a part of a module that shows only under the pointer follows.
const MODULE_GROUP: &str = "board-module";

/// What a chart's module says beside its plot.
struct ChartText {
    /// The whole chart's reading, none where each line has its own in the key.
    reading: Option<HeadingText>,
    /// How much of the range the recording keeps what the chart splits for, where it is not all, or
    /// that it holds none of it.
    kept: Option<String>,
    keys: Vec<KeyText>,
    /// What macOS says of the same resource that the chart does not draw, as the row under the
    /// chart gives it.
    facts: Option<Vec<(String, String)>>,
    /// Whether the chart draws the whole Mac while others draw what is singled out.
    whole_mac: bool,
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

    pub(crate) fn board(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
            .font_features(digits_even())
            .text_size(px(BOARD_TEXT_SIZE))
            .line_height(px(LABEL_LINE))
            .text_color(rgb(ink::TEXT))
            .children(self.edit_behind(cx))
            .children(empty)
            .children(modules.into_iter().map(|(module, bounds)| {
                self.board_module(module, (bounds, visible(bounds)), window, cx)
            }))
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
        window: &Window,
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
            Module::Repeats => "board-repeats".into(),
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
                .child(self.simple_answer(bounds.size, window, cx))
                .into_any_element();
        }

        let shell = match &module {
            // The ground of a chart lies under its curves, wherever those are drawn.
            Module::Chart(id) if visible => shell.child(self.plots.card(id)),
            _ => shell.bg(rgb(ink::MODULE)),
        };
        let shell = self.edit_lifted(shell, &module);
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
            Module::Repeats => shell.child(self.repeats(bounds.size, cx)),
            Module::Chart(id) => match self.board_panel(&id) {
                Some(panel) => shell.children(self.board_chart(panel, bounds.size, cx)),
                None => shell.children(self.board_title_unread(&id)),
            },
        }
        .children(over)
        .into_any_element()
    }

    /// The title of the graph `id` before the recorder's first readings, which opens nothing.
    fn board_title_unread(&self, id: &str) -> Option<Div> {
        let title = self.board_graph(id).title_unread()?;
        let editing = self.edit().is_some();
        let heading = module_heading(title)
            .when(editing, |heading| heading.right(px(REMOVE_ROOM)))
            .debug_selector(|| format!("board-title:{id}"));
        Some(heading)
    }

    pub(super) fn board_panel(&self, id: &str) -> Option<&Rc<Panel>> {
        self.panels
            .iter()
            .take(BOARD_PANELS_MAX)
            .find(|panel| panel.id == id)
    }

    /// How wide the plots of the charts on the page are, in view or not, by what names each.
    pub(crate) fn board_plot_widths(&self) -> BTreeMap<String, Pixels> {
        if !self.board_shown() {
            return BTreeMap::new();
        }
        let modules = self.board_modules();
        let grid = self.board_grid(&modules);
        let large = modules.iter().filter_map(|(module, place)| {
            let Module::Chart(id) = module else {
                return None;
            };
            let keyed = self.board_keyed_frame(self.board_panel(id)?);
            let frame = frame(grid.bounds(*place).size, keyed, false);
            Some((Look::Page.key(id), frame.plot.size.width))
        });
        let parts = modules
            .iter()
            .filter(|(module, _)| *module == Module::Parts);
        let small = parts.flat_map(|(_, place)| {
            let width = mini_width(grid.bounds(*place).size);
            Part::ALL.map(|part| (Look::Mini.key(part.chart()), width))
        });
        // A page may hold no graph whose time these could show.
        let offered = self.edit_charts();
        let offered = offered.map(|id| (Look::Mini.key(&id), px(TILE_PLOT_WIDTH)));
        offered.chain(large).chain(small).collect()
    }

    /// How the graph `id` gives its readings.
    pub(super) fn board_format(&self, id: &str) -> Format {
        self.board_graph(id).format()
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
            frame(module, self.board_keyed_frame(panel), false).key == Key::Row
        })
    }

    /// How `panel` divides its module. A stack has room for all its key can name, and what is
    /// singled out draws where the stack did, so that the plot stays while owners come and go.
    fn board_keyed_frame(&self, panel: &Panel) -> Keyed {
        let keyed = keyed(panel);
        let stacks = matches!(keyed, Keyed::Singled | Keyed::Stacked(_));
        let split = self.board_graphs().split(&panel.id);
        match split.filter(|_| stacks) {
            // The ones apart, the others and what no owner accounts for.
            Some(split) => Keyed::Stacked(split.apart + 1 + usize::from(split.whole.is_some())),
            None => keyed,
        }
    }

    /// What stands in the plot of `panel` in place of lines, none where they need no word.
    pub(crate) fn board_chart_notice(&self, panel: &Panel) -> Option<&str> {
        if let Drawing::Refused(reason) = &self.board_graph(&panel.id).drawing {
            return Some(reason);
        }
        if self.board_awaits(&panel.id) {
            return self.board_waits_long().then_some(LOADING);
        }

        if !self.board_unread(panel) {
            return None;
        }
        if self.board_kept(&panel.id).is_some() {
            let alone = self.board_singled().and_then(Wanted::of);
            let alone = alone.filter(|_| panel.board.alone);
            return Some(alone.map_or(SPLIT_LET_GO, |_| PROCESSES_LET_GO));
        }
        let absent = |line: &crate::data::Line| !line.absent.is_empty() && !line.unread();
        let absent = panel.lines.iter().any(absent);
        Some(if absent { NOT_RUNNING } else { "No readings" })
    }

    /// What is left over the range shown of what the graph `id` splits, none where the recording
    /// let go of none of it.
    fn board_kept(&self, id: &str) -> Option<Kept> {
        let question = self.board_graphs().split(id).and_then(Split::question);
        if !question?.asks_rows() {
            return None;
        }

        self.files_rows_kept()
    }

    /// Whether the recording let go of what the graph `id` splits where its readings are taken: at
    /// the second the user named, or over the range.
    fn board_let_go(&self, id: &str) -> bool {
        match self.board_kept(id) {
            None => false,
            Some(Kept::Nothing) => true,
            Some(Kept::Since(first)) => {
                let target = self.reading_target().filter(|_| self.board_second_named());
                target.is_some_and(|target| target.second < first)
            }
        }
    }

    fn board_chart(
        &self,
        panel: &Rc<Panel>,
        module: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // A plot with the room labels more of its axis than the ends.
        let grid = self.board_grid(&self.board_modules());
        let tall = self.simple_shown() || self.board_tall(&panel.id, grid);
        let look = if tall { Look::Tall } else { Look::Page };
        let marked = self.chart_look(panel, look, cx);
        let ChartLook { index, cursor, .. } = marked;
        let facts = self.board_facts_shown(panel);
        let mut frame = frame(module, self.board_keyed_frame(panel), facts);
        if self.board_row_keyed(&panel.id) {
            frame = frame.level_with_key_row();
        }
        let (plot, placed) = self.plots.plot(&Shown {
            panel: Rc::clone(panel),
            look,
            size: frame.plot.size,
        });
        // The heading says of the plot's axis whether it reaches past all the Mac has.
        let mut text = self.board_chart_text(panel, index);
        let levels = self.board_levels_beside((panel, frame.plot), index);
        let reading = text.reading.filter(|_| levels.is_empty());
        let fits = |words: &str| reading_fits(panel, words, module.width);
        text.reading = reading.map(|reading| reading.within(fits));
        let area = charts::plot_area(frame.plot);
        let mark = self.board_installed_mark(panel, frame.plot - area.origin);
        let chart = div()
            .absolute()
            .left(area.left())
            .top(area.top())
            .w(area.size.width)
            .h(area.size.height)
            .child(plot)
            .children(mark)
            .child(chart_marks(marked, self.chart_hover.clone()))
            .children(self.board_tooltip((panel, placed.plot()), (index, cursor), cx));
        // A chart being arranged is not read, so neither the pointer nor the keyboard stops at it.
        let chart = if self.edit().is_some() {
            chart.into_any_element()
        } else {
            self.chart_events(chart, placed, panel, cx)
                .into_any_element()
        };
        let heading = self.board_chart_heading(panel, &text, (&frame, module.width), cx);
        let facts = text.facts.as_deref();
        let facts = facts.map(|facts| board_facts(&panel.id, facts));

        let mut parts = vec![heading.into_any_element(), chart];
        let axis = self.board_axis((panel, &levels), (frame.plot, module.width));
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
    ) -> Option<Div> {
        if matches!(keyed(panel), Keyed::States | Keyed::Cores) {
            return Some(board_rows((panel, levels), plot));
        }
        // The limits of a chart yet to be read would be made up.
        if panel.lines.is_empty() || self.board_awaits(&panel.id) {
            return None;
        }
        let scale = self.plots.scale(&panel.id)?;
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
        let large = self.board_large(&panel.id);
        if self.edit().is_none() {
            let heading = heading_row().child(Self::board_title(panel, cx));
            return board_heading(heading, (panel, text, large), (frame, width));
        }

        let heading = module_heading(&panel.title)
            .right(px(REMOVE_ROOM))
            .overflow_hidden();
        board_heading(
            heading,
            (panel, text, large),
            (frame, width - px(REMOVE_ROOM)),
        )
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
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .lit(Ground::Module)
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
            && !self.board_draws_past(panel)
    }

    /// Whether the plot of `panel`, which trails its range, shows a reading the range has left.
    fn board_draws_past(&self, panel: &Panel) -> bool {
        let reached = panel.reached();
        let shows = |index| {
            let second = reached.second_at(index);
            second.is_some_and(|second| self.plots.shows(&panel.id, second))
        };
        reached.lines.iter().any(|line| {
            let mut values = line.values.iter().enumerate();
            values.any(|(index, value)| value.is_some() && shows(index))
        })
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
            return self.board_average(panel, line);
        }
        let name = &panel.lines.get(line)?.name;
        match self.files_board_now(&panel.id, name) {
            Some(now) => now.values.last().copied().flatten(),
            None => self.chart_line_shown(panel, line, index).0,
        }
    }

    /// What `line` of `panel` comes to over the range. The whole Mac, the Apps and what the Mac
    /// used past them count what the range cuts at its ends too, as Where it went and the list of
    /// Apps do, which the chart does not draw.
    pub(crate) fn board_average(&self, panel: &Panel, line: usize) -> Option<f32> {
        let ranged = panel.lines.get(line)?.machine;
        let ranged = ranged.and_then(|(source, divisor)| {
            let ranged = self.files_board_line_range(source)?;
            (ranged.mean / f64::from(divisor)).to_f32()
        });
        let drawn = || {
            let mut shown = self.panels.iter();
            match shown.find(|shown| std::ptr::eq(Rc::as_ptr(shown), panel)) {
                Some(shown) => self.panel_means.borrow_mut().mean(shown, line),
                None => line_mean(panel, line),
            }
        };
        ranged
            .or_else(|| self.files_board_apps_used(&panel.id)?.layer(line))
            .or_else(|| self.board_rest_ranged(panel, line))
            .or_else(drawn)
    }

    /// What line `line` of the stack `panel` used over the range where it is of the Apps the chart
    /// draws among the others or of no App, so the rows of its key add up to its heading. None
    /// where the table does not tell the Apps of the part apart.
    fn board_rest_ranged(&self, panel: &Panel, line: usize) -> Option<f32> {
        let others = panel.board.owners.count;
        let (no_app, whole) = (others + 1, others + 2);
        if panel.lines.len() != whole + 1 || ![others, no_app].contains(&line) {
            return None;
        }
        let apps = self.files_board_apps_used(&panel.id)?;
        if line == others {
            return Some(apps.others);
        }
        let all = self.board_average(panel, whole)?;
        Some(rest_of(all, apps.all))
    }

    /// Whether `line` of `panel` has no reading where `board_value` looks because the process it
    /// draws alone was not running then.
    fn board_absent(&self, panel: &Panel, line: usize, index: Option<usize>) -> bool {
        let Some(series) = panel.lines.get(line).filter(|_| panel.board.alone) else {
            return false;
        };
        if self.board_let_go(&panel.id) {
            return false;
        }
        if self.board_averages() {
            let read = series.unread() || series.values.iter().any(Option::is_some);
            return !series.absent.is_empty() && !read;
        }
        if let Some(now) = self.files_board_now(&panel.id, &series.name) {
            let newest = now.values.len().checked_sub(1);
            return newest.is_some_and(|newest| now.absent_at(newest));
        }
        let reached = panel.reached().lines.get(line);
        let absent = index.zip(reached);
        let absent = absent.is_some_and(|(index, reached)| reached.absent_at(index));
        self.files_board_apart(&panel.id, &series.name)
            .map_or(absent, |apart| {
                apart.absent || (apart.value.is_none() && absent)
            })
    }

    fn board_chart_text(&self, panel: &Panel, index: Option<usize>) -> ChartText {
        let format = self.board_format(&panel.id);
        let keyed = keyed(panel);
        let awaits = self.board_awaits(&panel.id);
        let goes_on = self.board_goes_on();
        let value = |line| self.board_value(panel, line, index);
        let kept = self
            .board_kept(&panel.id)
            .filter(|_| !awaits && !self.board_unread(panel));
        let split = self.board_graphs().split(&panel.id);
        let recorded = split.filter(|_| !awaits && matches!(keyed, Keyed::Stacked(_)));
        let recorded = recorded.map(|split| (split.by, SplitRecorded::of(panel)));
        let unsplit = matches!(recorded, Some((_, SplitRecorded::Nothing)));
        let note = recorded.and_then(|(by, recorded)| split_recorded(by, recorded));
        // A mean over a time without the Apps has most of what they did in the layer of no App.
        let unrecorded =
            matches!(recorded, Some((_, SplitRecorded::Since(_)))) && self.board_averages();
        let unrecorded = panel.rest_layer().filter(|_| unrecorded);
        let named = match keyed {
            // Dashes beside the names would say that nothing was read of them.
            _ if awaits => Vec::new(),
            // The plot draws no layer to name.
            Keyed::Stacked(_) if unsplit => Vec::new(),
            Keyed::Alone | Keyed::Cores => Vec::new(),
            Keyed::Stacked(_) => key_rows(panel),
            // A state has no mean over a range that names no second.
            Keyed::States if self.board_averages() => Vec::new(),
            Keyed::Singled
            | Keyed::Layered
            | Keyed::Mirrored
            | Keyed::Crossing(_)
            | Keyed::States => lines_in_order(panel).into_iter().map(Row::of).collect(),
        };
        let keys = named.into_iter().map(|row| {
            let value = row.reading(value);
            let state = line_state(panel, row.line, value);
            KeyText {
                name: if unrecorded == Some(row.line) {
                    NOT_RECORDED.to_owned()
                } else {
                    panel.lines[row.line].name.clone()
                },
                color: line_color(panel, row.line, value),
                sums: row.sums(),
                remains: row.line >= panel.board.owners.count,
                reading: if goes_on {
                    String::new()
                } else {
                    state.unwrap_or_else(|| format.short(value))
                },
                app: self.board_app_at(&panel.id, row.line).cloned(),
            }
        });
        ChartText {
            reading: self
                .board_chart_text_reading(panel, index)
                .filter(|_| !awaits && !goes_on),
            kept: kept.map(Kept::beside_title).or(note),
            keys: keys.collect(),
            facts: self.board_chart_text_facts(panel, awaits || goes_on),
            whole_mac: self.board_singled().is_some()
                && !self.board_singles(&panel.id)
                && !self.board_graph(&panel.id).of_recorder()
                && !panel.lines.is_empty()
                && !awaits,
        }
    }

    /// The names and the readings of the row under the plot of `panel`, the names alone where they
    /// are `unread`.
    fn board_chart_text_facts(&self, panel: &Panel, unread: bool) -> Option<Vec<(String, String)>> {
        if !self.board_facts_shown(panel) {
            return None;
        }
        let mut facts = self.board_chart_facts(self.board_graph(&panel.id))?;
        if unread {
            for (_, reading) in &mut facts {
                reading.clear();
            }
        }
        if keyed(panel) == Keyed::Singled {
            // A graph of one App doesn't draw what they are of.
            facts.insert(0, ("Whole Mac".into(), String::new()));
        }
        Some(facts)
    }

    /// Whether the readings beside the graphs wait for the recorder to go on, since what was read
    /// before is not the Mac's now.
    pub(crate) fn board_goes_on(&self) -> bool {
        !self.board_second_named() && self.files_go_on()
    }

    /// Whether a row of facts stands under the plot of `panel`.
    fn board_facts_shown(&self, panel: &Panel) -> bool {
        !self.board_graph(&panel.id).facts.is_empty() && !self.simple_shown()
    }

    /// The one reading beside the title of `panel` at its point `index`, none where each of its
    /// lines has its own.
    fn board_chart_text_reading(&self, panel: &Panel, index: Option<usize>) -> Option<HeadingText> {
        let format = self.board_format(&panel.id);
        let value = |line| self.board_value(panel, line, index);
        let let_go = self.board_let_go(&panel.id);
        if panel.lines.is_empty() || (let_go && self.board_unread(panel)) {
            return None; // The plot says why it is empty.
        }

        let asked = self
            .board_asked_text(panel, index)
            .filter(|_| !(let_go && keyed(panel) == Keyed::Singled));
        if asked.is_some() {
            return asked;
        }
        let said = match keyed(panel) {
            Keyed::Singled if let_go => Some(SPLIT_LET_GO.into()),
            Keyed::Stacked(_) if let_go && value(panel.lines.len() - 1).is_none() => {
                Some(SPLIT_LET_GO.into())
            }
            Keyed::Alone => Some(match value(0) {
                None => self.board_unread_when(panel, format.reading(None)),
                read => self.board_whole_when(panel, format.reading(read)),
            }),
            Keyed::Singled if self.board_absent(panel, 0, index) => {
                Some(self.board_unread_when(panel, NOT_RUNNING.into()))
            }
            Keyed::Singled => Some(self.board_whole(panel, value(0))),
            Keyed::Stacked(_) => Some(self.board_whole(panel, value(panel.lines.len() - 1))),
            Keyed::Cores => Some(self.board_levels_reading(panel, index)),
            // Each line has its own reading in the key, and none of them says when.
            Keyed::Layered | Keyed::Mirrored | Keyed::Crossing(_) => {
                let says = self.board_large(&panel.id) && !self.board_unread(panel);
                says.then(|| self.board_when())
            }
            Keyed::States => None,
        };
        Some(HeadingText {
            said: said?,
            more: self.board_highest_held(panel),
        })
    }

    /// The highest of the ten seconds the heading of `panel` averages where the recording has let
    /// go of the second the user holds, and when it was read, since a highest reading they picked
    /// is otherwise nowhere on the page. None where it says the same as the average.
    fn board_highest_held(&self, panel: &Panel) -> Option<String> {
        if self.board_averages() {
            return None; // The heading reads the whole range.
        }
        let name = &panel.lines.get(heading_line(panel)?)?.name;
        let held = self.files_board_apart(&panel.id, name)?;
        let (highest, second) = held.highest?;
        let format = self.board_format(&panel.id);
        let said = format.reading(Some(highest));
        let differs = said != format.reading(held.value);
        differs.then(|| format!("{said} at {}", clock(second, true)))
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
        if self.board_awaits(&panel.id) || self.board_goes_on() || !levels_tall(panel, plot) {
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
        let format = self.board_format(&panel.id);
        let reading = format.whole(value, panel.board.installed);
        if value.is_none() {
            return reading;
        }
        self.board_whole_when(panel, reading)
    }

    /// `reading`, which the heading of `panel` gives, with when it was taken.
    fn board_whole_when(&self, panel: &Panel, reading: String) -> String {
        if self.board_large(&panel.id) {
            return format!("{reading} {}", self.board_when());
        }
        reading
    }

    /// `words`, which the heading of `panel` has in place of a reading, with when that was. What
    /// was never read has no average.
    fn board_unread_when(&self, panel: &Panel, words: String) -> String {
        if self.board_averages() {
            return words;
        }
        self.board_whole_when(panel, words)
    }

    /// Whether the graph `id` was arranged large or is the only one of Simple, so its heading says
    /// what the others would all repeat. One a tall window alone makes large has others as large
    /// around it.
    fn board_large(&self, id: &str) -> bool {
        self.simple_shown() || self.board_tall(id, Grid::of(self.board_width()))
    }

    /// Whether the user points at a second or picked one. A range picked or a pause names none,
    /// so the table then keeps the means over the range.
    pub(crate) fn board_second_named(&self) -> bool {
        self.preview.is_some() || self.displayed_pin().is_some()
    }

    /// Whether the readings beside the charts are averages over the range: it ends where the user
    /// put its end, and they named no second of it. A pause has the second it stopped at.
    pub(super) fn board_averages(&self) -> bool {
        matches!(self.displayed_range(), Range::Between { .. })
            && !self.board_second_named()
            && !self.following_live_charts()
    }

    /// When the readings beside the charts were taken.
    pub(crate) fn board_when(&self) -> String {
        if self.board_averages() {
            return "on average".into();
        }
        if !self.board_second_named() && self.following_live_charts() {
            return "now".into();
        }
        if let Some(span) = self.files_shown_span() {
            return average_when(&span);
        }
        self.shown_second()
            .map_or_else(String::new, |second| format!("at {}", clock_on_day(second)))
    }

    /// When This Mac's facts and its sensors were read. Over a long range they follow the pointer
    /// once it rests.
    pub(crate) fn board_readouts_when(&self) -> String {
        if !self.board_second_named() {
            return self.board_when();
        }
        if let Some(span) = self.readouts_span() {
            return average_when(&span);
        }
        match self.readouts_second() {
            None if self.following_live_charts() => "now".into(),
            read => {
                let read = read.or_else(|| self.files_newest_second());
                read.map_or_else(String::new, |second| format!("at {}", clock_on_day(second)))
            }
        }
    }

    /// What a screen reader reads of a board's chart, and a command replies with.
    pub(crate) fn board_chart_reading(&self, panel: &Panel, index: Option<usize>) -> String {
        let text = self.board_chart_text(panel, index);
        let keys = text.keys.into_iter();
        let keys = keys.map(|key| format!("{} {}", key.name, key.reading));
        let reading = text.reading.iter().map(HeadingText::whole);
        reading.chain(keys).collect::<Vec<_>>().join("; ")
    }

    /// The rows of `panel`, painted at `plot`, a tooltip lists. Of the cores it names only the one
    /// the pointer is on, or the busiest where a key moved the cursor.
    fn board_tooltip_listed(
        &self,
        (panel, plot): (&Panel, Bounds<Pixels>),
        index: Option<usize>,
        cx: &gpui::App,
    ) -> Vec<Row> {
        if keyed(panel) == Keyed::Cores {
            let levels = core_levels(panel);
            let pointed = self
                .chart_pointer
                .and_then(|pointer| charts::cores::core_at(plot, levels, pointer.y));
            let busy =
                |core: &usize| chart_line_value(panel.reached(), *core, index).unwrap_or(0.0);
            let busiest = (0..panel.lines.len()).max_by(|a, b| busy(a).total_cmp(&busy(b)));
            return pointed.or(busiest).map(Row::of).into_iter().collect();
        }

        let now = cx.background_executor().now();
        let pointed = self
            .chart_pointer
            .and_then(|pointer| self.plots.pointed_line(&panel.id, pointer, now));
        card_rows(panel, pointed, |line| {
            self.chart_line_shown(panel, line, index).0
        })
    }

    /// What a tooltip of `panel`, painted at `plot`, says of `index` and of the point around
    /// `second`.
    fn board_tooltip_said(
        &self,
        (panel, plot): (&Panel, Bounds<Pixels>),
        (index, second): (Option<usize>, u64),
        cx: &gpui::App,
    ) -> TooltipSaid {
        TooltipSaid {
            rows: self.board_tooltip_rows((panel, plot), (index, second), cx),
            highest: self.board_tooltip_highest(panel, second),
        }
    }

    /// The lines a tooltip of `panel`, painted at `bounds`, lists from the top down, each with
    /// its reading of `index` and, on a chart that draws means, its mean around `second`.
    fn board_tooltip_rows(
        &self,
        (panel, plot): (&Panel, Bounds<Pixels>),
        (index, second): (Option<usize>, u64),
        cx: &gpui::App,
    ) -> Vec<TooltipRow> {
        let format = self.board_format(&panel.id);
        let listed = self.board_tooltip_listed((panel, plot), index, cx);
        // Where a stack ends at what its layers add up to, so does the row of its end.
        let read = |line: usize| self.chart_line_shown(panel, line, index).0;
        let passed =
            self.board_passed(panel).is_some() && Self::board_asked_past(panel, read).is_some();
        let ends = |line| passed && line + 1 == panel.lines.len();
        let read = |line: usize| {
            if ends(line) {
                Self::board_asked(panel, read)
            } else {
                read(line)
            }
        };
        let rows = listed.into_iter().map(|row| {
            let value = row.reading(read);
            let reading = if self.board_absent(panel, row.line, index) {
                NOT_RUNNING.into()
            } else {
                line_state(panel, row.line, value).unwrap_or_else(|| format.in_column(value))
            };
            let average = |line| self.board_tooltip_average((panel, line), second);
            let mean_of = |line: usize| average(line).map(|read| read.mean);
            let mean = row.reading(|line| {
                if ends(line) {
                    Self::board_asked(panel, mean_of)
                } else {
                    mean_of(line)
                }
            });
            let average = average(row.line).zip(mean);
            let average = average.map(|(read, mean)| (read.seconds, format.in_column(Some(mean))));
            TooltipRow {
                name: if ends(row.line) {
                    ASKED_FOR.into()
                } else {
                    panel.lines[row.line].name.clone()
                },
                row,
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
        let said = self.board_tooltip_said_shown(cx)?;
        if let Some(unread) = said.unread() {
            return Some(vec![unread.to_owned()]);
        }
        let named = |row: &TooltipRow| format!("{} {}", row.name, row.reading);
        Some(said.rows.iter().map(named).collect())
    }

    #[cfg(feature = "automation")]
    fn board_tooltip_said_shown(&self, cx: &gpui::App) -> Option<TooltipSaid> {
        let panel = self.board_tooltip_panel()?;
        let plot = self.plots.placed(&panel.id)?;
        let index = self.chart_inspection_index(panel);
        let at = (index, self.reading_target()?.second);
        Some(self.board_tooltip_said((panel, plot), at, cx))
    }

    /// The averages the tooltip the page shows gives beside its rows, under their title, none
    /// where it gives none.
    #[cfg(feature = "automation")]
    pub(crate) fn board_tooltip_averages_shown(&self, cx: &gpui::App) -> Option<Value> {
        let rows = self.board_tooltip_said_shown(cx)?.rows;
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
    pub(crate) fn board_tooltip_times_shown(
        &self,
        cx: &gpui::App,
    ) -> (Option<String>, Option<String>) {
        let shown = self.board_tooltip_panel().zip(self.reading_target());
        let times = shown.map(|(panel, target)| self.board_tooltip_times(panel, target.second));
        let (when, over) = times.unzip();
        let said = self.board_tooltip_said_shown(cx);
        let over = over.flatten();
        (when, over.filter(|_| said.is_none_or(|said| said.reads())))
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
    pub(crate) fn board_tooltip_highest_shown(&self) -> Option<String> {
        let panel = self.board_tooltip_panel()?;
        self.board_tooltip_highest(panel, self.reading_target()?.second)
    }

    fn board_tooltip(
        &self,
        (panel, plot): (&Panel, Bounds<Pixels>),
        (index, fraction): (Option<usize>, Option<f32>),
        cx: &gpui::App,
    ) -> Option<Div> {
        if let Some([when, length]) = self.drag_words(&panel.id) {
            let tooltip = tooltip_card(panel).flex().items_baseline().gap(px(10.0));
            let length = div().text_color(rgb(ink::LABEL)).child(length);
            let when = div().font_weight(gpui::FontWeight::SEMIBOLD).child(when);
            return Some(self.tooltip_overlay(0.0, tooltip.child(when).child(length)));
        }
        if self.reading_target_source().map(SharedString::as_ref) != Some(panel.id.as_str()) {
            return None;
        }

        let second = self.reading_target()?.second;
        let said = self.board_tooltip_said((panel, plot), (index, second), cx);
        let averages = tooltip_averages_title(&said.rows);
        let wider = averages.as_ref().map_or(0.0, |_| TOOLTIP_AVERAGE_WIDTH);
        let width = px(TOOLTIP_WIDTH + wider);
        let title = self.board_tooltip_title((panel, second), averages.as_deref(), said.reads());
        let unread = said.unread().map(|text| tooltip_unread(panel, text));
        let rows = if unread.is_none() {
            said.rows
        } else {
            Vec::new()
        };
        let listed = div()
            .children(unread)
            .children(
                rows.into_iter()
                    .map(|row| tooltip_row(panel, row, averages.is_some())),
            )
            .children(
                said.highest
                    .map(|text| tooltip_note((panel, "highest"), text)),
            )
            .children(
                self.board_let_go(&panel.id)
                    .then(|| tooltip_note((panel, "kept"), SPLIT_LET_GO.into())),
            );
        // A process's name ends in its PID, which is all that tells it from the others of its
        // program, so the card widens for it. The names of many Apps come and go under the
        // pointer, so theirs moves no edge and only the row over them widens the card.
        let tooltip = tooltip_card(panel).min_w(width).child(title).map(|card| {
            if panel.board.alone {
                card.max_w(px(TOOLTIP_WIDTH_ALONE_MAX)).child(listed)
            } else {
                card.child(listed.w_0().min_w_full())
            }
        });

        self.tooltip_overlay(fraction?, tooltip).into()
    }

    /// The time the readings of a tooltip at `second` are of, and what stands over them: the unit
    /// they leave out, and that they are averages where they are of more than that second.
    fn board_tooltip_times(&self, panel: &Panel, second: u64) -> (String, Option<String>) {
        let unit = self.board_format(&panel.id).column_unit();
        let Some(span) = self.files_shown_span() else {
            let when = clock_dated(second, today_or(second), true);
            return (when, unit.map(str::to_owned));
        };
        // The point of a graph of states is the highest of its seconds.
        let states = matches!(keyed(panel), Keyed::States);
        let over = unit.map_or_else(|| "average".into(), |unit| format!("average {unit}"));
        (board_span_text(&span), (!states).then_some(over))
    }

    /// A tooltip's top row: when its readings at `second` were taken, over them the unit they
    /// leave out where it `reads` any, and over the averages what they are.
    fn board_tooltip_title(
        &self,
        (panel, second): (&Panel, u64),
        averages: Option<&str>,
        reads: bool,
    ) -> Div {
        let small = || div().text_size(px(11.0)).text_color(rgb(ink::LABEL));
        let (when, unit) = self.board_tooltip_times(panel, second);
        let unit = unit.filter(|_| reads);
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
                    .debug_selector(|| format!("chart-tooltip-when:{}", panel.id))
                    .flex_grow(1.0)
                    .flex_shrink_0()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(when),
            )
            .children(unit.map(|unit| {
                small()
                    .debug_selector(|| format!("chart-tooltip-unit:{}", panel.id))
                    .ml(px(10.0))
                    .flex_shrink_0()
                    .child(unit)
            }))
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
    ) -> Option<SpanRead> {
        if panel.board.condense != Condense::Average {
            return None;
        }
        if matches!(keyed(panel), Keyed::States | Keyed::Cores) {
            return None;
        }
        let width = self.plots.last_width(&panel.id)?;
        let newest = self.files_newest_second()?;
        span_read((panel, line), width, (newest, second))
    }

    /// What the drawn point around `second` picks out of its seconds, for the line a tooltip's
    /// notes speak of, since each line of a chart of many reached its own at another second. A user
    /// who asked for the highest second is given it where the point draws its busiest minute too.
    fn board_tooltip_highest(&self, panel: &Panel, second: u64) -> Option<String> {
        let line = heading_line(panel)?;
        let name = &panel.lines.get(line)?.name;
        let width = self.plots.last_width(&panel.id)?;
        let reached = || self.board_tooltip_reached((panel, line), width, second);
        let stretch = condense::stretch_seconds(panel, width);
        let Some(seconds) = stretch.filter(|seconds| *seconds > 1) else {
            return Some(format!("{name} {}", reached()?));
        };

        let stretch = condense::stretch_at((panel, line), width, second)?;
        let reading = self.board_format(&panel.id).in_column(Some(stretch.value));
        let (length, from) = (seconds_text(seconds), clock(stretch.seconds.start, true));
        let averaged = format!("{name} averaged {reading} for {length} from {from}");
        let asked = panel.board.condense == Condense::HighestSecond;
        let reached = asked.then(reached).flatten();
        Some(match reached {
            Some(reached) => format!("{averaged}. It {reached}."),
            None => averaged,
        })
    }

    /// The highest reading the point that line `line` of `panel` draws around `second` stands for,
    /// and when it was read. It leaves out the unit the rows leave out.
    fn board_tooltip_reached(
        &self,
        (panel, line): (&Panel, usize),
        width: Pixels,
        second: u64,
    ) -> Option<String> {
        let newest = self.files_newest_second()?;
        let seconds = charts::point_seconds(panel, width)?;
        let (value, read_at) = if self.files_read_spans() {
            let first = second / seconds * seconds; // floors to the span the point is the mean of
            self.files_span_highest(panel.lines.get(line)?.machine?, &(first..first + seconds))?
        } else {
            span_read((panel, line), width, (newest, second))?.highest?
        };
        let reading = self.board_format(&panel.id).in_column(Some(value));
        Some(format!("reached {reading} at {}", clock(read_at, true)))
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
    pub(crate) fn board_report(&self) -> Value {
        let charts = self
            .board_panels_shown()
            .into_iter()
            .map(|panel| {
                let text = self.board_chart_text(panel, self.chart_inspection_index(panel));
                let keys = text
                    .keys
                    .iter()
                    .map(|key| serde_json::json!({"name": key.name, "reading": key.reading}));
                let width = self.plots.last_width(&panel.id);
                let colors = text.keys.iter().map(|key| format!("#{:06x}", key.color));
                let facts = text.facts.iter().flatten().map(
                    |(label, reading)| serde_json::json!({"label": label, "reading": reading}),
                );
                serde_json::json!({
                    "id": panel.id,
                    "title": panel.title,
                    "reading": text.reading.as_ref().map(HeadingText::whole),
                    "lines": keys.collect::<Vec<_>>(),
                    "colors": colors.collect::<Vec<_>>(),
                    "facts": facts.collect::<Vec<_>>(),
                    "awaited": self.board_awaits(&panel.id),
                    "points": width.and_then(|width| averages_text(panel, width)),
                    "whole_mac": text.whole_mac,
                    "notice": self.board_chart_notice(panel),
                    "kept": text.kept,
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
            "still_going": self.lasting_report(),
            "this_mac": self.this_mac_report(),
            "sensors": self.sensors_report(),
            "repeats": self.repeats_report(),
            "simple": self.simple_report(),
        })
    }
}

/// The card at the pointer over the chart of `panel`.
fn tooltip_card(panel: &Panel) -> Div {
    div()
        .debug_selector(|| format!("chart-tooltip:{}", panel.id))
        .p(px(10.0))
        .rounded(px(MODULE_RADIUS))
        .shadow_md()
        .bg(rgb(ink::RAISED))
        .border_1()
        .border_color(rgb(ink::EDGE))
}

/// The line of `panel` its heading reads and a tooltip's notes speak of: its only line, or the
/// whole its layers add up to. None on a chart of many, which each have their own.
fn heading_line(panel: &Panel) -> Option<usize> {
    match keyed(panel) {
        Keyed::Alone | Keyed::Singled => Some(0),
        Keyed::Stacked(_) => Some(panel.lines.len() - 1),
        _ => None,
    }
}

/// What the tooltip of a chart says under its title.
struct TooltipSaid {
    rows: Vec<TooltipRow>,
    /// Of the highest reading of a point that stands for more than one second.
    highest: Option<String>,
}

impl TooltipSaid {
    /// Whether it gives any number.
    fn reads(&self) -> bool {
        self.highest.is_some() || self.rows.iter().any(TooltipRow::reads)
    }

    /// What every row says in place of a reading, such as in a gap of the recording, so that the
    /// tooltip says it once. A row alone keeps the name of what was not read.
    fn unread(&self) -> Option<&str> {
        let [first, _, ..] = self.rows.as_slice() else {
            return None;
        };
        let mut rows = self.rows.iter();
        let same = rows.all(|row| !row.reads() && row.reading == first.reading);
        same.then_some(&first.reading)
    }
}

/// A row of a chart as its tooltip lists it.
struct TooltipRow {
    row: Row,
    name: String,
    value: Option<f32>,
    /// What the second under the pointer read.
    reading: String,
    /// Over how many seconds the chart averages the line there, and that average.
    average: Option<(u64, String)>,
}

impl TooltipRow {
    const fn reads(&self) -> bool {
        self.value.is_some() || self.average.is_some()
    }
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
    let name = &row.name;
    let color = line_color(panel, row.row.line, row.value);
    let swatch = if row.row.sums() {
        Swatch::Several
    } else {
        swatch_of(keyed(panel))
    };
    let reading = &row.reading;
    let selector = format!("chart-tooltip-row:{}:{name}:{reading}", panel.id);
    let average = row.average.map(|(_, average)| {
        let selector = format!("chart-tooltip-average:{}:{name}:{average}", panel.id);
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
    named_reading((name, color, swatch), row.reading)
        .debug_selector(move || selector)
        .h(px(20.0))
        .children(beside)
}

/// The one row of a tooltip of `panel` that has no reading, which says so in `text`.
fn tooltip_unread(panel: &Panel, text: &str) -> Div {
    let selector = format!("chart-tooltip-unread:{}:{text}", panel.id);
    div()
        .debug_selector(move || selector)
        .h(px(20.0))
        .text_color(rgb(ink::LABEL))
        .child(text.to_owned())
}

/// Said of a graph where the recording does not hold what `by` splits all along: that it holds
/// none of it, or since when it does.
fn split_recorded(by: By, recorded: SplitRecorded) -> Option<String> {
    let named = match by {
        By::App => "Apps",
        By::Starter | By::Started => "What started them",
        By::Executable => "Programs",
        By::Process => "Processes",
    };
    match recorded {
        SplitRecorded::Whole => None,
        SplitRecorded::Nothing => Some(format!("{named} not recorded")),
        SplitRecorded::Since(began) => {
            let began = clock_dated(began, today_or(began), false);
            Some(format!("{named} recorded since {began}"))
        }
    }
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
        Some(row) => row
            .shown(state)
            .map_or(ink::REST_OF_MAC, |(_, color)| color),
        None if keyed(panel) == Keyed::Cores => {
            state.map_or(ink::REST_OF_MAC, charts::cores::core_color)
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
        lines if panel.lines[lines - 1].stack == Some(false) => {
            Keyed::Stacked(key_rows(panel).len())
        }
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
            format!("{} cores", name.unwrap_or(LEVELS_UNNAMED[level]))
        }
        (None, None) => unreachable!("a fact the Mac doesn't name has a name"),
    }
}

/// `heading`, which the title of `panel` starts, and what the chart reads after it. A `large` one
/// always says what its points stand for, since its heading reads one second and its line may stand
/// elsewhere there.
fn board_heading(
    heading: Div,
    (panel, text, large): (&Panel, &ChartText, bool),
    (frame, room): (&Frame, Pixels),
) -> Div {
    let heading = heading.children(text.reading.as_ref().map(|reading| {
        let reading = reading.whole();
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
    let trailing = trailing.text_color(rgb(ink::LABEL));
    let fits = |note: &String| note_fits(panel, text, (note, room));
    if let Some(kept) = &text.kept {
        let note = Some(kept.clone()).filter(fits);
        let selector = format!("board-kept:{}:{kept}", panel.id);
        return heading.child(trailing.children(note).debug_selector(move || selector));
    }
    if text.whole_mac {
        // Beside graphs of one App, this one's readings would be taken for that App's.
        let note = Some("Whole Mac".to_owned()).filter(fits);
        let selector = format!("board-whole-mac:{}", panel.id);
        return heading.child(trailing.children(note).debug_selector(move || selector));
    }
    let whole = averages_line(panel, frame.plot.size.width);
    let mark = whole.map_or(0.0, |_| SWATCH_LINE_WIDTH + SWATCH_GAP);
    let averages = averages_text(panel, frame.plot.size.width)
        .filter(|note| note_fits(panel, text, (note, room - px(mark))));
    let averages = averages.map(|note| {
        let selector = format!("board-points-line:{}", panel.id);
        let line = whole.map(|color| swatch_line(color).debug_selector(move || selector));
        let row = div().flex().items_center().gap(px(SWATCH_GAP));
        row.children(line).child(note)
    });
    if large {
        let selector = format!("board-points:{}", panel.id);
        return heading.child(trailing.children(averages).debug_selector(move || selector));
    }
    // The same words on every graph at once are noise, and only a reader of one needs them.
    heading.child(
        trailing
            .invisible()
            .group_hover(MODULE_GROUP, Styled::visible)
            .children(averages),
    )
}

/// Whether `reading` stands whole beside the title of `panel` in a module `width` wide.
fn reading_fits(panel: &Panel, reading: &str, width: Pixels) -> bool {
    let taken = text_width(&panel.title, TITLE_SIZE) + text_width(reading, READING_SIZE);
    taken + HEADING_GAP + 2.0 * MODULE_PADDING <= f32::from(width)
}

/// Whether `note` stands beside the title and the reading of `panel` in a module `width` wide. It
/// gives way where it does not, since the reading says more.
fn note_fits(panel: &Panel, text: &ChartText, (note, width): (&str, Pixels)) -> bool {
    let reading = text.reading.as_ref().map(HeadingText::whole);
    let reading = reading.unwrap_or_default();
    let taken = text_width(&panel.title, TITLE_SIZE)
        + text_width(&reading, READING_SIZE)
        + text_width(note, KEY_TEXT_SIZE);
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

/// When readings that are means over the wall seconds `span` were taken.
fn average_when(span: &std::ops::Range<u64>) -> String {
    format!("on average, {}", board_span_text(span))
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
    let highest = if stretch == 1 { "highest" } else { "busiest" };
    Some(format!("{highest} {} in {span}", stretch_name(stretch)))
}

/// The color of the line over the layers of `panel` where that line alone is what `averages_text`
/// says, none where the layers are too.
fn averages_line(panel: &Panel, width: Pixels) -> Option<u32> {
    let whole = panel.lines.last()?;
    condense::whole_apart(panel, width).then(|| charts::color(&whole.color))
}

pub(crate) fn seconds_text(seconds: u64) -> String {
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

/// The readings `facts` under the graph `id`.
fn board_facts(id: &str, facts: &[(String, String)]) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("{id}-facts")))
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
            let name = SharedString::from(label.clone());
            div()
                .id(name.clone())
                .explained_in(name, words(label))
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
    let selector = format!("board-limits:{}", panel.id);
    div()
        .debug_selector(move || selector)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
        .children(scale.ticks().map(|value| {
            let label = limit_label(panel, format, scale, value);
            let line = plot.top() + plot.size.height * (1.0 - scale.fraction(value));
            div()
                .absolute()
                .whitespace_nowrap()
                .right(module_width - plot.left() + px(LABEL_GAP))
                .top(line - px(LABEL_LINE / 2.0))
                .child(label)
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
