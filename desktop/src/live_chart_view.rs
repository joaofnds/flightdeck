use num_traits::ToPrimitive;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, IntoElement, Pixels, SharedString, Window, canvas, div, fill, point,
    prelude::*, px, size,
};

use crate::charts;
use crate::data::Panel;
use crate::live_board_bar::clock_on_day;
use crate::live_dashboard::LiveDashboard;
use crate::live_plot::time::Axis;
use crate::live_plot::{Look, Placed};
use crate::live_projection::BOARD_PANELS_MAX;

/// The point of its readings a chart shows the values of, and what it marks across its plot.
#[derive(Clone, Copy)]
pub(crate) struct ChartLook {
    pub(crate) index: Option<usize>,
    /// Where the second under the pointer stands, none while the pointer is over no chart.
    pub(crate) cursor: Option<f32>,
    /// Where the second the user holds stands.
    pub(crate) held: Option<f32>,
    axes: Option<PointedAxes>,
}

/// The time the chart under the pointer shows and the time another one does, whose right edge may
/// stand further behind the clock.
#[derive(Clone, Copy)]
struct PointedAxes {
    pointed: Axis,
    own: Axis,
}

impl PointedAxes {
    /// Where the time at `fraction` of the chart under the pointer stands across the other one, as
    /// `Axis::mark_at` has it.
    fn mark_across(self, fraction: f32) -> Option<f32> {
        self.own.mark_at(self.pointed.time_at(fraction))
    }
}

/// A move hits the last painted plot, even when the files have advanced its axis
/// and replaced its panel before GPUI installs the next frame's listeners.
struct PaintedPlot {
    panel: Rc<Panel>,
    route: String,
    second: Option<u64>,
    range: crate::time_range::Range,
    recording: Option<std::path::PathBuf>,
}

impl PaintedPlot {
    fn of(page: &LiveDashboard, panel: &Rc<Panel>) -> Self {
        Self {
            panel: Rc::clone(panel),
            route: page.request.route.clone(),
            second: page.request.second,
            range: page.displayed_range(),
            recording: page.files_shown_recording().map(ToOwned::to_owned),
        }
    }

    fn same_page(&self, page: &LiveDashboard) -> bool {
        self.route == page.request.route
            && self.second == page.request.second
            && self.range == page.laid_range()
            && self.recording.as_deref() == page.files_shown_recording()
    }
}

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
#[path = "live_lasting_view.rs"]
pub(crate) mod lasting_view;
#[path = "live_repeats_view.rs"]
pub(crate) mod repeats_view;
#[path = "live_sensors_view.rs"]
pub(crate) mod sensors_view;
#[path = "live_simple_view.rs"]
pub(crate) mod simple_view;
#[path = "live_this_mac_view.rs"]
pub(crate) mod this_mac_view;

impl LiveDashboard {
    /// What `panel`'s chart, whose plot looks as `look`, shows as the page draws it now.
    pub(crate) fn chart_look(&self, panel: &Panel, look: Look, cx: &App) -> ChartLook {
        let mark = |second: Option<u64>| self.chart_mark((panel, look), second?, cx);
        ChartLook {
            index: self.chart_inspection_index(panel),
            cursor: mark(self.chart_cursor_second()),
            held: mark(self.chart_held_second()),
            axes: self.chart_look_axes(&look.key(&panel.id), cx),
        }
    }

    fn chart_look_axes(&self, key: &str, cx: &App) -> Option<PointedAxes> {
        let now = cx.background_executor().now();
        Some(PointedAxes {
            pointed: self.plots.axis(self.reading_target_source()?, now)?,
            own: self.plots.axis(key, now)?,
        })
    }

    /// The second at `position` of the window on the plot of chart `id`, which lies at `plot`, as
    /// it stands now.
    fn chart_second_at(
        &self,
        (id, plot): (&str, Bounds<Pixels>),
        position: gpui::Point<Pixels>,
        cx: &App,
    ) -> Option<u64> {
        let axis = self.plots.axis(id, cx.background_executor().now())?;
        axis.second_at(chart_hover_fraction(plot, position)?)
    }

    /// The second the charts mark under the pointer.
    fn chart_cursor_second(&self) -> Option<u64> {
        if self.page_updating() {
            let held = self.displayed_pin();
            return self.pending_cursor().filter(|second| Some(*second) != held);
        }
        Some(self.chart_hover.as_ref()?.second)
    }

    /// The second the charts mark as held, from the press that holds it. None while a stretch is
    /// being selected, since they mark that.
    fn chart_held_second(&self) -> Option<u64> {
        match &self.drag {
            Some(drag) => (!drag.moved).then_some(drag.from),
            None => self.displayed_pin(),
        }
    }

    /// Where `second` stands across `panel`, on the point the files' seconds put there, whatever
    /// else the page holds, and at its own place where no point stands for it, as for the seconds
    /// read since the charts last were. At the right edge where the chart is yet to draw it.
    fn chart_mark(&self, (panel, look): (&Panel, Look), second: u64, cx: &App) -> Option<f32> {
        if !self.files_drew(panel) {
            return None;
        }
        let now = cx.background_executor().now();
        let held = self.held_reading().map(|held| &held.target);
        let mut targets = self.reading_target().into_iter().chain(held);
        let name = targets
            .find(|target| target.second == second)
            .and_then(crate::live_hover::Target::name);
        let axis = self.plots.axis(&look.key(&panel.id), now)?;
        if let Some(index) = self.chart_files_index(panel, second, name) {
            let reached = panel.reached();
            let position = reached.positions.as_ref()?.get(index).copied()?;
            return axis.mark_at(reached.window?.time_at(position));
        }
        let held = panel.reached().window?.fraction_of(second).is_some();
        let newest = self.files_newest_second();
        let read = held || newest.is_some_and(|newest| second <= newest);
        read.then(|| axis.mark_of(second)).flatten()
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
        let reached = panel.reached();
        let partial = chart_line_incomplete(reached, line, index);
        let drawn = (chart_line_value(reached, line, index), partial);
        let Some(series) = panel.lines.get(line) else {
            return drawn;
        };
        let Some(name) = self.files_shown_name() else {
            let apart = self.files_board_apart(&panel.id, &series.name);
            return apart.map_or(drawn, |apart| (apart.value, apart.partial));
        };

        if let Some(owner) = series.owner
            && (self.files_read_spans() || chart_line_combined(reached, line, index))
        {
            let selected = owner.selected.filter(|peak| peak.place == name);
            return selected.map_or((None, false), |peak| (Some(peak.value), peak.partial));
        }
        match series.machine {
            Some(source) if self.files_read_spans() => (self.files_inspected_value(source), false),
            _ => drawn,
        }
    }

    /// The point of `panel.reached()` whose readings the page shows.
    pub(crate) fn chart_inspection_index(&self, panel: &Panel) -> Option<usize> {
        let newest = panel.reached().selected_index;
        if !self.files_drew(panel) {
            return newest;
        }
        let Some(target) = self.reading_target() else {
            return newest;
        };
        // A named peak describes an exact tick, which no point of a chart of spans stands for,
        // so its readings stay on that tick while the cursor follows the span.
        if self.files_shown_name().is_some()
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
        let reached = panel.reached();
        state_cell(reached, reached.window?.fraction_of(second)?)
    }

    fn chart_events(
        &self,
        chart: gpui::Div,
        placed: Rc<Placed>,
        panel: &Rc<Panel>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hover = self.chart_hover_target(panel, placed, cx);
        let chart = self.chart_accessibility(chart, panel, cx);
        chart
            .focusable()
            .tab_stop(true)
            .focus_visible(crate::charts::focus_ring)
            .on_key_down(cx.listener(Self::chart_keyboard))
            .child(hover)
    }

    // The gutter admits moving strokes, but selection and hover share the exact time axis.
    fn chart_selection(
        &self,
        source: &SharedString,
        plot: Rc<PaintedPlot>,
        placed: Rc<Placed>,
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
                    page.chart_hover_follow(id, (plot, placed), position, cx);
                },
            ))
            .children(self.drag_band(source, cx))
    }

    fn chart_hover_target(
        &self,
        panel: &Rc<Panel>,
        placed: Rc<Placed>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let source = SharedString::from(panel.id.clone());
        let move_source = source.clone();
        let move_placed = Rc::clone(&placed);
        let plot = Rc::new(PaintedPlot::of(self, panel));
        let hover = Rc::clone(&plot);
        let drag = (source.clone(), Rc::clone(&placed));
        let target = div()
            .id("plot-hover")
            .absolute()
            .top(charts::PLOT_INSETS.top)
            .right(charts::PLOT_INSETS.right)
            .bottom(charts::PLOT_INSETS.bottom)
            .left(charts::PLOT_INSETS.left)
            .min_w(px(1.0))
            .min_h(px(1.0))
            .child(self.chart_selection(&source, Rc::clone(&plot), Rc::clone(&placed), cx))
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.chart_hover_target_moved(
                        &move_source,
                        &plot,
                        &move_placed,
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
                if this.drag_seconds().is_some() {
                    return;
                }

                if *hovered {
                    if !this.pointer_inside_window() {
                        return;
                    }
                } else {
                    this.chart_pointer = None;
                    if this.reading_keyboard_hover_retained(placed.plot(), window) {
                        return;
                    }
                }

                let second = if *hovered {
                    this.chart_pointer = Some(window.mouse_position());
                    this.chart_second_at((&source, placed.plot()), window.mouse_position(), cx)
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
        placed: &Placed,
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let hovered_at = Instant::now();
        if !plot.same_page(self) || !self.files_drew(&plot.panel) {
            return;
        }

        if self.drag_seconds().is_some() {
            return;
        }
        if self.chart_pointer != Some(position) {
            self.chart_pointer = Some(position);
            cx.notify();
        }
        let second = self.chart_second_at((source, placed.plot()), position, cx);
        self.chart_hover_update(source, second, hovered_at, cx);
    }

    /// Shows the second the pointer at `position` is over, and the next one as the slide brings
    /// it there, since no frame of the page comes between two readings to notice.
    fn chart_hover_follow(
        &mut self,
        source: SharedString,
        (plot, placed): (Rc<PaintedPlot>, Rc<Placed>),
        position: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !plot.same_page(self) || self.drag_seconds().is_some() {
            return;
        }

        if let Some(second) = self.chart_second_at((&source, placed.plot()), position, cx) {
            self.chart_hover_update(&source, Some(second), Instant::now(), cx);
        }
        let now = cx.background_executor().now();
        let crossing = chart_hover_fraction(placed.plot(), position)
            .and_then(|fraction| self.plots.crossing(&source, fraction, now));
        self.hover_crossing = crossing.map(|seconds| {
            let timer = cx
                .background_executor()
                .timer(Duration::from_secs_f64(seconds) + CROSSED);
            cx.spawn(async move |page, cx| {
                timer.await;
                // The page has closed where it takes no update, and shows no hover then.
                if let Some(page) = page.upgrade() {
                    page.update(cx, |page, cx| {
                        page.chart_hover_crossed(source, (plot, placed), cx);
                    });
                }
            })
        });
    }

    fn chart_hover_crossed(
        &mut self,
        source: SharedString,
        plot: (Rc<PaintedPlot>, Rc<Placed>),
        cx: &mut Context<Self>,
    ) {
        let hovered = self.reading_target_source() == Some(&source);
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
            .aria_label(format!("{} graph", panel.title))
            .aria_description(
                "Left and right hold the second before and after. Unavailable readings are gaps.",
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
            second.map_or_else(|| "Waiting".into(), clock_on_day),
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
        } else if event.keystroke.key == "space" && !event.keystroke.modifiers.modified() {
            self.pause(cx);
        } else {
            return;
        }
        self.focus_inspection(window, cx);

        window.prevent_default();
        cx.stop_propagation();
    }

    /// Steps as an arrow key does, for a screen reader, and focuses the charts, so that the arrow
    /// keys go on from there.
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
        if self.charts_focused(window) {
            self.chart_keyboard(event, window, cx);
        }
    }

    /// Whether the arrow keys step along the charts, as they do from a second picked on one.
    pub(crate) fn charts_focused(&self, window: &Window) -> bool {
        let focus = self.inspection_focus.as_ref();
        focus.is_some_and(|focus| focus.is_focused(window))
    }

    /// Holds the second `delta` seconds from the held one, or from the newest the charts show, as a
    /// press on a chart there does. Where the charts read spans, a step moves a point. A step stops
    /// at the edges of the range asked for, whose charts may still be read.
    pub(crate) fn chart_step(&mut self, delta: i64, cx: &mut Context<Self>) {
        let newest = self.plots.newest(cx.background_executor().now());
        let shown = self.request.second.or(newest);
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
        let window = self.asked_window();
        let window = window.map(|window| self.files_window_kept(window));
        if window.is_some_and(|window| window.contains(next)) {
            self.pin_second(next, cx);
        }
    }

    /// The charts' focus, under which an arrow key steps along them.
    pub(crate) fn install_inspection_focus(&mut self, cx: &mut Context<Self>) -> gpui::FocusHandle {
        let focus = self
            .inspection_focus
            .get_or_insert_with(|| cx.focus_handle());
        focus.clone()
    }
}

const CURSOR_WIDTH: Pixels = px(1.0);
const HELD_WIDTH: Pixels = px(2.0);

/// How long after a second reaches the pointer the page looks for it there, so rounding never finds
/// the one before it.
const CROSSED: Duration = Duration::from_millis(1);

/// How far across a plot that lies at `plot` the pointer at `position` is, none beside it.
fn chart_hover_fraction(plot: Bounds<Pixels>, position: gpui::Point<Pixels>) -> Option<f32> {
    plot.contains(&position)
        .then(|| f32::from(position.x - plot.origin.x) / f32::from(plot.size.width))
}

/// The marks across a chart: the second the user holds and, while the pointer is over a chart, the
/// time under it, which stands where the pointer does on that chart. The held one alone where the
/// two are the same point, so that a chart never marks one second twice.
fn chart_marks(
    look: ChartLook,
    hover: Option<Rc<crate::live_dashboard::ChartHover>>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let plot = charts::plot_bounds(bounds);
            if let Some(held) = look.held {
                let mark = chart_marks_bounds(plot, held, HELD_WIDTH);
                window.paint_quad(fill(mark, charts::held_color()));
            }
            if let Some(cursor) = look.cursor.filter(|_| look.cursor != look.held) {
                let pointer = hover.as_ref().and_then(|hover| hover.fraction.get());
                let stands = pointer
                    .zip(look.axes)
                    .map_or(Some(cursor), |(fraction, axes)| axes.mark_across(fraction));
                if let Some(stands) = stands {
                    let mark = chart_marks_bounds(plot, stands, CURSOR_WIDTH);
                    window.paint_quad(fill(mark, charts::cursor_color()));
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Where a line `width` wide marks the point at `fraction` of the width of `plot`: whole at its
/// right edge too, past which the plot is cut off.
fn chart_marks_bounds(plot: Bounds<Pixels>, fraction: f32, width: Pixels) -> Bounds<Pixels> {
    let middle = plot.origin.x + plot.size.width * fraction + CURSOR_WIDTH / 2.0;
    let x = (middle - width / 2.0).min(plot.right() - width);
    Bounds::new(point(x, plot.origin.y), size(width, plot.size.height))
}

/// Lets a press on the plot start a drag, and its release anywhere end it.
fn drag_input(
    plot: gpui::Stateful<gpui::Div>,
    (source, placed): (SharedString, Rc<Placed>),
    cx: &mut Context<LiveDashboard>,
) -> gpui::Stateful<gpui::Div> {
    let (down_source, down_placed) = (source.clone(), Rc::clone(&placed));
    let (up_source, up_placed) = (source.clone(), Rc::clone(&placed));

    plot.on_mouse_down(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
            window.prevent_default();
            this.drag_begin(&down_source, (down_placed.plot(), event), cx);
        }),
    )
    .on_mouse_up(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseUpEvent, window, cx| {
            this.drag_end(&up_source, (up_placed.plot(), event), window, cx);
        }),
    )
    .on_mouse_up_out(
        gpui::MouseButton::Left,
        cx.listener(move |this, event: &gpui::MouseUpEvent, window, cx| {
            this.drag_end(&source, (placed.plot(), event), window, cx);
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
    line.partial_at(index)
}

fn chart_line_value(panel: &Panel, line: usize, index: Option<usize>) -> Option<f32> {
    panel
        .lines
        .get(line)
        .and_then(|line| index.and_then(|index| line.values.get(index).copied().flatten()))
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
}
