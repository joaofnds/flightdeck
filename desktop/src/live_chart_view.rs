use num_traits::ToPrimitive;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    Bounds, Context, IntoElement, Render, SharedString, Window, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};

use crate::charts::{self, GRID, Inspection, MUTED, PANEL};
use crate::data::Panel;
use crate::live_dashboard::LiveDashboard;
use crate::live_hover::Origin;
use crate::live_presentation::clock;
use crate::live_projection::BOARD_PANELS_MAX;

/// What a chart shows: the reading it inspects and that reading's index, the lines its
/// legend hides and the window of the range it spans.
#[derive(Clone)]
pub(crate) struct ChartLook {
    pub(crate) index: Option<usize>,
    /// Where the cursor stands across the chart, none where it draws none.
    pub(crate) cursor: Option<f32>,
    pub(crate) inspection: Inspection,
    pub(crate) hidden: Rc<Vec<String>>,
    pub(crate) time: Option<charts::TimeWindow>,
}

/// A move hits the last painted plot, even when the files have advanced its axis
/// and replaced its panel before GPUI installs the next frame's listeners.
struct PaintedPlot {
    panel: Rc<Panel>,
    request: crate::live_request::Request,
    range: crate::time_range::Range,
    recording: Option<std::path::PathBuf>,
    window: Option<charts::TimeWindow>,
}

impl PaintedPlot {
    fn of(page: &LiveDashboard, panel: &Rc<Panel>) -> Self {
        Self {
            panel: Rc::clone(panel),
            // Apps keeps drawing the prior group until coverage for the pick arrives.
            request: crate::live_request::Request {
                executable: page.displayed_group().cloned(),
                route: page.request.route.clone(),
                app: page.request.app.clone(),
                second: page.request.second,
            },
            range: page.displayed_range(),
            recording: page.files_shown_recording().map(ToOwned::to_owned),
            window: page.view_window(),
        }
    }

    fn same_page(&self, page: &LiveDashboard) -> bool {
        self.request == page.request
            && self.range == page.laid_range()
            && self.recording.as_deref() == page.files_shown_recording()
    }

    fn target(
        &self,
        page: &LiveDashboard,
        bounds: Bounds<gpui::Pixels>,
        position: gpui::Point<gpui::Pixels>,
    ) -> Option<crate::live_hover::Target> {
        let window = page.view_window()?;
        let at_pointer = |panel: &Panel, axis| {
            chart_hover_state(panel, bounds, position).or_else(|| {
                chart_hover_second(axis, bounds, position).map(crate::live_hover::Target::of_second)
            })
        };
        let target = at_pointer(&self.panel, self.window)?;
        if window.contains(target.second) {
            return Some(target);
        }

        // At the left edge the painted second can already have rolled off.
        // Retarget the same position on the axis that can still show a tooltip.
        let current = page
            .panels
            .iter()
            .take(BOARD_PANELS_MAX)
            .find(|panel| panel.id == self.panel.id)?;
        at_pointer(current, Some(window))
    }
}

/// The source of the readings an arrow step on a chart shows.
const CHART_STEP_SOURCE: &str = "chart-step";

/// The source of the readings a selection shows of its second while the reader reads it.
pub(crate) const SELECTION_SOURCE: &str = "selection";

#[path = "live_board_cells.rs"]
mod board_cells;
#[path = "live_board_view.rs"]
pub(crate) mod board_view;
#[path = "live_board_drawer.rs"]
mod drawer_view;
#[path = "live_board_edit_view.rs"]
pub(crate) mod edit_view;
#[path = "live_happened_view.rs"]
pub(crate) mod happened_view;
#[path = "live_chart_inspector.rs"]
pub(crate) mod inspector;
#[path = "live_chart_interval.rs"]
mod interval;
#[path = "live_sensors_view.rs"]
pub(crate) mod sensors_view;
#[path = "live_simple_view.rs"]
pub(crate) mod simple_view;
#[path = "live_this_mac_view.rs"]
pub(crate) mod this_mac_view;
#[path = "live_timeline_view.rs"]
pub(crate) mod timeline;

impl LiveDashboard {
    pub fn live_chart(&self, panel: &Rc<Panel>, cx: &mut Context<Self>) -> impl IntoElement {
        let ChartLook {
            index,
            cursor,
            inspection,
            hidden,
            time,
        } = self.chart_look(panel);
        let mut shown =
            crate::live_plot::Shown::new(Rc::clone(panel), inspection, Rc::clone(&hidden), time);
        shown.edge = self.plots.left_edge(&shown, cx);
        let (plot, measured) = self.plots.plot(shown, cx);
        let scales = self.plots.scales(&panel.id, cx);
        let scale = scales["left"];
        let trailing = trailing_axes(panel, &hidden, &scales);
        assert!(
            panel.kind != "timeline",
            "a timeline draws through live_timeline"
        );
        let height = PLOT_HEIGHT;
        let interval = self.chart_interval(&panel.id);
        let pointer = self.chart_pointer.filter(|_| {
            self.reading_target_source().map(SharedString::as_ref) == Some(panel.id.as_str())
        });
        let crosshair = chart_cursor(cursor, self.chart_hover.clone(), false, pointer);
        let chart = self
            .chart_events(
                div()
                    .relative()
                    .h(px(height))
                    .child(plot)
                    .when(interval.is_none(), |chart| {
                        chart
                            .child(crosshair)
                            .children(self.chart_tooltip(panel, index, cursor, cx))
                    }),
                measured,
                panel,
                cx,
            )
            .into_any_element();
        let axes = PlotAxes {
            leading: charts::axis_labels(scale, charts::axis_unit(panel, "left")),
            trailing,
            height,
        };
        let reading = self.chart_headline(panel, index);
        let gutter = self.chart_gutter(&panel.id);

        div()
            .debug_selector(|| format!("chart-card:{}", panel.id))
            .relative()
            .flex_1()
            .min_w_0()
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(charts::LINE))
            .bg(rgb(PANEL))
            .px(px(12.0))
            .py(px(8.0))
            .child(Self::chart_heading(panel, interval, cx))
            .child(chart_plot_row(&panel.id, reading, axes, chart, gutter))
            .child(div().h(px(crate::chart_axes::TIME_ROW_HEIGHT)))
            .child(match interval {
                Some(ends) => self.interval_readings(panel, ends, cx).into_any_element(),
                None => self.chart_legends(panel, index, cx).into_any_element(),
            })
            .children(panel.caption.clone().map(timeline::timeline_caption_text))
    }

    // Reserve room by column so a tick gaining a digit never moves a whole time axis.
    // The CPU activity plot only shares a column with the core labels when stacked.
    fn chart_gutter(&self, id: &str) -> gpui::Pixels {
        let cores = px(crate::live_cpu_history::view::LABEL_COLUMN);
        match (self.request.route.as_str(), id) {
            ("cpu", "live-cpu") if self.viewport_size.width >= px(1100.0) => px(48.0),
            ("cpu", "live-cpu" | crate::live_projection::LOAD_AVERAGE_ID) => cores,
            ("cpu", _) if self.reading_chart_columns() == 1 => cores,
            ("apps", _) => px(92.0),
            _ => px(80.0),
        }
    }

    /// What `panel`'s chart shows as the page draws it now, which its plot and its axes take.
    pub(crate) fn chart_look(&self, panel: &Panel) -> ChartLook {
        let index = self.chart_inspection_index(panel);
        ChartLook {
            index,
            cursor: self.chart_cursor_fraction(panel),
            inspection: chart_inspection(panel, index),
            hidden: self.chart_hidden(panel),
            time: self.chart_time_window(),
        }
    }

    fn chart_time_window(&self) -> Option<charts::TimeWindow> {
        self.view_window()
    }

    /// Where the cursor stands across `panel`: at the hovered second, or else at the pinned one,
    /// on the point the files' seconds put there, whatever else the page holds.
    fn chart_cursor_fraction(&self, panel: &Panel) -> Option<f32> {
        let second = match &self.chart_hover {
            _ if self.group_updating() => self.reading_target()?.second,
            Some(hover) => hover.second,
            None => self.pinned_second()?,
        };
        if !self.files_drew(panel) {
            return None;
        }
        let name = self
            .reading_target()
            .filter(|target| target.second == second)
            .and_then(crate::live_hover::Target::name);
        if let Some(index) = self.chart_files_index(panel, second, name) {
            return panel.positions.as_ref()?.get(index).copied();
        }
        self.view_window()?.fraction_of(second)
    }

    /// The reading `panel`'s card names beside its plot, at its point `index`.
    pub(crate) fn chart_headline(&self, panel: &Panel, index: Option<usize>) -> String {
        if is_process_disk(panel) {
            return self.chart_disk_headline(panel, index);
        }

        self.chart_reading(panel, index)
    }

    pub(crate) fn chart_inspection_index(&self, panel: &Panel) -> Option<usize> {
        if !self.files_drew(panel) {
            return panel.selected_index;
        }
        let Some(target) = self.reading_target() else {
            return panel.selected_index;
        };
        // A named peak and the GPU driver's details describe an exact tick.
        // Keep their legends on that tick while the cursor follows the span.
        if (target.name().is_some() || self.request.route == "gpu")
            && self.files_read_spans()
            && panel.kind != "timeline"
            && !panel.lines.iter().any(|line| line.owner.is_some())
        {
            return None;
        }
        self.chart_files_index(panel, target.second, target.name())
    }

    /// The point of `panel`, a chart the files drew, that shows wall second `second`: a state
    /// chart's cell that holds it, since such a chart lays its readings out as cells, and another
    /// chart's point of the reading `name` names, or else whose reading or span holds it.
    fn chart_files_index(
        &self,
        panel: &Panel,
        second: u64,
        name: Option<recording_files::read::ReadingName>,
    ) -> Option<usize> {
        if panel.kind == "timeline" {
            return state_cell(panel, panel.window?.fraction_of(second)?);
        }
        self.files_point_index(second, name)
    }

    /// One timeline cell can contain several readings. Inspect the selected tick,
    /// even when the band draws a worse pressure elsewhere in that cell.
    fn chart_state(&self, panel: &Panel) -> Option<&'static str> {
        match panel.id.as_str() {
            "live-battery-charging" => Some(
                match self.shown_summary()["battery"]["charging"].as_bool() {
                    Some(true) => "Charging",
                    Some(false) => "Not charging",
                    None => "Unavailable",
                },
            ),
            "live-memory-pressure" => Some(crate::live_views::pressure(
                &self.shown_summary()["pressure"],
            )),
            crate::live_projection::THERMAL_PRESSURE_ID => Some(
                crate::live_thermal_pressure::thermal_pressure_text(self.shown_summary()),
            ),
            _ => None,
        }
    }

    fn chart_reading(&self, panel: &Panel, index: Option<usize>) -> String {
        if is_process_disk(panel) {
            if panel.id == APP_DISK_PANEL {
                return self.chart_line_reading(panel, 0, index);
            }
            return format!(
                "Read {}; Write {}",
                self.chart_line_reading(panel, 0, index),
                self.chart_line_reading(panel, 1, index)
            );
        }

        if panel.board.is_some() {
            return self.board_chart_reading(panel, index);
        }
        if let Some(state) = self.chart_state(panel) {
            return state.into();
        }
        if panel.id == crate::live_app_charts::RESIDENT_PANEL_ID {
            // Read the same individual values as the legend. Shared pages
            // make a sum across Apps misleading.
            let named = self
                .reading_target()
                .and_then(crate::live_hover::Target::name);
            let visible = (0..panel.lines.len()).filter(|&line| {
                (index.is_some() || named.is_some()) && self.chart_series_visible(panel, line)
            });
            let readings = self.chart_named_readings(panel, index, visible);
            return if readings.is_empty() {
                "Unavailable".into()
            } else {
                readings
            };
        }
        if is_app_chart(&panel.id) {
            return app_chart_reading(panel, index);
        }

        chart_reading(panel, index, |line| self.chart_value(panel, line, index))
    }

    /// What `line` of `panel` reads at the reading the page shows: its point at `index`, or what
    /// the reading itself read where the chart draws no point of it, as a held maximum may.
    fn chart_value(&self, panel: &Panel, line: usize, index: Option<usize>) -> Option<f32> {
        if index.is_some() {
            return chart_line_value(panel, line, index);
        }
        if let Some(source) = panel.lines.get(line)?.machine
            && let Some(target) = self.reading_target()
            && (target.name().is_some() || self.request.route == "gpu" && self.files_read_spans())
        {
            return self.files_inspected_value(source);
        }
        let summary = self.shown_summary();
        match crate::live_projection::reading_value(self.charts_route(), &panel.id, line, summary) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Reading of a chart: {error}");
                None
            }
        }
    }

    pub(crate) fn chart_line_reading(
        &self,
        panel: &Panel,
        line: usize,
        index: Option<usize>,
    ) -> String {
        if let Some(state) = self.chart_state(panel) {
            return state.into();
        }
        if let Some(series) = panel.lines.get(line)
            && let Some(name) = self
                .reading_target()
                .and_then(crate::live_hover::Target::name)
        {
            if let Some(source) = series.machine
                && self.files_read_spans()
            {
                let unit = series.unit.as_deref().unwrap_or(&panel.unit);
                return line_reading(panel, self.files_inspected_value(source), unit);
            }
            if let Some(owner) = series.owner
                && (self.files_read_spans() || chart_line_combined(panel, line, index))
            {
                let Some(selected) = owner.selected.filter(|peak| peak.place == name) else {
                    return "Unavailable".into();
                };
                let unit = series.unit.as_deref().unwrap_or(&panel.unit);
                let reading = line_reading(panel, Some(selected.value), unit);
                return if selected.partial {
                    format!("{reading} subtotal")
                } else {
                    reading
                };
            }
        }
        self.chart_sample_reading(panel, line, index)
    }

    /// The sample itself, even when the legend is inspecting an exact tick inside it.
    pub(crate) fn chart_sample_reading(
        &self,
        panel: &Panel,
        line: usize,
        index: Option<usize>,
    ) -> String {
        let value = self.chart_value(panel, line, index);
        let unit = panel
            .lines
            .get(line)
            .and_then(|line| line.unit.as_deref())
            .unwrap_or(&panel.unit);
        let mut reading = line_reading(panel, value, unit);
        if value.is_some() && chart_line_combined(panel, line, index) {
            reading.push_str(" combined");
        }
        if !is_process_disk(panel) {
            if value.is_some() && chart_line_incomplete(panel, line, index) {
                return format!("{reading} subtotal");
            }
            return reading;
        }

        if value.is_none() {
            return reading;
        }

        let Some(coverage) = self.chart_disk_coverage(panel, line, index) else {
            return format!("{reading} · coverage unavailable");
        };

        if !coverage.partial() {
            return reading;
        }
        match coverage {
            DiskCoverage::Counted {
                measured,
                unavailable,
            } => {
                format!(
                    "{reading} · known subtotal · {measured} measured · {unavailable} unavailable"
                )
            }
            DiskCoverage::Uncounted { .. } => format!("{reading} · known subtotal"),
        }
    }

    fn chart_disk_headline(&self, panel: &Panel, index: Option<usize>) -> String {
        if panel.id == APP_DISK_PANEL {
            return self.chart_disk_headline_line(panel, 0, index);
        }
        format!(
            "Read {} · Write {}",
            self.chart_disk_headline_line(panel, 0, index),
            self.chart_disk_headline_line(panel, 1, index)
        )
    }

    fn chart_disk_headline_line(&self, panel: &Panel, line: usize, index: Option<usize>) -> String {
        let value = chart_line_value(panel, line, index);
        let mut reading = line_reading(panel, value, &panel.unit);
        if value.is_none() {
            return reading;
        }
        if chart_line_combined(panel, line, index) {
            reading.push_str(" combined");
        }

        let Some(coverage) = self.chart_disk_coverage(panel, line, index) else {
            return format!("{reading} · coverage unavailable");
        };

        if coverage.partial() {
            return format!("{reading} *");
        }

        reading
    }

    /// Which processes behind `line` of the disk chart `panel` the readings of its point `index`
    /// knew the bytes of, from the files that drew the chart. None where they drew none.
    fn chart_disk_coverage(
        &self,
        panel: &Panel,
        line: usize,
        index: Option<usize>,
    ) -> Option<DiskCoverage> {
        assert!(line < 2);
        if panel.id == APP_DISK_PANEL {
            assert_eq!(line, 0);
        }
        if !self.files_drew(panel) {
            return None;
        }
        let coverage = self.files_disk_coverage(&panel.id, line, index?)?;
        // A repeated wall second can count the same process on several ticks.
        if chart_line_combined(panel, line, index) {
            return Some(DiskCoverage::Uncounted {
                partial: coverage.partial(),
            });
        }
        Some(coverage)
    }

    fn chart_events(
        &self,
        chart: gpui::Div,
        measured: Rc<Cell<Bounds<gpui::Pixels>>>,
        panel: &Rc<Panel>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = self.chart_hover_target(panel, measured, cx);
        let chart = self.chart_accessibility(chart, panel, cx);
        let source = Rc::clone(panel);
        chart
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .on_key_down(
                cx.listener(move |page, event: &gpui::KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if stroke.modifiers.shift && matches!(stroke.key.as_str(), "left" | "right") {
                        let step = if stroke.key == "left" { -1 } else { 1 };
                        page.extend_interval(&source.id, step, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    } else {
                        page.chart_keyboard(event, window, cx);
                    }
                }),
            )
            .child(hover)
    }

    // The gutter admits moving strokes, but selection and hover share the exact time axis.
    fn chart_selection(
        &self,
        source: &SharedString,
        plot: Rc<PaintedPlot>,
        measured: Rc<Cell<Bounds<gpui::Pixels>>>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let id = source.clone();
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .min_w(px(1.0))
            .children(self.reading_membership_observer(
                source.clone(),
                cx,
                move |page, _, position, cx| {
                    if plot.same_page(page)
                        && let Some(target) = plot.target(page, measured.get(), position)
                    {
                        page.hover_reading_target(id, target, Instant::now(), cx);
                    }
                },
            ))
            .children(self.drag_band(source))
    }

    fn chart_hover_target(
        &self,
        panel: &Rc<Panel>,
        measured: Rc<Cell<Bounds<gpui::Pixels>>>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let source = SharedString::from(panel.id.clone());
        let move_source = source.clone();
        let move_bounds = Rc::clone(&measured);
        let plot = Rc::new(PaintedPlot::of(self, panel));
        let hover = Rc::clone(&plot);
        let drag = (source.clone(), Rc::clone(&measured));
        let target = div()
            .id("plot-hover")
            .absolute()
            .top(charts::PLOT_INSETS.top)
            .right(charts::PLOT_INSETS.right)
            .bottom(charts::PLOT_INSETS.bottom)
            .left(charts::PLOT_INSETS.left)
            .min_w(px(1.0))
            .min_h(px(1.0))
            .child(self.chart_selection(&source, Rc::clone(&plot), Rc::clone(&measured), cx))
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.chart_hover_target_moved(
                        &move_source,
                        &plot,
                        &move_bounds,
                        event.position,
                        cx,
                    );
                }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                let hovered_at = Instant::now();
                if !this.chart_anchor_matches(&hover.panel) || !hover.same_page(this) {
                    return;
                }

                if *hovered {
                    if this.chart_interval(&source).is_some() || !this.pointer_inside_window() {
                        return;
                    }
                } else {
                    this.chart_pointer = None;
                    if this.reading_keyboard_hover_retained(
                        charts::plot_bounds(measured.get()),
                        window,
                    ) {
                        return;
                    }
                }

                let second = if *hovered {
                    this.chart_pointer = Some(window.mouse_position());
                    chart_hover_second(this.view_window(), measured.get(), window.mouse_position())
                } else {
                    None
                };
                this.chart_hover_update(&source, second, hovered_at, cx);
            }));

        drag_input(target, drag, cx)
    }

    fn chart_hover_target_moved(
        &mut self,
        source: &SharedString,
        plot: &PaintedPlot,
        measured: &Cell<Bounds<gpui::Pixels>>,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hovered_at = Instant::now();
        if !plot.same_page(self) || !self.files_drew(&plot.panel) {
            return;
        }

        self.drag_move(source, measured.get(), position.x, cx);
        if self.chart_interval(source).is_some() {
            return;
        }

        if self.chart_pointer != Some(position) {
            self.chart_pointer = Some(position);
            cx.notify();
        }
        if let Some(target) = plot.target(self, measured.get(), position) {
            self.hover_reading_target(source.clone(), target, hovered_at, cx);
        } else {
            self.clear_reading_target(source, cx);
        }
    }

    fn chart_hover_update(
        &mut self,
        source: &SharedString,
        second: Option<u64>,
        hovered_at: Instant,
        cx: &mut Context<Self>,
    ) {
        if let Some(second) = second {
            let target = crate::live_hover::Target::of_second(second);
            self.hover_reading_target(source.clone(), target, hovered_at, cx);
        } else {
            self.clear_reading_target(source, cx);
        }
    }

    fn chart_anchor_matches(&self, panel: &Rc<Panel>) -> bool {
        self.panels
            .iter()
            .take(BOARD_PANELS_MAX)
            .any(|anchor| Rc::ptr_eq(anchor, panel))
    }

    fn chart_accessibility(
        &self,
        chart: gpui::Div,
        panel: &Panel,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (second, reading) = self.chart_accessibility_reading(panel);
        chart
            .id(SharedString::from(format!("{}-plot", panel.id)))
            .debug_selector(|| format!("{}-plot", panel.id))
            .accessibility_id(format!("flightdeck.chart.{}", panel.id))
            .role(gpui::Role::Slider)
            .aria_label(format!("{} history inspection", panel.title))
            .aria_description(
                "Left and right inspect adjacent seconds. Enter selects the one shown. \
                 Shift with left or right compares seconds on detailed line charts. \
                 Unavailable readings are gaps.",
            )
            .when_some(second.and_then(|value| value.to_f64()), |chart, value| {
                chart.aria_numeric_value(value).aria_numeric_value_step(1.0)
            })
            .on_a11y_action(gpui::AccessibleAction::Increment, {
                let entity = cx.entity().downgrade();
                move |_, window, cx| {
                    let stepped = entity.update(cx, |this, cx| {
                        this.chart_accessible_step(1, window, cx);
                    });
                    if let Err(error) = stepped {
                        eprintln!("Chart accessibility action: {error}");
                    }
                }
            })
            .on_a11y_action(gpui::AccessibleAction::Decrement, {
                let entity = cx.entity().downgrade();
                move |_, window, cx| {
                    let stepped = entity.update(cx, |this, cx| {
                        this.chart_accessible_step(-1, window, cx);
                    });
                    if let Err(error) = stepped {
                        eprintln!("Chart accessibility action: {error}");
                    }
                }
            })
            .aria_value(reading)
    }

    pub(crate) fn chart_accessibility_reading(&self, panel: &Panel) -> (Option<u64>, String) {
        let second = self.shown_second();
        let index = self.chart_inspection_index(panel);
        let mut reading = format!(
            "{}; {}",
            second.map_or_else(
                || "Waiting".into(),
                |second| format!("{}; Unix second {second}", clock(second, true))
            ),
            self.chart_reading(panel, index)
        );
        if crate::live_app_charts::Metric::from_panel(&panel.id).is_some() {
            let dashed =
                (0..panel.lines.len()).filter(|line| panel.lines[*line].dashed == Some(true));
            let totals = self.chart_named_readings(panel, index, dashed);
            if !totals.is_empty() {
                reading.push_str("; ");
                reading.push_str(&totals);
            }
        }

        (second, reading)
    }

    fn chart_named_readings(
        &self,
        panel: &Panel,
        index: Option<usize>,
        lines: impl Iterator<Item = usize>,
    ) -> String {
        let mut readings = String::new();
        for line in lines {
            if !readings.is_empty() {
                readings.push_str("; ");
            }
            readings.push_str(&panel.lines[line].name);
            readings.push_str(": ");
            readings.push_str(&self.chart_line_reading(panel, line, index));
        }

        readings
    }

    fn chart_keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(delta) = crate::live_controls::keyboard_step(event) {
            self.chart_step(delta, cx);
        } else {
            if self.chart_stepped_second().is_none() {
                return;
            }
            match event.keystroke.key.as_str() {
                "enter" => self.chart_step_select(cx),
                "escape" => self.end_reading_preview(cx),
                _ => return,
            }
        }
        self.focus_inspection(window, cx);

        window.prevent_default();
        cx.stop_propagation();
    }

    /// Steps as an arrow key does, for a screen reader, and focuses the charts as a key press on
    /// them does, so that moving focus away ends the step.
    pub(crate) fn chart_accessible_step(
        &mut self,
        delta: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chart_step(delta, cx);
        self.focus_inspection(window, cx);
    }

    pub(crate) fn focus_inspection(&self, window: &mut Window, cx: &mut Context<Self>) {
        assert!(self.inspection_focus.is_some());
        if let Some(focus) = &self.inspection_focus {
            window.focus(focus, cx);
        }
    }

    pub(crate) fn inspection_keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker == Some(crate::live_dashboard::Picker::App) && self.app_list_keyboard(event)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if self
            .inspection_focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window))
        {
            self.chart_keyboard(event, window, cx);
        }
    }

    /// Shows the second `delta` seconds from the one shown, as a hover of it does: from the
    /// second a step shows, the held second, or the newest second the files read. Where the charts
    /// read spans, a step moves a point. A step stops at the edges of the window the charts show,
    /// as a hover does.
    pub(crate) fn chart_step(&mut self, delta: i64, cx: &mut Context<Self>) {
        let shown = self.chart_stepped_second().or(self.request.second);
        let Some(shown) = shown.or(self.files_newest_second()) else {
            return;
        };
        let next = if self.files_read_spans() {
            self.files_span_step(shown, delta)
        } else {
            shown.checked_add_signed(delta)
        };
        let Some(next) = next else {
            return;
        };
        if self
            .view_window()
            .is_some_and(|window| window.contains(next))
        {
            let target = crate::live_hover::Target::of_second(next);
            self.set_reading_target(CHART_STEP_SOURCE.into(), target, Origin::Keyboard, cx);
        }
    }

    /// Pins the second an arrow step shows, which then reads it with its context.
    pub(crate) fn chart_step_select(&mut self, cx: &mut Context<Self>) {
        let Some(second) = self.chart_stepped_second() else {
            return;
        };

        self.pin_second(second, cx);
    }

    /// The charts' focus, watched so a step ends when the charts lose it, as a keyboard
    /// inspection of the CPU history does.
    pub(crate) fn install_inspection_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::FocusHandle {
        if let Some(focus) = &self.inspection_focus {
            return focus.clone();
        }

        let focus = cx.focus_handle();
        cx.on_blur(&focus, window, |this, _, cx| {
            if this.chart_stepped_second().is_some() {
                this.end_reading_preview(cx);
            }
        })
        .detach();
        self.inspection_focus = Some(focus.clone());

        focus
    }

    /// The second an arrow step on a chart shows, while it shows one.
    pub(crate) fn chart_stepped_second(&self) -> Option<u64> {
        let preview = self.preview.as_ref()?;
        if preview.source.as_ref() != CHART_STEP_SOURCE {
            return None;
        }

        Some(preview.target.second)
    }

    fn chart_heading(
        panel: &Rc<Panel>,
        interval: Option<[u64; 2]>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let help = panel.help.clone().unwrap_or_else(|| {
            "Unavailable readings remain gaps. Drag to compare readings, Shift-drag to zoom, \
            or click to pin a second across pages."
                .into()
        });
        let inspector_panel = Rc::clone(panel);
        let keyboard_panel = Rc::clone(panel);
        let data = chart_head_button(format!("data-{}", panel.id), "Data")
            .debug_selector(|| format!("chart-data:{}", panel.id))
            .aria_label(format!("Data for {}", panel.title))
            .w(px(44.0))
            .border_1()
            .border_color(charts::alpha(charts::TEXT, 0.12))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_chart_inspector(&inspector_panel, window, cx);
            }))
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    if ["enter", "space"].contains(&event.keystroke.key.as_str()) {
                        this.open_chart_inspector(&keyboard_panel, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }),
            );
        let about = chart_head_button(format!("about-{}", panel.id), "ⓘ")
            .px(px(8.0))
            .tooltip(move |_, cx| cx.new(|cx| ChartHelp::new(help.clone(), cx)).into());

        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_h(px(44.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.0))
                    .line_height(px(21.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(interval.is_some(), gpui::Styled::truncate)
                    .child(panel.title.clone()),
            )
            .when(interval.is_none(), |row| row.child(data).child(about))
            .when_some(interval, |row, ends| row.child(interval::time(ends)))
    }

    fn chart_hidden(&self, panel: &Panel) -> Rc<Vec<String>> {
        Rc::new(
            panel
                .lines
                .iter()
                .take(16)
                .enumerate()
                .filter(|(index, _)| self.hidden.contains(&chart_legend_key(panel, *index)))
                .map(|(_, line)| line.name.clone())
                .collect(),
        )
    }

    fn chart_legends(
        &self,
        panel: &Panel,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut legends = chart_legend_frame();
        for (line_index, line) in panel.lines.iter().take(16).enumerate() {
            let key = chart_legend_key(panel, line_index);
            let reading = self.chart_line_reading(panel, line_index, index);
            let show = panel.lines.len() <= LEGEND_VALUE_LINES_MAX
                || chart_line_incomplete(panel, line_index, index)
                || chart_line_combined(panel, line_index, index);
            let shown = show.then_some(reading.as_str());
            let label = Self::chart_legends_label(panel, line_index, shown);
            legends = legends.child(
                div()
                    .id(SharedString::from(key.clone()))
                    .debug_selector(|| format!("chart-legend:{}:{}:{reading}", panel.id, line.name))
                    .accessibility_id(format!("flightdeck.legend.{}.{}", panel.id, line.name))
                    .role(gpui::Role::Switch)
                    .aria_label(format!("{}: {}", panel.title, line.name))
                    .aria_description(reading.clone())
                    .aria_toggled(if self.hidden.contains(&key) {
                        gpui::Toggled::False
                    } else {
                        gpui::Toggled::True
                    })
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus(crate::charts::focus_ring)
                    .w(px(LEGEND_SLOT_WIDTH))
                    .py(px(LEGEND_ENTRY_PADDING))
                    .opacity(if self.hidden.contains(&key) {
                        0.35
                    } else {
                        1.0
                    })
                    .child(label)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_chart_legend(&key, cx)),
                    ),
            );
        }
        let empty = chart_legend_slots(&panel.id, panel.lines.len()) - panel.lines.len();
        legends.children(chart_legend_empty(&panel.id, empty))
    }

    pub(crate) fn toggle_chart_legend(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.hidden.iter().position(|value| value == key) {
            self.hidden.remove(index);
        } else {
            self.hidden.push(key.into());
        }
        cx.notify();
    }

    fn chart_legends_label(panel: &Panel, index: usize, reading: Option<&str>) -> gpui::AnyElement {
        let line = &panel.lines[index];
        let tint = charts::color(&line.color);
        let swatch = if line.dashed == Some(true) {
            div().w(px(12.0)).h(px(3.0)).bg(rgb(tint))
        } else {
            div().w(px(12.0)).h(px(4.0)).rounded(px(2.0)).bg(rgb(tint))
        };

        div()
            .when(
                panel.id == crate::live_app_charts::RESIDENT_PANEL_ID,
                |label| label.debug_selector(|| line.name.clone()),
            )
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(swatch.flex_shrink_0())
            .child(div().flex_1().min_w_0().truncate().child(line.name.clone()))
            .when_some(reading, |label, reading| {
                label.child(
                    div()
                        .min_w_0()
                        .max_w(gpui::relative(LEGEND_READING_SHARE))
                        .truncate()
                        .text_color(rgb(MUTED))
                        .child(reading.to_owned()),
                )
            })
            .into_any_element()
    }
}

/// The key the page keeps a hidden line of `panel`, line `index`, under.
pub(crate) fn chart_legend_key(panel: &Panel, index: usize) -> String {
    let line = &panel.lines[index];
    let identity = line.legend_id.as_ref().unwrap_or(&line.name);
    format!("{}\t{identity}", panel.id)
}

/// A button of a chart card's heading, as tall as the heading and set in the muted small type.
pub(crate) fn chart_head_button(id: String, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id))
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .h(px(44.0))
        .flex_shrink_0()
        .rounded(px(5.0))
        .text_size(px(11.0))
        .line_height(px(16.5))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .focus(crate::charts::focus_ring)
        .hover(|style| style.bg(rgb(0x2c_2f_35)))
        .child(label)
}

/// How wide each place of a chart's legend is, which holds a line's swatch, its name and its
/// reading, so the legend wraps where its places do whatever names and readings fill them. A
/// reading takes at most `LEGEND_READING_SHARE` of the place and the name the rest, and either
/// is cut short where it is longer.
const LEGEND_SLOT_WIDTH: f32 = 160.0;
const LEGEND_READING_SHARE: f32 = 0.6;
/// The height of a legend's line of text, and the room above and below it in its place.
const LEGEND_LINE_HEIGHT: f32 = 20.0;
const LEGEND_ENTRY_PADDING: f32 = 2.0;

/// The most lines a chart of Apps draws: one in each App color, which the leading Apps and
/// Other take, and the whole machine's line.
const APP_LEGEND_SLOTS: usize = crate::live_projection::APP_COLORS.len() + 1;

/// Reserve one legend row until the recording tells us how many channels to show.
const FAN_LEGEND_SLOTS: usize = 2;

/// How tall a chart's plot is.
pub(crate) const PLOT_HEIGHT: f32 = 192.0;

/// The places the legend of the chart `id` keeps when it draws `lines`. A chart of Apps keeps
/// one for each line it can draw, since its readings name its Apps, the fan chart a row, and any
/// other chart one for each of its lines.
fn chart_legend_slots(id: &str, lines: usize) -> usize {
    if id == crate::live_projection::FANS_ID {
        return lines.max(FAN_LEGEND_SLOTS);
    }
    if is_app_chart(id) {
        return lines.max(APP_LEGEND_SLOTS);
    }

    lines
}

/// A chart's legend, which wraps its places onto as many rows as they need.
fn chart_legend_frame() -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(12.0))
        .mt(px(2.0))
        .text_size(px(12.0))
        .line_height(px(LEGEND_LINE_HEIGHT))
}

/// The `empty` places after the lines of the chart `id`'s legend, each as large as a line's, so
/// the legend is as tall as the lines its readings can draw.
fn chart_legend_empty(id: &str, empty: usize) -> impl Iterator<Item = gpui::Div> + '_ {
    assert!(empty <= APP_LEGEND_SLOTS);
    (0..empty).map(move |slot| {
        div()
            .debug_selector(move || format!("chart-legend-empty:{id}:{slot}"))
            .w(px(LEGEND_SLOT_WIDTH))
            .h(px(LEGEND_LINE_HEIGHT + LEGEND_ENTRY_PADDING * 2.0))
    })
}

/// The chart a card stands for while it has no readings to draw.
pub(crate) struct AbsentChart {
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
}

/// The card of `chart` while it has no readings to draw, as tall as the chart, with `notice`
/// saying why in place of the plot.
pub(crate) fn absent_chart(chart: &AbsentChart, notice: String) -> gpui::Div {
    let AbsentChart { id, title } = *chart;
    div()
        .flex_1()
        .min_w_0()
        .rounded(px(12.0))
        .border_1()
        .border_color(rgb(charts::LINE))
        .bg(rgb(PANEL))
        .px(px(12.0))
        .py(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .min_h(px(44.0))
                .text_size(px(14.0))
                .line_height(px(21.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(plot_notice(notice).h(px(PLOT_HEIGHT)))
        .child(div().h(px(crate::chart_axes::TIME_ROW_HEIGHT)))
        .child(chart_legend_frame().children(chart_legend_empty(id, chart_legend_slots(id, 0))))
}

/// `notice` centred in a plot's place, which says why the plot has nothing to draw.
pub(crate) fn plot_notice(notice: String) -> gpui::Div {
    let selector = notice.clone();
    div()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.0))
        .text_color(rgb(MUTED))
        .child(div().debug_selector(move || selector).child(notice))
}

/// The most lines a chart's legend shows each line's reading for. Past it the legend names
/// the lines alone, as the prototype's does, and the inspector holds the readings.
const LEGEND_VALUE_LINES_MAX: usize = 4;

pub(crate) struct ChartHelp {
    text: String,
    _cover: crate::live_plot_glide::Cover,
}

impl ChartHelp {
    pub(crate) fn new(text: String, cx: &mut gpui::App) -> Self {
        Self {
            text,
            _cover: crate::live_plot_glide::Cover::raise(cx),
        }
    }
}

fn chart_hover_second(
    window: Option<charts::TimeWindow>,
    bounds: Bounds<gpui::Pixels>,
    position: gpui::Point<gpui::Pixels>,
) -> Option<u64> {
    // The hitbox stays put while the painted axis slides. Its leftmost
    // sliver can still show a second that just left the readable range.
    let x = position.x.max(charts::plot_bounds(bounds).left());
    window?.second_at(chart_hover_fraction(bounds, point(x, position.y))?)
}

/// How far across the plot in `bounds` the pointer at `position` lies, if it lies on the plot.
fn chart_hover_fraction(
    bounds: Bounds<gpui::Pixels>,
    position: gpui::Point<gpui::Pixels>,
) -> Option<f32> {
    let rect = charts::plot_bounds(bounds);
    if !rect.contains(&position) {
        return None;
    }

    Some(f32::from(position.x - rect.origin.x) / f32::from(rect.size.width))
}

/// The selected App's disk chart, one line of the bytes read and written together as the
/// prototype draws it. A process group's disk chart keeps read and written apart.
pub(crate) const APP_DISK_PANEL: &str = "live-app-disk";

/// Which processes behind a point of a disk chart the readings knew the bytes of.
pub(crate) enum DiskCoverage {
    /// How many processes the readings knew the bytes of, and how many they did not.
    Counted { measured: u64, unavailable: u64 },
    /// Whether the readings missed the bytes of some process, where they keep no count of the
    /// processes, as over a span of seconds, whose sums count each process once a second. Only
    /// the files keep no such count.
    Uncounted { partial: bool },
}

impl DiskCoverage {
    /// Whether the point's bytes are a subtotal, the readings having missed some process's.
    fn partial(&self) -> bool {
        match self {
            Self::Counted { unavailable, .. } => *unavailable > 0,
            Self::Uncounted { partial } => *partial,
        }
    }
}

fn is_process_disk(panel: &Panel) -> bool {
    matches!(
        panel.id.as_str(),
        APP_DISK_PANEL | crate::live_process_history::DISK_PANEL
    )
}

/// Whether the chart `id` draws Apps, each on a line of its own beside Other.
fn is_app_chart(id: &str) -> bool {
    crate::live_app_charts::Metric::from_panel(id).is_some()
        || id == crate::live_app_charts::RESIDENT_PANEL_ID
}

/// What every App of the chart by App `panel` reads added up at `index`: its lines but the
/// dashed total of the whole Mac.
fn app_chart_reading(panel: &Panel, index: Option<usize>) -> String {
    let apps = (0..panel.lines.len()).filter(|line| panel.lines[*line].dashed != Some(true));
    let mut total = None;
    let mut incomplete = false;
    let mut combined = false;
    for line in apps {
        combined |= chart_line_combined(panel, line, index);
        incomplete |= chart_line_incomplete(panel, line, index);
        if let Some(value) = chart_line_value(panel, line, index) {
            total = Some(total.unwrap_or(0.0) + value);
        }
    }

    total.map_or_else(
        || "Unavailable".into(),
        |total| {
            let total = crate::live_projection::quantity_text(total, &panel.unit);
            let scope = if incomplete { "subtotal" } else { "all Apps" };
            let span = if combined { " combined" } else { "" };
            format!("{total} {scope}{span}")
        },
    )
}

/// The cursor over a chart. A state timeline draws it dashed and always, as the prototype does,
/// and a line chart draws it solid while the pointer is over it or a second is pinned.
fn chart_cursor(
    fraction: Option<f32>,
    hover: Option<Rc<crate::live_dashboard::ChartHover>>,
    dashed: bool,
    pointer: Option<gpui::Point<gpui::Pixels>>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let Some(fraction) = fraction else {
                return;
            };
            let rect = charts::plot_bounds(bounds);
            let fraction = hover
                .as_ref()
                .and_then(|hover| hover.fraction.get())
                .unwrap_or(fraction);
            let x = rect.origin.x + rect.size.width * fraction;
            if !dashed {
                if let Some(position) = pointer.filter(|position| rect.contains(position)) {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(rect.origin.x, position.y),
                            size(rect.size.width, px(1.0)),
                        ),
                        charts::cursor_color(),
                    ));
                }
                window.paint_quad(fill(
                    Bounds::new(point(x, rect.origin.y), size(px(1.0), rect.size.height)),
                    charts::cursor_color(),
                ));
                return;
            }
            let dash = px(3.0);
            let mut top = rect.origin.y;
            let bottom = rect.origin.y + rect.size.height;
            while top < bottom {
                let length = dash.min(bottom - top);
                window.paint_quad(fill(
                    Bounds::new(point(x, top), size(px(1.0), length)),
                    charts::alpha(charts::TEXT, 0.7),
                ));
                top += dash * 2.0;
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Lets a press on the plot start a drag, and its release anywhere end it.
fn drag_input(
    plot: gpui::Stateful<gpui::Div>,
    (source, measured): (SharedString, Rc<Cell<Bounds<gpui::Pixels>>>),
    cx: &mut Context<LiveDashboard>,
) -> gpui::Stateful<gpui::Div> {
    let (down_source, down_bounds) = (source.clone(), Rc::clone(&measured));
    let (up_source, up_bounds) = (source.clone(), Rc::clone(&measured));

    plot.on_mouse_down(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
            window.prevent_default();
            this.drag_begin(&down_source, (down_bounds.get(), event), cx);
        }),
    )
    .on_mouse_up(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
            this.drag_end(&up_source, (up_bounds.get(), event), cx);
        }),
    )
    .on_mouse_up_out(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
            this.drag_end(&source, (measured.get(), event), cx);
        }),
    )
}

impl Render for ChartHelp {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = self.text.clone();
        div()
            .debug_selector(move || text.clone())
            .w(px(320.0))
            .p(px(12.0))
            .rounded(px(6.0))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(GRID))
            .text_size(px(12.0))
            .text_color(rgb(crate::charts::TEXT))
            .font_family("Helvetica Neue")
            .child(self.text.clone())
    }
}

fn chart_reading(
    panel: &Panel,
    index: Option<usize>,
    line_value: impl Fn(usize) -> Option<f32>,
) -> String {
    let value = if panel.id == "live-power-breakdown" {
        line_value(0)
            .zip(line_value(1))
            .map(|(remainder, gpu)| remainder + gpu)
    } else {
        line_value(0)
    };
    if let Some(states) = &panel.states {
        return states
            .iter()
            .enumerate()
            .find(|(index, _)| value == Some(charts::number(*index)))
            .map_or_else(|| "Unavailable".to_owned(), |(_, state)| state.clone());
    }

    let unit = if panel.id == "live-memory" {
        "GiB app memory"
    } else {
        &panel.unit
    };
    let mut reading = line_reading(panel, value, unit);
    if value.is_some() {
        if chart_line_combined(panel, 0, index) {
            reading.push_str(" combined");
        }
        if chart_line_incomplete(panel, 0, index)
            || (panel.id == "live-power-breakdown" && chart_line_incomplete(panel, 1, index))
        {
            reading.push_str(" subtotal");
        }
    }
    reading
}

fn chart_line_combined(panel: &Panel, line: usize, index: Option<usize>) -> bool {
    let (Some(line), Some(index)) = (panel.lines.get(line), index) else {
        return false;
    };
    line.combined
        .as_ref()
        .is_some_and(|combined| combined.get(index) == Some(&true))
}

fn chart_line_incomplete(panel: &Panel, line: usize, index: Option<usize>) -> bool {
    let (Some(line), Some(index)) = (panel.lines.get(line), index) else {
        return false;
    };
    line.loss(index).is_some()
}

fn chart_line_value(panel: &Panel, line: usize, index: Option<usize>) -> Option<f32> {
    panel
        .lines
        .get(line)
        .and_then(|line| index.and_then(|index| line.values.get(index).copied().flatten()))
}

/// The value axes beside a plot `height` tall: the left axis, then any right-hand axes in
/// order outward.
struct PlotAxes {
    leading: crate::chart_axes::AxisLabels,
    trailing: Vec<crate::chart_axes::AxisLabels>,
    height: f32,
}

/// The labels of each right-hand axis that a visible line reads on.
fn trailing_axes(
    panel: &Panel,
    hidden: &[String],
    scales: &charts::Scales,
) -> Vec<crate::chart_axes::AxisLabels> {
    let mut axes = Vec::new();
    for axis in ["right1", "right2"] {
        let visible = panel.lines.iter().any(|line| {
            if hidden.contains(&line.name) {
                return false;
            }
            line.axis.as_deref() == Some(axis)
        });
        if visible {
            let scale = scales[axis];
            axes.push(charts::axis_labels(scale, charts::axis_unit(panel, axis)));
        }
    }
    axes
}

/// The value axes beside the plot. The headline reading left the card for the legend, as in
/// the prototype, and the row's selectors keep naming the reading the plot shows.
fn chart_plot_row(
    id: &str,
    reading: String,
    mut axes: PlotAxes,
    chart: gpui::AnyElement,
    gutter: gpui::Pixels,
) -> impl IntoElement {
    axes.leading.width = gutter;
    for labels in &mut axes.trailing {
        labels.width = px(60.0);
    }

    let selector = format!("chart-reading:{id}:{reading}");
    let height = px(axes.height);
    div().debug_selector(|| selector).child(
        div()
            .debug_selector(|| reading)
            .flex()
            .child(charts::axis_column(
                axes.leading,
                height,
                charts::AxisSide::Leading,
            ))
            .child(div().flex_1().min_w_0().child(chart))
            .children(
                axes.trailing
                    .into_iter()
                    .map(|labels| charts::axis_column(labels, height, charts::AxisSide::Trailing)),
            ),
    )
}

/// The target of the cell of a chart of states the pointer at `position` is on, which is the
/// reading that reached the state the cell shows rather than the second under the pointer.
fn chart_hover_state(
    panel: &Panel,
    bounds: Bounds<gpui::Pixels>,
    position: gpui::Point<gpui::Pixels>,
) -> Option<crate::live_hover::Target> {
    // Every chart of a board reads the second under the pointer.
    if panel.kind != "timeline" || panel.board.is_some() {
        return None;
    }
    let reach = state_reach(panel, chart_hover_fraction(bounds, position)?)?;

    Some(crate::live_hover::Target::of_peak(&reach.peak))
}

/// Inspects the hovered reading, else the selected second, else the newest reading.
fn chart_inspection(panel: &Panel, index: Option<usize>) -> Inspection {
    // A chart that draws no line, as the fan chart of a Mac without fans, still places its
    // readings.
    let readings = panel.lines.first().map_or_else(
        || panel.positions.as_ref().map_or(0, Vec::len),
        |line| line.values.len(),
    );
    let newest = readings.saturating_sub(1);
    let (lower, upper) = match &panel.positions {
        Some(positions) if panel.window.is_some() => {
            let (lower, upper) = crate::time_range::visible(positions);
            (lower, upper.min(newest))
        }
        _ => (0, newest),
    };
    assert!(lower <= upper);
    Inspection {
        lower,
        selected: index.or(panel.selected_index).unwrap_or(upper),
        upper,
    }
}

fn line_reading(panel: &Panel, value: Option<f32>, unit: &str) -> String {
    if let Some(states) = &panel.states {
        if panel.kind == "timeline" {
            // A timeline stores each state as its index among the panel's states.
            let state = value
                .and_then(|value| value.to_usize())
                .and_then(|index| states.get(index));
            return state.map_or_else(|| "Unavailable".into(), Clone::clone);
        }
    }
    value.map_or_else(
        || "Unavailable".into(),
        |value| crate::live_projection::quantity_text(value, unit),
    )
}

/// How far the cell at `fraction` across the plot of the chart of states `panel` reached, where a
/// reading other than the one its point draws read the state the cell shows. A range moves the
/// cells' positions and keeps every cell, so a cell is found by where it lies.
fn state_reach(panel: &Panel, fraction: f32) -> Option<crate::data::LineReach> {
    let cell = state_cell(panel, fraction)?;

    panel
        .lines
        .first()?
        .extremes
        .as_ref()?
        .get(cell)
        .copied()
        .flatten()
}

/// The cell of a chart of states whose position lies nearest `fraction`.
fn state_cell(panel: &Panel, fraction: f32) -> Option<usize> {
    let positions = panel.positions.as_deref()?;
    let after = positions.partition_point(|position| *position < fraction);
    let nearer_before = after.checked_sub(1).filter(|before| {
        positions
            .get(after)
            .is_none_or(|next| fraction - positions[*before] <= next - fraction)
    });

    Some(nearer_before.unwrap_or(after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pointer_on_a_chart_of_states_takes_the_cell_nearest_it() {
        // Goal: hovering a cell of a chart of states reads that cell rather than the next one.
        // Method: a chart of three cells, and a pointer on each side of the middle between two.
        let panel: Panel = serde_json::from_value(json!({
            "id": "pressure", "title": "Pressure", "unit": "", "kind": "timeline", "lines": [],
            "positions": [0.0, 0.5, 1.0]}))
        .unwrap();

        assert_eq!(state_cell(&panel, 0.6), Some(1));
        assert_eq!(state_cell(&panel, 0.9), Some(2));
    }

    #[test]
    fn a_cell_whose_state_the_files_read_hovers_the_reading_that_read_it() {
        // Goal: a hover of a cell of a chart of states names the reading that read the cell's
        // state, which the files name by its run, part and tick (TASK-224.7 scenario 6).
        // Method: a chart of states of two cells, each state read by a reading of the files, and
        // hover each cell.
        let mut panel: Panel = serde_json::from_value(json!({
            "id": "pressure", "title": "Pressure", "unit": "", "kind": "timeline",
            "lines": [{"name": "Pressure", "color": "#5794f2", "values": [1.0, 2.0]}],
            "positions": [0.0, 1.0]}))
        .unwrap();
        let first = recording_files::read::ReadingName {
            wall_second: 9_000,
            run: [1; 16],
            part: 0,
            tick: 0,
        };
        let name = recording_files::read::ReadingName {
            wall_second: 9_001,
            run: [1; 16],
            part: 0,
            tick: 1,
        };
        panel.lines[0].extremes = Some(vec![
            Some(crate::data::LineReach {
                high: 1.0,
                peak: first,
            }),
            Some(crate::data::LineReach {
                high: 2.0,
                peak: name,
            }),
        ]);
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(400.0), px(200.0)));
        let plot = charts::plot_bounds(bounds);
        let at_edge = |x| point(x, plot.center().y);

        let hovered = [plot.left(), plot.right() - px(1.0)]
            .map(|x| chart_hover_state(&panel, bounds, at_edge(x)));

        let seconds = hovered
            .each_ref()
            .map(|target| target.as_ref().map(|target| target.second));
        assert_eq!(seconds, [Some(9_000), Some(9_001)]);
        assert_eq!(
            hovered[1]
                .as_ref()
                .and_then(crate::live_hover::Target::name),
            Some(name)
        );
    }

    #[test]
    fn a_zoomed_chart_inspects_only_the_readings_inside_its_view() {
        // Goal: a chart zoomed to part of the history paints and scales to the readings it shows.
        // Method: place readings on both sides of the plot and read the inspected index range.
        let panel = json!({
            "selectedIndex": 1, "positions": [-0.5, 0.2, 0.6, 1.2], "segments": [0, 0, 0, 0],
            "id": "p", "title": "P", "unit": "%", "kind": "line",
            "lines": [{"name": "a", "color": "#fff", "values": [1.0, 2.0, 3.0, 4.0]}],
        });
        let mut panel: Panel = serde_json::from_value(panel).unwrap();
        panel.window = Some(crate::chart_axes::TimeWindow { first: 0, span: 60 });

        let inspection = chart_inspection(&panel, None);

        assert_eq!(
            (inspection.lower, inspection.selected, inspection.upper),
            (1, 1, 2)
        );
    }

    #[test]
    fn a_zoomed_chart_with_no_lines_inspects_the_readings_inside_its_view() {
        // Goal: a zoomed chart that draws no line, as the fan chart of a Mac without fans, takes
        // the range of readings inside its view from where its readings stand, as a chart with
        // lines does, rather than failing. Method: place readings on both sides of the plot of a
        // chart with no lines and read the inspected index range.
        let panel = json!({
            "positions": [-0.5, 0.2, 0.6, 1.2], "segments": [0, 0, 0, 0],
            "id": "p", "title": "P", "unit": "rpm", "kind": "line", "lines": [],
        });
        let mut panel: Panel = serde_json::from_value(panel).unwrap();
        panel.window = Some(crate::chart_axes::TimeWindow { first: 0, span: 60 });

        let inspection = chart_inspection(&panel, None);

        assert_eq!(
            (inspection.lower, inspection.selected, inspection.upper),
            (1, 2, 2)
        );
    }

    fn panel() -> Panel {
        serde_json::from_value(json!({"id":"live-cpu","title":"CPU","kind":"line",
            "unit":"%","lines":[],"positions":[0.998,0.999,0.9991],
            "selectedIndex":2}))
        .unwrap()
    }

    #[test]
    fn every_chart_reads_small_rates_in_the_unit_that_keeps_their_digits() {
        // Goal: a slow network rate reads as the prototype prints it rather than as 0.0 MB/s.
        // Method: read sub-unit values through a network panel and a CPU panel.
        let network: Panel = serde_json::from_value(json!({"id":"live-network",
            "title":"Network","kind":"line","unit":"MB/s","lines":[]}))
        .unwrap();
        assert_eq!(line_reading(&network, Some(0.0143), "MB/s"), "14.3 kB/s");
        assert_eq!(line_reading(&network, Some(2.5), "MB/s"), "2.5 MB/s");
        assert_eq!(line_reading(&network, None, "MB/s"), "Unavailable");
        assert_eq!(line_reading(&panel(), Some(42.0), "%"), "42%");
    }
}
