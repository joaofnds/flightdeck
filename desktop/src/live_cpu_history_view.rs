use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    Bounds, Context, IntoElement, Pixels, Window, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};
use num_traits::ToPrimitive;

use super::{CPUHistory, CPUInspection, CPUStep};
use crate::chart_axes::TimeWindow;
use crate::charts::{GRID, MUTED, PANEL, TEXT};
use crate::live_dashboard::LiveDashboard;
use crate::live_hover::{Origin, Target};
use crate::time_range::Lens;

/// The plot grows only when the CPU labels would overlap.
const PLOT_MIN_HEIGHT: f32 = 244.0;
const LABEL_SIZE: f32 = 11.0;
const PLOT_TOP: f32 = 10.0;
const PLOT_BOTTOM: f32 = 30.0;
const PLOT_RIGHT: f32 = 8.0;
pub(crate) const LABEL_COLUMN: f32 = 104.0;
/// A row label ends this far left of the cells.
const LABEL_GAP: f32 = 9.0;
const HOVER_SOURCE: &str = "cpu-history-plot";
pub(crate) const HISTORY_UNAVAILABLE: &str = "Logical CPU history unavailable.";

/// A pointer event belongs to the cells on screen. The reader can publish a
/// new history before GPUI replaces the listeners, even on an unchanged read.
pub(crate) struct PaintedHistory {
    history: Arc<CPUHistory>,
    lens: Lens,
    request: crate::live_request::Request,
    range: crate::time_range::Range,
    recording: Option<std::path::PathBuf>,
}

impl PaintedHistory {
    fn same_page(&self, page: &LiveDashboard) -> bool {
        self.request == page.request
            && self.range == page.laid_range()
            && self.recording.as_deref() == page.files_shown_recording()
    }

    fn hit(
        &self,
        current: &Arc<CPUHistory>,
        (window, lens): (TimeWindow, Lens),
        bounds: Bounds<Pixels>,
        position: gpui::Point<Pixels>,
    ) -> Option<(CPUInspection, Target)> {
        let fraction = f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width);
        let at_pointer = |history: &CPUHistory, lens: Lens| {
            let full = f64::from(lens.to_full(fraction));
            let rows = row_count(history);
            let row_height = f32::from(bounds.size.height) / rows;
            let row = (f32::from(position.y - bounds.origin.y) / row_height)
                .floor()
                .to_usize()?;
            let cell = history.inspect(row, full).unwrap_or(CPUInspection::Gap);
            let target = history.target(cell).or_else(|| {
                // A blank interval normally names its ending second. The one after
                // the newest sample must never offer a future second to a click.
                let last = window.second_at(1.0)?;
                Some(Target::of_second(history.cell_second(full)?.min(last)))
            })?;
            Some((cell, target))
        };
        // The same tick can move to another index as Live advances. If it
        // rolled off, use the cell at this position on the new axis.
        let hit = at_pointer(&self.history, self.lens).and_then(|(cell, target)| {
            if Arc::ptr_eq(current, &self.history) {
                return Some((cell, target));
            }
            if !window.contains(target.second) {
                return None;
            }
            let CPUInspection::Sample { row, .. } = cell else {
                // A new reading may have filled the gap.
                return None;
            };
            let cell = if row < current.cpus().len() {
                current.target_inspection(&target, row)?
            } else {
                // A change of CPU count can remove the row without losing the tick.
                current.target_inspection(&target, 0)?;
                CPUInspection::Gap
            };
            Some((cell, target))
        });
        hit.or_else(|| at_pointer(current, lens))
    }
}

impl LiveDashboard {
    pub(crate) fn painted_cpu_history(&self, history: &Arc<CPUHistory>) -> PaintedHistory {
        PaintedHistory {
            history: Arc::clone(history),
            lens: self.cpu_history_zoom(history).1,
            request: self.request.clone(),
            range: self.displayed_range(),
            recording: self.files_shown_recording().map(ToOwned::to_owned),
        }
    }

    /// The history of the logical CPUs the heatmap shows, as the files read it.
    pub(crate) fn shown_cpu_history(&self) -> Option<&Arc<CPUHistory>> {
        self.files_cpu_history()
    }

    pub fn cpu_history_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .debug_selector(|| "cpu-heatmap-panel".into())
            .flex_1()
            .min_w_0()
            .px(px(12.0))
            .pt(px(8.0))
            .pb(px(8.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(rgb(crate::charts::LINE))
            .bg(rgb(PANEL))
            .child(crate::live_chart_view::timeline::timeline_heading_text(
                "Cores over time",
                "Busy scheduler ticks of each logical CPU for up to an hour, grouped by the \
                 core level macOS places it in. Blank intervals are unavailable."
                    .into(),
                "ⓘ",
            ));
        let Some(history) = self.cpu_history_drawn() else {
            let notice = HISTORY_UNAVAILABLE.to_owned();
            return panel
                .child(crate::live_chart_view::plot_notice(notice).h(px(PLOT_MIN_HEIGHT)))
                .child(cpu_history_panel_caption());
        };

        panel
            .child(self.cpu_history_plot(history, cx))
            .child(cpu_history_panel_caption())
    }

    /// The history the heatmap draws, none where the files read none or it holds no CPU.
    pub(crate) fn cpu_history_drawn(&self) -> Option<&Arc<CPUHistory>> {
        self.shown_cpu_history()
            .filter(|history| !history.cpus().is_empty())
    }

    /// What the heatmap reads where it is inspected: the logical CPU, its busy share and the
    /// time, or that the place has no measurement.
    pub(crate) fn cpu_history_value(&self, history: &CPUHistory) -> String {
        cpu_history_reading(history, self.cpu_history_inspection(history))
    }

    fn cpu_history_plot(
        &self,
        history: &Arc<CPUHistory>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(focus) = self.cpu_history_focus.as_ref() else {
            unreachable!("Dashboard initializes the CPU history focus before rendering rows");
        };
        let (time, _) = self.cpu_history_zoom(history);
        let plot = div()
            .id(HOVER_SOURCE)
            .debug_selector(|| HOVER_SOURCE.into())
            .track_focus(focus)
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .relative()
            .h(px(plot_height(row_count(history))))
            .child(cpu_history_rows(
                history,
                self.cpu_history_inspection(history),
                self.performance_levels().as_ref(),
            ))
            .child(self.cpu_history_cells(history, cx))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(PLOT_BOTTOM))
                    .child(crate::chart_axes::time_labels_between(
                        Some(time),
                        px(LABEL_COLUMN),
                        px(PLOT_RIGHT),
                    )),
            )
            .on_key_down(cx.listener(Self::cpu_history_keyboard));

        self.cpu_history_accessibility(plot, history, cx)
    }

    /// The window the history's plot shows and the lens from the history's own to it.
    fn cpu_history_zoom(&self, history: &CPUHistory) -> (TimeWindow, Lens) {
        let full = TimeWindow {
            first: history.wire.first_ns / super::NS,
            span: (history.wire.end_ns - history.wire.first_ns) / super::NS,
        };
        let zoom = self
            .view_window()
            .and_then(|view| Lens::new(full, view).map(|lens| (view, lens)));

        zoom.unwrap_or((full, Lens::identity()))
    }

    fn cpu_history_cells(
        &self,
        history: &Arc<CPUHistory>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let measured = Rc::new(Cell::new(Bounds::default()));
        let inspection = self.cpu_history_inspection(history);
        let (time, lens) = self.cpu_history_zoom(history);
        let plot = cpu_history_cells_plot(
            history,
            inspection,
            lens,
            self.chart_hover_for(HOVER_SOURCE),
            Rc::clone(&measured),
        );
        let painted = Rc::new(self.painted_cpu_history(history));
        let move_history = Rc::clone(&painted);
        let move_bounds = Rc::clone(&measured);
        let resting_history = Rc::clone(&painted);
        let drag_bounds = Rc::clone(&measured);
        let cells = div()
            .id("cpu-history-cells")
            .debug_selector(|| "cpu-history-cells".into())
            .absolute()
            .left(px(LABEL_COLUMN))
            .right(px(PLOT_RIGHT))
            .top(px(PLOT_TOP))
            .bottom(px(PLOT_BOTTOM))
            .child(plot)
            .children(self.reading_membership_observer(
                HOVER_SOURCE.into(),
                cx,
                move |page, bounds, position, cx| {
                    page.cpu_history_hover(&resting_history, bounds, position, Instant::now(), cx);
                },
            ))
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    if this.cpu_history_hover(
                        &move_history,
                        move_bounds.get(),
                        event.position,
                        Instant::now(),
                        cx,
                    ) {
                        // The cursor can move within the same cell.
                        cx.notify();
                    }
                }),
            )
            .on_hover({
                let history = Rc::clone(&painted);
                cx.listener(move |page, hovered, window, cx| {
                    page.cpu_history_membership(*hovered, &history, measured.get(), window, cx);
                })
            });

        self.cpu_history_cells_drag(cells, painted, (time, drag_bounds), cx)
    }

    fn cpu_history_membership(
        &mut self,
        hovered: bool,
        history: &PaintedHistory,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            if self.pointer_inside_window() {
                self.cpu_history_hover(
                    history,
                    bounds,
                    window.mouse_position(),
                    Instant::now(),
                    cx,
                );
            }
        } else if !self.reading_keyboard_hover_retained(bounds, window) && history.same_page(self) {
            self.cpu_history_leave(cx);
        }
    }

    /// Lets a press on the cells start a drag, and its release anywhere end it.
    fn cpu_history_cells_drag(
        &self,
        cells: gpui::Stateful<gpui::Div>,
        history: Rc<PaintedHistory>,
        (time, measured): (TimeWindow, Rc<Cell<Bounds<gpui::Pixels>>>),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (down_bounds, move_bounds, up_bounds) = (
            Rc::clone(&measured),
            Rc::clone(&measured),
            Rc::clone(&measured),
        );
        let band = self.drag_band_in(HOVER_SOURCE, time);

        cells
            .children(band)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    window.prevent_default();
                    // A press can be the first input after reopening. Pick the observation
                    // ending at this cell, which the drag's horizontal second can precede.
                    if !this.pointer_inside_window() {
                        this.cpu_history_hover(
                            &history,
                            down_bounds.get(),
                            event.position,
                            Instant::now(),
                            cx,
                        );
                    }
                    let second = cell_second(time, down_bounds.get(), event.position.x);
                    this.drag_begin_at(HOVER_SOURCE, (second, event.position), cx);
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    let second = cell_second(time, move_bounds.get(), event.position.x);
                    this.drag_move_at(HOVER_SOURCE, second, cx);
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    let second = cell_second(time, up_bounds.get(), event.position.x);
                    this.drag_end_at(HOVER_SOURCE, (second, event.position), cx);
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    let second = cell_second(time, measured.get(), event.position.x);
                    this.drag_end_at(HOVER_SOURCE, (second, event.position), cx);
                }),
            )
    }

    fn cpu_history_inspection(&self, history: &CPUHistory) -> Option<CPUInspection> {
        if let Some(target) = self.reading_target() {
            if self.cpu_history_owns_preview() {
                if self.cpu_inspection == Some(CPUInspection::Gap) {
                    return Some(CPUInspection::Gap);
                }
            }
            let row = inspected_row(self.cpu_inspection);
            return Some(
                history
                    .target_inspection(target, row)
                    .unwrap_or(CPUInspection::Gap),
            );
        }

        history.selected()
    }

    fn cpu_history_owns_preview(&self) -> bool {
        self.reading_target_source()
            .is_some_and(|source| source == &gpui::SharedString::from(HOVER_SOURCE))
    }

    fn cpu_history_leave(&mut self, cx: &mut Context<Self>) {
        let keyboard = self.reading_origin() == Some(Origin::Keyboard);
        if self.cpu_history_owns_preview() {
            if keyboard {
                return;
            }
        }

        self.clear_reading_target(&HOVER_SOURCE.into(), cx);
        if self.cpu_inspection.take().is_some() {
            cx.notify();
        }
    }

    fn cpu_history_accessibility(
        &self,
        plot: gpui::Stateful<gpui::Div>,
        history: &CPUHistory,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        plot.accessibility_id("flightdeck.cpu-history.plot")
            .role(gpui::Role::Slider)
            .aria_label("Logical CPU history")
            .aria_value(self.cpu_history_value(history))
            .aria_description(
                "Left and Right inspect observations; Up and Down inspect CPUs; \
                Return selects the exact observation; Escape resets inspection; \
                blanks are unavailable",
            )
            .on_a11y_action(gpui::AccessibleAction::Increment, {
                let view = cx.entity().downgrade();
                move |_, window, cx| {
                    if let Err(error) = view.update(cx, |this, cx| {
                        this.cpu_history_accessible_step(1, window, cx);
                    }) {
                        eprintln!("CPU history accessibility action: {error}");
                    }
                }
            })
            .on_a11y_action(gpui::AccessibleAction::Decrement, {
                let view = cx.entity().downgrade();
                move |_, window, cx| {
                    if let Err(error) = view.update(cx, |this, cx| {
                        this.cpu_history_accessible_step(-1, window, cx);
                    }) {
                        eprintln!("CPU history accessibility action: {error}");
                    }
                }
            })
            .on_a11y_action(gpui::AccessibleAction::Click, {
                let view = cx.entity().downgrade();
                move |_, window, cx| {
                    if let Err(error) = view.update(cx, |this, cx| {
                        this.cpu_history_select(window, cx);
                    }) {
                        eprintln!("CPU history accessibility selection: {error}");
                    }
                }
            })
    }

    fn cpu_history_accessible_step(
        &mut self,
        observations: i8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self.shown_cpu_history() else {
            return;
        };
        self.cpu_inspection = history.step(
            self.cpu_history_inspection(history),
            CPUStep {
                observations,
                rows: 0,
            },
        );
        self.cpu_history_preview_keyboard(cx);
        if let Some(focus) = &self.cpu_history_focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(crate) fn cpu_history_hover(
        &mut self,
        painted: &PaintedHistory,
        bounds: Bounds<Pixels>,
        position: gpui::Point<Pixels>,
        hovered_at: Instant,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(current) = self.shown_cpu_history() else {
            return false;
        };

        if !painted.same_page(self) {
            return false;
        }

        if !bounds.contains(&position) {
            self.cpu_history_leave(cx);
            return false;
        }

        let Some((inspection, target)) =
            painted.hit(current, self.cpu_history_zoom(current), bounds, position)
        else {
            return false;
        };
        let changed = self.cpu_inspection != Some(inspection);
        self.cpu_inspection = Some(inspection);
        self.hover_reading_target(HOVER_SOURCE.into(), target, hovered_at, cx);
        if changed {
            cx.notify();
        }
        true
    }

    fn cpu_history_preview_keyboard(&mut self, cx: &mut Context<Self>) {
        let target = self.shown_cpu_history().and_then(|history| {
            self.cpu_inspection
                .and_then(|inspection| history.target(inspection))
        });
        let Some(target) = target else {
            self.end_reading_preview(cx);
            return;
        };

        self.set_reading_target(HOVER_SOURCE.into(), target, Origin::Keyboard, cx);
    }

    fn cpu_history_keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self.shown_cpu_history() else {
            return;
        };
        let inspection = self.cpu_history_inspection(history);
        self.cpu_inspection = match event.keystroke.key.as_str() {
            "left" => history.step(
                inspection,
                CPUStep {
                    observations: -1,
                    rows: 0,
                },
            ),
            "right" => history.step(
                inspection,
                CPUStep {
                    observations: 1,
                    rows: 0,
                },
            ),
            "up" => history.step(
                inspection,
                CPUStep {
                    observations: 0,
                    rows: -1,
                },
            ),
            "down" => history.step(
                inspection,
                CPUStep {
                    observations: 0,
                    rows: 1,
                },
            ),
            "home" => history.selected().map(|_| CPUInspection::Sample {
                row: inspected_row(inspection),
                observation_index: 0,
            }),
            "end" => history.selected().map(|_| CPUInspection::Sample {
                row: inspected_row(inspection),
                observation_index: history.observation_count() - 1,
            }),
            "escape" => None,
            "enter" => {
                self.cpu_history_select(window, cx);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        self.cpu_history_preview_keyboard(cx);
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn cpu_history_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(history) = self.shown_cpu_history() else {
            return;
        };
        let Some(inspection) = self.cpu_history_inspection(history) else {
            return;
        };
        let Some(target) = history.target(inspection) else {
            return;
        };
        self.pin_target(target, cx);
        self.focus_inspection(window, cx);
        window.prevent_default();
        cx.notify();
    }
}

/// The line under the plot naming its colors.
fn cpu_history_panel_caption() -> gpui::Div {
    div()
        .mt(px(7.0))
        .text_size(px(11.0))
        .line_height(px(17.0))
        .text_color(rgb(MUTED))
        .child("Green → yellow → red: 0–100% utilization.")
}

/// The second drawn under `x` across the cells, held to the cells' edges.
fn cell_second(time: TimeWindow, bounds: Bounds<gpui::Pixels>, x: gpui::Pixels) -> Option<u64> {
    let fraction = f32::from(x - bounds.origin.x) / f32::from(bounds.size.width);

    time.second_at(fraction.clamp(0.0, 1.0))
}

/// The row labels, each as tall as its row of cells.
fn cpu_history_rows(
    history: &CPUHistory,
    inspection: Option<CPUInspection>,
    levels: Option<&[crate::live_inventory::PerformanceLevel; 2]>,
) -> impl IntoElement {
    let row_height = row_height(row_count(history));
    let mut labels = div()
        .absolute()
        .left_0()
        .top(px(PLOT_TOP))
        .w(px(LABEL_COLUMN - LABEL_GAP))
        .flex()
        .flex_col()
        .items_end()
        .text_size(px(LABEL_SIZE))
        .text_color(rgb(TEXT));
    for (row, cpu) in history.cpus().iter().enumerate() {
        let value = match inspection {
            Some(CPUInspection::Sample {
                observation_index, ..
            }) => history.value(CPUInspection::Sample {
                row,
                observation_index,
            }),
            Some(CPUInspection::Gap) | None => None,
        };
        let value = match value {
            Some(value) => format!("{value:.0}%"),
            None => "Unavailable".into(),
        };
        labels = labels.child(
            div()
                .id(gpui::SharedString::from(format!(
                    "cpu-history-row-{}",
                    cpu.cpu()
                )))
                .accessibility_id(format!("flightdeck.cpu-history.row.{}", cpu.cpu()))
                .role(gpui::Role::Label)
                .aria_label(format!("Logical CPU {}", cpu.cpu()))
                .aria_value(value)
                .h(px(row_height))
                .line_height(px(row_height))
                .child(crate::live_inventory::logical_cpu_name(levels, cpu.cpu())),
        );
    }

    labels
}

fn row_count(history: &CPUHistory) -> f32 {
    let Some(rows) = history.cpus().len().to_f32() else {
        unreachable!("Validated CPU history has at most 1024 rows");
    };
    rows
}

fn plot_height(rows: f32) -> f32 {
    PLOT_MIN_HEIGHT.max(PLOT_TOP + rows * LABEL_SIZE + PLOT_BOTTOM)
}

/// The rows share the plot's height between the margins.
fn row_height(rows: f32) -> f32 {
    assert!(rows > 0.0);

    (plot_height(rows) - PLOT_TOP - PLOT_BOTTOM) / rows
}

fn inspected_row(inspection: Option<CPUInspection>) -> usize {
    match inspection {
        Some(CPUInspection::Sample { row, .. }) => row,
        Some(CPUInspection::Gap) | None => 0,
    }
}

fn cpu_history_reading(history: &CPUHistory, inspection: Option<CPUInspection>) -> String {
    let Some(CPUInspection::Sample {
        row,
        observation_index,
    }) = inspection
    else {
        return "No measurement interval here.".into();
    };

    let Some(cpu) = history.cpus().get(row) else {
        return "Logical CPU unavailable".into();
    };

    let Some(sample) = history.wire.observations.get(observation_index) else {
        return "CPU observation unavailable".into();
    };

    let reading = match history.value(CPUInspection::Sample {
        row,
        observation_index,
    }) {
        Some(value) => format!("{value:.0}%"),
        None => "Unavailable".into(),
    };
    format!(
        "Logical CPU {} · {} · {}.{:03}",
        cpu.cpu(),
        reading,
        crate::live_presentation::clock(sample.observation.wall_ns / super::NS, true),
        sample.observation.wall_ns % super::NS / 1_000_000,
    )
}

fn cpu_history_paint(
    history: &CPUHistory,
    inspection: Option<CPUInspection>,
    lens: Lens,
    pointer: Option<f32>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    cpu_history_paint_rows(history, bounds, window);
    // GPUI finds a place in the draw order for a quad painted on its own by searching a tree of
    // the bounds painted before it, and then adds the quad to that tree. A history holds
    // thousands of cells, and a layer takes one place for every quad painted inside it.
    window.paint_layer(bounds, |window| {
        cpu_history_paint_cells(history, lens, bounds, window);
    });

    let inspected = match inspection {
        Some(CPUInspection::Sample {
            observation_index, ..
        }) => history
            .wire
            .observations
            .get(observation_index)
            .map(|sample| sample.observation.wall_ns),
        Some(CPUInspection::Gap) | None => None,
    };
    cpu_history_cursor(
        history,
        lens,
        inspected.unwrap_or(history.wire.observation.wall_ns),
        pointer,
        bounds,
        window,
    );
}

/// The ground of each row, which shows wherever the row has no reading.
fn cpu_history_paint_rows(history: &CPUHistory, bounds: Bounds<Pixels>, window: &mut Window) {
    let row_height = row_height(row_count(history));
    for row_index in 0..history.cpus().len() {
        let row_bounds = cpu_history_paint_row_bounds(row_height, row_index, bounds);
        window.paint_quad(fill(row_bounds, rgb(GRID)));
    }
}

fn cpu_history_paint_cells(
    history: &CPUHistory,
    lens: Lens,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let row_height = row_height(row_count(history));
    for (row_index, cpu) in history.cpus().iter().enumerate() {
        let row_bounds = cpu_history_paint_row_bounds(row_height, row_index, bounds);
        for interval in &history.wire.intervals {
            if let Some(value) = cpu.busy_percent()[interval.observation_index] {
                let first = history.fraction(interval.first_ns).to_f32();
                let end = history.fraction(interval.end_ns).to_f32();
                let (Some(first), Some(end)) = (first, end) else {
                    unreachable!("Validated CPU history fractions fit f32");
                };
                let first = lens.to_view(first).clamp(0.0, 1.0);
                let end = lens.to_view(end).clamp(0.0, 1.0);
                if end <= first {
                    continue;
                }
                let rectangle = Bounds::new(
                    point(
                        row_bounds.origin.x + row_bounds.size.width * first,
                        row_bounds.origin.y,
                    ),
                    size(
                        row_bounds.size.width * (end - first),
                        row_bounds.size.height,
                    ),
                );
                window.paint_quad(fill(rectangle, crate::charts::utilization_color(value)));
            }
        }
    }
}

/// Where a row's cells stand, across the whole width of the plot.
fn cpu_history_paint_row_bounds(
    row_height: f32,
    row_index: usize,
    bounds: Bounds<Pixels>,
) -> Bounds<Pixels> {
    let Some(rows_above) = row_index.to_f32() else {
        unreachable!("Validated CPU history has at most 1024 rows");
    };

    // The prototype insets each cell half a pixel from its row's top and leaves 0.7 below.
    let top = bounds.origin.y + px(rows_above * row_height + 0.5);
    let height = px((row_height - 0.7).max(1.0));

    Bounds::new(point(bounds.origin.x, top), size(bounds.size.width, height))
}

/// The cursor's dark edge and light core. Cells run from light green to red and the plot
/// behind a gap is dark, so neither colour alone holds 3:1 against both.
pub(crate) const CURSOR_EDGE: u32 = 0x0011_1217;
pub(crate) const CURSOR_EDGE_OPACITY: f32 = 0.9;
pub(crate) const CURSOR_CORE: u32 = 0x00ff_ffff;
const CURSOR_EDGE_WIDTH: f32 = 3.0;
const CURSOR_CORE_WIDTH: f32 = 1.0;

/// A solid white line with a dark edge on each side, so it reads over every cell colour.
fn cpu_history_cursor(
    history: &CPUHistory,
    lens: Lens,
    wall_ns: u64,
    pointer: Option<f32>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let Some(fraction) = history.fraction(wall_ns).to_f32() else {
        unreachable!("Validated CPU history fractions fit f32");
    };
    let fraction = pointer.unwrap_or_else(|| lens.to_view(fraction));
    if !(0.0..=1.0).contains(&fraction) {
        return;
    }
    let center = bounds.origin.x + bounds.size.width * fraction;
    for (color, width) in [
        (
            crate::charts::alpha(CURSOR_EDGE, CURSOR_EDGE_OPACITY),
            CURSOR_EDGE_WIDTH,
        ),
        (rgb(CURSOR_CORE), CURSOR_CORE_WIDTH),
    ] {
        window.paint_quad(fill(
            Bounds::new(
                point(center - px(width / 2.0), bounds.origin.y),
                size(px(width), bounds.size.height),
            ),
            color,
        ));
    }
}

/// The history's cells, painted at the measured bounds, which it records for the pointer.
fn cpu_history_cells_plot(
    history: &Arc<CPUHistory>,
    inspection: Option<CPUInspection>,
    lens: Lens,
    hover: Option<Rc<crate::live_dashboard::ChartHover>>,
    measured: Rc<Cell<Bounds<Pixels>>>,
) -> impl IntoElement + use<> {
    let paint_history = Arc::clone(history);
    canvas(
        move |bounds, _, _| measured.set(bounds),
        move |bounds, (), window, _| {
            let pointer = hover.as_ref().and_then(|hover| hover.fraction.get());
            cpu_history_paint(&paint_history, inspection, lens, pointer, bounds, window);
        },
    )
    .size_full()
}

#[test]
fn a_full_page_of_cores_leaves_room_for_every_label() {
    // Goal: each CPU label fits its heatmap row, including on larger machines.
    // Method: compare the full page's row height with the 11-pixel label.
    let rows = super::PAGE_CPUS.to_f32().unwrap();

    assert!(row_height(rows) >= LABEL_SIZE);
    assert!(plot_height(18.0) <= 244.0);
}
