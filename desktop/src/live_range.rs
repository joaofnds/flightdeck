use gpui::{
    Bounds, Context, Div, MouseDownEvent, MouseUpEvent, Pixels, div, prelude::*, px, relative,
};

use num_traits::ToPrimitive;

use crate::chart_axes::TimeWindow;
use crate::charts::{self, BLUE};
use crate::live_dashboard::{Drag, LiveDashboard};
use crate::live_hover::Origin;
use crate::time_range::{Navigation, Range};

/// How far the pointer may move, across or down, between a press and its release for the two
/// to be a click rather than a drag.
pub(crate) const CLICK_TRAVEL_MAX: Pixels = px(3.0);

impl LiveDashboard {
    /// Moving the hold before the usual wall window needs proof of a retained tick.
    pub(crate) fn navigate_range(
        &mut self,
        action: Navigation,
        cx: &mut Context<Self>,
    ) -> Result<Option<impl Future<Output = Result<(), String>> + use<>>, String> {
        if self.files_pending() {
            return Err("wait for the current page".into());
        }

        let anchor = self.range_anchor().ok_or("no recording to navigate")?;
        let window = self.view_window().ok_or("no chart range")?;
        let (range, second) = anchor.navigate(window, self.pinned_second(), action)?;
        let moving = matches!(
            action,
            Navigation::At(_) | Navigation::Pan(_) | Navigation::Previous
        );
        if moving && second < anchor.reach_first() {
            return self.files_jump(range, second, cx).map(Some);
        }

        self.navigate_range_apply(range, second, cx);
        Ok(None)
    }

    /// Move the hold and the window together before scheduling the read.
    pub(crate) fn navigate_range_apply(
        &mut self,
        range: Range,
        second: u64,
        cx: &mut Context<Self>,
    ) {
        self.range_changed_by(cx, |page, cx| {
            // A held tick names its run too. Replacing it with a wall second
            // would select a different reading after a restart in that second.
            if page.pinned_second() != Some(second) {
                page.pin_second(second, cx);
            }
            page.range_apply(range, cx);
        });
    }

    /// Starts selecting a stretch on `chart`, from the second under the pointer.
    pub(crate) fn drag_begin(
        &mut self,
        chart: &str,
        (bounds, event): (Bounds<Pixels>, &MouseDownEvent),
        cx: &mut Context<Self>,
    ) {
        let compare = !event.modifiers.shift && self.can_compare_chart(chart);
        let Some(second) = self.second_under(bounds, event.position.x, compare) else {
            return;
        };
        let anchor = self.handle_anchor(chart, bounds, event.position.x);
        self.drag_begin_at(chart, (Some(second), event.position), cx);
        if compare {
            self.begin_interval(chart, second, cx);
            if let Some(drag) = &mut self.drag {
                drag.compare = true;
                drag.from = anchor.unwrap_or(second);
            }
        }
    }

    pub(crate) fn can_compare_chart(&self, chart: &str) -> bool {
        // On a board a drag picks the range at once, since its charts read one moment together.
        !self.board_shown()
            && !self.files_read_spans()
            && !self.inspecting_processes()
            && self.panels.iter().any(|panel| {
                panel.id == chart
                    && panel.kind != "timeline"
                    && panel.reading_seconds == charts::TICK_SECONDS
                    && panel.thinning.is_none_or(|thinning| thinning.seconds == 1)
                    && self.files_drew(panel)
            })
    }

    /// The opposite edge stays fixed when pressing near either handle.
    fn handle_anchor(&self, chart: &str, bounds: Bounds<Pixels>, x: Pixels) -> Option<u64> {
        let [first, last] = self.chart_interval(chart)?;
        let window = self.view_window()?;
        let rect = charts::plot_bounds(bounds);
        let distance = |fraction| (rect.left() + rect.size.width * fraction - x).abs();
        let left = distance(tick_position(window, first)?);
        let right = distance(tick_position(window, last)?);

        (left.min(right) <= px(6.0)).then_some(if left <= right { last } else { first })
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
            compare: false,
            moved: false,
        });
        cx.notify();
    }

    /// Stretches the selection on `chart` to the second under the pointer.
    pub(crate) fn drag_move(
        &mut self,
        chart: &str,
        bounds: Bounds<Pixels>,
        x: Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag.as_mut().filter(|drag| drag.chart == chart) else {
            return;
        };
        drag.moved |= (drag.pressed_at.x - x).abs() > CLICK_TRAVEL_MAX;
        let compare = drag.compare;
        let moved = drag.moved;
        let from = drag.from;
        let second = self.second_under(bounds, x, compare);

        self.drag_move_at(chart, second, cx);
        if compare
            && moved
            && let Some(to) = second
            && self.interval.as_ref().is_none_or(|interval| {
                interval.chart != chart || interval.from != from || interval.to != to
            })
        {
            self.select_interval(chart, from, to, cx);
        }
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
        (bounds, event): (Bounds<Pixels>, &MouseUpEvent),
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag.as_ref().filter(|drag| drag.chart == chart) else {
            return;
        };
        let comparing = drag.compare && (drag.moved || !click(drag.pressed_at, event.position));
        let second = self.second_under(bounds, event.position.x, comparing);

        self.drag_end_at(chart, (second, event.position), cx);
    }

    /// Ends the selection on `chart` at `second`, which the pointer let go at `released_at`, and
    /// shows the stretch it covers. A release that barely moved from the press is a click, which
    /// pins the reading under the pointer.
    pub(crate) fn drag_end_at(
        &mut self,
        chart: &str,
        (second, released_at): (Option<u64>, gpui::Point<Pixels>),
        cx: &mut Context<Self>,
    ) {
        // Every chart is told of a release outside it, so only the chart being dragged ends it.
        if self.drag.as_ref().is_none_or(|drag| drag.chart != chart) {
            return;
        }
        self.drag_move_at(chart, second, cx);
        let Some(drag) = &self.drag else {
            return;
        };
        let clicked = !drag.moved && click(drag.pressed_at, released_at);
        if !clicked && drag.compare && drag.from != drag.to {
            self.select_interval(chart, drag.from, drag.to, cx);
            self.drag = None;
            cx.notify();
            return;
        }

        let Some(drag) = self.drag.take() else {
            return;
        };
        cx.notify();
        if clicked {
            match self.drag_end_hovered(chart) {
                Some(target) => self.pin_target(target, cx),
                None => self.pin_second(drag.to, cx),
            }
        } else if drag.compare {
            self.clear_interval(cx);
        } else if let Some(range) = Range::selection(drag.from, drag.to) {
            self.select_range(range, cx);
        }
    }

    /// The reading the pointer's hover of `chart` shows, which is the exact observation under
    /// it, as on the CPU history where one second holds several.
    fn drag_end_hovered(&self, chart: &str) -> Option<crate::live_hover::Target> {
        let preview = self.preview.as_ref()?;
        if preview.origin != Origin::Pointer {
            return None;
        }
        if preview.source.as_ref() != chart {
            return None;
        }

        Some(preview.target.clone())
    }

    /// The second at the pointer's horizontal place across the plot, held to the plot's edges.
    fn second_under(&self, bounds: Bounds<Pixels>, x: Pixels, compare: bool) -> Option<u64> {
        let rect = charts::plot_bounds(bounds);
        let fraction = f32::from(x - rect.origin.x) / f32::from(rect.size.width);

        let window = self.view_window()?;
        let fraction = fraction.clamp(0.0, 1.0);
        if !compare {
            return window.second_at(fraction);
        }

        // A tick is plotted at the end of its second. Snap to the closest such vertex.
        let end = (f64::from(fraction) * window.span.to_f64()?)
            .round()
            .to_u64()?;
        window.first.checked_add(end.saturating_sub(1))
    }

    pub(crate) fn chart_interval(&self, chart: &str) -> Option<[u64; 2]> {
        let interval = self.interval.as_ref()?;
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| !drag.compare && drag.chart == chart)
        {
            return None;
        }
        (interval.chart == chart && interval.from != interval.to).then(|| interval.ends())
    }

    /// The band that marks the stretch being selected on `chart`, or else the pinned second.
    pub(crate) fn drag_band(&self, chart: &str) -> Option<Div> {
        self.drag_band_in(chart, self.view_window()?)
    }

    /// The band that marks the stretch being selected on `chart`, which draws `window`, or else
    /// the pinned second, which every chart marks as the press that pinned it did.
    pub(crate) fn drag_band_in(&self, chart: &str, window: TimeWindow) -> Option<Div> {
        if let Some([first, last]) = self.chart_interval(chart) {
            let left = tick_position(window, first)?;
            let right = tick_position(window, last)?;

            return Some(interval_band(chart, left, right));
        }

        let ends = if let Some(drag) = self.drag.as_ref().filter(|drag| drag.chart == chart) {
            (drag.from, drag.to)
        } else {
            let second = self.displayed_pin()?;
            (second, second)
        };
        let (left, right) = band_edges(window, ends)?;
        let selector = format!("chart-band:{chart}");
        // Blue is an App's color on a board.
        let ink = if self.board_shown() {
            charts::TEXT
        } else {
            BLUE
        };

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

fn tick_position(window: TimeWindow, second: u64) -> Option<f32> {
    if !window.contains(second) {
        return None;
    }

    band_edges_fraction(second - window.first + 1, window.span)
}

/// Mark the two sample times rather than the outside of their one-second cells.
fn interval_band(chart: &str, left: f32, right: f32) -> Div {
    let edge = |position| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(relative(position))
            .w(px(1.0))
            .bg(charts::alpha(charts::FOCUS_RING, 0.85))
            .child(
                div()
                    .absolute()
                    .top(relative(0.5))
                    .left(px(-1.5))
                    .mt(px(-8.0))
                    .w(px(4.0))
                    .h(px(16.0))
                    .rounded(px(2.0))
                    .bg(charts::alpha(charts::FOCUS_RING, 1.0)),
            )
    };

    div()
        .debug_selector(|| format!("chart-band:{chart}"))
        .absolute()
        .top_0()
        .bottom_0()
        .left(relative(left))
        .w(relative(right - left))
        .bg(charts::alpha(BLUE, 0.13))
        .child(edge(0.0))
        .child(edge(1.0))
}

/// Whether a press at `pressed_at` and its release at `released_at` are a click.
fn click(pressed_at: gpui::Point<Pixels>, released_at: gpui::Point<Pixels>) -> bool {
    let travel = released_at - pressed_at;
    if travel.x.abs() > CLICK_TRAVEL_MAX {
        return false;
    }

    travel.y.abs() <= CLICK_TRAVEL_MAX
}

/// The left and right edges, as fractions of the plot, of the band covering every second
/// between `ends`, which may come in either order.
fn band_edges(window: TimeWindow, ends: (u64, u64)) -> Option<(f32, f32)> {
    let first = ends.0.min(ends.1);
    let end = ends.0.max(ends.1).checked_add(1)?;
    let span = window.span;
    let left = first.checked_sub(window.first)?;
    let right = end.checked_sub(window.first)?.min(span);

    Some((
        band_edges_fraction(left, span)?,
        band_edges_fraction(right, span)?,
    ))
}

/// `part` of `whole` seconds as a fraction, from a division of the exact counts.
fn band_edges_fraction(part: u64, whole: u64) -> Option<f32> {
    (part.to_f64()? / whole.to_f64()?).to_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_band_covers_every_second_between_the_two_ends_of_the_drag() {
        // Goal: the band marks whole seconds from the earlier end to the later, whichever way
        // the drag went. Method: build the band of a drag in both directions in a 100-second
        // window.
        let window = TimeWindow {
            first: 1000,
            span: 100,
        };

        assert_eq!(band_edges(window, (1010, 1029)), Some((0.1, 0.3)));
        assert_eq!(band_edges(window, (1029, 1010)), Some((0.1, 0.3)));
    }

    #[test]
    fn the_band_of_a_drag_over_a_day_covers_the_hour_dragged() {
        // Goal: a drag over a chart of a day marks the stretch dragged, as it does over an hour.
        // Method: build the band of a drag over the sixth hour of a day-long window.
        let day = TimeWindow {
            first: 0,
            span: 86_400,
        };

        let band = band_edges(day, (5 * 3_600, 6 * 3_600 - 1));

        assert_eq!(band, Some((5.0 / 24.0, 6.0 / 24.0)));
    }
}
