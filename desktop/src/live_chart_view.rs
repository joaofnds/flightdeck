use num_traits::ToPrimitive;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    Bounds, Context, IntoElement, Render, SharedString, Window, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};
use serde_json::Value;

use crate::charts::{self, GRID, Inspection, MUTED, PANEL};
use crate::data::Panel;
use crate::live_dashboard::LiveDashboard;
use crate::live_hover::Origin;
use crate::live_presentation::clock;
use crate::live_source::Snapshot;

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

/// The source of the readings an arrow step on a chart shows.
const CHART_STEP_SOURCE: &str = "chart-step";

/// The source of the readings a selection shows of its second while the reader reads it.
pub(crate) const SELECTION_SOURCE: &str = "selection";

#[cfg(test)]
#[path = "live_hover_cost_tests.rs"]
mod cost_tests;
#[path = "live_chart_inspector.rs"]
pub(crate) mod inspector;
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
        let scale = charts::axis_scale(panel, inspection, &hidden, "left");
        let trailing = trailing_axes(panel, inspection, &hidden);
        let shown = crate::live_plot::Shown::new(Rc::clone(panel), inspection, hidden, time);
        let (plot, measured) = self.plots.plot(shown, cx);
        assert!(
            panel.kind != "timeline",
            "a timeline draws through live_timeline"
        );
        let height = PLOT_HEIGHT;
        let chart = self
            .chart_events(
                div()
                    .relative()
                    .h(px(height))
                    .child(plot)
                    .child(chart_cursor(cursor, false))
                    .children(self.chart_tooltip(panel, index, cursor)),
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
        let time_row = chart_time_row(&axes, time);
        let reading = if is_process_disk(panel) {
            self.chart_disk_headline(panel, index)
        } else {
            self.chart_reading(panel, index)
        };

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
            .child(Self::chart_heading(panel, cx))
            .child(chart_plot_row(&panel.id, reading, axes, chart))
            .child(time_row)
            .child(self.chart_legends(panel, index, cx))
            .children(panel.caption.clone().map(timeline::timeline_caption_text))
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

    /// Where the cursor stands across `panel`: at the hovered second, or else at the pinned one.
    fn chart_cursor_fraction(&self, panel: &Panel) -> Option<f32> {
        let second = match &self.chart_hover {
            Some(hover) => hover.second,
            None => self.pinned_second()?,
        };
        if self.store_view_draws(panel) {
            if let Some(index) = self.store_view_index(panel) {
                return panel.positions.as_ref()?.get(index).copied();
            }
            return self.view_window()?.fraction_of(second);
        }
        // A chart the files drew stands its points where the files' seconds put them, whatever
        // the reader's readings hold.
        if self.files_drew(panel) {
            let name = self
                .reading_target()
                .filter(|target| target.second == second)
                .and_then(crate::live_hover::Target::name);
            if let Some(index) = self.chart_files_index(panel, second, name) {
                return panel.positions.as_ref()?.get(index).copied();
            }
            return self.view_window()?.fraction_of(second);
        }
        let snapshot = self.snapshot.as_deref()?;
        if let Some(target) = self.reading_target() {
            if let Some(index) = target_index(panel, snapshot, target) {
                if let Some(position) = panel.positions.as_ref()?.get(index) {
                    return Some(*position);
                }
            }
        }

        cursor_fraction(panel, snapshot, self.view_window(), Some(second))
    }

    fn chart_process_groups(
        &self,
        panel: &Panel,
    ) -> Option<&viewer::app_process_groups_history::AppProcessGroupsHistory> {
        if !panel.id.starts_with("live-process-groups-") {
            return None;
        }

        self.snapshot.as_ref()?.process_history.as_ref()?.all()
    }

    fn chart_inspection_index(&self, panel: &Panel) -> Option<usize> {
        if self.store_view_draws(panel) {
            return self.store_view_index(panel);
        }
        if self.files_drew(panel) {
            let Some(target) = self.reading_target() else {
                return panel.selected_index;
            };
            return self.chart_files_index(panel, target.second, target.name());
        }
        // Before the worker's first reading only the store's View draws a chart, at its newest
        // second.
        let Some(snapshot) = self.snapshot.as_deref() else {
            return panel.selected_index;
        };

        match self.reading_target() {
            Some(target) => target_index(panel, snapshot, target),
            None => inspection_index(panel, snapshot, None),
        }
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

    fn chart_reading(&self, panel: &Panel, index: Option<usize>) -> String {
        if self.is_opening() {
            if !self.store_view_draws(panel) {
                return crate::live_dashboard::LOADING.into();
            }
        }
        if let Some(history) = self.chart_process_groups(panel) {
            return format!("{} captured named groups", history.named_group_count);
        }
        if let Some(history) = self.chart_attribution_history(panel) {
            return history.headline(index);
        }
        if let Some(history) = self.chart_resident_history(panel) {
            return history.headline(index);
        }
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

        if panel.id == "live-battery-charging" {
            let charging = self.shown_summary()["battery"]["charging"].as_bool();

            return match charging {
                Some(true) => "Charging",
                Some(false) => "Not charging",
                None => "Unavailable",
            }
            .into();
        }

        if panel.id == "live-memory-pressure" {
            let summary = self.shown_summary();
            return crate::live_views::pressure(&summary["pressure"]).to_owned();
        }
        if is_app_chart(&panel.id) {
            return app_chart_reading(panel, index);
        }

        chart_reading(panel, |line| self.chart_value(panel, line, index))
    }

    /// What `line` of `panel` reads at the reading the page shows: its point at `index`, or what
    /// the reading itself read where the chart draws no point of it, as a held maximum may.
    fn chart_value(&self, panel: &Panel, line: usize, index: Option<usize>) -> Option<f32> {
        if index.is_some() {
            return chart_line_value(panel, line, index);
        }
        let summary = self.shown_summary();
        match crate::live_projection::reading_value(&self.request.route, &panel.id, line, &summary)
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("Reading of a chart: {error}");
                None
            }
        }
    }

    fn chart_line_reading(&self, panel: &Panel, line: usize, index: Option<usize>) -> String {
        if self.is_opening() {
            if !self.store_view_draws(panel) {
                return crate::live_dashboard::LOADING.into();
            }
        }
        if let Some(history) = self.chart_process_groups(panel) {
            return crate::live_process_history::groups::reading(history, &panel.id, line, index);
        }
        if let Some(reading) = self.snapshot.as_ref().and_then(|snapshot| {
            crate::live_process_history::captured_reading(
                snapshot.process_history.as_ref()?.payload()?,
                &panel.id,
                index,
            )
        }) {
            return reading;
        }

        if let Some(history) = self.chart_attribution_history(panel) {
            return history.reading(line, index);
        }
        if let Some(history) = self.chart_resident_history(panel) {
            return history.reading(line, index);
        }
        let value = self.chart_value(panel, line, index);
        let unit = panel
            .lines
            .get(line)
            .and_then(|line| line.unit.as_deref())
            .unwrap_or(&panel.unit);
        let reading = line_reading(panel, value, unit);
        if !is_process_disk(panel) {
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
        let reading = line_reading(panel, value, &panel.unit);
        if value.is_none() {
            return reading;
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
    /// knew the bytes of: from the files where they drew the chart, and otherwise from the
    /// worker's history. None where neither says.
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
        if self.files_drew(panel) {
            return self.files_disk_coverage(&panel.id, line, index?);
        }
        let field = if panel.id == APP_DISK_PANEL {
            "disk_io_bytes"
        } else {
            ["disk_read_bytes", "disk_written_bytes"][line]
        };
        // Panels retain the accepted history while exact preview details load.
        let snapshot = self.snapshot.as_ref()?;
        let measure = &process_history_payload(panel, snapshot)?["points"].get(index?)?[field];

        Some(DiskCoverage::Counted {
            measured: measure["measured_members"].as_u64()?,
            unavailable: measure["unavailable_members"].as_u64()?,
        })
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
        chart
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .on_key_down(cx.listener(Self::chart_keyboard))
            .child(hover)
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
        let move_panel = Rc::clone(panel);
        let hover_panel = Rc::clone(panel);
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
            .children(self.reading_membership_observer(move_source.clone(), cx))
            .children(self.drag_band(&source))
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.chart_hover_target_moved(
                        &move_source,
                        &move_panel,
                        &move_bounds,
                        event.position,
                        cx,
                    );
                }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                let hovered_at = Instant::now();
                if !this.chart_anchor_matches(&hover_panel) {
                    return;
                }

                if *hovered {
                    if !this.pointer_inside_window() {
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
        panel: &Rc<Panel>,
        measured: &Cell<Bounds<gpui::Pixels>>,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hovered_at = Instant::now();
        if !self.chart_anchor_matches(panel) {
            return;
        }

        if self.chart_pointer != Some(position) {
            self.chart_pointer = Some(position);
            cx.notify();
        }
        self.drag_move(source, measured.get(), position.x, cx);
        if let Some(target) = chart_hover_state(panel, measured.get(), position) {
            self.hover_reading_target(source.clone(), target, hovered_at, cx);
            return;
        }
        let second = chart_hover_second(self.view_window(), measured.get(), position);
        self.chart_hover_update(source, second, hovered_at, cx);
    }

    fn chart_hover_update(
        &mut self,
        source: &SharedString,
        second: Option<u64>,
        hovered_at: Instant,
        cx: &mut Context<Self>,
    ) {
        if let Some(second) = second {
            let Some(target) = self.hover_target_of_second(second) else {
                return;
            };
            self.hover_reading_target(source.clone(), target, hovered_at, cx);
        } else {
            self.clear_reading_target(source, cx);
        }
    }

    /// The target of a chart's hover of `second`: the second itself where the files draw the
    /// page, and otherwise the worker's, none before the worker's first reading.
    pub(crate) fn hover_target_of_second(&self, second: u64) -> Option<crate::live_hover::Target> {
        if self.files_draw_request() {
            return Some(crate::live_hover::Target::of_second(second));
        }

        let snapshot = self.snapshot.as_deref()?;
        Some(self.hover_target(snapshot, second))
    }

    /// The target of a hover of `second`: where the page draws from the store's View, the second
    /// whose point its charts draw there, named by the tick the View holds of it, and otherwise
    /// the worker's.
    fn hover_target(&self, snapshot: &Snapshot, second: u64) -> crate::live_hover::Target {
        let Some(shown) = self.store_view_point_second(second) else {
            return crate::live_hover::Target::regular(snapshot, second);
        };

        match self.store_view_target(shown) {
            Some(target) => target,
            None => crate::live_hover::Target::regular(snapshot, shown),
        }
    }

    fn chart_anchor_matches(&self, panel: &Rc<Panel>) -> bool {
        self.panels
            .iter()
            .take(16)
            .any(|anchor| Rc::ptr_eq(anchor, panel))
    }

    fn chart_accessibility(
        &self,
        chart: gpui::Div,
        panel: &Panel,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (second, reading) = self.chart_accessibility_reading(panel);
        let first = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.catalog["first_second"].as_u64());
        let last = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.catalog["last_second"].as_u64());
        chart
            .id(SharedString::from(format!("{}-plot", panel.id)))
            .debug_selector(|| format!("{}-plot", panel.id))
            .accessibility_id(format!("flightdeck.chart.{}", panel.id))
            .role(gpui::Role::Slider)
            .aria_label(format!("{} history inspection", panel.title))
            .aria_description(
                "Left and right inspect adjacent seconds and Enter selects the one shown; \
                 unavailable readings are gaps",
            )
            .when_some(second.and_then(|value| value.to_f64()), |chart, value| {
                chart.aria_numeric_value(value).aria_numeric_value_step(1.0)
            })
            .when_some(first.and_then(|value| value.to_f64()), |chart, value| {
                chart.aria_min_numeric_value(value)
            })
            .when_some(last.and_then(|value| value.to_f64()), |chart, value| {
                chart.aria_max_numeric_value(value)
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
        let mut reading = format!(
            "{}; {}",
            second.map_or_else(
                || "Waiting".into(),
                |second| format!("{}; Unix second {second}", clock(second, true))
            ),
            self.chart_reading(panel, self.chart_inspection_index(panel))
        );
        if let Some(history) = self.chart_attribution_history(panel) {
            if let Some(reference) = history.reference_reading(self.chart_inspection_index(panel)) {
                reading.push_str("; ");
                reading.push_str(&reference);
            }
        } else if is_app_chart(&panel.id) {
            reading.push_str(&self.chart_whole_mac_readings(panel));
        }

        (second, reading)
    }

    /// What the dashed total of the whole Mac of the chart by App `panel` reads beside its
    /// Apps, after its name, none where the chart draws no such total.
    fn chart_whole_mac_readings(&self, panel: &Panel) -> String {
        let index = self.chart_inspection_index(panel);
        let dashed = (0..panel.lines.len()).filter(|line| panel.lines[*line].dashed == Some(true));
        let mut readings = String::new();
        for line in dashed {
            readings.push_str("; ");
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
    fn chart_accessible_step(&mut self, delta: i64, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Shows the second `delta` seconds from the one shown, from the readings the page holds,
    /// as a hover does, so a step to a held second reads nothing until Enter selects it. A step
    /// to a second the page does not show selects that second, which reads it.
    pub(crate) fn chart_step(&mut self, delta: i64, cx: &mut Context<Self>) {
        if self.files_draw_request() {
            self.chart_step_files(delta, cx);
            return;
        }

        let Some(context) = self.context_snapshot() else {
            return;
        };

        // The page drawn from the store's View shows its newest second, which the worker's
        // readings may not hold, and a rested reader reads no more of them.
        let newest = self.store_view_last_second();
        let selection = KeyboardSelection {
            stepped: self.chart_stepped_second(),
            accepted: self
                .request
                .second
                .or(newest)
                .or(context.selection["second"].as_u64()),
            newest,
        };
        // A reading that left its older seconds to the View has no stretches of its own to step
        // across.
        let next = if self.older_seconds_left_to_view() {
            keyboard_second_stepped(&selection, context, |second| {
                self.chart_step_view_second(second, delta)
            })
        } else {
            keyboard_second(&selection, delta, context)
        };
        let Some(next) = next else {
            return;
        };
        if Some(next) == selection.stepped.or(selection.accepted) {
            return;
        }
        // A held second keeps the window the charts were drawn in, so a step stops at its edges
        // rather than showing a second off the charts.
        if self.holds_second() {
            let window = self.view_window();
            if window.and_then(|window| window.fraction_of(next)).is_none() {
                return;
            }
        }

        // The page drawn from the store's View shows a step as it shows the pointer's hover.
        let target = match newest {
            Some(_) => Some(self.hover_target(context, next)),
            None => self.held_target(next),
        };
        match target {
            Some(target) => {
                self.set_reading_target(CHART_STEP_SOURCE.into(), target, Origin::Keyboard, cx);
            }
            None => self.inspect(next, cx),
        }
    }

    /// Shows the second `delta` seconds from the one shown where the files draw the page, as a
    /// hover of it does: from the second a step shows, the held second, or the newest second
    /// the files read. A step stops at the edges of the window the charts show, as a hover does.
    fn chart_step_files(&mut self, delta: i64, cx: &mut Context<Self>) {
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

    /// The second a step of `delta` from `second` shows on the charts drawn from the store's
    /// View: the first second in that direction whose point the View draws is another than the
    /// point of `second`, or a gap, since every second of an older stretch shows one point.
    fn chart_step_view_second(&self, second: u64, delta: i64) -> u64 {
        crate::live_projection::stepped_second_by(second, delta, |second| {
            self.store_view_point_second(second).unwrap_or(second)
        })
    }

    /// The target of `second` when the page shows readings that hold it.
    pub(crate) fn held_target(&self, second: u64) -> Option<crate::live_hover::Target> {
        let snapshot = self.snapshot.as_deref()?;
        // A reading that left its points to the View holds none to name a second by, its own
        // second included, so the page names the second once the read of it arrives.
        if self.points_left_to_view() {
            return None;
        }
        if !crate::live_projection::holds_second(&snapshot.selection, second) {
            return None;
        }

        Some(crate::live_hover::Target::regular(snapshot, second))
    }

    /// Pins the second an arrow step shows, which then reads it with its context.
    fn chart_step_select(&mut self, cx: &mut Context<Self>) {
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
    fn chart_stepped_second(&self) -> Option<u64> {
        let preview = self.preview.as_ref()?;
        if preview.source.as_ref() != CHART_STEP_SOURCE {
            return None;
        }

        Some(preview.target.second)
    }

    fn chart_heading(panel: &Rc<Panel>, cx: &mut Context<Self>) -> impl IntoElement {
        let help = panel.help.clone().unwrap_or_else(|| {
            "Unavailable readings remain gaps. Drag across a chart to zoom to that stretch, \
            or click it to pin its second on every page."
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
            .tooltip(move |_, cx| cx.new(|_| ChartHelp(help.clone())).into());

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
                    .child(panel.title.clone()),
            )
            .child(data)
            .child(about)
    }

    fn chart_hidden(&self, panel: &Panel) -> Rc<Vec<String>> {
        Rc::new(
            panel
                .lines
                .iter()
                .take(16)
                .enumerate()
                .filter(|(index, _)| self.hidden.contains(&self.chart_legend_key(panel, *index)))
                .map(|(_, line)| line.name.clone())
                .collect(),
        )
    }

    pub(crate) fn chart_legend_key(&self, panel: &Panel, index: usize) -> String {
        let line = &panel.lines[index];
        if let Some(history) = self.chart_attribution_history(panel) {
            if history.is_reference(index) {
                return format!("{}\tmachine-reference", panel.id);
            }

            return format!("{}\tapp-series\t{}", panel.id, line.name);
        }

        format!("{}\t{}", panel.id, line.name)
    }

    fn chart_legends(
        &self,
        panel: &Panel,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut legends = chart_legend_frame();
        for (line_index, line) in panel.lines.iter().take(16).enumerate() {
            let key = self.chart_legend_key(panel, line_index);
            let reading = self.chart_line_reading(panel, line_index, index);
            let shown = (panel.lines.len() <= LEGEND_VALUE_LINES_MAX).then_some(reading.as_str());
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
                panel.id == crate::live_resident_history::PANEL_ID,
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

/// The places the fan chart keeps, one row of them, since its readings name its fans and a Mac
/// with fans has one or two.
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

pub(crate) struct ChartHelp(pub(crate) String);

struct KeyboardSelection {
    stepped: Option<u64>,
    accepted: Option<u64>,
    /// The newest second of the store's View the page draws, past the worker's last reading.
    newest: Option<u64>,
}

/// The second a step of `delta` shows from the one shown, held to the recording's edges.
fn keyboard_second(keys: &KeyboardSelection, delta: i64, snapshot: &Snapshot) -> Option<u64> {
    keyboard_second_stepped(keys, snapshot, |second| {
        crate::live_projection::stepped_second(&snapshot.selection, second, delta)
    })
}

/// The second `step` shows from the one shown, held to the recording's edges.
fn keyboard_second_stepped(
    keys: &KeyboardSelection,
    snapshot: &Snapshot,
    step: impl FnOnce(u64) -> u64,
) -> Option<u64> {
    let second = keys.stepped.or(keys.accepted)?;
    let mut next = step(second);
    let catalog = &snapshot.catalog;
    if let Some(first) = catalog["first_second"].as_u64() {
        next = next.max(first);
    }
    if let Some(last) = keys.newest.or(catalog["last_second"].as_u64()) {
        next = next.min(last);
    }
    Some(next)
}

fn chart_hover_second(
    window: Option<charts::TimeWindow>,
    bounds: Bounds<gpui::Pixels>,
    position: gpui::Point<gpui::Pixels>,
) -> Option<u64> {
    window?.second_at(chart_hover_fraction(bounds, position)?)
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
    crate::live_app_attribution_history::Metric::from_panel(id).is_some()
        || id == crate::live_resident_history::PANEL_ID
}

/// What every App of the chart by App `panel` reads added up at `index`: its lines but the
/// dashed total of the whole Mac.
fn app_chart_reading(panel: &Panel, index: Option<usize>) -> String {
    let apps = (0..panel.lines.len()).filter(|line| panel.lines[*line].dashed != Some(true));
    let mut total = None;
    for line in apps {
        if let Some(value) = chart_line_value(panel, line, index) {
            total = Some(total.unwrap_or(0.0) + value);
        }
    }

    total.map_or_else(
        || "Unavailable".into(),
        |total| {
            let total = crate::live_projection::quantity_text(total, &panel.unit);
            format!("{total} all Apps")
        },
    )
}

fn is_process_history(panel: &Panel) -> bool {
    if panel.id.starts_with("live-app-") {
        return true;
    }

    panel
        .id
        .starts_with(crate::live_process_history::PANEL_PREFIX)
}

fn process_history_payload<'a>(panel: &Panel, snapshot: &'a Snapshot) -> Option<&'a Value> {
    if panel
        .id
        .starts_with(crate::live_process_history::PANEL_PREFIX)
    {
        return snapshot.process_history.as_ref()?.payload();
    }

    snapshot.history.as_deref()
}

fn target_index(
    panel: &Panel,
    snapshot: &Snapshot,
    target: &crate::live_hover::Target,
) -> Option<usize> {
    target.identity()?;
    if panel.id.starts_with("live-process-groups-") {
        return crate::live_process_history::groups::index(
            snapshot.process_history.as_ref()?.all()?,
            target,
        );
    }
    if let Some(metric) = crate::live_app_attribution_history::Metric::from_panel(&panel.id) {
        return snapshot.attribution_history(metric)?.index(Some(target));
    }
    if panel.id == crate::live_resident_history::PANEL_ID {
        return snapshot.resident_history.as_ref()?.index(Some(target));
    }
    if panel.kind == "timeline" {
        return inspection_index(panel, snapshot, Some(target.second));
    }
    if is_process_history(panel) {
        return process_history_payload(panel, snapshot)?["points"]
            .as_array()?
            .iter()
            .take(crate::data::LIVE_SAMPLE_LIMIT)
            .rposition(|point| target.matches(point.get("observation").unwrap_or(point)));
    }
    let recent = snapshot
        .selection
        .trends()?
        .iter()
        .take(crate::data::LIVE_SAMPLE_LIMIT)
        .rposition(|trend| target.matches(trend.point()));
    if let Some(index) = recent {
        return Some(index + crate::live_projection::older_count(&snapshot.selection));
    }

    snapshot.selection["earlier_trends"]
        .as_array()?
        .iter()
        .take(crate::data::LIVE_SAMPLE_LIMIT)
        .rposition(|point| target.matches(point))
}

/// The cursor over a chart. A state timeline draws it dashed and always, as the prototype does,
/// and a line chart draws it solid while the pointer is over it or a second is pinned.
fn chart_cursor(fraction: Option<f32>, dashed: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let Some(fraction) = fraction else {
                return;
            };
            let rect = charts::plot_bounds(bounds);
            let x = rect.origin.x + rect.size.width * fraction;
            if !dashed {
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

fn cursor_fraction(
    panel: &Panel,
    snapshot: &Snapshot,
    view: Option<charts::TimeWindow>,
    hover: Option<u64>,
) -> Option<f32> {
    let second = hover?;
    if let Some(index) = inspection_index(panel, snapshot, Some(second)) {
        return panel.positions.as_ref()?.get(index).copied();
    }

    view?.fraction_of(second)
}

impl Render for ChartHelp {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = self.0.clone();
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
            .child(self.0.clone())
    }
}

fn chart_reading(panel: &Panel, line_value: impl Fn(usize) -> Option<f32>) -> String {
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
    line_reading(panel, value, unit)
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
    inspection: charts::Inspection,
    hidden: &[String],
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
            let scale = charts::axis_scale(panel, inspection, hidden, axis);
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
    axes: PlotAxes,
    chart: gpui::AnyElement,
) -> impl IntoElement {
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

/// The time labels under the plot, inset by the value axes on either side.
fn chart_time_row(
    axes: &PlotAxes,
    time: Option<crate::chart_axes::TimeWindow>,
) -> impl IntoElement + use<> {
    let trailing_width = axes
        .trailing
        .iter()
        .fold(px(0.0), |width, labels| width + labels.width);
    div()
        .pl(axes.leading.width)
        .pr(trailing_width)
        .h(px(crate::chart_axes::TIME_ROW_HEIGHT))
        .child(charts::time_labels(time))
}

/// The target of the cell of a chart of states the pointer at `position` is on, which is the
/// reading that reached the state the cell shows rather than the second under the pointer.
fn chart_hover_state(
    panel: &Panel,
    bounds: Bounds<gpui::Pixels>,
    position: gpui::Point<gpui::Pixels>,
) -> Option<crate::live_hover::Target> {
    if panel.kind != "timeline" {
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

fn inspection_index(panel: &Panel, snapshot: &Snapshot, second: Option<u64>) -> Option<usize> {
    let Some(second) = second else {
        return panel.selected_index;
    };
    if snapshot.selection["second"].as_u64() == Some(second) {
        return panel.selected_index;
    }
    if panel.id.starts_with("live-process-groups-") {
        let target = crate::live_hover::Target::regular(snapshot, second);
        return crate::live_process_history::groups::index(
            snapshot.process_history.as_ref()?.all()?,
            &target,
        );
    }
    if let Some(metric) = crate::live_app_attribution_history::Metric::from_panel(&panel.id) {
        let target = crate::live_hover::Target::regular(snapshot, second);
        return snapshot.attribution_history(metric)?.index(Some(&target));
    }
    if panel.id == crate::live_resident_history::PANEL_ID {
        let target = crate::live_hover::Target::regular(snapshot, second);
        return snapshot.resident_history.as_ref()?.index(Some(&target));
    }

    if panel.kind == "timeline" {
        return state_cell(panel, panel.window?.fraction_of(second)?);
    }

    let at_second = |point: &Value| {
        let stamp = point.get("observation").unwrap_or(point);
        wall_second(&stamp["wall_ns"]) == Some(second)
    };
    if is_process_history(panel) {
        return process_history_payload(panel, snapshot)?["points"]
            .as_array()?
            .iter()
            .take(crate::data::LIVE_SAMPLE_LIMIT)
            .rposition(at_second);
    }
    let recent = snapshot
        .selection
        .trends()?
        .iter()
        .take(crate::data::LIVE_SAMPLE_LIMIT)
        .map(viewer::TrendPoint::point)
        .rposition(at_second);
    if let Some(index) = recent {
        return Some(index + crate::live_projection::older_count(&snapshot.selection));
    }

    crate::live_projection::older_index(&snapshot.selection, second)
}

fn wall_second(value: &Value) -> Option<u64> {
    let wall = if let Some(value) = value.as_u64() {
        value
    } else {
        match value.as_str()?.parse::<u64>() {
            Ok(value) => value,
            Err(_) => return None,
        }
    };
    Some(wall / 1_000_000_000)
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
        // state, whether the worker named it with its boot or the files named it by its run,
        // part and tick (TASK-224.7 scenario 6).
        // Method: a chart of states of two cells, the first's state read by a reading of the
        // worker and the second's by one of the files, and hover each cell.
        use crate::data::Peak;

        let mut panel: Panel = serde_json::from_value(json!({
            "id": "pressure", "title": "Pressure", "unit": "", "kind": "timeline",
            "lines": [{"name": "Pressure", "color": "#5794f2", "values": [1.0, 2.0]}],
            "positions": [0.0, 1.0]}))
        .unwrap();
        let place = crate::data::MachinePlace {
            wall_ns: 9_000_000_000_000,
            ..crate::data::MachinePlace::default()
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
                peak: Peak::Place(place),
            }),
            Some(crate::data::LineReach {
                high: 2.0,
                peak: Peak::Name(name),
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
    fn keyboard_steps_walk_from_the_stepped_second_within_the_recording() {
        // Goal: the second a step shows is the next step's input, held to the recording's edges.
        // Method: step both ways from a stepped second, then outward from each edge.
        let mut snapshot = snapshot();
        snapshot.catalog = json!({"first_second":900,"last_second":1100});
        let mut selection = KeyboardSelection {
            stepped: None,
            accepted: Some(1000),
            newest: None,
        };
        selection.stepped = keyboard_second(&selection, 1, &snapshot);
        assert_eq!(keyboard_second(&selection, 1, &snapshot), Some(1002));
        assert_eq!(keyboard_second(&selection, -1, &snapshot), Some(1000));
        selection.stepped = Some(1100);
        assert_eq!(keyboard_second(&selection, 1, &snapshot), Some(1100));
        selection.stepped = Some(900);
        assert_eq!(keyboard_second(&selection, -1, &snapshot), Some(900));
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

    fn snapshot() -> Snapshot {
        Snapshot {
            generation: 1,
            catalog: Value::Null,
            selection: crate::live_source::Presentation::Legacy(viewer::Selection::from_json(
                json!({"second":1000,"context_last_second":1000,"trends":[
                {"wall_ns":998_100_000_000_u64},
                {"wall_ns":1_000_100_000_000_u64},
                {"wall_ns":1_000_200_000_000_u64}]}),
            )),
            apps: None,
            detail: None,
            history: None,
            cpu_detail: None,
            cpu_history: None,
            resident_history: None,
            app_attribution_history: None,
            overview_app_histories: None,
            histories_pending: false,
            points_keeping: crate::live_source::PointsKeeping::Kept,
            app_chart_source: crate::live_source::AppChartSource::Reading,
            process_history: None,
            rankings: None,
            app_ranks: None,
            app_parts: None,
            read_ms: 0.0,
        }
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

    #[test]
    fn timestamp_parsing_keeps_exact_seconds() {
        // Both backend encodings select seconds using integer arithmetic rather than f32 time.
        assert_eq!(
            wall_second(&serde_json::json!("1700000000999999999")),
            Some(1_700_000_000)
        );
        assert_eq!(wall_second(&Value::Null), None);
    }

    #[test]
    fn hover_keeps_selected_alternative_and_does_not_fill_empty_seconds() {
        // Two observations share a second: retain its exact selection, while a gap stays empty.
        let snapshot = snapshot();
        let panel = panel();
        assert_eq!(inspection_index(&panel, &snapshot, None), Some(2));
        assert_eq!(inspection_index(&panel, &snapshot, Some(1000)), Some(2));
        assert_eq!(inspection_index(&panel, &snapshot, Some(998)), Some(0));
        assert_eq!(inspection_index(&panel, &snapshot, Some(999)), None);
        let full = charts::TimeWindow {
            first: 101,
            span: 900,
        };
        let zoomed = charts::TimeWindow {
            first: 900,
            span: 101,
        };
        let fraction = cursor_fraction(&panel, &snapshot, Some(full), Some(999)).unwrap();
        assert!((fraction - 898.5 / 900.0).abs() < f32::EPSILON);
        let fraction = cursor_fraction(&panel, &snapshot, Some(zoomed), Some(999)).unwrap();
        assert!((fraction - 99.5 / 101.0).abs() < f32::EPSILON);
    }

    fn long_snapshot() -> Snapshot {
        let point = |second: u64, publication: u64| {
            json!({"run": "00000000000000010000000000000002",
                "boot": "00000000000000030000000000000004", "segment": 1,
                "wall_ns": second * 1_000_000_000, "publication": publication})
        };
        let mut snapshot = snapshot();
        snapshot.selection = crate::live_source::Presentation::Legacy(
            viewer::Selection::from_json(json!({"second": 5000, "context_last_second": 5000,
            "earlier_stride_seconds": 10,
            "earlier_trends": [point(2000, 1), point(2010, 2)],
            "trends": [point(4101, 3), point(5000, 4)]})),
        );
        snapshot
    }

    fn cell_positions(count: u16) -> Vec<f32> {
        (0..count)
            .map(|cell| (f32::from(cell) + 0.5) / f32::from(count))
            .collect()
    }

    fn long_panel(kind: &str, readings: usize) -> Panel {
        let mut panel: Panel = serde_json::from_value(json!({"id":"live-cpu","title":"CPU",
            "kind":kind,"unit":"%","lines":[{"name":"a","color":"#fff",
            "values":vec![1.0; readings]}], "selectedIndex": readings - 1}))
        .unwrap();
        panel.window = Some(charts::TimeWindow {
            first: 1401,
            span: 3600,
        });
        panel
    }

    #[test]
    fn hover_finds_older_readings_after_the_tail_offset_of_every_index() {
        // Goal: a chart over the whole hour hovers the reading its pointer is over, whether it is
        // an older thinned reading or a recent one. Method: ask for seconds in the older tail,
        // between its readings, and in the recent context of a chart that holds both.
        let snapshot = long_snapshot();
        let panel = long_panel("line", 4);

        assert_eq!(inspection_index(&panel, &snapshot, Some(2013)), Some(1));
        assert_eq!(inspection_index(&panel, &snapshot, Some(2000)), Some(0));
        assert_eq!(inspection_index(&panel, &snapshot, Some(2020)), None);
        assert_eq!(inspection_index(&panel, &snapshot, Some(4101)), Some(2));
        assert_eq!(inspection_index(&panel, &snapshot, Some(5000)), Some(3));
        let target = crate::live_hover::Target::regular(&snapshot, 2013);
        assert_eq!(target.second, 2010);
        assert_eq!(target_index(&panel, &snapshot, &target), Some(1));
        let target = crate::live_hover::Target::regular(&snapshot, 4101);
        assert_eq!(target_index(&panel, &snapshot, &target), Some(2));
    }

    #[test]
    fn a_range_keeps_each_second_of_a_timeline_in_its_own_cell() {
        // Goal: a range moves a timeline's cells and keeps all of them, so the readout under a
        // second stays that second's. Method: an hour's cells zoomed to their last half, and ask
        // for a second inside it.
        let snapshot = long_snapshot();
        let mut panel = long_panel("timeline", 3600);
        panel.positions = Some(cell_positions(3600));
        crate::time_range::zoom(
            &mut panel,
            charts::TimeWindow {
                first: 3201,
                span: 1800,
            },
        );

        assert_eq!(inspection_index(&panel, &snapshot, Some(4101)), Some(2700));
    }

    #[test]
    fn a_timeline_over_the_whole_hour_hovers_the_cell_of_the_second() {
        // Goal: a state timeline holds a cell per second of the hour, so hover names the cell
        // from the chart's own first second. Method: ask for an older and a recent second.
        let snapshot = long_snapshot();
        let mut panel = long_panel("timeline", 3600);
        panel.positions = Some(cell_positions(3600));

        assert_eq!(inspection_index(&panel, &snapshot, Some(2013)), Some(612));
        assert_eq!(inspection_index(&panel, &snapshot, Some(4101)), Some(2700));
    }
}
