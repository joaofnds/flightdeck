use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};

use super::{Change, LiveDashboard, Page, Report, Tab, machine::Row};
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
            Page::Showing(report, tab) => {
                let wide = self.viewport_size.width >= px(1_040.0);
                page.child(report.summary()).child(
                    div()
                        .id("changes-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(report.body(*tab, wide, cx)),
                )
            }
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

    fn body(&self, tab: Tab, wide: bool, cx: &mut Context<LiveDashboard>) -> Div {
        let tabs = div().flex().items_center().gap(px(6.0)).children(
            Tab::ALL.map(|choice| button(choice.label(), Action::Tab(choice), tab == choice, cx)),
        );
        let split = self.machine.len().div_ceil(2);
        let mut body = div().flex().flex_col().gap(px(12.0));
        if wide {
            body = body.child(
                pair(wide)
                    .child(table("Activity", &self.machine[..split]))
                    .child(table("System", &self.machine[split..])),
            );
        } else {
            body = body.child(table("Machine", &self.machine));
        }
        body = body.child(tabs);
        let Some(index) = tab.measure() else {
            return body.child(self.events_view(wide));
        };
        let measure = match tab {
            Tab::Cpu => "CPU as % of one core · pp means percentage points",
            Tab::Memory => "Memory footprint",
            Tab::Writes => "Disk write rate",
            Tab::Events => unreachable!(),
        };
        body.child(note(format!(
            "{measure} · Largest changes among processes present at both times"
        )))
        .child(
            pair(wide)
                .child(table("Apps · matched", &self.apps[index]))
                .child(table("Processes", &self.processes[index])),
        )
        .when(self.partial, |body| {
            body.child(note("Some processes or readings could not be matched."))
        })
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
                    .child(event_table("Started", &self.events[0]))
                    .child(event_table("Exited", &self.events[1])),
            )
    }
}

fn note(text: impl Into<String>) -> Div {
    div().text_color(rgb(MUTED)).child(text.into())
}

fn pair(wide: bool) -> Div {
    div().flex().gap(px(12.0)).when(!wide, Div::flex_col)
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
        .flex_grow(1.0)
        .flex_shrink(1.0)
}

fn line() -> Div {
    div().flex().items_center().gap(px(6.0)).py(px(6.0))
}

fn value(text: impl Into<String>) -> Div {
    div()
        .w(px(90.0))
        .text_right()
        .text_size(px(12.0))
        .child(text.into())
}

fn name(label: impl Into<String>) -> Div {
    div().min_w_0().flex_1().truncate().child(label.into())
}

fn full_name(title: &'static str, index: usize, label: String) -> impl IntoElement {
    name(label.clone())
        .id((title, index))
        .tooltip(move |_, cx| cx.new(|_| ChartHelp(label.clone())).into())
}

fn table(title: &'static str, rows: &[Row]) -> Div {
    card()
        .child(
            line()
                .text_color(rgb(MUTED))
                .child(
                    name(title)
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(TEXT)),
                )
                .child(value("Before"))
                .child(value("After"))
                .child(value("Change")),
        )
        .children(rows.iter().enumerate().map(|(index, row)| {
            let color = match row.change.chars().next() {
                Some('+') => ORANGE,
                Some('-') => BLUE,
                _ => MUTED,
            };
            line()
                .border_t_1()
                .border_color(rgb(GRID))
                .debug_selector(|| format!("change:{}:{}", row.before, row.after))
                .child(full_name(title, index, row.label.clone()))
                .child(value(&row.before).text_color(rgb(MUTED)))
                .child(value(&row.after))
                .child(
                    value(&row.change)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color)),
                )
        }))
        .when(rows.is_empty(), |view| {
            view.child(line().child(note("No comparable changes")))
        })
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

fn event_table(title: &'static str, events: &[Change]) -> Div {
    card()
        .child(line().font_weight(FontWeight::BOLD).child(title))
        .children(events.iter().enumerate().map(|(index, event)| {
            line()
                .border_t_1()
                .border_color(rgb(GRID))
                .child(full_name(title, index, event_name(event)))
                .child(value(format!("PID {}", event.pid)))
                .child(value(clock(event.second, true)).text_color(rgb(MUTED)))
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
