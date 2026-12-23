use num_traits::ToPrimitive;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    Bounds, Context, IntoElement, SharedString, Window, canvas, div, fill, point, prelude::*, px,
    size,
};

use crate::chart_axes::clock;
use crate::charts::{self, Inspection};
use crate::data::Panel;
use crate::live_dashboard::LiveDashboard;
use crate::live_hover::Origin;
use crate::live_plot::Measured;
use crate::live_projection::BOARD_PANELS_MAX;

/// What a chart shows: the reading it inspects and that reading's index, and the window of the
/// range it spans.
#[derive(Clone)]
pub(crate) struct ChartLook {
    pub(crate) index: Option<usize>,
    /// Where the cursor stands across the chart, none where it draws none.
    pub(crate) cursor: Option<f32>,
    pub(crate) inspection: Inspection,
    pub(crate) time: Option<charts::TimeWindow>,
}

/// A move hits the last painted plot, even when the files have advanced its axis
/// and replaced its panel before GPUI installs the next frame's listeners.
struct PaintedPlot {
    panel: Rc<Panel>,
    route: String,
    second: Option<u64>,
    range: crate::time_range::Range,
    recording: Option<std::path::PathBuf>,
    window: Option<charts::TimeWindow>,
}

impl PaintedPlot {
    fn of(page: &LiveDashboard, panel: &Rc<Panel>) -> Self {
        Self {
            panel: Rc::clone(panel),
            route: page.request.route.clone(),
            second: page.request.second,
            range: page.displayed_range(),
            recording: page.files_shown_recording().map(ToOwned::to_owned),
            window: page.view_window(),
        }
    }

    fn same_page(&self, page: &LiveDashboard) -> bool {
        self.route == page.request.route
            && self.second == page.request.second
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
        let target = chart_hover_second(self.window, bounds, position)?;
        if window.contains(target) {
            return Some(crate::live_hover::Target::of_second(target));
        }

        // At the left edge the painted second can already have rolled off.
        // Retarget the same position on the axis that can still show a tooltip.
        chart_hover_second(Some(window), bounds, position).map(crate::live_hover::Target::of_second)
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
#[path = "live_sensors_view.rs"]
pub(crate) mod sensors_view;
#[path = "live_simple_view.rs"]
pub(crate) mod simple_view;
#[path = "live_this_mac_view.rs"]
pub(crate) mod this_mac_view;

impl LiveDashboard {
    /// What `panel`'s chart shows as the page draws it now, which its plot and its axes take.
    pub(crate) fn chart_look(&self, panel: &Panel) -> ChartLook {
        let index = self.chart_inspection_index(panel);
        ChartLook {
            index,
            cursor: self.chart_cursor_fraction(panel),
            inspection: chart_inspection(panel, index),
            time: self.view_window(),
        }
    }

    /// Where the cursor stands across `panel`: at the hovered second, or else at the pinned one,
    /// on the point the files' seconds put there, whatever else the page holds.
    fn chart_cursor_fraction(&self, panel: &Panel) -> Option<f32> {
        let second = match &self.chart_hover {
            _ if self.page_updating() => self.reading_target()?.second,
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

    /// What `line` of `panel` read at the second the page shows, and whether some of what adds up
    /// to it was not read. A peak names one exact tick, which its line then reads even where the
    /// chart draws a mean around it, and so does a second no point stands for.
    pub(crate) fn chart_line_shown(
        &self,
        panel: &Panel,
        line: usize,
        index: Option<usize>,
    ) -> (Option<f32>, bool) {
        let partial = chart_line_incomplete(panel, line, index);
        let drawn = (chart_line_value(panel, line, index), partial);
        let Some(series) = panel.lines.get(line) else {
            return drawn;
        };
        let Some(name) = self
            .reading_target()
            .and_then(crate::live_hover::Target::name)
        else {
            if index.is_none()
                && let Some(apart) = self.files_board_apart(&panel.id)
            {
                let mut lines = apart.lines.iter();
                let Some(line) = lines.position(|line| line.name == series.name) else {
                    return (None, false);
                };
                let newest = apart.lines[line].values.len().checked_sub(1);
                let partial = chart_line_incomplete(apart, line, newest);
                return (chart_line_value(apart, line, newest), partial);
            }
            return drawn;
        };

        if let Some(owner) = series.owner
            && (self.files_read_spans() || chart_line_combined(panel, line, index))
        {
            let selected = owner.selected.filter(|peak| peak.place == name);
            if let Some(selected) = selected {
                return (Some(selected.value), selected.partial);
            }
            // A span keeps the Mac's own highest after the second that read it is deleted.
            if series.machine.is_none() {
                return (None, false);
            }
        }
        match series.machine {
            Some(source) if self.files_read_spans() => (self.files_inspected_value(source), false),
            _ => drawn,
        }
    }

    pub(crate) fn chart_inspection_index(&self, panel: &Panel) -> Option<usize> {
        if !self.files_drew(panel) {
            return panel.selected_index;
        }
        let Some(target) = self.reading_target() else {
            return panel.selected_index;
        };
        // A named peak describes an exact tick, which no point of a chart of spans stands for,
        // so its readings stay on that tick while the cursor follows the span.
        if target.name().is_some()
            && self.files_read_spans()
            && panel.board.form.states().is_empty()
            && !panel.lines.iter().any(|line| line.owner.is_some())
        {
            return None;
        }
        self.chart_files_index(panel, target.second, target.name())
    }

    /// The point of `panel`, a chart the files drew, that shows wall second `second`: a chart of
    /// states' cell that holds it, since such a chart lays its readings out as cells, and another
    /// chart's point of the reading `name` names, or else whose reading or span holds it.
    fn chart_files_index(
        &self,
        panel: &Panel,
        second: u64,
        name: Option<recording_files::read::ReadingName>,
    ) -> Option<usize> {
        if panel.board.form.states().is_empty() {
            return self.files_point_index(second, name);
        }
        state_cell(panel, panel.window?.fraction_of(second)?)
    }

    fn chart_events(
        &self,
        chart: gpui::Div,
        measured: Rc<Measured>,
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

    // The gutter admits moving strokes, but selection and hover share the exact time axis.
    fn chart_selection(
        &self,
        source: &SharedString,
        plot: Rc<PaintedPlot>,
        measured: Rc<Measured>,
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
                move |page, position, cx| {
                    page.chart_hover_follow(id, (plot, measured), position, cx);
                },
            ))
            .children(self.drag_band(source))
    }

    fn chart_hover_target(
        &self,
        panel: &Rc<Panel>,
        measured: Rc<Measured>,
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
                    if !this.pointer_inside_window() {
                        return;
                    }
                } else {
                    this.chart_pointer = None;
                    if this.reading_keyboard_hover_retained(
                        charts::plot_bounds(measured.rest()),
                        window,
                    ) {
                        return;
                    }
                }

                let second = if *hovered {
                    this.chart_pointer = Some(window.mouse_position());
                    let bounds = measured.at(cx.background_executor().now());
                    chart_hover_second(this.view_window(), bounds, window.mouse_position())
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
        measured: &Measured,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hovered_at = Instant::now();
        if !plot.same_page(self) || !self.files_drew(&plot.panel) {
            return;
        }

        let bounds = measured.at(cx.background_executor().now());
        self.drag_move(source, bounds, position.x, cx);
        if self.chart_pointer != Some(position) {
            self.chart_pointer = Some(position);
            cx.notify();
        }
        if let Some(target) = plot.target(self, bounds, position) {
            self.hover_reading_target(source.clone(), target, hovered_at, cx);
        } else {
            self.clear_reading_target(source, cx);
        }
    }

    /// Shows the second the pointer at `position` is over, and the next one as the slide brings
    /// it there, since no frame of the page comes between two readings to notice.
    fn chart_hover_follow(
        &mut self,
        source: SharedString,
        (plot, measured): (Rc<PaintedPlot>, Rc<Measured>),
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !plot.same_page(self) {
            return;
        }

        let now = cx.background_executor().now();
        if let Some(target) = plot.target(self, measured.at(now), position) {
            self.hover_reading_target(source.clone(), target, Instant::now(), cx);
        }
        self.hover_crossing = measured.crossing(now, position.x).map(|delay| {
            let timer = cx.background_executor().timer(delay);
            cx.spawn(async move |page, cx| {
                timer.await;
                // The page has closed where it takes no update, and shows no hover then.
                if let Some(page) = page.upgrade() {
                    page.update(cx, |page, cx| {
                        page.chart_hover_crossed(source, (plot, measured), cx);
                    });
                }
            })
        });
    }

    fn chart_hover_crossed(
        &mut self,
        source: SharedString,
        plot: (Rc<PaintedPlot>, Rc<Measured>),
        cx: &mut Context<Self>,
    ) {
        let hovered = self.reading_target_source() == Some(&source)
            && self.reading_origin() == Some(Origin::Pointer);
        if let Some(position) = self.chart_pointer
            && hovered
            && self.charts_follow_newest()
        {
            self.chart_hover_follow(source, plot, position, cx);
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
        let reading = format!(
            "{}; {}",
            second.map_or_else(
                || "Waiting".into(),
                |second| format!("{}; Unix second {second}", clock(second, true))
            ),
            self.board_chart_reading(panel, index)
        );
        (second, reading)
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

/// The cursor over the chart `measured` lays out, while the pointer is over one or a second is
/// pinned. A layer that carries the chart draws the cursor itself.
fn chart_cursor(
    measured: Rc<Measured>,
    fraction: Option<f32>,
    hover: Option<Rc<crate::live_dashboard::ChartHover>>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let Some(fraction) = fraction.filter(|_| !measured.carried()) else {
                return;
            };
            let rect = charts::plot_bounds(bounds);
            let fraction = hover
                .as_ref()
                .and_then(|hover| hover.fraction.get())
                .unwrap_or(fraction);
            let x = rect.origin.x + rect.size.width * fraction;
            window.paint_quad(fill(
                Bounds::new(point(x, rect.origin.y), size(px(1.0), rect.size.height)),
                charts::cursor_color(),
            ));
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
    (source, measured): (SharedString, Rc<Measured>),
    cx: &mut Context<LiveDashboard>,
) -> gpui::Stateful<gpui::Div> {
    let (down_source, down_bounds) = (source.clone(), Rc::clone(&measured));
    let (up_source, up_bounds) = (source.clone(), Rc::clone(&measured));

    plot.on_mouse_down(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
            window.prevent_default();
            let bounds = down_bounds.at(cx.background_executor().now());
            this.drag_begin(&down_source, (bounds, event), cx);
        }),
    )
    .on_mouse_up(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
            let bounds = up_bounds.at(cx.background_executor().now());
            this.drag_end(&up_source, (bounds, event), cx);
        }),
    )
    .on_mouse_up_out(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
            let bounds = measured.at(cx.background_executor().now());
            this.drag_end(&source, (bounds, event), cx);
        }),
    )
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
    fn a_second_on_a_chart_of_states_takes_the_cell_nearest_it() {
        // Goal: a second on a chart of states reads the cell it stands in and not the next one.
        // Method: place three cells and find the one nearest to a place between the last two.
        let panel = json!({
            "id": "states", "title": "States", "unit": "", "lines": [],
            "positions": [0.1, 0.5, 0.9]
        });
        let panel: Panel = serde_json::from_value(panel).unwrap();

        assert_eq!(state_cell(&panel, 0.6), Some(1));
        assert_eq!(state_cell(&panel, 0.9), Some(2));
    }

    #[test]
    fn a_zoomed_chart_inspects_only_the_readings_inside_its_view() {
        // Goal: a chart zoomed to part of the history paints and scales to the readings it shows.
        // Method: place readings on both sides of the plot and read the inspected index range.
        let panel = json!({
            "selectedIndex": 1, "positions": [-0.5, 0.2, 0.6, 1.2], "segments": [0, 0, 0, 0],
            "id": "p", "title": "P", "unit": "%",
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
            "id": "p", "title": "P", "unit": "rpm", "lines": [],
        });
        let mut panel: Panel = serde_json::from_value(panel).unwrap();
        panel.window = Some(crate::chart_axes::TimeWindow { first: 0, span: 60 });

        let inspection = chart_inspection(&panel, None);

        assert_eq!(
            (inspection.lower, inspection.selected, inspection.upper),
            (1, 2, 2)
        );
    }
}
