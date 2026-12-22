//! A process is selected by its boot and kernel identity. The PID is a
//! search term, never the key used to read its counters.
use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyElement, Context, Div, Focusable, IntoElement, Window, div, prelude::*, px, rgb};
use recording_files::apps::KeyKind;
use recording_files::read::incident::Counter;
#[cfg(all(test, feature = "automation"))]
use recording_files::read::incident::flow::{FLOWS_MAX, Report};
use recording_files::read::incident::flow::{Flow, Interface, Transport};
use recording_files::read::incident::search::{Group, Matches, Member};

use super::{ConnectionPage, Detail, HeldSample, Inspection, LiveDashboard, Transfer};
use crate::chart_axes::{clock, date_with_zone};
use crate::charts::{BLUE, FOCUS_RING, MUTED, ORANGE, PANEL, TEXT};
use crate::live_controls::control;
use num_traits::ToPrimitive;

#[cfg(feature = "automation")]
#[path = "live_process_control.rs"]
mod control;

const PAGE: usize = 8;
const NO_READING: &str = "No reading at this second. Go back to Apps to select another time.";
const SEARCHING: &str = "Searching the recording…";
const READING_COUNTERS: &str = "Reading process counters…";

/// What the page shows under the search's controls.
enum Body<'panel> {
    /// The held second has no reading to search.
    NoReading,
    /// The read failed, for the reason given.
    Failed(String),
    /// The process picked from the results, and its counters once they are read.
    Process(&'panel Member, Option<&'panel Detail>),
    Results(&'panel Rc<Matches>),
    Searching,
}

impl LiveDashboard {
    pub(crate) fn find_process_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().ml_auto().pl(px(8.0)).flex_shrink_0().when_else(
            self.find_process_shown(),
            |bar| {
                bar.child(
                    control("Find process").on_click(cx.listener(|page, _, window, cx| {
                        page.find_processes(window, cx);
                    })),
                )
            },
            |bar| {
                bar.when(
                    self.view_window()
                        .is_some_and(|window| window.span > crate::time_range::LOADED_SECONDS),
                    |bar| bar.child(note("Pin a time or zoom to 1 hour to find a process.")),
                )
            },
        )
    }

    pub(crate) fn find_process_shown(&self) -> bool {
        self.process_search_source().is_some()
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
        body = match panel.body() {
            Body::NoReading => body.child(note(NO_READING)),
            Body::Failed(reason) => body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(control("Retry").on_click(cx.listener(|page, _, _, cx| {
                        page.process_retry(cx);
                    })))
                    .child(reason),
            ),
            Body::Process(member, detail) => body.child(process_detail(member, detail, cx)),
            Body::Results(matches) => body.child(panel.results(matches, cx)),
            Body::Searching => body.child(note(SEARCHING)),
        };
        Some(body.into_any_element())
    }

    pub(crate) fn process_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_processes();
        if let Some(focus) = &self.root_focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Searches again after a read that failed, as Retry does.
    pub(crate) fn process_retry(&mut self, cx: &mut Context<Self>) {
        self.process_change(cx, Inspection::reset);
    }

    /// Leaves the process shown for the results it was picked from, as Back to results does.
    pub(crate) fn process_results_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.process_search_focus(window, cx);
        self.process_change(cx, Inspection::reset);
    }

    /// Searches the whole range the charts showed and no longer the held second alone, as Whole
    /// range does.
    pub(crate) fn process_whole_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.process_search_focus(window, cx);
        self.process_change(cx, |panel| {
            if let Some(whole) = panel.window.take() {
                panel.seconds = whole;
                panel.held = None;
                panel.reset();
            }
        });
    }

    /// Searches every process group and no longer one alone, as Search all groups does.
    pub(crate) fn process_all_groups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.process_search_focus(window, cx);
        self.process_change(cx, |panel| {
            panel.group = None;
            panel.reset();
        });
    }

    /// Lists the results from the one at index `first`, as Previous and Next do.
    pub(crate) fn process_results_from(
        &mut self,
        first: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.process_search_focus(window, cx);
        self.process_change(cx, |panel| panel.first = first);
    }

    /// Shows the process of the result at `index`, as a press on its row does.
    pub(crate) fn process_open(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.process_search_focus(window, cx);
        self.process_change(cx, |panel| panel.select(index));
    }

    /// Whether the search still lists `results`, which a press on a control of an older list
    /// must not act on.
    fn process_results_listed(&self, results: &std::rc::Weak<Matches>) -> bool {
        let reads = self.incident.borrow();
        let listed = reads
            .inspection
            .as_ref()
            .and_then(|panel| panel.matches.as_ref());

        match (results.upgrade(), listed) {
            (Some(results), Some(listed)) => Rc::ptr_eq(&results, listed),
            _ => false,
        }
    }

    /// Focuses the search field, as every press on a control of the search does.
    fn process_search_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let reads = self.incident.borrow();
        if let Some(panel) = &reads.inspection {
            window.focus(&panel.field.focus_handle(cx), cx);
        }
    }

    pub(super) fn process_change(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Inspection),
    ) {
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
    fn whole_range_available(&self) -> bool {
        self.window.as_ref().is_some_and(super::searchable)
    }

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
        if self.results_back_shown() {
            filters = filters.child(control("Back to results").on_click(
                cx.listener(|page, _, window, cx| page.process_results_back(window, cx)),
            ));
        }
        if self.whole_range_available() {
            filters =
                filters.child(control("Whole range").on_click(
                    cx.listener(|page, _, window, cx| page.process_whole_range(window, cx)),
                ));
        }
        if self.group.is_some() {
            filters =
                filters.child(control("Search all groups").on_click(
                    cx.listener(|page, _, window, cx| page.process_all_groups(window, cx)),
                ));
        }

        let searched = note(self.searched());
        filters.child(searched.when(self.group.is_some(), |note| note.truncate().min_w_0()))
    }

    /// Whether the page shows Back to results, which it does over a process it read.
    fn results_back_shown(&self) -> bool {
        self.selected.is_some() && self.error.is_none()
    }

    /// Whose processes the search covers, in the words beside its controls.
    fn searched(&self) -> String {
        match &self.group {
            Some(group) => format!("Group · {}", group_name(group)),
            None => "All Apps · including recorded exits".into(),
        }
    }

    /// What the page shows under the search's controls.
    fn body(&self) -> Body<'_> {
        if self.window.is_some() && self.held.is_none() {
            return Body::NoReading;
        }
        if let Some(error) = &self.error {
            return Body::Failed(match error {
                recording_files::ReadError::Refused => {
                    "Selection missing or recording changed or invalid".into()
                }
                recording_files::ReadError::Unreadable(kind) => {
                    format!("Cannot read recording · {kind}")
                }
            });
        }
        if let Some(member) = &self.selected {
            return Body::Process(member, self.detail.as_deref());
        }

        match &self.matches {
            Some(matches) => Body::Results(matches),
            None => Body::Searching,
        }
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
        let context = Self::result_row_context(member);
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

    /// The line under a result's name: the App that owns the process, or its boot where the
    /// App's name is the process's own.
    fn result_row_context(member: &Member) -> String {
        let owner = owner_name(&member.group);
        if owner == group_name(&member.group) {
            format!("Boot {:032x}", member.boot)
        } else {
            owner
        }
    }

    fn results(&self, matches: &Rc<Matches>, cx: &mut Context<LiveDashboard>) -> Div {
        let listed = self.results_listed(matches);
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(note(self.results_caption(matches)));
        for (label, first) in [
            ("Previous", self.results_previous()),
            ("Next", self.results_next(matches)),
        ] {
            if let Some(first) = first {
                header = header.child(Self::choice(
                    matches,
                    cx,
                    move |page, window, cx| page.process_results_from(first, window, cx),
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
        let members = matches.members.iter().enumerate();
        for (index, member) in members.take(listed.end).skip(listed.start) {
            let row = Self::result_row(member, index);
            list = list.child(Self::choice(
                matches,
                cx,
                move |page, window, cx| page.process_open(index, window, cx),
                row,
            ));
        }
        list
    }

    /// The indexes of the results the page lists of `matches`, a page of them from the first
    /// it shows.
    fn results_listed(&self, matches: &Matches) -> std::ops::Range<usize> {
        self.first..matches.members.len().min(self.first + PAGE)
    }

    /// The line over the results, which counts them and says what the search left out.
    fn results_caption(&self, matches: &Matches) -> String {
        let count = matches.members.len();
        let mut caption = if count == 0 {
            "No matching processes in this interval".into()
        } else {
            let last = self.results_listed(matches).end;
            format!("Processes {}–{last} of {count}", self.first + 1)
        };
        if matches.truncated {
            caption.push_str("+ · narrow by name or PID");
        }
        if matches.unidentified {
            caption.push_str(" · rows without a stable identity excluded");
        }

        caption
    }

    /// The index Previous lists the results from, none on the first page.
    fn results_previous(&self) -> Option<usize> {
        self.first.checked_sub(PAGE)
    }

    /// The index Next lists the results of `matches` from, none on the last page.
    fn results_next(&self, matches: &Matches) -> Option<usize> {
        let end = self.results_listed(matches).end;

        (end < matches.members.len()).then_some(end)
    }

    /// Gives `button` the press `change`, which acts only while the page still lists `matches`.
    fn choice(
        matches: &Rc<Matches>,
        cx: &mut Context<LiveDashboard>,
        change: impl Fn(&mut LiveDashboard, &mut Window, &mut Context<LiveDashboard>) + 'static,
        button: gpui::Stateful<Div>,
    ) -> gpui::Stateful<Div> {
        let listed = Rc::downgrade(matches);
        button.on_click(cx.listener(move |page, _, window, cx| {
            if page.process_results_listed(&listed) {
                change(page, window, cx);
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

pub(super) fn note(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn process_detail(
    member: &Member,
    detail: Option<&Detail>,
    cx: &mut Context<LiveDashboard>,
) -> Div {
    let Some(detail) = detail else {
        // A refresh may find that even the selected identity has expired.
        return div().child(note(READING_COUNTERS));
    };
    let name = group_name(&member.group);
    let pid = member.identity.pid;
    let selector = format!(
        "process-detail:{name}:{pid}:{}:{}",
        member.boot, member.identity.unique_id
    );
    let owner = owner_name(&member.group);
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .p(px(16.0))
        .gap(px(8.0))
        .bg(rgb(PANEL))
        .rounded(px(8.0))
        .child(
            div()
                .text_size(px(16.0))
                .child(process_detail_title(member)),
        )
        .when(owner != name, |card| card.child(note(owner)))
        .child(note(process_detail_identity(member)))
        .debug_selector(move || selector.clone())
        .child(process_summary(detail))
        .child(counter_row("CPU time", "Lifetime", "Located", "Unplaced"))
        .child(counter_values("User", &detail.cpu.user))
        .child(counter_values("System", &detail.cpu.system))
        .children(detail.held.as_ref().map(|held| held.view(cx)))
}

impl HeldSample {
    fn memory(&self) -> [String; 2] {
        [self.resident_bytes, self.footprint_bytes].map(crate::live_app_views::memory)
    }

    fn memory_view(&self) -> Div {
        let [resident, footprint] = self.memory();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.0))
            .child(note("Memory at held second"))
            .child(format!("Resident {resident}"))
            .child(format!("Footprint {footprint}"))
            .debug_selector(move || format!("process-memory:{resident}:{footprint}"))
    }

    fn network_status(&self) -> &'static str {
        match &self.network {
            None => "Unavailable",
            Some(bytes) if bytes.partial => "Partial · Some sockets lack comparable readings.",
            Some(_) => "Reported sockets only · Some traffic may be missing.",
        }
    }

    fn network_rows(&self) -> Vec<NetworkReading> {
        let Some(bytes) = &self.network else {
            return Vec::new();
        };

        [
            ("Loopback", bytes.loopback_rx, bytes.loopback_tx),
            ("Other interfaces", bytes.other_rx, bytes.other_tx),
            ("Unknown interface", bytes.unknown_rx, bytes.unknown_tx),
        ]
        .map(|(interface, received, sent)| NetworkReading {
            interface,
            received: format!("{received} B"),
            sent: format!("{sent} B"),
        })
        .into()
    }

    fn view(&self, cx: &mut Context<LiveDashboard>) -> Div {
        let status = self.network_status();
        let section = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.memory_view())
            .child(
                note(format!("Network at held second · {status}"))
                    .debug_selector(move || format!("process-network:{status}")),
            )
            .children(self.network_rows().into_iter().map(NetworkReading::view))
            .children(self.transfer.as_ref().map(|transfer| transfer.view(cx)));
        #[cfg(feature = "automation")]
        let section = section.children(self.descriptors.as_ref().map(|page| page.view(cx)));
        section
    }
}

#[cfg_attr(feature = "automation", derive(serde::Serialize))]
struct TransferReading {
    unattributed_received: String,
    unattributed_sent: String,
    disk_written: String,
    connections: usize,
}

impl Transfer {
    fn reading(&self) -> TransferReading {
        let remaining = self.report.residual;
        let bytes = |count: Option<u128>| {
            count.map_or_else(|| "Unavailable".to_owned(), |value| format!("{value} B"))
        };
        TransferReading {
            unattributed_received: bytes(remaining.map(|counts| {
                u128::from(counts.loopback_rx)
                    + u128::from(counts.other_rx)
                    + u128::from(counts.unknown_rx)
            })),
            unattributed_sent: bytes(remaining.map(|counts| {
                u128::from(counts.loopback_tx)
                    + u128::from(counts.other_tx)
                    + u128::from(counts.unknown_tx)
            })),
            disk_written: bytes(self.disk_written.map(u128::from)),
            connections: self.report.flows.len(),
        }
    }

    fn connections(&self) -> impl Iterator<Item = (String, String)> {
        self.report.flows[self.page.first..]
            .iter()
            .take(PAGE)
            .map(|flow| {
                let interface = match flow.interface {
                    Interface::Loopback => "Loopback",
                    Interface::Other => "Other interfaces",
                    Interface::Unknown => "Unknown interface",
                };
                let start = before_sample(self.end_ns.strict_sub(flow.start_ns));
                let end = before_sample(self.end_ns.strict_sub(flow.end_ns));
                let summary = format!(
                    "{interface} · {start} to {end} before sample · Received {} B · Sent {} B",
                    flow.received, flow.sent
                );
                (endpoint_label(flow, self.page.revealed), summary)
            })
    }

    fn choice(
        &self,
        label: &'static str,
        first: usize,
        reveal: bool,
        cx: &mut Context<LiveDashboard>,
    ) -> impl IntoElement + use<> {
        let activate = self.choice_action(first, reveal);
        control(label).on_click(cx.listener(move |page, _, _, cx| activate(page, cx)))
    }

    fn choice_action(
        &self,
        first: usize,
        reveal: bool,
    ) -> impl Fn(&mut LiveDashboard, &mut Context<LiveDashboard>) + use<> {
        // A queued click belongs to one page, even after paging away and back.
        // It must neither keep peers alive nor affect a new result.
        let offered = Arc::downgrade(&self.page);
        move |page, cx| {
            let mut reads = page.incident.borrow_mut();
            let Some(current) = reads
                .inspection
                .as_mut()
                .and_then(|panel| panel.detail.as_mut())
                .and_then(|detail| detail.held.as_mut())
                .and_then(|held| held.transfer.as_mut())
            else {
                return;
            };
            if offered.ptr_eq(&Arc::downgrade(&current.page)) {
                current.page = Arc::new(ConnectionPage {
                    first,
                    revealed: reveal,
                });
                cx.notify();
            }
        }
    }

    fn view(&self, cx: &mut Context<LiveDashboard>) -> Div {
        let reading = self.reading();
        let remaining = format!(
            "Unattributed to a connection · Received {} · Sent {}",
            reading.unattributed_received, reading.unattributed_sent
        );
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(note(remaining))
            .child(note(format!(
                "Disk writes · {} · No file link established",
                reading.disk_written
            )));
        if reading.connections == 0 {
            return section;
        }
        let label = if self.page.revealed {
            "Hide endpoints"
        } else {
            "Reveal endpoints"
        };
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(self.choice(label, self.page.first, !self.page.revealed, cx));
        let end = (self.page.first + PAGE).min(reading.connections);
        buttons = buttons.child(note(format!(
            "Connections {}–{end} of {}",
            self.page.first + 1,
            reading.connections
        )));
        if let Some(first) = self.page.first.checked_sub(PAGE) {
            buttons = buttons.child(self.choice("Previous connections", first, false, cx));
        }
        if end < reading.connections {
            buttons = buttons.child(self.choice("Next connections", end, false, cx));
        }
        section = section.child(buttons);
        for (peer, summary) in self.connections() {
            section = section.child(note(peer)).child(note(summary));
        }
        section
    }
}

#[cfg(all(test, feature = "automation"))]
impl Inspection {
    fn test_transfer(&self) -> Option<&Transfer> {
        self.detail.as_ref()?.held.as_ref()?.transfer.as_ref()
    }
}

#[cfg(all(test, feature = "automation"))]
impl LiveDashboard {
    pub(crate) fn test_reveal_button(&self) -> impl Fn(&mut Self, &mut Context<Self>) + use<> {
        let reads = self.incident.borrow();
        let Some(transfer) = reads
            .inspection
            .as_deref()
            .and_then(Inspection::test_transfer)
        else {
            unreachable!("only a held transfer offers a reveal");
        };

        assert!(!transfer.page.revealed);
        assert!(!transfer.report.flows.is_empty());

        transfer.choice_action(transfer.page.first, true)
    }

    // Every replacement starts a fresh grant, even for the same tick.
    // process_change also cancels a result waiting for delivery to this view.
    pub(crate) fn set_test_flows(&mut self, flows: Option<Vec<Flow>>, cx: &mut Context<Self>) {
        if let Some(flows) = &flows {
            assert!(flows.len() <= FLOWS_MAX);
        }

        self.process_change(cx, |panel| {
            panel.test_flows = flows.map(Arc::new);
            if let Some(held) = panel
                .detail
                .as_mut()
                .and_then(|detail| detail.held.as_mut())
                && let Some(transfer) = &mut held.transfer
            {
                transfer.report = Report {
                    flows: Vec::new(),
                    residual: held.network,
                };
                transfer.page = Arc::default();
            }
        });
    }

    pub(crate) fn connection_shown(&self, index: usize, peer: &str, summary: &str) -> bool {
        self.incident
            .borrow()
            .inspection
            .as_deref()
            .and_then(Inspection::test_transfer)
            .and_then(|transfer| transfer.connections().nth(index))
            .is_some_and(|(label, text)| label == peer && text == summary)
    }
}

// This is the only rendering of peer data. Keep it out of the command
// reading and selectors, including when a local reveal is active.
fn endpoint_label(flow: &Flow, visible: bool) -> String {
    if !visible {
        return "Endpoint hidden".to_owned();
    }
    let transport = match flow.transport {
        Transport::Tcp => "TCP",
        Transport::Udp => "UDP",
    };
    format!("{transport} {}", flow.peer)
}

fn before_sample(ns: u64) -> String {
    if ns.is_multiple_of(1_000_000) {
        format!("{} ms", ns / 1_000_000)
    } else {
        time_exact(ns)
    }
}

#[cfg_attr(feature = "automation", derive(serde::Serialize))]
struct NetworkReading {
    interface: &'static str,
    received: String,
    sent: String,
}

impl NetworkReading {
    fn view(self) -> Div {
        let Self {
            interface,
            received,
            sent,
        } = self;
        let selector = format!("process-network:{interface}:{received}:{sent}");

        div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .debug_selector(move || selector.clone())
            .child(note(interface).w(px(120.0)))
            .child(div().flex_1().child(format!("Received {received}")))
            .child(div().flex_1().child(format!("Sent {sent}")))
    }
}

/// The process's executable and PID, which head its card.
fn process_detail_title(member: &Member) -> String {
    let name = group_name(&member.group);

    format!("{name} · PID {}", member.identity.pid)
}

/// The identity the kernel gave the process and the boot it ran in.
fn process_detail_identity(member: &Member) -> String {
    format!(
        "Kernel ID {} · Boot {:032x}",
        member.identity.unique_id, member.boot
    )
}

fn process_summary(detail: &Detail) -> Div {
    let sampled = detail.sampled;
    let exit_selector = format!("process-exit:{}", process_summary_exit(detail));
    let coverage = format!(
        "process-coverage:{}:{}",
        sampled.measured, sampled.unavailable
    );
    let total = process_summary_total(detail);
    let total_selector = format!("process-total:{}", total.label(time_exact));
    let rate = process_summary_rate(detail);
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
        .when(process_summary_minimum(detail), |summary| {
            summary.child(minimum_reason())
        })
        .children(placement_split(detail).and_then(placement))
        .child(
            div().debug_selector(move || coverage.clone()).child(
                div().debug_selector(move || rate_selector.clone()).child(
                    div()
                        .debug_selector(move || exit_selector.clone())
                        .child(rate),
                ),
            ),
        )
        .child(note(process_summary_status(detail)))
}

/// Whether the recording saw the process exit.
fn process_summary_exit(detail: &Detail) -> &'static str {
    if detail.cpu.exited {
        "Exited"
    } else {
        "No recorded exit"
    }
}

/// The user and system CPU time of the process's lifetime together.
fn process_summary_total(detail: &Detail) -> LifetimeAmount {
    LifetimeAmount::total(
        LifetimeAmount::of(&detail.cpu.user),
        LifetimeAmount::of(&detail.cpu.system),
    )
}

/// Whether either counter is an observed minimum, which the summary then gives the reason for.
fn process_summary_minimum(detail: &Detail) -> bool {
    [&detail.cpu.user, &detail.cpu.system]
        .into_iter()
        .any(|counter| matches!(LifetimeAmount::of(counter), LifetimeAmount::AtLeast(_)))
}

/// The line that says whether the process exited, its sampled rate, and how many of its
/// readings were measured.
fn process_summary_rate(detail: &Detail) -> String {
    let sampled = detail.sampled;
    let rate = sampled.percent_one_core().map_or_else(
        || "No sampled rate".into(),
        |value| format!("{value:.1}% of one core"),
    );

    format!(
        "{} · {rate} · {} measured · {} unavailable",
        process_summary_exit(detail),
        sampled.measured,
        sampled.unavailable
    )
}

/// How far the recording covers the process's lifetime.
fn process_summary_status(detail: &Detail) -> &'static str {
    if detail.cpu.conflict {
        "Conflicting evidence · totals and changes may disagree"
    } else if detail.cpu.partial {
        "Partial coverage · a complete lifetime cannot be placed in this range"
    } else {
        "Complete lifetime · unplaced CPU cannot be assigned to a second or App"
    }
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

const MINIMUM_REASON: &str = "Last measured before exit · no verified total";

fn minimum_reason() -> Div {
    let selector = format!("process-total-reason:{MINIMUM_REASON}");
    note(MINIMUM_REASON).debug_selector(move || selector.clone())
}

fn duration(ns: u64) -> String {
    if ns < 1000 {
        return time_exact(ns);
    }
    let micros = ns / 1000; // Floor for the compact label. Exact counters follow.
    format!("{}.{:03} ms", micros / 1000, micros % 1000)
}

/// The CPU time of the process's lifetime the recording places in a second, and the rest of
/// it. Only a fully reconciled pair of counters can partition a lifetime.
fn placement_split(detail: &Detail) -> Option<(u64, u64)> {
    let cpu = &detail.cpu;
    let total = process_summary_total(detail).exact()?;
    if total == 0 || cpu.partial || cpu.conflict {
        return None;
    }
    let unplaced = cpu.user.unplaced_ns?.checked_add(cpu.system.unplaced_ns?)?;
    let located = total.checked_sub(unplaced)?;

    Some((located, unplaced))
}

fn placement((located, unplaced): (u64, u64)) -> Option<Div> {
    let [located_label, unplaced_label] = placement_labels((located, unplaced));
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
                    .child(note(located_label).text_color(rgb(FOCUS_RING)))
                    .child(note(unplaced_label).text_color(rgb(ORANGE))),
            ),
    )
}

/// The words under the bar that splits a lifetime's CPU time into what the recording places
/// in a second and what it does not.
fn placement_labels((located, unplaced): (u64, u64)) -> [String; 2] {
    [
        format!("Located · {}", duration(located)),
        format!("Unplaced · {}", duration(unplaced)),
    ]
}

fn counter_values(label: &'static str, counter: &Counter) -> Div {
    let [lifetime, located, unplaced] = counter_values_texts(counter);
    let selector = format!("process-counter:{label}:{lifetime}:{located}:{unplaced}");
    counter_row(label, lifetime, located, unplaced).debug_selector(move || selector.clone())
}

/// What a counter's row reads under Lifetime, Located and Unplaced.
fn counter_values_texts(counter: &Counter) -> [String; 3] {
    [
        LifetimeAmount::of(counter).label(time_exact),
        time(counter.located_ns),
        time(counter.unplaced_ns),
    ]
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
