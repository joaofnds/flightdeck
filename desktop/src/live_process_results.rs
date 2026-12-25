//! The processes a search found, the busiest first, each with what it used and when it ran.
use std::ops::{Range, RangeInclusive};
use std::rc::Rc;

use gpui::{Context, Div, IntoElement, Styled, Window, div, prelude::*, px, relative, rgb};
use recording_files::apps::KeyKind;
use recording_files::read::incident::search::{Matches, Member};

use super::{Inspection, LiveDashboard, UNKNOWN_APP, group_name, note, seconds_text};
use crate::chart_axes::clock;
use crate::charts::BLUE;
use crate::live_board::ink;
use crate::live_controls::surface;
use crate::live_projection::app_name;
use num_traits::ToPrimitive;

const ROW_HEIGHT: f32 = 26.0;
const ROW_PADDING: f32 = 12.0;
const PID_WIDTH: f32 = 52.0;
const USE_WIDTH: f32 = 88.0;
const SEEN_WIDTH: f32 = 150.0;
const DETAILS_WIDTH: f32 = 54.0;
const RAN_HEIGHT: f32 = 6.0;
const RAN_WIDTH_MIN: f32 = 2.0;
/// The name the parts of a row share, so Details shows while the pointer is anywhere on it.
const ROW_GROUP: &str = "process-row";

impl Inspection {
    pub(super) fn results(&self, matches: &Rc<Matches>, cx: &mut Context<LiveDashboard>) -> Div {
        let members = matches.members.iter().enumerate();
        let rows = members.map(|(index, member)| self.result_row(matches, (index, member), cx));
        let list = div()
            .id("process-results")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(rows);
        surface()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                note(results_caption(matches))
                    .flex_shrink_0()
                    .px(px(ROW_PADDING))
                    .pt(px(8.0)),
            )
            .children((!matches.members.is_empty()).then(|| self.result_headings()))
            .child(list)
    }

    fn result_headings(&self) -> Div {
        let last = self.seconds.end.strict_sub(1);
        let ends = [self.seconds.start, last].map(|second| clock(second, true));
        result_cells(ResultCells {
            named: div().child("Name"),
            ran: self.results_compare().then(|| {
                let [first, last] = ends;
                div().flex().justify_between().child(first).child(last)
            }),
            readings: if self.results_compare() {
                ["CPU time", "Most memory", "PID"].map(str::to_owned)
            } else {
                ["CPU time", "Memory", "PID"].map(str::to_owned)
            },
            seen: self.results_compare().then(|| "Seen".into()),
            details: div().into_any_element(),
        })
        .flex_shrink_0()
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
    }

    /// Whether the results ran at different times, which those of one held second cannot have.
    fn results_compare(&self) -> bool {
        self.window.is_none()
    }

    /// The row of `member`, which leads to the graphs that follow it, and to its card by Details.
    fn result_row(
        &self,
        matches: &Rc<Matches>,
        (index, member): (usize, &Member),
        cx: &mut Context<LiveDashboard>,
    ) -> gpui::Stateful<Div> {
        let name = group_name(&member.group);
        let pid = member.identity.pid;
        let selector = format!(
            "process-member:{name}:{pid}:{}:{}",
            member.boot, member.identity.unique_id
        );
        let [app, seen] = result_row_context(member);
        let [cpu, memory] = result_row_use(member);
        let label = format!("{name}, PID {pid}, CPU time {cpu}, most memory {memory}, seen {seen}");
        let details = Self::choice(
            matches,
            cx,
            move |page, window, cx| page.process_open(index, window, cx),
            result_details(member, index),
        );
        let row = result_cells(ResultCells {
            named: result_named(name, app),
            ran: self
                .results_compare()
                .then(|| result_ran(&member.seen, &self.seconds)),
            readings: [cpu, memory, pid.to_string()],
            seen: self.results_compare().then_some(seen),
            details: details.into_any_element(),
        });
        let row = row
            .id(("process", index))
            .group(ROW_GROUP)
            .role(gpui::Role::Button)
            .aria_label(label)
            .debug_selector(move || selector.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(crate::charts::focus_ring)
            .cursor_pointer()
            .rounded(px(5.0))
            .text_color(rgb(ink::TEXT))
            .hover(|style| style.bg(rgb(ink::RAISED)));
        Self::choice(
            matches,
            cx,
            move |page, window, cx| page.process_follow(index, window, cx),
            row,
        )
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
            // A press on Details is not one on the row around it.
            cx.stop_propagation();
            if page.process_results_listed(&listed) {
                change(page, window, cx);
            }
        }))
    }
}

/// The line over the results, which counts them and says what the search left out.
pub(super) fn results_caption(matches: &Matches) -> String {
    let mut caption = match matches.members.len() {
        0 => "No process matches".into(),
        1 => "1 process".into(),
        count if matches.truncated => {
            format!("The busiest {count} processes. Type a name or a PID to find others")
        }
        count => format!("{count} processes, the busiest first"),
    };
    if matches.unidentified {
        caption.push_str(". Those macOS gives no ID are left out.");
    }

    caption
}

/// The App that owns a result's process, nothing where the program is an App of its own, and when
/// the search found it.
pub(super) fn result_row_context(member: &Member) -> [String; 2] {
    let app = match member.group.kind {
        KeyKind::Executable => String::new(),
        KeyKind::Ungrouped => UNKNOWN_APP.into(),
        kind => app_name(kind, &member.group.app),
    };
    let [first, last] = [member.seen.start(), member.seen.end()].map(|&second| clock(second, true));
    let seen = if first == last {
        first
    } else {
        format!("{first} – {last}")
    };
    [app, seen]
}

/// The CPU time a result's process used in the stretch searched and the most memory it had, a
/// dash for one no reading gave.
pub(super) fn result_row_use(member: &Member) -> [String; 2] {
    let memory = member.memory_bytes.and_then(|bytes| bytes.to_f64());
    [
        member.cpu_ns.map(seconds_text),
        memory.map(crate::live_board::binary_bytes),
    ]
    .map(|reading| reading.unwrap_or_else(|| "–".into()))
}

/// What a row of the results holds, or the headings over them.
struct ResultCells {
    named: Div,
    /// When the process ran, none where one second was searched.
    ran: Option<Div>,
    /// The CPU time it used, the most memory it had and its PID.
    readings: [String; 3],
    /// The first and last second it was seen in, none where one second was searched.
    seen: Option<String>,
    details: gpui::AnyElement,
}

fn result_cells(cells: ResultCells) -> Div {
    let cell = |width: f32| div().w(px(width)).flex_shrink_0().text_right();
    let quiet = |width: f32| cell(width).text_color(rgb(ink::LABEL));
    let [cpu, memory, pid] = cells.readings;
    div()
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(cells.named.flex_1().min_w_0())
        .children(cells.ran.map(|ran| ran.flex_1().min_w_0()))
        .child(cell(USE_WIDTH).child(cpu))
        .child(cell(USE_WIDTH).child(memory))
        .children(cells.seen.map(|seen| quiet(SEEN_WIDTH).child(seen)))
        .child(quiet(PID_WIDTH).child(pid))
        .child(
            div()
                .w(px(DETAILS_WIDTH))
                .flex_shrink_0()
                .child(cells.details),
        )
}

/// The program a process ran and, quieter, the App it ran for.
fn result_named(program: String, app: String) -> Div {
    div()
        .flex()
        .gap(px(8.0))
        .child(div().min_w_0().truncate().child(program))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(ink::LABEL))
                .child(app),
        )
}

/// A bar from the first to the last second a process was `seen` in, over the `seconds` searched, so
/// the rows show what ran together and what ran while a graph rose.
fn result_ran(seen: &RangeInclusive<u64>, seconds: &Range<u64>) -> Div {
    assert!(seconds.contains(seen.start()));
    assert!(seconds.contains(seen.end()));
    let searched = seconds.end.strict_sub(seconds.start);
    let share = |count: u64| {
        let (Some(count), Some(searched)) = (count.to_f32(), searched.to_f32()) else {
            unreachable!("an f32 holds the seconds of an hour");
        };
        relative(count / searched)
    };
    div().h(px(RAN_HEIGHT)).relative().child(
        div()
            .absolute()
            .top_0()
            .h_full()
            .left(share(seen.start().strict_sub(seconds.start)))
            .w(share(seen.end().strict_sub(*seen.start()).strict_add(1)))
            .min_w(px(RAN_WIDTH_MIN))
            .rounded(px(2.0))
            .bg(rgb(BLUE)),
    )
}

/// What opens the card of a result, shown while the pointer is on its row.
fn result_details(member: &Member, index: usize) -> gpui::Stateful<Div> {
    let name = group_name(&member.group);
    let pid = member.identity.pid;
    let selector = format!(
        "process-details:{name}:{pid}:{}:{}",
        member.boot, member.identity.unique_id
    );
    div()
        .id(("process-details", index))
        .role(gpui::Role::Button)
        .aria_label(format!("Details of {name}, PID {pid}"))
        .debug_selector(move || selector.clone())
        .invisible()
        .group_hover(ROW_GROUP, Styled::visible)
        .px(px(6.0))
        .rounded(px(5.0))
        .text_size(px(12.0))
        .text_color(rgb(ink::VALUE))
        .hover(|style| style.bg(rgb(ink::SELECTED)))
        .child("Details")
}
