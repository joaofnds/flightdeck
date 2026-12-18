//! Compare the plotted samples without starting a recording read for every mouse move.
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::{
    LiveDashboard, Panel, chart_legend_key, chart_line_combined, chart_line_incomplete,
    chart_line_value, is_process_disk,
};
use crate::chart_axes::clock;
use crate::charts::{self, BLUE, MUTED, PANEL, TEXT};
use crate::live_controls::control;
use crate::live_projection::comparison_text;
use crate::time_range::Range;

pub(super) fn time([first, last]: [u64; 2]) -> Div {
    let seconds = last - first;
    let duration = if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {}s", seconds / 60, seconds % 60)
    };

    div().flex_shrink_0().child(
        div()
            .rounded(px(7.0))
            .px(px(8.0))
            .py(px(3.0))
            .bg(charts::alpha(PANEL, 0.94))
            .border_1()
            .border_color(charts::alpha(BLUE, 0.5))
            .flex()
            .items_center()
            .gap(px(7.0))
            .text_size(px(11.0))
            .child(clock(first, true))
            .child(div().text_color(rgb(MUTED)).child("→"))
            .child(clock(last, true))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(charts::FOCUS_RING))
                    .child(duration),
            ),
    )
}

/// Match the last tick of a repeated wall second, as ordinary chart inspection does.
/// Second-level panels keep their readings sorted by wall second, run, part and tick.
pub(crate) fn sample_index(panel: &Panel, second: u64) -> Option<usize> {
    let places = panel.places.as_ref()?;
    let index = places
        .partition_point(|place| place.wall_second <= second)
        .checked_sub(1)?;

    (places[index].wall_second == second).then_some(index)
}

impl LiveDashboard {
    pub(super) fn interval_readings(
        &self,
        panel: &Panel,
        ends: [u64; 2],
        cx: &mut Context<Self>,
    ) -> Div {
        let indices = ends.map(|second| sample_index(panel, second));
        let mut readings = div().text_size(px(12.0)).mt(px(2.0));
        let mut count = 0;
        for (index, line) in panel.lines.iter().take(16).enumerate() {
            if self.hidden.contains(&chart_legend_key(panel, index)) {
                continue;
            }

            let unit = line.unit.as_deref().unwrap_or(&panel.unit);
            let values = indices.map(|place| self.interval_value(panel, index, place));
            readings = readings.child(reading(
                &line.name,
                charts::color(&line.color),
                values,
                unit,
            ));
            count += 1;
        }

        if count == 0 {
            readings = readings.child("No visible series");
        }
        if self.drag.is_none() {
            readings = readings.child(actions(ends, indices, cx));
        }

        readings
    }

    fn interval_value(&self, panel: &Panel, line: usize, place: Option<usize>) -> Option<f32> {
        if chart_line_combined(panel, line, place) || chart_line_incomplete(panel, line, place) {
            return None;
        }
        if is_process_disk(panel) && self.chart_disk_coverage(panel, line, place)?.partial() {
            return None;
        }

        chart_line_value(panel, line, place).filter(|value| value.is_finite())
    }
}

/// The chart keeps single-precision values. Two nonzero readings that round to
/// the same plot value can still differ in the recording used by Breakdown.
fn difference([before, after]: [Option<f32>; 2], unit: &str) -> String {
    let Some((before, after)) = before.zip(after) else {
        return "N/A".into();
    };
    let change = after - before;
    if !change.is_finite() {
        return "N/A".into();
    }

    let unit = if unit.starts_with('%') { "pp" } else { unit };
    let mut text = comparison_text(change, unit, true);
    if change == 0.0 && before != 0.0 {
        text.insert(0, '≈');
    }

    text
}

fn reading(name: &str, tint: u32, values: [Option<f32>; 2], unit: &str) -> Div {
    let [before, after] = values.map(|value| {
        value.map_or_else(
            || "Unavailable".into(),
            |value| comparison_text(value, unit, false),
        )
    });
    let delta = difference(values, unit);

    div()
        .debug_selector(|| format!("interval:{before}:{after}:{delta}"))
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_h(px(26.0))
        .child(
            div()
                .w(px(10.0))
                .h(px(3.0))
                .flex_shrink_0()
                .rounded(px(2.0))
                .bg(rgb(tint)),
        )
        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
        .child(div().text_color(rgb(MUTED)).child(before))
        .child(div().text_color(rgb(MUTED)).child("→"))
        .child(after)
        .child(
            div()
                .rounded(px(5.0))
                .bg(charts::alpha(tint, 0.15))
                .px(px(7.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(delta),
        )
}

#[derive(Clone, Copy)]
enum Action {
    Breakdown,
    Zoom(Range),
    Clear,
}

fn actions(
    [first, last]: [u64; 2],
    indices: [Option<usize>; 2],
    cx: &mut Context<LiveDashboard>,
) -> Div {
    let mut actions = div().flex().flex_wrap().gap(px(6.0)).mt(px(6.0));

    if last - first < 3600 && indices.iter().all(Option::is_some) {
        actions = actions.child(button("Breakdown", Action::Breakdown, cx));
    }
    if let Some(range) = Range::selection(first, last) {
        actions = actions.child(button("Zoom", Action::Zoom(range), cx));
    }

    actions.child(button("Clear", Action::Clear, cx))
}

fn button(
    label: &'static str,
    action: Action,
    cx: &mut Context<LiveDashboard>,
) -> gpui::Stateful<Div> {
    let perform = move |page: &mut LiveDashboard, cx: &mut Context<LiveDashboard>| match action {
        Action::Breakdown => page.interval_breakdown(cx),
        Action::Zoom(range) => page.select_range(range, cx),
        Action::Clear => {
            page.clear_interval(cx);
        }
    };

    control(label)
        .text_color(rgb(TEXT))
        .when(matches!(action, Action::Breakdown), |button| {
            button.bg(charts::alpha(BLUE, 0.18))
        })
        .on_click(cx.listener(move |page, _, _, cx| perform(page, cx)))
        .on_key_down(cx.listener(move |page, event: &gpui::KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                perform(page, cx);
                cx.stop_propagation();
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::difference;

    #[test]
    fn equal_plotted_values_do_not_promise_an_exact_zero_change() {
        // App CPU can differ by one nanosecond and plot at 50% in both seconds.
        assert_eq!(difference([Some(50.0); 2], "%"), "≈0 pp");
        assert_eq!(difference([Some(0.0); 2], "%"), "0 pp");
        assert_eq!(difference([None, Some(0.0)], "%"), "N/A");
    }
}
