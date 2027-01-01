//! A process is selected by its boot and kernel identity. The PID is a
//! search term, never the key used to read its counters.
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{AnyElement, Context, Div, Focusable, IntoElement, Window, div, prelude::*, px, rgb};
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::incident::Counter;
#[cfg(all(test, feature = "automation"))]
use recording_files::read::incident::flow::{FLOWS_MAX, Report};
use recording_files::read::incident::flow::{Flow, Interface, Transport};
use recording_files::read::incident::search::{Group, Matches, Member};
use recording_files::second::NetworkBytes;

use super::{
    ConnectionPage, Detail, HeldSample, Inspection, Listed, LiveDashboard, Transfer, Unsearched,
};
use crate::chart_axes::{clock_dated, interval_dated, stretch_text};
use crate::charts::{BLUE, FOCUS_RING, ORANGE};
use crate::live_board::{GAP, PAGE_PADDING, ink};
use crate::live_board_bar::{clock_on_day, today_or};
use crate::live_board_format::{Format, decimal_bytes, two_digits};
use crate::live_controls::{Ground, Lit, NameCut, action, surface};
use crate::live_dashboards::Shipped;
use crate::live_graphs::LEVELS_UNNAMED;
use crate::live_icons::{Icon, icon};
use crate::live_projection::TableList;
use crate::live_purpose::view::Explained;
use crate::live_split_recorded::START_SECONDS;
use crate::live_words::words;
use num_traits::ToPrimitive;

#[cfg(feature = "automation")]
#[path = "live_process_control.rs"]
mod control;
#[path = "live_process_results.rs"]
mod results;

/// The most connections of a process its card lists at once.
const PAGE: usize = 8;
const UNKNOWN_APP: &str = "Unknown App";
const FACT_LABEL_WIDTH: f32 = 112.0;
const CARD_WIDTH: f32 = 380.0;
const NO_READING: &str = "No reading at this second. Go back to pick another.";
const HELD_LET_GO: &str = "Single processes are kept for one day. Go back to pick a later second.";
/// What a search of a longer range than it reads says of the hour it covers.
const NEWEST_HOUR: &str = "Only the newest hour of the range is searched. To search another \
                           hour, go back and drag across it on a graph, or hold a second.";
const NETWORK_PARTIAL: &str = "macOS gave no count for some of its connections.";
/// What the traffic of a process counts, where the recording holds the bytes macOS counted for it.
const NETWORK_EXTERNAL: &str = "What macOS counted between this process and everything outside \
                                this Mac.";
/// As `NETWORK_EXTERNAL`, where it holds only the counts of its sockets.
const NETWORK_SOCKETS: &str = "What macOS counted at this process's connections in this second. \
                               Some web traffic can be missing.";
const NETWORK_WITHIN: &str = "What went over connections that stay on this Mac, such as to \
                              another app on it. Some of it can be missing.";
/// Said once a search goes on for long.
const SEARCHING: &str = "Searching the recording…";
const READING_COUNTERS: &str = "Reading process counters…";

/// What the page shows under the search's controls.
enum Body<'panel> {
    /// The held second has no reading to search, as the notice says.
    NoReading(&'static str),
    /// The read failed, for the reason given.
    Failed(String),
    Results(&'panel Listed),
    Searching,
}

/// What the card of the process picked from the results shows.
enum Card<'panel> {
    /// The read failed, for the reason given.
    Failed(&'panel Member, &'static str),
    /// Its counters are being read, and the notice says so once that takes long.
    Reading(&'panel Member, Option<&'static str>),
    Read(&'panel Member, &'panel Detail),
}

impl LiveDashboard {
    pub(crate) fn process_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let reads = self.process_reads.borrow();
        let panel = reads.inspection.as_ref()?;
        let behind = Shipped::of(&self.request.route).map_or("Apps", |page| page.title);
        let header = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .gap(px(12.0))
            .items_center()
            .child(action(&format!("Back to {behind}")).on_click(cx.listener(
                |page, _, window, cx| {
                    page.process_back(window, cx);
                },
            )))
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Processes"),
            )
            .child(note(panel.interval()).min_w_0().truncate())
            .child(panel.filters(cx).ml_auto());
        let mac = CardMac::of(self);
        let mut body = div()
            .id("process-history")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p(px(PAGE_PADDING))
            .gap(px(12.0))
            .child(header)
            .children(panel.newest_alone().then(|| note(NEWEST_HOUR)));
        body = match panel.body() {
            Body::NoReading(notice) => body.child(note(notice)),
            Body::Failed(reason) => body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(action("Retry").on_click(cx.listener(|page, _, _, cx| {
                        page.process_retry(cx);
                    })))
                    .child(reason),
            ),
            Body::Results(listed) => body.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(GAP))
                    .child(panel.results(listed, self.files_app_colors_own(), cx))
                    .children(panel.card().map(|card| process_card(&card, &mac, cx))),
            ),
            Body::Searching => body.child(panel.awaited()),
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

    /// Undoes the last thing the page was asked for, as Escape does: the card, then the text
    /// searched for, then the page itself.
    pub(crate) fn process_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.process_card_close(cx) || self.process_search_empty(window, cx) {
            return;
        }
        self.process_back(window, cx);
    }

    /// Empties the search field. Whether it held a text.
    fn process_search_empty(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let reads = self.process_reads.borrow();
        let field = reads.inspection.as_ref().map(|panel| panel.field.clone());
        drop(reads);
        let typed = field.filter(|field| !field.read(cx).text.content.is_empty());
        if let Some(field) = &typed {
            field.update(cx, |field, cx| field.replace("", window, cx));
        }
        typed.is_some()
    }

    /// Searches again after a read that failed, as Retry does.
    pub(crate) fn process_retry(&mut self, cx: &mut Context<Self>) {
        self.process_change(cx, Inspection::reset);
    }

    /// Closes the card beside the results, as Close does.
    pub(crate) fn process_results_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.process_search_focus(window, cx);
        self.process_card_close(cx);
    }

    /// Closes the card beside the results. Whether one was open.
    pub(crate) fn process_card_close(&mut self, cx: &mut Context<Self>) -> bool {
        let reads = self.process_reads.borrow();
        let panel = reads.inspection.as_ref();
        let open = panel.is_some_and(|panel| panel.selected.is_some());
        drop(reads);
        if open {
            self.process_change(cx, Inspection::deselect);
        }
        open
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

    /// Shows the card of the process of the result at `index`, as Details on its row does.
    pub(crate) fn process_open(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.process_search_focus(window, cx);
        self.process_change(cx, |panel| panel.select(index));
    }

    /// Leaves the search for the page behind it, whose graphs then follow the process of the result
    /// at `index`, as a press on its row does.
    pub(crate) fn process_follow(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reads = self.process_reads.borrow();
        let listed = reads.inspection.as_ref();
        let listed = listed.and_then(|panel| panel.listed.as_ref());
        let member = listed.map(|listed| listed.matches.members[index].clone());
        drop(reads);
        self.process_graphs(member, window, cx);
    }

    /// Leaves the card for the page behind it, whose graphs then follow the card's process, as
    /// Show in graphs does.
    pub(crate) fn process_follow_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reads = self.process_reads.borrow();
        let selected = reads.inspection.as_ref();
        let selected = selected.and_then(|panel| panel.selected.as_ref());
        let member = selected.cloned();
        drop(reads);
        self.process_graphs(member, window, cx);
    }

    fn process_graphs(
        &mut self,
        member: Option<Member>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(member) = member else {
            return;
        };
        let reads = self.process_reads.borrow();
        let around = reads
            .inspection
            .as_ref()
            .and_then(|panel| results::seconds_around(panel.searched(), &member.seen));
        drop(reads);
        self.process_back(window, cx);
        // Before the graphs of the process are asked for, which drops the readings that say how
        // far the recording reaches.
        if let Some(around) = around {
            self.show_seconds(around.first, around.span, cx);
        }
        // The Apps it is not one of would list everything but what the graphs show.
        self.board_list(TableList::Processes, cx);
        self.board_single(member.owner(), cx);
    }

    /// Whether the search still lists `results`, which a press on a control of an older list
    /// must not act on.
    fn process_results_listed(&self, results: &std::rc::Weak<Matches>) -> bool {
        let reads = self.process_reads.borrow();
        let listed = reads
            .inspection
            .as_ref()
            .and_then(|panel| panel.listed.as_ref());

        match (results.upgrade(), listed) {
            (Some(results), Some(listed)) => Rc::ptr_eq(&results, &listed.matches),
            _ => false,
        }
    }

    /// Focuses the search field, as every press on a control of the search does.
    fn process_search_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let reads = self.process_reads.borrow();
        if let Some(panel) = &reads.inspection {
            window.focus(&panel.field.focus_handle(cx), cx);
        }
    }

    pub(super) fn process_change(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Inspection),
    ) {
        let mut reads = self.process_reads.borrow_mut();
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        change(panel);
        reads.stop_work();
        cx.notify();
    }
}

impl Inspection {
    fn whole_range_available(&self) -> bool {
        self.window.as_ref().is_some_and(super::searchable)
    }

    /// What the search covers, as a person says it.
    fn interval(&self) -> String {
        let first = self.seconds.start;
        let last = self.seconds.end.saturating_sub(1);
        if self.window.is_some() {
            return format!("At {}", clock_on_day(first));
        }
        format!("From {}", interval_dated(&self.seconds, today_or(last)))
    }

    /// The controls of the search, its field at the end, where the table of Apps has its own.
    fn filters(&self, cx: &mut Context<LiveDashboard>) -> Div {
        let mut filters = div().flex().items_center().flex_shrink_0().gap(px(8.0));
        if self.whole_range_available() {
            filters =
                filters.child(action("Whole range").on_click(
                    cx.listener(|page, _, window, cx| page.process_whole_range(window, cx)),
                ));
        }

        filters.child(self.field.clone())
    }

    /// Whether the range shown is longer than a search reads, so it covers the newest hour alone.
    fn newest_alone(&self) -> bool {
        self.unsearched == Some(Unsearched::Older)
    }

    /// What the page shows under the search's controls.
    fn body(&self) -> Body<'_> {
        if self.window.is_some() && self.held.is_none() {
            let notice = if self.unsearched == Some(Unsearched::Held) {
                HELD_LET_GO
            } else {
                NO_READING
            };
            return Body::NoReading(notice);
        }
        match (&self.listed, &self.error) {
            // The card says why its own read failed.
            (Some(listed), _) => Body::Results(listed),
            (None, Some(ReadError::Refused)) => {
                Body::Failed("The recording changed while its processes were read.".into())
            }
            (None, Some(ReadError::Unreadable(kind))) => {
                Body::Failed(format!("macOS cannot read the recording: {kind}."))
            }
            (None, None) => Body::Searching,
        }
    }

    /// The surfaces the results stand on, and the card of the process the search was opened for, so
    /// that both fill in place once they are read.
    fn awaited(&self) -> Div {
        let notice = self.long.then(|| note(SEARCHING).pt(px(8.0)).px(px(12.0)));
        let card = self.wanted.as_ref().map(|_| card_surface());
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap(px(GAP))
            .child(surface().flex_1().min_w_0().children(notice))
            .children(card)
    }

    /// The card beside the results, none while no process is picked and while the results
    /// themselves are not read.
    fn card(&self) -> Option<Card<'_>> {
        self.listed.as_ref()?;
        let member = self.selected.as_ref()?;
        Some(match (&self.error, &self.detail) {
            (Some(ReadError::Refused), _) => {
                Card::Failed(member, "The recording no longer gives this process.")
            }
            (Some(ReadError::Unreadable(_)), _) => {
                Card::Failed(member, "macOS cannot read the recording.")
            }
            (None, None) => Card::Reading(member, self.long.then_some(READING_COUNTERS)),
            (None, Some(detail)) => Card::Read(member, detail),
        })
    }
}

fn group_name(group: &Group) -> String {
    executable_name(&group.executable)
}

fn executable_name(executable: &[u8]) -> String {
    if executable.is_empty() {
        return "Unknown executable".into();
    }
    crate::live_projection::app_display_name(KeyKind::Executable, executable)
}

fn owner_name(group: &Group) -> String {
    if group.kind == KeyKind::Ungrouped {
        return UNKNOWN_APP.into();
    }
    let mut name = String::new();
    model::byte_display::append(&mut name, &group.app);
    name
}

pub(super) fn note(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(ink::LABEL))
        .child(text.into())
}

fn card_surface() -> Div {
    surface().w(px(CARD_WIDTH)).flex_shrink_0()
}

/// What a card says of the Mac its process ran on.
struct CardMac {
    cores: Option<u64>,
    /// What it calls its fastest cores, as the middle of a sentence writes it.
    fastest: String,
}

impl CardMac {
    fn of(page: &LiveDashboard) -> Self {
        let fastest = page.files_fastest_name();
        let fastest = fastest.unwrap_or_else(|| LEVELS_UNNAMED[0].into());
        Self {
            cores: page.files_cores(),
            fastest: fastest.to_lowercase(),
        }
    }
}

/// The card of a process beside the results it was picked from, of the Mac `mac`.
fn process_card(card: &Card<'_>, mac: &CardMac, cx: &mut Context<LiveDashboard>) -> Div {
    let (Card::Failed(member, _) | Card::Reading(member, _) | Card::Read(member, _)) = card;
    let name = group_name(&member.group);
    let owner = owner_name(&member.group);
    let program = (KeyKind::Executable, member.group.executable.clone());
    let close = div()
        .id("process-card-close")
        .debug_selector(|| "Close".into())
        .role(gpui::Role::Button)
        .aria_label("Close")
        .p(px(4.0))
        .rounded(px(5.0))
        .focusable()
        .tab_stop(true)
        .focus_visible(crate::charts::focus_ring)
        .text_color(rgb(ink::LABEL))
        .lit_words(Ground::Module)
        .on_click(cx.listener(|page, _, window, cx| page.process_results_back(window, cx)))
        .child(icon(Icon::Close));
    let heading = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .name_cut()
                .id("process-card-name")
                .debug_selector(|| "process-card-name".into())
                .flex_1()
                .min_w_0()
                .text_size(px(15.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(name.clone())
                // A line of the card says what started it.
                .explained_as((&program, None), cx.weak_entity()),
        )
        .child(close);
    let shown = match card {
        Card::Failed(_, reason) => {
            let reason = *reason;
            note(reason).debug_selector(move || reason.into())
        }
        Card::Reading(_, notice) => note(notice.unwrap_or_default()),
        Card::Read(member, detail) => process_detail((member, detail, mac), cx),
    };
    card_surface()
        .flex()
        .flex_col()
        .overflow_hidden()
        .p(px(16.0))
        .gap(px(12.0))
        .child(heading)
        .children((owner != name).then(|| note(owner).name_cut()))
        .child(
            div()
                .id("process-card")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(shown),
        )
}

fn process_detail(
    (member, detail, mac): (&Member, &Detail, &CardMac),
    cx: &mut Context<LiveDashboard>,
) -> Div {
    let name = group_name(&member.group);
    let pid = member.identity.pid;
    let selector = format!(
        "process-detail:{name}:{pid}:{}:{}",
        member.boot, member.identity.unique_id
    );
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .debug_selector(move || selector.clone())
        .child(
            facts()
                .child(fact("PID", pid.to_string()))
                .children(detail.started.as_ref().map(|started| {
                    let selector = format!("process-started:{started}");
                    fact("Started by", started.clone()).debug_selector(move || selector.clone())
                }))
                .child(process_summary(detail, mac))
                .children(detail.held.as_ref().map(|held| held.view(cx))),
        )
        .children(lifetime_known(detail).then(|| process_lifetime(detail)))
        .child(
            div().flex().child(action("Show in graphs").on_click(
                cx.listener(|page, _, window, cx| page.process_follow_shown(window, cx)),
            )),
        )
}

fn process_memory(bytes: Option<u64>) -> String {
    let bytes = bytes.and_then(|bytes| bytes.to_f64());
    bytes.map_or_else(|| "–".into(), crate::live_board::binary_bytes)
}

/// Bytes a process moved, as the lists give them.
fn process_bytes(bytes: u64) -> Option<String> {
    let megabytes = bytes.to_f64()? / 1e6;
    Some(decimal_bytes(megabytes.to_f32()?))
}

/// What the card says of the traffic of a process.
struct Traffic {
    /// What it received and what it sent.
    ways: [String; 2],
    /// What of the traffic stayed within this Mac, none where `ways` say it and where none did.
    within: Option<String>,
    /// What `ways` count.
    counted: &'static str,
    /// Whether macOS gave no count of some of the connections `ways` add up.
    partial: bool,
}

impl Traffic {
    /// None where a stretch of seconds holds no reading of it. A second held says so by its dashes.
    fn of(detail: &Detail) -> Option<Self> {
        let sockets = detail.held.as_ref().map(|held| held.network.as_ref());
        let bytes = detail.observed.network_bytes;
        if bytes != [None; 2] {
            let ways = bytes.map(|bytes| bytes.and_then(process_bytes));
            let since = process_network_since(detail);
            return Some(Self {
                ways: ways.map(|way| way.map_or_else(|| "–".into(), |way| way + &since)),
                within: sockets.flatten().and_then(process_network_within),
                counted: NETWORK_EXTERNAL,
                partial: false,
            });
        }
        let sockets = sockets?;
        let ways = sockets.map_or([None, None], process_network);
        Some(Self {
            ways: ways.map(|way| way.unwrap_or_else(|| "–".into())),
            within: None,
            counted: NETWORK_SOCKETS,
            partial: sockets.is_some_and(|bytes| bytes.partial),
        })
    }

    fn view(self) -> Div {
        let [received, sent] = self.ways;
        let partial = self.partial;
        let partial = partial
            .then(|| note(NETWORK_PARTIAL).debug_selector(|| "process-network-partial".into()));
        let within = self.within.map(|within| {
            let selector = format!("process-network-within:{within}");
            fact_said("Within this Mac", within, Some(NETWORK_WITHIN))
                .debug_selector(move || selector.clone())
        });
        facts()
            .child(fact_said(
                "Network in",
                received.clone(),
                Some(self.counted),
            ))
            .child(fact_said("Network out", sent.clone(), Some(self.counted)))
            .children(within)
            .debug_selector(move || format!("process-network:{received}:{sent}"))
            .children(partial)
    }
}

/// Since when the traffic of a process was read, where it was sampled for longer before than a
/// recorder takes to read it from its start. An older Flightdeck recorded none of it.
fn process_network_since(detail: &Detail) -> String {
    let observed = &detail.observed;
    let sampled = observed.seconds.as_ref().map(|seconds| *seconds.start());
    match (sampled, observed.network_first) {
        (Some(sampled), Some(read)) if read > sampled + START_SECONDS => {
            format!(" since {}", clock_dated(read, today_or(read), false))
        }
        _ => String::new(),
    }
}

/// What a process moved over connections that stay on this Mac, none where that is nothing.
fn process_network_within(bytes: &NetworkBytes) -> Option<String> {
    if [bytes.loopback_rx, bytes.loopback_tx] == [0; 2] {
        return None;
    }
    let received = process_bytes(bytes.loopback_rx)?;
    let sent = process_bytes(bytes.loopback_tx)?;
    Some(format!("{received} in, {sent} out"))
}

/// What a process received and what it sent, none where the counts pass what a sum holds.
fn process_network(bytes: &NetworkBytes) -> [Option<String>; 2] {
    let received = [bytes.loopback_rx, bytes.other_rx, bytes.unknown_rx];
    let sent = [bytes.loopback_tx, bytes.other_tx, bytes.unknown_tx];
    [received, sent].map(process_network_direction)
}

/// One direction of the traffic and how much of it stayed within the Mac. Nothing tells whether the
/// `unknown` bytes did, so they count in the whole alone.
fn process_network_direction([within, beyond, unknown]: [u64; 3]) -> Option<String> {
    let all = within.checked_add(beyond)?.checked_add(unknown)?;
    let whole = process_bytes(all)?;
    if within == 0 {
        return Some(whole);
    }
    let part = process_bytes(within)?;
    let part = if within == all {
        "all"
    } else if part == whole {
        "part of it" // The same figure twice would say that all of it did.
    } else {
        &part
    };
    Some(format!("{whole}, {part} within this Mac"))
}

impl HeldSample {
    fn memory(&self) -> [String; 2] {
        [self.resident_bytes, self.footprint_bytes].map(process_memory)
    }

    fn memory_view(&self) -> Div {
        let [resident, footprint] = self.memory();
        facts()
            .child(fact_explained("Memory footprint", footprint.clone()))
            .child(fact_explained("Resident memory", resident.clone()))
            .debug_selector(move || format!("process-memory:{resident}:{footprint}"))
    }

    fn view(&self, cx: &mut Context<LiveDashboard>) -> Div {
        // Only a trial recording tells one connection from another.
        let connections = self.transfer.as_ref();
        let connections = connections.filter(|transfer| !transfer.report.flows.is_empty());
        let section = facts().children(connections.map(|transfer| transfer.view(cx)));
        #[cfg(feature = "process-history")]
        let section = section.children(self.descriptors.as_ref().map(|page| page.view(cx)));
        section
    }
}

#[cfg_attr(feature = "automation", derive(serde::Serialize))]
struct TransferReading {
    unattributed_received: String,
    unattributed_sent: String,
    #[cfg(feature = "automation")]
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
            #[cfg(feature = "automation")]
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
        action(label).on_click(cx.listener(move |page, _, _, cx| activate(page, cx)))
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
            let mut reads = page.process_reads.borrow_mut();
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
            .child(note(remaining.clone()).debug_selector(move || remaining.clone()));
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
        let reads = self.process_reads.borrow();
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
        self.process_reads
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

/// What the recording read of the process in the stretch searched, or at the second held.
fn process_summary(detail: &Detail, mac: &CardMac) -> Div {
    let rate = process_summary_rate(detail, mac.cores);
    let held = detail.held.is_some();
    let used = process_summary_processor(detail, mac.cores);
    let on_fastest = fact(
        format!("On {} cores", mac.fastest),
        process_summary_on_fastest(detail).unwrap_or_else(|| "–".into()),
    );
    let cpu = match (held, used) {
        (_, None) => fact("Average CPU", "–".into()),
        (true, Some(used)) => fact("CPU", used),
        (false, Some(used)) => fact("Average CPU", format!("{used} while it ran")),
    };
    let cpu = cpu.debug_selector(move || format!("process-rate:{rate}"));
    if let Some(held) = &detail.held {
        let exited = detail.cpu.exited;
        return facts()
            .children(exited.then(|| fact("Exited", "In this second".into())))
            .child(cpu)
            .child(on_fastest)
            .child(held.memory_view())
            .children(process_summary_used(detail))
            .children(Traffic::of(detail).map(Traffic::view));
    }

    let seen = process_summary_seen(detail);
    let time = process_summary_time(detail);
    facts()
        .child(fact("Seen", seen.clone()).debug_selector(move || format!("process-seen:{seen}")))
        .child(cpu)
        .child(
            fact("CPU time", time.clone()).debug_selector(move || format!("process-time:{time}")),
        )
        .child(on_fastest)
        .children(detail.observed.memory_highest.map(|bytes| {
            let memory = process_memory(Some(bytes));
            fact("Most memory", memory.clone())
                .debug_selector(move || format!("process-memory-highest:{memory}"))
        }))
        .children(process_summary_used(detail))
        .children(Traffic::of(detail).map(Traffic::view))
        .children(process_summary_missing(detail))
}

/// The lines for the power the process drew and the bytes it moved to and from disk.
fn process_summary_used(detail: &Detail) -> [Div; 3] {
    let [read, written] = process_summary_disk(detail);
    let power = process_summary_power(detail);
    let power = if detail.held.is_some() {
        fact("Power", power.unwrap_or_else(|| "–".into()))
    } else {
        let power = power.map(|power| format!("{power} while it ran"));
        fact("Average power", power.unwrap_or_else(|| "–".into()))
    };
    [
        power,
        fact("Disk read", read.unwrap_or_else(|| "–".into())),
        fact("Disk written", written.unwrap_or_else(|| "–".into())),
    ]
}

/// The power the process drew, as the table of Apps gives it, none where no energy was read.
fn process_summary_power(detail: &Detail) -> Option<String> {
    let watts = detail.observed.energy.watts()?.to_f32()?;
    Some(format!("{} W", two_digits(watts)))
}

/// The bytes the process read from disk and those it wrote there, none where no change was read.
fn process_summary_disk(detail: &Detail) -> [Option<String>; 2] {
    let moved = detail.observed.disk_bytes;
    moved.map(|bytes| process_bytes(bytes?))
}

/// How many readings of the process are missing, none where the recording holds every one.
fn process_summary_missing(detail: &Detail) -> Option<Div> {
    let [measured, missing] = [detail.sampled.measured, detail.sampled.unavailable];
    if missing == 0 {
        return None;
    }
    let of_all = format!("{missing} of {} readings", measured + missing);
    let row = fact("Missing", of_all);
    Some(row.debug_selector(move || format!("process-coverage:{measured}:{missing}")))
}

/// The part of the whole processor the process used on average, as the table of Apps gives it, none
/// where no change was measured or nobody counted the cores.
fn process_summary_processor(detail: &Detail, cores: Option<u64>) -> Option<String> {
    let cores = cores.filter(|cores| *cores > 0)?.to_f64()?;
    let percent = detail.sampled.percent_one_core()? / cores;
    Some(Format::Percent.reading(Some(percent.to_f32()?)))
}

/// The CPU time the process used in the stretch searched, a dash where no change was measured. It
/// adds the changes the average is over, as the list the card stands beside does.
fn process_summary_time(detail: &Detail) -> String {
    if detail.sampled.measured == 0 {
        return "–".into();
    }
    format!(
        "{}, {} of it in the kernel",
        seconds_text(detail.sampled.change_ns),
        seconds_text(detail.sampled.kernel_ns)
    )
}

/// How much of its CPU time the process spent on the fastest cores, none where no sample says.
fn process_summary_on_fastest(detail: &Detail) -> Option<String> {
    let percent = detail.observed.on_fastest.percent()?.to_f32()?;
    let percent = Format::Percent.reading(Some(percent));
    Some(format!("{percent} of its CPU time"))
}

/// The first and last second of the stretch searched whose reading had the process, which says
/// nothing of how long it ran before or after, and whether it exited.
fn process_summary_seen(detail: &Detail) -> String {
    let exited = detail.cpu.exited;
    let Some(seconds) = &detail.observed.seconds else {
        return if exited {
            "Only as it exited".into()
        } else {
            "–".into()
        };
    };
    let (first, last) = (*seconds.start(), *seconds.end());
    let today = today_or(last);
    let seen = if first == last {
        clock_dated(first, today, true)
    } else {
        stretch_text(first, Some(last), today, true)
    };
    if exited {
        format!("{seen}, then exited")
    } else {
        seen
    }
}

/// Whether the recording holds what the process used over its whole life, which only a trial
/// recording does.
fn lifetime_known(detail: &Detail) -> bool {
    [&detail.cpu.user, &detail.cpu.system]
        .into_iter()
        .any(|counter| LifetimeAmount::of(counter) != LifetimeAmount::Unavailable)
}

/// What the process used over its whole life, and how much of it the recording places in a second.
fn process_lifetime(detail: &Detail) -> Div {
    let total = process_summary_total(detail);
    let total_selector = format!("process-total:{}", total.label(time_exact));
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            fact("Lifetime CPU", total.label(time_exact))
                .debug_selector(move || total_selector.clone()),
        )
        .when(process_summary_minimum(detail), |summary| {
            summary.child(minimum_reason())
        })
        .children(placement_split(detail).and_then(placement))
        .child(note(process_summary_status(detail)))
        .child(counter_row("CPU time", "Lifetime", "Located", "Unplaced"))
        .child(counter_values("User", &detail.cpu.user))
        .child(counter_values("System", &detail.cpu.system))
}

/// The lines of a card, one under another.
fn facts() -> Div {
    div().flex().flex_col().gap(px(4.0))
}

/// One line of the card, its `label` before what it reads.
fn fact(label: impl Into<gpui::SharedString>, reading: String) -> Div {
    div()
        .flex()
        .gap(px(12.0))
        .child(note(label).w(px(FACT_LABEL_WIDTH)).flex_shrink_0())
        .child(div().min_w_0().child(reading))
}

/// The same with a card that says what the reading is, once the pointer rests on it.
fn fact_explained(label: &'static str, reading: String) -> gpui::Stateful<Div> {
    fact_said(label, reading, words(label))
}

/// The same where what the reading is depends on more than its name.
fn fact_said(
    label: &'static str,
    reading: String,
    says: Option<&'static str>,
) -> gpui::Stateful<Div> {
    fact(label, reading)
        .id(label)
        .explained_in(label.into(), says)
}

/// `ns` as a person says it, to three figures.
fn seconds_text(ns: u64) -> String {
    let seconds = Duration::from_nanos(ns).as_secs_f64();
    match seconds {
        seconds if seconds < 0.001 => format!("{:.0} µs", seconds * 1e6),
        seconds if seconds < 1.0 => format!("{:.0} ms", seconds * 1e3),
        seconds if seconds < 60.0 => format!("{seconds:.1} s"),
        seconds if seconds < 3600.0 => format!("{:.1} min", seconds / 60.0),
        seconds => format!("{:.1} h", seconds / 3600.0),
    }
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
fn process_summary_rate(detail: &Detail, cores: Option<u64>) -> String {
    let sampled = detail.sampled;
    let rate = process_summary_processor(detail, cores).map_or_else(
        || "No sampled rate".into(),
        |used| format!("{used} of the processor"),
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
        row = row.child(div().flex_1().text_color(rgb(ink::TEXT)).child(value));
    }
    row
}

#[cfg(test)]
#[path = "live_process_detail_tests.rs"]
mod tests;
