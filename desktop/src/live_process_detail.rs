//! A process is selected by its boot and kernel identity. The PID is a
//! search term, never the key used to read its counters.
use std::rc::Rc;

use gpui::{AnyElement, Context, Div, Focusable, IntoElement, Window, div, prelude::*, px, rgb};
use recording_files::apps::KeyKind;
use recording_files::read::incident::Counter;
use recording_files::read::incident::search::{Group, Matches, Member};

use super::{Detail, Inspection, LiveDashboard};
use crate::chart_axes::{clock, date_with_zone};
use crate::charts::{BLUE, FOCUS_RING, MUTED, ORANGE, PANEL, TEXT};
use crate::live_controls::control;
use num_traits::ToPrimitive;

const PAGE: usize = 8;

impl LiveDashboard {
    pub(crate) fn find_process_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .ml_auto()
            .pl(px(8.0))
            .flex_shrink_0()
            .when(self.view_window().is_some(), |bar| {
                bar.child(
                    control("Find process").on_click(cx.listener(|page, _, window, cx| {
                        page.find_processes(window, cx);
                    })),
                )
            })
    }

    pub(crate) fn process_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let reads = self.incident.borrow();
        let panel = reads.inspection.as_ref()?;
        let interval = panel.interval();
        let header = div()
            .flex()
            .flex_wrap()
            .gap(px(12.0))
            .items_center()
            .child(
                control("Back to Apps").on_click(cx.listener(|page, _, window, cx| {
                    page.process_back(window, cx);
                })),
            )
            .child(div().text_size(px(18.0)).child("Process history"))
            .child(note(interval));
        let filters = panel.filters(cx);
        let mut body = div()
            .id("process-history")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(20.0))
            .gap(px(12.0))
            .child(header)
            .child(self.native_notice(cx))
            .child(filters);
        if panel.window.is_some() && panel.held.is_none() {
            body = body.child(note(
                "No reading at this second. Choose Whole range to search nearby.",
            ));
        } else if let Some(error) = &panel.error {
            let reason = match error {
                recording_files::ReadError::Refused => {
                    "Selection missing or recording changed or invalid".into()
                }
                recording_files::ReadError::Unreadable(kind) => {
                    format!("Cannot read recording · {kind}")
                }
            };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(control("Retry").on_click(cx.listener(|page, _, _, cx| {
                        page.process_change(cx, Inspection::reset);
                    })))
                    .child(reason),
            );
        } else if let Some(member) = &panel.selected {
            body = body.child(process_detail(member, panel.detail.as_deref()));
        } else if let Some(matches) = &panel.matches {
            body = body.child(panel.results(matches, cx));
        } else {
            body = body.child(note("Searching the recording…"));
        }
        Some(body.into_any_element())
    }

    pub(crate) fn process_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_processes();
        if let Some(focus) = &self.root_focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn process_change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Inspection)) {
        let mut reads = self.incident.borrow_mut();
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        change(panel);
        reads.stop_inspection_work();
        cx.notify();
    }
}

impl Inspection {
    fn interval(&self) -> String {
        let first = self.seconds.start;
        if self.window.is_some() {
            return format!(
                "Selected reading · {} {}",
                date_with_zone(first),
                clock(first, true)
            );
        }
        let last = self.seconds.end.saturating_sub(1);
        let date = date_with_zone(first);
        let end = date_with_zone(last);
        let until = if date == end {
            clock(last, true)
        } else {
            format!("{end} {}", clock(last, true))
        };
        format!("{date}  {} to {until}", clock(first, true))
    }
    fn filters(&self, cx: &mut Context<LiveDashboard>) -> Div {
        let mut filters = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(12.0))
            .child(self.field.clone());
        let focus = self.field.focus_handle(cx);
        if self.selected.is_some() && self.error.is_none() {
            let focus = focus.clone();
            filters = filters.child(control("Back to results").on_click(cx.listener(
                move |page, _, window, cx| {
                    window.focus(&focus, cx);
                    page.process_change(cx, Inspection::reset);
                },
            )));
        }
        if self.window.is_some() {
            let focus = focus.clone();
            filters = filters.child(control("Whole range").on_click(cx.listener(
                move |page, _, window, cx| {
                    window.focus(&focus, cx);
                    page.process_change(cx, |panel| {
                        if let Some(window) = panel.window.take() {
                            panel.seconds = window;
                            panel.held = None;
                            panel.reset();
                        }
                    });
                },
            )));
        }
        if let Some(group) = &self.group {
            filters = filters
                .child(control("Search all groups").on_click(cx.listener(
                    move |page, _, window, cx| {
                        window.focus(&focus, cx);
                        page.process_change(cx, |panel| {
                            panel.group = None;
                            panel.reset();
                        });
                    },
                )))
                .child(
                    note(format!("Group · {}", group_name(group)))
                        .truncate()
                        .min_w_0(),
                );
        } else {
            filters = filters.child(note("All Apps · including recorded exits"));
        }

        filters
    }

    fn result_row(member: &Member, index: usize) -> gpui::Stateful<Div> {
        let name = group_name(&member.group);
        let pid = member.identity.pid;
        let selector = format!(
            "process-member:{name}:{pid}:{}:{}",
            member.boot, member.identity.unique_id
        );
        let owner = owner_name(&member.group);
        let label = format!(
            "{name} · {owner} · PID {pid} · ID {} · boot {:032x}",
            member.identity.unique_id, member.boot
        );
        let context = if owner == name {
            format!("Boot {:032x}", member.boot)
        } else {
            owner
        };
        div()
            .id(("process", index))
            .role(gpui::Role::Button)
            .aria_label(label)
            .debug_selector(move || selector.clone())
            .focusable()
            .tab_stop(true)
            .focus(crate::charts::focus_ring)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(12.0))
            .h(px(48.0))
            .px(px(12.0))
            .rounded(px(5.0))
            .bg(rgb(0x22_25_2b))
            .hover(|style| style.bg(rgb(0x2c_2f_35)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(name))
                    .child(note(context).truncate()),
            )
            .child(div().w(px(90.0)).child(format!("PID {pid}")))
            .child(
                note(format!("ID {}", member.identity.unique_id))
                    .w(px(158.0))
                    .truncate(),
            )
    }

    fn results(&self, matches: &Rc<Matches>, cx: &mut Context<LiveDashboard>) -> Div {
        let members = &matches.members;
        let end = members.len().min(self.first + PAGE);
        let mut caption = if members.is_empty() {
            "No matching processes in this interval".into()
        } else {
            format!("Processes {}–{} of {}", self.first + 1, end, members.len())
        };
        if matches.truncated {
            caption.push_str("+ · narrow by name or PID");
        }
        if matches.unidentified {
            caption.push_str(" · rows without a stable identity excluded");
        }
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(note(caption));
        for (label, offset) in [
            ("Previous", self.first.checked_sub(PAGE)),
            ("Next", (end < members.len()).then_some(end)),
        ] {
            if let Some(offset) = offset {
                header = header.child(self.choice(
                    matches,
                    cx,
                    move |panel| {
                        panel.first = offset;
                    },
                    control(label),
                ));
            }
        }
        let mut list = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(4.0))
            .child(header);
        for (index, member) in members.iter().enumerate().take(end).skip(self.first) {
            let row = Self::result_row(member, index);
            list = list.child(self.choice(matches, cx, move |panel| panel.select(index), row));
        }
        list
    }

    fn choice(
        &self,
        matches: &Rc<Matches>,
        cx: &mut Context<LiveDashboard>,
        change: impl Fn(&mut Inspection) + 'static,
        button: gpui::Stateful<Div>,
    ) -> gpui::Stateful<Div> {
        let shown = Rc::downgrade(matches);
        let focus = self.field.focus_handle(cx);
        button.on_click(cx.listener(move |page, _, window, cx| {
            if let Some(shown) = shown.upgrade() {
                window.focus(&focus, cx);
                page.process_change(cx, |panel| {
                    if panel
                        .matches
                        .as_ref()
                        .is_some_and(|current| Rc::ptr_eq(&shown, current))
                    {
                        change(panel);
                    }
                });
            }
        }))
    }
}

fn group_name(group: &Group) -> String {
    if group.executable.is_empty() {
        return "Unknown executable".into();
    }
    crate::live_projection::app_display_name(KeyKind::Executable, &group.executable)
}

fn owner_name(group: &Group) -> String {
    if group.kind == KeyKind::Ungrouped {
        return "Unknown App".into();
    }
    let mut name = String::new();
    model::byte_display::append(&mut name, &group.app);
    name
}

fn note(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn process_detail(member: &Member, detail: Option<&Detail>) -> Div {
    let Some(detail) = detail else {
        // A refresh may find that even the selected identity has expired.
        return div().child(note("Reading CPU counters…"));
    };
    let name = group_name(&member.group);
    let pid = member.identity.pid;
    let selector = format!(
        "process-detail:{name}:{pid}:{}:{}",
        member.boot, member.identity.unique_id
    );
    let title = format!("{name} · PID {pid}");
    let owner = owner_name(&member.group);
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .p(px(16.0))
        .gap(px(8.0))
        .bg(rgb(PANEL))
        .rounded(px(8.0))
        .child(div().text_size(px(16.0)).child(title))
        .when(owner != name, |card| card.child(note(owner)))
        .child(note(format!(
            "Kernel ID {} · Boot {:032x}",
            member.identity.unique_id, member.boot
        )))
        .debug_selector(move || selector.clone())
        .child(process_summary(detail))
        .child(counter_row("CPU time", "Lifetime", "Located", "Unplaced"))
        .child(counter_values("User", &detail.cpu.user))
        .child(counter_values("System", &detail.cpu.system))
}

fn process_summary(detail: &Detail) -> Div {
    let cpu = &detail.cpu;
    let sampled = detail.sampled;
    let exit = if cpu.exited {
        "Exited"
    } else {
        "No recorded exit"
    };
    let exit_selector = format!("process-exit:{exit}");
    let rate = sampled.percent_one_core().map_or_else(
        || "No sampled rate".into(),
        |value| format!("{value:.1}% of one core"),
    );
    let coverage = format!(
        "process-coverage:{}:{}",
        sampled.measured, sampled.unavailable
    );
    let status = if cpu.conflict {
        "Conflicting evidence · totals and changes may disagree"
    } else if cpu.partial {
        "Partial coverage · a complete lifetime cannot be placed in this range"
    } else {
        "Complete lifetime · unplaced CPU cannot be assigned to a second or App"
    };
    let total = LifetimeAmount::total(
        LifetimeAmount::of(&cpu.user),
        LifetimeAmount::of(&cpu.system),
    );
    let total_selector = format!("process-total:{}", total.label(time_exact));
    let minimum = [&cpu.user, &cpu.system]
        .into_iter()
        .any(|counter| matches!(LifetimeAmount::of(counter), LifetimeAmount::AtLeast(_)));
    let rate = format!(
        "{exit} · {rate} · {} measured · {} unavailable",
        sampled.measured, sampled.unavailable
    );
    let rate_selector = format!("process-rate:{rate}");
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .flex_wrap()
                .debug_selector(move || total_selector.clone())
                .child(note("Lifetime CPU"))
                .child(div().text_size(px(20.0)).child(total.label(duration)))
                .when(total != LifetimeAmount::Unavailable, |row| {
                    row.child(note(total.label(time_exact)))
                }),
        )
        .when(minimum, |summary| summary.child(minimum_reason()))
        .children(total.exact().and_then(|value| placement(detail, value)))
        .child(
            div().debug_selector(move || coverage.clone()).child(
                div().debug_selector(move || rate_selector.clone()).child(
                    div()
                        .debug_selector(move || exit_selector.clone())
                        .child(rate),
                ),
            ),
        )
        .child(note(status))
}

/// What the recording proves about one lifetime counter or their sum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LifetimeAmount {
    /// The verified final reading.
    Exact(u64),
    /// An earlier reading of a process whose final reading failed.
    AtLeast(u64),
    Unavailable,
}

impl LifetimeAmount {
    fn of(counter: &Counter) -> Self {
        if let Some(ns) = counter.minimum_ns {
            assert!(counter.lifetime_ns.is_none());
            assert!(counter.unplaced_ns.is_none());
            Self::AtLeast(ns)
        } else if let Some(ns) = counter.lifetime_ns {
            Self::Exact(ns)
        } else {
            Self::Unavailable
        }
    }

    /// Only two exact counters make an exact total, and a sum past `u64` is no total.
    fn total(user: Self, system: Self) -> Self {
        match (user, system) {
            (Self::Exact(user), Self::Exact(system)) => user
                .checked_add(system)
                .map_or(Self::Unavailable, Self::Exact),
            (
                Self::Exact(user) | Self::AtLeast(user),
                Self::Exact(system) | Self::AtLeast(system),
            ) => user
                .checked_add(system)
                .map_or(Self::Unavailable, Self::AtLeast),
            (Self::Unavailable, _) | (_, Self::Unavailable) => Self::Unavailable,
        }
    }

    fn exact(self) -> Option<u64> {
        match self {
            Self::Exact(ns) => Some(ns),
            Self::AtLeast(_) | Self::Unavailable => None,
        }
    }

    fn label(self, format: fn(u64) -> String) -> String {
        match self {
            Self::Exact(ns) => format(ns),
            Self::AtLeast(ns) => format!("At least {}", format(ns)),
            Self::Unavailable => "Unavailable".into(),
        }
    }
}

fn minimum_reason() -> Div {
    let reason = "Last measured before exit · no verified total";
    let selector = format!("process-total-reason:{reason}");
    note(reason).debug_selector(move || selector.clone())
}

fn duration(ns: u64) -> String {
    if ns < 1000 {
        return time_exact(ns);
    }
    let micros = ns / 1000; // Floor for the compact label. Exact counters follow.
    format!("{}.{:03} ms", micros / 1000, micros % 1000)
}

/// Only a fully reconciled pair of counters can partition a lifetime.
fn placement(detail: &Detail, total: u64) -> Option<Div> {
    let cpu = &detail.cpu;
    if total == 0 || cpu.partial || cpu.conflict {
        return None;
    }
    let unplaced = cpu.user.unplaced_ns?.checked_add(cpu.system.unplaced_ns?)?;
    let located = total.checked_sub(unplaced)?;
    let selector = format!(
        "process-split:{}:{}",
        time_exact(located),
        time_exact(unplaced)
    );
    let mut bar = div().flex().h(px(7.0)).rounded(px(3.0)).overflow_hidden();
    for (amount, color) in [(located, BLUE), (unplaced, ORANGE)] {
        if amount > 0 {
            bar = bar.child(
                div()
                    .flex_basis(px(0.0))
                    .flex_grow(amount.to_f32()?)
                    .bg(rgb(color)),
            );
        }
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .debug_selector(move || selector.clone())
            .child(bar)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        note(format!("Located · {}", duration(located)))
                            .text_color(rgb(FOCUS_RING)),
                    )
                    .child(
                        note(format!("Unplaced · {}", duration(unplaced))).text_color(rgb(ORANGE)),
                    ),
            ),
    )
}

fn counter_values(label: &'static str, counter: &Counter) -> Div {
    let lifetime = LifetimeAmount::of(counter).label(time_exact);
    let located = time(counter.located_ns);
    let unplaced = time(counter.unplaced_ns);
    let selector = format!("process-counter:{label}:{lifetime}:{located}:{unplaced}");
    counter_row(label, lifetime, located, unplaced).debug_selector(move || selector.clone())
}

fn time(ns: Option<u64>) -> String {
    ns.map_or_else(|| "Unavailable".into(), time_exact)
}

fn time_exact(ns: u64) -> String {
    format!("{ns} ns")
}

fn counter_row(
    label: &'static str,
    lifetime: impl Into<gpui::SharedString>,
    located: impl Into<gpui::SharedString>,
    unplaced: impl Into<gpui::SharedString>,
) -> Div {
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(note(label).w(px(72.0)));
    for value in [lifetime.into(), located.into(), unplaced.into()] {
        row = row.child(div().flex_1().text_color(rgb(TEXT)).child(value));
    }
    row
}
