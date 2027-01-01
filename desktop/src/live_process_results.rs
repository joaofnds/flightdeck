//! The processes a search found, the busiest first, each with what it used and when it ran.
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui::{
    Context, Div, IntoElement, Styled, Window, canvas, div, point, prelude::*, px, relative, rgb,
};
use recording_files::apps::KeyKind;
use recording_files::read::incident::search::{Matches, Member};

use super::{
    Inspection, Listed, LiveDashboard, SEARCHING, UNKNOWN_APP, group_name, note, seconds_text,
};
use crate::chart_axes::{
    LABEL_LINE, TIME_LABEL_TOP, TimeWindow, clock_dated, other_day, paint_time_labels,
    stretch_text, tick_labels, time_ticks,
};
use crate::charts::paint_time_grid;
use crate::hour_cycle::HourCycle;
use crate::live_board::ink;
use crate::live_board_bar::day_unnamed;
use crate::live_board_table::rows_fade;
use crate::live_controls::{Ground, Lit, NameCut, surface, whole_parts};
use crate::live_let_go::{PROCESSES_LET_GO, processes_kept_since};
use crate::live_projection::app_name;
use crate::live_projection::files_projection::AppColors;
use crate::live_purpose::view::Explained;
use crate::live_started::Subject;
use num_traits::ToPrimitive;

/// A process that ran in less than one part in this many of a range is a sliver of its graphs.
const SLIVER_SHARE: u64 = 8;
/// The fewest seconds shown around a process.
const AROUND_SECONDS_MIN: u64 = 60;
/// How near the end of a search a process may have been read last and still run.
const RAN_ON_SECONDS: u64 = 3;
const ROW_HEIGHT: f32 = 26.0;
const ROW_PADDING: f32 = 12.0;
const NAME_HEIGHT: f32 = 18.0;
const PID_WIDTH: f32 = 52.0;
const USE_WIDTH: f32 = 88.0;
const RAN_HEIGHT: f32 = 6.0;
const RAN_WIDTH_MIN: f32 = 2.0;
/// The name the parts of a row share, so Details shows while the pointer is anywhere on it.
const ROW_GROUP: &str = "process-row";

impl Inspection {
    /// The results `listed`, whose bars have the colors the graphs draw their Apps in.
    pub(super) fn results(
        &self,
        listed: &Listed,
        colors: Option<&AppColors>,
        cx: &mut Context<LiveDashboard>,
    ) -> Div {
        let matches = &listed.matches;
        let members = matches.members.iter().enumerate();
        let rows = members.map(|(index, member)| {
            let color = result_color(member, colors);
            let color = color.map_or(ink::OTHER_APPS, crate::charts::color);
            self.result_row(matches, (index, member, color), cx)
        });
        let list = div()
            .id("process-results")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&listed.scroll)
            .children(rows);
        surface()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .relative()
            .child(
                note(self.results_caption(listed))
                    .flex_shrink_0()
                    .px(px(ROW_PADDING))
                    .pt(px(8.0)),
            )
            .children((!matches.members.is_empty()).then(|| self.result_headings()))
            .child(list)
            .child(rows_fade(listed.scroll.clone()))
    }

    fn result_headings(&self) -> Div {
        result_cells(ResultCells {
            named: div().child("Name"),
            ran: self
                .results_compare()
                .then(|| div().h_full().child(result_times(self.searched()))),
            readings: if self.results_compare() {
                ["CPU time", "Most memory", "PID"].map(str::to_owned)
            } else {
                ["CPU time", "Memory", "PID"].map(str::to_owned)
            },
            seen: self.results_seen().then(|| "Seen".into()),
            seen_width: result_seen_width(self.searched()),
        })
        .flex_shrink_0()
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
    }

    /// The line over the results `listed`, which says so once the search for others goes on for
    /// long.
    pub(super) fn results_caption(&self, listed: &Listed) -> String {
        if self.long && !self.found() {
            return SEARCHING.into();
        }
        let caption = results_caption(&listed.matches, &listed.text);
        let Some(first) = listed.kept_from else {
            return caption;
        };
        if first >= self.seconds.end {
            return PROCESSES_LET_GO.into();
        }
        let sentence = if caption.ends_with('.') { " " } else { ". " };
        format!("{caption}{sentence}{}.", processes_kept_since(first))
    }

    /// Whether the results ran at different times, which those of one held second cannot have.
    fn results_compare(&self) -> bool {
        self.window.is_none()
    }

    /// Whether each row says when its process was seen, which gives way to the card beside them.
    fn results_seen(&self) -> bool {
        self.results_compare() && self.selected.is_none()
    }

    pub(super) fn searched(&self) -> TimeWindow {
        TimeWindow {
            first: self.seconds.start,
            span: self.seconds.end.strict_sub(self.seconds.start),
        }
    }

    /// The row of `member`, which leads to the graphs that follow it, and to its card by Details.
    fn result_row(
        &self,
        matches: &Rc<Matches>,
        (index, member, color): (usize, &Member, u32),
        cx: &mut Context<LiveDashboard>,
    ) -> gpui::Stateful<Div> {
        let name = group_name(&member.group);
        let pid = member.identity.pid;
        let selector = format!(
            "process-member:{name}:{pid}:{}:{}",
            member.boot, member.identity.unique_id
        );
        let [app, seen] = result_row_context(member, self.searched());
        let [cpu, memory] = result_row_use(member);
        let label = format!("{name}, PID {pid}, CPU time {cpu}, most memory {memory}, seen {seen}");
        let details = Self::choice(
            matches,
            cx,
            move |page, window, cx| page.process_open(index, window, cx),
            result_details(member, index),
        );
        let row = result_cells(ResultCells {
            named: result_named(name, app).relative().child(details),
            ran: self
                .results_compare()
                .then(|| result_ran(&member.seen, self.searched(), color)),
            readings: [cpu, memory, pid.to_string()],
            seen: self.results_seen().then_some(seen),
            seen_width: result_seen_width(self.searched()),
        });
        let program = (KeyKind::Executable, member.group.executable.clone());
        let subject = Subject::Process {
            pid,
            executable: member.group.executable.clone(),
        };
        let row = row
            .id(("process", index))
            .group(ROW_GROUP)
            .role(gpui::Role::Button)
            .aria_label(label)
            .debug_selector(move || selector.clone())
            .focusable()
            .tab_stop(true)
            .focus_visible(crate::charts::focus_ring)
            .rounded(px(5.0))
            .text_color(rgb(ink::TEXT))
            .explained_as((&program, Some(subject)), cx.weak_entity())
            .map(|row| {
                if self.selected.as_ref() == Some(member) {
                    row.bg(rgb(ink::SELECTED))
                } else {
                    row.lit(Ground::Module)
                }
            });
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

/// The line over the results of a search for `text` that ended, which counts them and says what the
/// search left out.
fn results_caption(matches: &Matches, text: &str) -> String {
    let mut caption = match matches.members.len() {
        0 => "No process matches".into(),
        1 => "1 process".into(),
        count if matches.truncated && text.trim().is_empty() => {
            format!("The busiest {count}. Type a name or a PID to find others.")
        }
        count if matches.truncated => {
            format!(
                "The busiest {count} that match. Type more of the name or a PID to find others."
            )
        }
        count => {
            // One that turned into another program has a result for each.
            let ran = matches.members.iter();
            let ran = ran.map(|member| (member.boot, member.identity.unique_id));
            match ran.collect::<BTreeSet<_>>().len() {
                processes if processes == count => format!("{count} processes, the busiest first"),
                1 => format!("1 process that ran {count} programs, the busiest first"),
                processes => {
                    format!("{processes} processes that ran {count} programs, the busiest first")
                }
            }
        }
    };
    if matches.unidentified {
        let sentence = if caption.ends_with('.') { " " } else { ". " };
        caption.push_str(sentence);
        caption.push_str("Processes whose ID macOS withholds are not listed.");
    }

    caption
}

/// The App that owns a result's process, nothing where the program is an App of its own or has its
/// App's name, and when the search found it.
pub(super) fn result_row_context(member: &Member, searched: TimeWindow) -> [String; 2] {
    let app = match member.group.kind {
        KeyKind::Executable => String::new(),
        KeyKind::Ungrouped => UNKNOWN_APP.into(),
        kind => app_name(kind, &member.group.app),
    };
    // Most Apps run a program of their own name, which the row then gives already.
    let app = if app.eq_ignore_ascii_case(&group_name(&member.group)) {
        String::new()
    } else {
        app
    };
    [app, result_row_seen(&member.seen, searched)]
}

/// The first and last second of `seen`. Where the stretch `searched` crosses midnight they name
/// each day but today, whose room the seconds give up.
fn result_row_seen(seen: &RangeInclusive<u64>, searched: TimeWindow) -> String {
    let day = day_unnamed(searched.first, searched.first + searched.span - 1);
    let days = result_seen_days(searched);
    let (first, last) = (*seen.start(), *seen.end());
    let step = if days { 60 } else { 1 };
    // Both floor to the minute the row gives.
    if first / step == last / step {
        return clock_dated(first, day, !days);
    }
    stretch_text(first, Some(last), day, !days)
}

/// Whether the stretch `searched` crosses midnight, so the rows name days.
fn result_seen_days(searched: TimeWindow) -> bool {
    other_day(searched.first, searched.first + searched.span - 1).is_some()
}

/// The room of two times to the second, or of two to the minute each with its day.
fn result_seen_width(searched: TimeWindow) -> f32 {
    match (HourCycle::current(), result_seen_days(searched)) {
        (HourCycle::TwentyFour, false) => 150.0,
        (HourCycle::TwentyFour, true) => 190.0,
        (HourCycle::Twelve, false) => 170.0,
        (HourCycle::Twelve, true) => 226.0,
    }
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
    seen_width: f32,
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
        // Most names are short, while a range of an hour leaves a short process a sliver of a bar.
        .children(cells.ran.map(|ran| ran.flex_1().flex_grow(2.0).min_w_0()))
        .child(cell(USE_WIDTH).child(cpu))
        .child(cell(USE_WIDTH).child(memory))
        .children(cells.seen.map(|seen| quiet(cells.seen_width).child(seen)))
        .child(quiet(PID_WIDTH).child(pid))
}

/// The program a process ran and, quieter, the App it ran for where the row has room for all of it.
fn result_named(program: String, app: String) -> Div {
    whole_parts(NAME_HEIGHT)
        .gap_x(px(8.0))
        .child(div().max_w_full().name_cut().child(program))
        .children((!app.is_empty()).then(|| {
            div()
                .debug_selector(|| "process-app".into())
                .flex_shrink_0()
                .text_color(rgb(ink::LABEL))
                .child(app)
        }))
}

/// The times over the results' bars, at which a line runs down past every row.
fn result_times(searched: TimeWindow) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let ticks = time_ticks(searched, f32::from(bounds.size.width));
            let middle = (bounds.size.height - px(LABEL_LINE)) / 2.0;
            let origin = point(bounds.left(), bounds.top() + middle - px(TIME_LABEL_TOP));
            paint_time_labels(tick_labels(&ticks), origin, bounds.size.width, window, cx);
        },
    )
    .size_full()
}

fn result_lines(searched: TimeWindow) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ticks = time_ticks(searched, f32::from(bounds.size.width));
            paint_time_grid(bounds, &ticks, ink::HAIRLINE, window);
        },
    )
    .absolute()
    .size_full()
}

/// The seconds the graphs show of a process `seen` in so few of those `searched` that it would
/// draw as a sliver, with as many before and after it. None where the range shows it well, and
/// where it may run on past the end of what was searched.
pub(super) fn seconds_around(
    searched: TimeWindow,
    seen: &RangeInclusive<u64>,
) -> Option<TimeWindow> {
    assert!(searched.contains(*seen.start()));
    assert!(searched.contains(*seen.end()));
    let ran = seen.end().strict_sub(*seen.start()).strict_add(1);
    let runs_on = seen.end().strict_add(RAN_ON_SECONDS) >= searched.first + searched.span;
    if runs_on || ran * SLIVER_SHARE >= searched.span {
        return None;
    }
    let span = (3 * ran).max(AROUND_SECONDS_MIN);
    let middle = seen.start() + ran / 2; // floors
    Some(TimeWindow {
        first: middle.saturating_sub(span / 2).max(searched.first),
        span,
    })
}

/// The color the App of `member` has in every graph, also while they draw another alone, none where
/// no graph or list gave it one.
pub(super) fn result_color(member: &Member, colors: Option<&AppColors>) -> Option<&'static str> {
    colors?.board_color_own(&(member.group.kind, member.group.app.clone()))
}

/// A bar from the first to the last second a process was `seen` in, over the seconds `searched`, so
/// the rows show what ran together and what ran while a graph rose.
fn result_ran(seen: &RangeInclusive<u64>, searched: TimeWindow, color: u32) -> Div {
    assert!(searched.contains(*seen.start()));
    assert!(searched.contains(*seen.end()));
    let share = |count: u64| {
        let (Some(count), Some(span)) = (count.to_f32(), searched.span.to_f32()) else {
            unreachable!("an f32 holds the seconds of an hour");
        };
        relative(count / span)
    };
    let bar = div()
        .absolute()
        .top(px((ROW_HEIGHT - RAN_HEIGHT) / 2.0))
        .h(px(RAN_HEIGHT))
        .left(share(seen.start().strict_sub(searched.first)))
        .w(share(seen.end().strict_sub(*seen.start()).strict_add(1)))
        .min_w(px(RAN_WIDTH_MIN))
        .rounded(px(2.0))
        .bg(rgb(color));
    div()
        .h_full()
        .relative()
        .child(result_lines(searched))
        .child(bar)
}

/// What opens the card of a result, shown while the pointer is on its row or Tab led to it. It
/// stands over the end of the name's column, since room of its own would cut names or leave the
/// list an empty edge. GPUI passes the keyboard and a screen reader over what is invisible, so it
/// is there and lets everything through until then.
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
        .focusable()
        .tab_stop(true)
        .opacity(0.0)
        .group_hover(ROW_GROUP, |details| details.opacity(1.0))
        .focus_visible(|details| crate::charts::focus_ring(details.opacity(1.0)))
        .absolute()
        .right_0()
        .px(px(6.0))
        .bg(rgb(ink::RAISED))
        .rounded(px(5.0))
        .text_size(px(12.0))
        .text_color(rgb(ink::VALUE))
        .lit(Ground::Raised)
        .child("Details")
}

#[cfg(test)]
mod tests {
    use recording_files::read::incident::search::{Group, MEMBERS_MAX};
    use recording_files::second::ProcessIdentity;

    use super::*;
    use crate::chart_axes::day_start;

    const SEARCHED: TimeWindow = TimeWindow { first: 0, span: 2 };

    #[test]
    fn a_result_names_its_day_only_where_the_search_crosses_midnight() {
        // Goal: of the two days a search reaches into, a row says which one its process ran on, the
        // last of them too where that is not today.
        // Method: search a quarter of an hour of one day, then an hour that crosses midnight, both
        // long past, and read when a process of each was seen.
        let midnight = day_start(1_798_000_000);
        let around = |before, span| TimeWindow {
            first: midnight - before,
            span,
        };
        let day = other_day(midnight - 1, midnight).unwrap();
        let time = |second, seconds| clock_dated(second, second, seconds);
        let (ran, end) = (midnight - 1_500, midnight - 600);

        assert_eq!(
            result_row_seen(&(ran..=end), around(1_800, 1_500)),
            format!("{} – {}", time(ran, true), time(end, true))
        );
        assert_eq!(
            result_row_seen(&(ran..=end), around(1_800, 3_600)),
            format!("{day} {} – {}", time(ran, false), time(end, false))
        );
        assert_eq!(
            result_row_seen(&(ran..=ran + 1), around(1_800, 3_600)),
            format!("{day} {}", time(ran, false))
        );
        let next_day = other_day(midnight, ran).unwrap();
        assert_eq!(
            result_row_seen(&(midnight..=midnight + 1), around(1_800, 3_600)),
            format!("{next_day} {}", time(midnight, false))
        );
    }

    #[test]
    fn a_list_cut_short_says_how_to_reach_the_rest_of_what_was_typed() {
        // Goal: the line over the list never asks for a name the reader already typed.
        // Method: caption a list the search cut short, before and after typing a name.
        let members = vec![member("node", 10); MEMBERS_MAX];
        let matches = matches(members, true);

        let captions = [" ", "node"].map(|text| results_caption(&matches, text));

        assert_eq!(
            captions,
            [
                "The busiest 128. Type a name or a PID to find others.",
                "The busiest 128 that match. Type more of the name or a PID to find others.",
            ]
        );
    }

    #[gpui::test]
    fn an_app_that_does_not_fit_beside_its_program_drops_out_whole(cx: &mut gpui::TestAppContext) {
        // Goal: no row shows the first letter of an App's name.
        // Method: draw a program and its App in a wide column and in one too narrow for both, and
        // look for the App in the height the column shows.
        let cx = cx.add_empty_window();
        let mut shows = |width: f32| {
            let room = gpui::size(px(width), px(NAME_HEIGHT));
            cx.draw(point(px(0.0), px(0.0)), room, |_, _| {
                result_named("Brave Browser Helper".into(), "Brave Browser".into()).size_full()
            });
            cx.debug_bounds("process-app").unwrap().top() < px(NAME_HEIGHT)
        };

        assert_eq!([600.0, 160.0].map(&mut shows), [true, false]);
    }

    #[test]
    fn a_program_with_its_apps_name_never_says_that_name_twice() {
        // Goal: a row names the App only where that says more than the program does.
        // Method: ask what stands beside two programs of one App, one named as the App but for a
        // capital.
        let beside = ["trunk", "Trunk Helper"].map(|executable| {
            let mut member = member(executable, 10);
            member.group.kind = KeyKind::Bundle;
            member.group.app = "/Applications/Trunk.app".into();
            let [app, _] = result_row_context(&member, SEARCHED);
            app
        });

        assert_eq!(beside, ["", "Trunk"]);
    }

    #[test]
    fn a_process_that_ran_several_programs_counts_once() {
        // Goal: a shell that turned into the program it was to run reads as one process.
        // Method: caption three programs of one process, then two programs of one beside another
        // process, then two processes of one program.
        let turned = [member("env", 10), member("bash", 10), member("node", 10)];
        let beside = [member("env", 10), member("node", 10), member("node", 11)];
        let caption = |members: &[Member]| results_caption(&matches(members.to_vec(), false), "");

        assert_eq!(
            caption(&turned),
            "1 process that ran 3 programs, the busiest first"
        );
        assert_eq!(
            caption(&beside),
            "2 processes that ran 3 programs, the busiest first"
        );
        assert_eq!(caption(&beside[1..]), "2 processes, the busiest first");
    }

    fn member(executable: &str, id: u8) -> Member {
        Member {
            group: Group {
                kind: KeyKind::Executable,
                app: executable.into(),
                executable: executable.into(),
            },
            boot: 1,
            identity: ProcessIdentity {
                pid: id.into(),
                unique_id: id.into(),
                pid_version: 0,
                start_awake_ns: 0,
            },
            seen: 0..=1,
            cpu_ns: None,
            memory_bytes: None,
        }
    }

    fn matches(members: Vec<Member>, truncated: bool) -> Matches {
        Matches {
            members,
            truncated,
            unidentified: false,
            first_stamp: Some(0),
        }
    }

    #[test]
    fn a_process_that_ran_briefly_is_shown_with_what_stood_around_it() {
        // Goal: following a short process shows its shape, and one that runs on keeps the range.
        // Method: over fifteen minutes from second 1,000, follow a process of 30 seconds, one of
        // three at the start of the range, one that ran a quarter of it, and one seen to its end.
        let searched = TimeWindow {
            first: 1_000,
            span: 900,
        };
        let around = |seen| seconds_around(searched, &seen).map(|shown| (shown.first, shown.span));

        assert_eq!(around(1_400..=1_429), Some((1_370, 90)));
        assert_eq!(around(1_000..=1_002), Some((1_000, 60)));
        assert_eq!(around(1_400..=1_624), None);
        assert_eq!(around(1_880..=1_899), None);
    }
}
