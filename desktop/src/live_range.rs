use gpui::{
    Bounds, Context, DispatchPhase, Div, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Window, canvas, div, prelude::*, px, relative,
};

use num_traits::ToPrimitive;

use crate::charts;
use crate::live_dashboard::{Drag, LiveDashboard};
use crate::live_plot::time::Axis;
use crate::time_range::{Range, SHORTEST_SECONDS};

/// How far the pointer may move, across or down, between a press and its release for the two
/// to be a click rather than a drag.
pub(crate) const CLICK_TRAVEL_MAX: Pixels = px(3.0);

/// What a press on a chart and its release picked.
pub(crate) enum DragPick {
    Second,
    Range,
}

impl LiveDashboard {
    /// Starts selecting a stretch on `chart`, from the second under the pointer.
    pub(crate) fn drag_begin(
        &mut self,
        chart: &str,
        (plot, event): (Bounds<Pixels>, &MouseDownEvent),
        cx: &mut Context<Self>,
    ) {
        let Some(second) = self.second_under((chart, plot), event.position.x, cx) else {
            return;
        };
        self.drag_begin_at(chart, (Some(second), event.position), cx);
    }

    /// Starts selecting a stretch on `chart`, from `second`, which the pointer pressed at
    /// `pressed_at`.
    pub(crate) fn drag_begin_at(
        &mut self,
        chart: &str,
        (second, pressed_at): (Option<u64>, gpui::Point<Pixels>),
        cx: &mut Context<Self>,
    ) {
        let Some(second) = second else {
            return;
        };
        self.drag = Some(Drag {
            chart: chart.to_owned(),
            from: second,
            to: second,
            pressed_at,
            moved: false,
        });
        cx.notify();
    }

    /// Hears the pointer while a stretch is being selected, wherever in the window it goes, since
    /// a drag often leaves the plot it began on.
    pub(crate) fn drag_listener(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        self.drag.as_ref()?;
        let page = cx.entity().downgrade();
        let listener = canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    // The window has closed where its page is gone.
                    if let Some(page) = page.upgrade() {
                        page.update(cx, |page, cx| page.drag_follow(event.position, cx));
                    }
                });
            },
        );
        Some(listener.absolute().size_0())
    }

    /// Stretches the selection to the second under the pointer at `position`. Once the pointer has
    /// moved, the page leaves the second it hovered, since the stretch is what the user looks at.
    pub(crate) fn drag_follow(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else {
            return;
        };
        let Some(plot) = self.plots.placed(&drag.chart) else {
            return;
        };
        drag.moved |= (drag.pressed_at.x - position.x).abs() > CLICK_TRAVEL_MAX;
        let (chart, moved) = (drag.chart.clone(), drag.moved);
        let second = self.second_under((&chart, plot), position.x, cx);
        self.drag_move_at(&chart, second, cx);

        if moved {
            self.end_reading_preview(cx);
            self.chart_pointer = Some(position);
            cx.notify();
        }
    }

    /// The seconds being selected, from the first to the end of the last, none before the pointer
    /// has moved from where it pressed.
    pub(crate) fn drag_seconds(&self) -> Option<std::ops::Range<u64>> {
        let drag = self.drag.as_ref().filter(|drag| drag.moved)?;
        Some(drag.from.min(drag.to)..drag.from.max(drag.to) + 1)
    }

    /// What the card at the pointer says of the stretch being selected on `chart`: its times, and
    /// how long it is or that it is too short to show.
    pub(crate) fn drag_words(&self, chart: &str) -> Option<[String; 2]> {
        let drag = self.drag.as_ref().filter(|drag| drag.chart == chart)?;
        let seconds = self.drag_seconds()?;
        let length = if Range::selection(drag.from, drag.to).is_some() {
            crate::time_range::length_words(seconds.end - seconds.start)
        } else {
            format!("Shorter than {SHORTEST_SECONDS} s")
        };
        Some([crate::live_board_bar::board_span_text(&seconds), length])
    }

    /// Stretches the selection on `chart` to `second`.
    pub(crate) fn drag_move_at(
        &mut self,
        chart: &str,
        second: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let Some(second) = second else {
            return;
        };
        let Some(drag) = &mut self.drag else {
            return;
        };
        if drag.chart != chart || drag.to == second {
            return;
        }
        drag.to = second;
        cx.notify();
    }

    /// Ends the selection where the pointer was let go, and shows the stretch it covers.
    pub(crate) fn drag_end(
        &mut self,
        chart: &str,
        (plot, event): (Bounds<Pixels>, &MouseUpEvent),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let second = self.second_under((chart, plot), event.position.x, cx);

        // The arrow keys go on from what the user just picked: the charts step the second held,
        // and the page moves the range.
        match self.drag_end_at(chart, (second, event.position), cx) {
            Some(DragPick::Second) => self.focus_inspection(window, cx),
            Some(DragPick::Range) => self.focus_root(window, cx),
            None => {}
        }
    }

    /// Ends the selection on `chart` at `second`, which the pointer let go at `released_at`, and
    /// shows the stretch it covers. A release that barely moved from the press is a click, which
    /// pins the reading under the pointer. Gives what it picked, none where it ended no selection.
    pub(crate) fn drag_end_at(
        &mut self,
        chart: &str,
        (second, released_at): (Option<u64>, gpui::Point<Pixels>),
        cx: &mut Context<Self>,
    ) -> Option<DragPick> {
        // Every chart is told of a release outside it, so only the chart being dragged ends it.
        if self.drag.as_ref().is_none_or(|drag| drag.chart != chart) {
            return None;
        }
        self.drag_move_at(chart, second, cx);
        let drag = self.drag.take()?;
        cx.notify();
        if !drag.moved && click(drag.pressed_at, released_at) {
            match self.drag_end_hovered(chart) {
                Some(target) => self.pin_target(target, cx),
                None => self.pin_second(drag.to, cx),
            }
            return Some(DragPick::Second);
        }

        let range = Range::selection(drag.from, drag.to)?;
        self.select_range(range, cx);
        Some(DragPick::Range)
    }

    /// The reading the pointer's hover of `chart` shows, which is the exact observation under
    /// it, as on the CPU history where one second holds several.
    fn drag_end_hovered(&self, chart: &str) -> Option<crate::live_hover::Target> {
        let preview = self.preview.as_ref()?;
        if preview.source.as_ref() != chart {
            return None;
        }

        Some(preview.target.clone())
    }

    /// The second at the pointer's horizontal place `x` across the plot of `chart`, which lies at
    /// `plot`, held to the plot's edges.
    fn second_under(
        &self,
        (chart, plot): (&str, Bounds<Pixels>),
        x: Pixels,
        cx: &Context<Self>,
    ) -> Option<u64> {
        let fraction = f32::from(x - plot.origin.x) / f32::from(plot.size.width);

        let axis = self.plots.axis(chart, cx.background_executor().now())?;
        axis.second_at(fraction.clamp(0.0, 1.0))
    }

    /// The band that marks the stretch being selected on `chart`, since every chart shows the same
    /// time.
    pub(crate) fn drag_band(&self, chart: &str, cx: &Context<Self>) -> Option<Div> {
        let axis = self.plots.axis(chart, cx.background_executor().now())?;
        let drag = self.drag.as_ref().filter(|drag| drag.moved)?;
        let (left, right) = band_edges(axis, (drag.from, drag.to))?;
        let selector = format!("chart-band:{chart}");
        let ink = crate::live_board::ink::TEXT;

        Some(
            div()
                .debug_selector(move || selector)
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(left))
                .w(relative(right - left))
                .bg(charts::alpha(ink, 0.2))
                .border_l(px(1.0))
                .border_r(px(1.0))
                .border_color(charts::alpha(ink, 0.8)),
        )
    }
}

/// Whether a press at `pressed_at` and its release at `released_at` are a click.
fn click(pressed_at: gpui::Point<Pixels>, released_at: gpui::Point<Pixels>) -> bool {
    let travel = released_at - pressed_at;
    if travel.x.abs() > CLICK_TRAVEL_MAX {
        return false;
    }

    travel.y.abs() <= CLICK_TRAVEL_MAX
}

/// The left and right edges, as fractions of the plot, of the band covering every second between
/// `ends`, which may come in either order, as far as the plot shows it.
fn band_edges(axis: Axis, ends: (u64, u64)) -> Option<(f32, f32)> {
    let first = ends.0.min(ends.1).to_f64()?;
    let end = ends.0.max(ends.1).checked_add(1)?.to_f64()?;
    let edges = [first, end].map(|second| axis.fraction_at(second).clamp(0.0, 1.0));

    (edges[0] < edges[1]).then_some((edges[0], edges[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_band_covers_every_second_between_the_two_ends_of_the_drag() {
        // Goal: the band marks whole seconds from the earlier end to the later, whichever way
        // the drag went. Method: build the band of a drag in both directions in a 100-second
        // window.
        let axis = Axis {
            right: 1100.0,
            span: 100,
        };

        assert_eq!(band_edges(axis, (1010, 1029)), Some((0.1, 0.3)));
        assert_eq!(band_edges(axis, (1029, 1010)), Some((0.1, 0.3)));
    }

    #[test]
    fn the_band_of_a_drag_over_a_day_covers_the_hour_dragged() {
        // Goal: a drag over a chart of a day marks the stretch dragged, as it does over an hour.
        // Method: build the band of a drag over the sixth hour of a day-long window.
        let day = Axis {
            right: 86_400.0,
            span: 86_400,
        };

        let band = band_edges(day, (5 * 3_600, 6 * 3_600 - 1));

        assert_eq!(band, Some((5.0 / 24.0, 6.0 / 24.0)));
    }
}
