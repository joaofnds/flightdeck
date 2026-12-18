use gpui::{Context, Div, FontWeight, Pixels, div, prelude::*, px, relative, rgb};

use super::{
    Change, LiveDashboard, Page, Report, Tab,
    machine::{BarScale, Row},
};
use crate::chart_axes::{clock, date_with_zone};
use crate::charts::{BLUE, GRID, MUTED, ORANGE, PANEL, TEXT};
use crate::live_chart_view::ChartHelp;
use crate::live_controls::control;

const SELECTED_TEXT: u32 = 0x87_baff;

#[derive(Clone, Copy)]
enum Action {
    Pick,
    Close,
    Tab(Tab),
}

impl LiveDashboard {
    fn change_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Pick => self.pick_comparison(cx),
            Action::Close => {
                self.changes.close();
                cx.notify();
            }
            Action::Tab(next) => {
                if let Page::Showing(_, tab) = &mut self.changes.page {
                    *tab = next;
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn change_controls(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.comparison_available() {
            return None;
        }
        let controls = div().flex().gap(px(8.0)).items_center();
        if matches!(self.changes.page, Page::Picking) {
            return Some(
                controls
                    .text_color(rgb(BLUE))
                    .child("Pick another point")
                    .child(button("Cancel", Action::Close, false, cx)),
            );
        }
        Some(controls.child(button("What changed?", Action::Pick, true, cx)))
    }

    pub(in crate::live_dashboard) fn changes_view(&self, cx: &mut Context<Self>) -> Div {
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .flex_1()
                    .text_size(px(24.0))
                    .font_weight(FontWeight::BOLD)
                    .child("What changed?"),
            )
            .when(!matches!(self.changes.page, Page::Loading(_)), |header| {
                header.child(button("Pick again", Action::Pick, false, cx))
            })
            .child(button("Back to chart", Action::Close, true, cx));
        let page = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p(px(22.0))
            .gap(px(14.0))
            .child(header);
        match &self.changes.page {
            Page::Loading(_) => page.child("Comparing recorded readings…"),
            Page::Failed(message) => {
                page.child(div().text_color(rgb(ORANGE)).child(message.clone()))
            }
            Page::Showing(report, tab) => page.child(report.summary()).child(
                div()
                    .id("changes-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(report.body(*tab, self.viewport_size.width, cx)),
            ),
            Page::Closed | Page::Picking => unreachable!("only a comparison replaces the charts"),
        }
    }
}

fn button(
    label: &'static str,
    action: Action,
    active: bool,
    cx: &mut Context<LiveDashboard>,
) -> gpui::Stateful<Div> {
    control(label)
        .text_color(rgb(TEXT))
        .when(active, |button| {
            button.bg(rgb(0x1d_304b)).text_color(rgb(SELECTED_TEXT))
        })
        .on_click(cx.listener(move |page, _, _, cx| page.change_action(action, cx)))
        .on_key_down(cx.listener(move |page, event: &gpui::KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                page.change_action(action, cx);
                cx.stop_propagation();
            }
        }))
}

impl Report {
    fn summary(&self) -> Div {
        let elapsed = self.last - self.first;
        let stamp = |second| format!("{} · {}", clock(second, true), date_with_zone(second));
        div()
            .flex()
            .flex_wrap()
            .gap(px(12.0))
            .items_center()
            .child(stamp(self.first))
            .child(div().text_color(rgb(BLUE)).child("→"))
            .child(stamp(self.last))
            .child(note(format!("{elapsed} s apart")))
    }

    fn body(&self, tab: Tab, width: Pixels, cx: &mut Context<LiveDashboard>) -> Div {
        let wide = width >= px(1_040.0);
        let tabs = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .children(
                Tab::ALL
                    .map(|choice| button(choice.label(), Action::Tab(choice), tab == choice, cx)),
            );
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.metrics(width))
            .child(tabs);

        let Some(index) = tab.measure() else {
            return body.child(self.events_view(wide));
        };
        let measure = match tab {
            Tab::Cpu => "CPU as % of one core · pp means percentage points",
            Tab::Memory => "Memory footprint",
            Tab::Writes => "Disk write rate",
            Tab::Events => unreachable!(),
        };
        let apps = &self.apps[index];
        let processes = &self.processes[index];
        let scale = BarScale::new(apps, processes);

        body.child(note(format!(
            "{measure} · Largest changes among processes present at both times"
        )))
        .child(
            pair(wide)
                .child(ranking("Apps · matched processes", apps, &scale))
                .child(ranking("Processes", processes, &scale)),
        )
        .when(self.partial, |body| {
            body.child(note("Some processes or readings could not be matched."))
        })
    }

    fn metrics(&self, width: Pixels) -> Div {
        // Leave room for two endpoint labels in each tile. Balance partial rows,
        // so six measures fill two rows of three instead of five plus one.
        let limit = if width >= px(1_040.0) {
            5
        } else if width >= px(840.0) {
            4
        } else if width >= px(640.0) {
            3
        } else if width >= px(440.0) {
            2
        } else {
            1
        };
        let Ok(count) = u16::try_from(self.machine.len()) else {
            unreachable!("only a fixed set of machine measures is compared");
        };
        assert!(count > 0);
        let columns = count.div_ceil(count.div_ceil(limit));

        div()
            .grid()
            .grid_cols(columns)
            .gap(px(8.0))
            .children(self.machine.iter().map(metric))
    }

    fn events_view(&self, wide: bool) -> Div {
        let events = div().debug_selector(|| "changes-events".into());
        if !self.same_run {
            return events.child(note(
                "Starts and exits are unavailable across recorder restarts.",
            ));
        }
        if self.last - self.first > 60 {
            return events.child(note(
                "Pick points up to 60 seconds apart to see starts and exits.",
            ));
        }
        events
            .child(note(
                "Events observed after the first reading through the second.",
            ))
            .when(self.events_incomplete, |view| {
                view.child(note(
                    "Event coverage is incomplete. Up to 50 starts and 50 exits are shown.",
                ))
            })
            .child(
                pair(wide)
                    .child(event_list("Started", &self.events[0]))
                    .child(event_list("Exited", &self.events[1])),
            )
    }
}

fn note(text: impl Into<String>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn pair(wide: bool) -> Div {
    div()
        .grid()
        .grid_cols(if wide { 2 } else { 1 })
        .gap(px(12.0))
}

fn card() -> Div {
    div()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(GRID))
        .rounded(px(10.0))
        .px(px(14.0))
        .py(px(6.0))
        .min_w_0()
        .flex()
        .flex_col()
}

fn line() -> Div {
    div().flex().items_center().gap(px(6.0)).py(px(6.0))
}

fn name(label: impl Into<String>) -> Div {
    div().min_w_0().flex_1().truncate().child(label.into())
}

fn full_name(title: &'static str, index: usize, label: String) -> impl IntoElement {
    name(label.clone())
        .id((title, index))
        .tooltip(move |_, cx| cx.new(|_| ChartHelp(label.clone())).into())
}

fn color(row: &Row) -> u32 {
    match row.difference {
        Some(value) if value > 0.0 => ORANGE,
        Some(value) if value < 0.0 => BLUE,
        _ => MUTED,
    }
}

fn endpoints(row: &Row) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .child(note(&row.before))
        .child(note("→"))
        .child(row.after.clone())
}

fn metric(row: &Row) -> Div {
    card()
        .py(px(10.0))
        .debug_selector(|| format!("change:{}:{}", row.before, row.after))
        .child(note(&row.label))
        .child(
            div()
                .text_size(px(19.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color(row)))
                .child(row.change.clone()),
        )
        .when(
            row.difference.is_some() || row.before != row.after,
            |tile| tile.child(endpoints(row)),
        )
}

fn ranking(title: &'static str, rows: &[Row], scale: &BarScale) -> Div {
    card()
        .child(line().font_weight(FontWeight::BOLD).child(title))
        .children(rows.iter().enumerate().map(|(index, row)| {
            div()
                .py(px(6.0))
                .debug_selector(|| format!("change:{}:{}", row.before, row.after))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(full_name(title, index, row.label.clone()))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(color(row)))
                                .child(row.change.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(div().flex_1().min_w_0().child(endpoints(row)))
                        .children(scale.share(row).map(|share| bar(share, color(row)))),
                )
        }))
        .when(rows.is_empty(), |view| {
            view.child(line().child(note("No comparable changes")))
        })
}

fn bar(share: f32, color: u32) -> Div {
    let start = 0.5 + share.min(0.0) * 0.5;

    div()
        .relative()
        .w(relative(0.5))
        .h(px(6.0))
        .rounded(px(3.0))
        .bg(rgb(GRID))
        .child(
            div()
                .absolute()
                .left(relative(start))
                .w(relative(share.abs() * 0.5))
                .h_full()
                .rounded(px(3.0))
                .bg(rgb(color)),
        )
        .child(
            div()
                .absolute()
                .left(relative(0.5))
                .top(px(-3.0))
                .w(px(1.0))
                .h(px(12.0))
                .bg(rgb(MUTED)),
        )
}

fn event_name(event: &Change) -> String {
    let mut name = String::new();
    if let Some(bytes) = &event.executable {
        model::byte_display::append(&mut name, bytes);
    } else {
        name.push_str("Unknown executable");
    }
    name
}

fn event_list(title: &'static str, events: &[Change]) -> Div {
    card()
        .child(
            line()
                .font_weight(FontWeight::BOLD)
                .child(title)
                .child(note(format!("{} shown", events.len()))),
        )
        .children(events.iter().enumerate().map(|(index, event)| {
            line()
                .child(note(clock(event.second, true)))
                .child(full_name(title, index, event_name(event)))
                .child(note(format!("PID {}", event.pid)))
        }))
        .when(events.is_empty(), |view| view.child(note("None observed")))
}

#[cfg(feature = "automation")]
impl LiveDashboard {
    pub(crate) fn change_command(
        &mut self,
        words: &[&str],
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let action = match words {
            [_] => return Ok(self.changes.page.report()),
            [_, "pick"]
                if self.comparison_available()
                    && self.chart_inspector.is_none()
                    && !matches!(self.changes.page, Page::Loading(_)) =>
            {
                Action::Pick
            }
            [_, "close"] => Action::Close,
            [_, choice] if matches!(self.changes.page, Page::Showing(..)) => {
                Action::Tab(match *choice {
                    "cpu" => Tab::Cpu,
                    "memory" => Tab::Memory,
                    "writes" => Tab::Writes,
                    "events" => Tab::Events,
                    _ => return Err("choose cpu, memory, writes or events".into()),
                })
            }
            _ => return Err("hold a point, then send changes pick and hold another point".into()),
        };
        self.change_action(action, cx);
        Ok(self.changes.page.report())
    }
}

#[cfg(feature = "automation")]
impl Page {
    fn report(&self) -> serde_json::Value {
        use serde_json::json;
        let events =
            |rows: &[Change]| {
                rows.iter().map(|event| {
                json!({"name":event_name(event),"second":event.second,"pid":event.pid})
            }).collect::<Vec<_>>()
            };
        match self {
            Self::Closed => json!({"state":"closed"}),
            Self::Picking => json!({"state":"picking"}),
            Self::Loading(_) => json!({"state":"loading"}),
            Self::Failed(message) => json!({"state":"failed","error":message}),
            Self::Showing(report, tab) => {
                let mut result = json!({
                    "state":"ready","first":report.first,"last":report.last,
                    "tab":tab.label(),"machine":report.machine,"partial":report.partial,
                });
                if let Some(index) = tab.measure() {
                    result["apps"] = json!(report.apps[index]);
                    result["processes"] = json!(report.processes[index]);
                } else {
                    result["starts"] = json!(events(&report.events[0]));
                    result["exits"] = json!(events(&report.events[1]));
                    result["same_run"] = json!(report.same_run);
                    result["events_incomplete"] = json!(report.events_incomplete);
                }
                result
            }
        }
    }
}
