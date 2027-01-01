//! The module that lists What happened: each stretch that stood out with when it began, how long
//! it took and what it was. A press shows the stretch in every graph.
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, Pixels, ScrollWheelEvent, SharedString, Size,
    div, point, prelude::*, px, rgb, size, uniform_list,
};

use super::board_view::{board_notice, module_heading};
use super::edit_view::REMOVE_ROOM;
use crate::chart_axes::{clock_dated, other_day};
use crate::charts;
use crate::charts::facts::{line_highs, line_reads};
use crate::charts::states::StateRow;
use crate::data::Panel;
use crate::hour_cycle::HourCycle;
use crate::live_board::{MODULE_PADDING, Module, ink};
use crate::live_board_bar::day_unnamed;
use crate::live_board_ids as id;
use crate::live_board_table::{rows_fade, rows_keep_wheel, rows_scroll};
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::LiveDashboard;
use crate::live_happened::{Happening, Line, Lines, happened, length_text};

pub(crate) const HAPPENED_TITLE: &str = "What happened";

/// The charts it looks through.
const CHARTS: [&str; 9] = [
    id::CPU,
    id::DISK,
    id::FANS,
    id::GRAPHICS,
    id::MEMORY,
    id::NETWORK,
    id::NETWORK_DIRECTIONS,
    id::STATES,
    id::TEMPERATURE,
];
const MINUTE: u64 = 60;
const TOP: f32 = 34.0;
const ROW_HEIGHT: f32 = 40.0;
const ROW_LINE: f32 = 17.0;
/// The least room of a time, in which how long it lasted fits under it.
const TIME_WIDTH_MIN: f32 = 60.0;
/// The room of the day before a time.
const DAY_WIDTH: f32 = 48.0;
/// The longest range whose times read to the second.
const SECONDS_READ_MAX: u64 = 300;
/// The part of a stretch shown each side of it, and the least, so its start can be seen.
const BESIDE_PERCENT: u64 = 40;
const BESIDE_SECONDS_MIN: u64 = 10;

impl LiveDashboard {
    /// The charts What happened looks through, none where the page has no such module.
    pub(crate) fn happened_charts(&self) -> &'static [&'static str] {
        let mut modules = self.board.dashboard.modules.iter();
        let stands = self.board_shown()
            && !self.simple_shown()
            && modules.any(|(module, _)| *module == Module::Happened);
        if stands { &CHARTS } else { &[] }
    }

    /// Whether the graphs of a page that lists What happened read spans as long as the minutes it
    /// is looked for in or longer, or rest for longer than one until their next point ends. The
    /// minutes are then read apart, so what happened meanwhile is told. One App or process alone
    /// has no minutes there, nor has a range that reaches back past them.
    pub(crate) fn happened_needs_week(&self) -> bool {
        if self.happened_charts().is_empty() {
            return false;
        }
        let Some(processor) = self.board_panel(id::CPU) else {
            return false;
        };
        let reads = processor.thinning.map(|thinning| thinning.seconds);
        let kept = self.files_newest_second().map_or(0, |newest| {
            newest.saturating_sub(crate::live_week::KEPT_SECONDS)
        });
        let within = self
            .view_window()
            .is_some_and(|window| window.first >= kept);
        let slow =
            reads.is_some_and(|seconds| seconds >= MINUTE) || self.files_board_rests_max() > MINUTE;
        !processor.board.alone && within && slow
    }

    /// What stood out in the range, the newest first, none before all it looks through was read.
    pub(crate) fn happened_list(&self) -> Option<Vec<Happening>> {
        self.files_summary()?;
        if CHARTS.iter().any(|chart| self.board_awaits(chart)) {
            return None;
        }
        let window = self.view_window()?;
        if self.happened_needs_week() {
            let told = self.happened_in_week(&window.seconds());
            let last = self
                .files_newest_second()?
                .min(window.first + window.span - 1);
            let lately = told.is_some() && self.board.repeats.counted_to(last);
            // Graphs that read minutes or less serve until those are read apart, and once those
            // are of long ago, as they are after the window was closed for hours.
            let minutes = self.board_panel(id::CPU)?.thinning;
            if lately || minutes.is_some_and(|thinning| thinning.seconds > MINUTE) {
                return told;
            }
        }
        let end = self
            .files_newest_second()?
            .min(window.first + window.span - 1)
            + 1;
        if end <= window.first {
            return Some(Vec::new());
        }

        Some(happened(&self.happened_lines()?, &(window.first..end)))
    }

    /// The lines of the page's graphs that things stand out in, none before each was read.
    fn happened_lines(&self) -> Option<Lines> {
        let [
            processor,
            disk,
            fans,
            graphics,
            memory,
            network,
            ways,
            states,
            heat,
        ] = CHARTS.map(|id| self.board_panel(id));
        let processor = processor?;
        let alone = processor.board.alone;
        let (processor_apps, processor) = stack_lines(processor);
        let (disk_apps, disk) = stack_lines(disk?);
        let memory = memory?;
        let memory_all = memory.board.installed.filter(|_| !alone);
        let (memory_apps, memory) = stack_lines(memory);
        let (network_apps, network) = stack_lines(network?);
        // They are the whole Mac's, which says nothing of one App.
        let ways = ways.filter(|_| !alone);
        let way = |index| ways.map_or_else(Line::default, |ways| line(ways, index));
        let states = states?;
        let heat = heat?;
        Some(Lines {
            processor_apps,
            // The rest of one App is no rest of the Mac.
            processor: if alone { Line::default() } else { processor },
            graphics: line(graphics?, 0),
            disk_apps,
            disk,
            network_apps,
            network,
            received: way(0),
            sent: way(1),
            memory_apps,
            memory_of: alone.then(|| memory.name.clone()),
            memory,
            memory_all,
            fans: line(fans?, 0),
            // The processor's line draws last, over the graphics'.
            heat: line(heat, heat.lines.len().saturating_sub(1)),
            memory_pressure: state_line(states, StateRow::MemoryPressure),
            heat_pressure: state_line(states, StateRow::HeatPressure),
        })
    }

    /// The module of what stood out in the range.
    pub(super) fn happened(&self, module: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.edit().is_some();
        let list = self.happened_list();
        let going = self.lasting_rows((module, TOP), cx);
        let notice = match &list {
            None => self.board_waits_long().then_some("Loading"),
            Some(list) if !list.is_empty() => None,
            Some(_) if going.is_some() => Some("Nothing else stood out in this range"),
            Some(_) => Some("Nothing stood out in this range"),
        };
        let (taken, going) = going.unzip();
        let top = TOP + taken.unwrap_or(0.0);
        let notice = notice.map(|text| {
            let room = module.height - px(top + MODULE_PADDING);
            board_notice(
                text,
                Bounds::new(point(px(0.0), px(top)), size(module.width, room)),
            )
        });
        let list = Rc::new(list.unwrap_or_default());
        let rows = uniform_list(
            "board-happened-rows",
            list.len(),
            cx.processor(move |page, range: Range<usize>, _, cx| {
                page.happened_rows(&list, range, cx)
            }),
        )
        .track_scroll(&self.board.happened)
        .size_full();

        div()
            .size_full()
            .child(
                module_heading(HAPPENED_TITLE)
                    .when(editing, |heading| heading.right(px(REMOVE_ROOM))),
            )
            .children(going)
            .child(
                div()
                    .absolute()
                    .top(px(top))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .on_scroll_wheel(cx.listener(
                        |page: &mut Self, event: &ScrollWheelEvent, window, cx| {
                            rows_keep_wheel(&page.board.happened, event, window, cx);
                        },
                    ))
                    .child(rows),
            )
            .child(rows_fade(rows_scroll(&self.board.happened)))
            .children(notice)
            .into_any_element()
    }

    fn happened_rows(
        &self,
        list: &[Happening],
        range: Range<usize>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(window) = self.view_window() else {
            return Vec::new();
        };
        let newest = window.first + window.span - 1;
        let dated = other_day(window.first, newest).is_some();
        let day = day_unnamed(window.first, newest);
        let to_second = window.span <= SECONDS_READ_MAX;
        let time_width = time_width(dated, to_second);
        let editing = self.edit().is_some();
        let shown = list.get(range.clone()).unwrap_or(&[]);
        let rows = range.zip(shown).map(|(index, happening)| {
            let seconds = happening.seconds.clone();
            let time = clock_dated(seconds.start, day, to_second);
            happened_row(index, happening, (time, time_width))
                .tab_stop(!editing)
                .on_click(cx.listener(move |page, _, _, cx| page.happened_show(&seconds, cx)))
                .into_any_element()
        });
        rows.collect()
    }

    /// Shows `seconds` in every graph, with what came just before and after them.
    pub(crate) fn happened_show(&mut self, seconds: &Range<u64>, cx: &mut Context<Self>) {
        let length = seconds.end - seconds.start;
        let beside = (length * BESIDE_PERCENT / 100).max(BESIDE_SECONDS_MIN);
        let first = seconds.start.saturating_sub(beside);
        self.show_seconds(first, seconds.end + beside - first, cx);
    }

    /// What the module lists, for a command that reads it, none on a page without it.
    #[cfg(feature = "automation")]
    pub(super) fn happened_report(&self) -> serde_json::Value {
        if self.happened_charts().is_empty() {
            return serde_json::Value::Null;
        }
        let list = self.happened_list().map(|list| {
            let list = list.into_iter().map(|happening| {
                let seconds = &happening.seconds;
                serde_json::json!({
                    "first": seconds.start,
                    "began": crate::chart_axes::clock(seconds.start, true),
                    "lasted": length_text(seconds.end - seconds.start),
                    "title": happening.title,
                    "detail": happening.detail(),
                })
            });
            list.collect::<Vec<_>>()
        });
        serde_json::json!(list)
    }
}

/// The lines of the Apps `panel` draws apart, and the one it ends at. Where it draws one App or
/// process alone, that is both.
fn stack_lines(panel: &Panel) -> (Vec<Line>, Line) {
    if panel.board.alone {
        let alone = line(panel, 0);
        return (vec![alone.clone()], alone);
    }
    let count = panel.lines.len();
    // Under the Mac's own line stand what no App used, the other Apps, and then the Apps.
    let apps = (0..count.saturating_sub(3)).map(|index| line(panel, index));
    (apps.collect(), line(panel, count.saturating_sub(1)))
}

fn line(panel: &Panel, index: usize) -> Line {
    Line {
        name: panel
            .lines
            .get(index)
            .map_or_else(String::new, |line| line.name.clone()),
        reads: line_reads(panel, index),
        highs: line_highs(panel, index),
    }
}

/// The line of the row `row` of `panel`, without a reading where it has no such row.
fn state_line(panel: &Panel, row: StateRow) -> Line {
    let mut rows = panel.board.form.states().iter();
    let index = rows.position(|shown| *shown == row);
    index.map_or_else(Line::default, |index| line(panel, index))
}

/// The room of the widest time of the list, with its day where `dated`.
fn time_width(dated: bool, to_second: bool) -> f32 {
    let time = match (HourCycle::current(), to_second) {
        (HourCycle::TwentyFour, false) => 48.0,
        (HourCycle::TwentyFour, true) => 60.0,
        (HourCycle::Twelve, false) => 62.0,
        (HourCycle::Twelve, true) => 82.0,
    };
    let day = if dated { DAY_WIDTH } else { 0.0 };
    TIME_WIDTH_MIN.max(day + time)
}

/// When it began and for how long, in `time_width`, beside what it was.
fn happened_row(
    index: usize,
    happening: &Happening,
    (time, time_width): (String, f32),
) -> gpui::Stateful<Div> {
    let lasted = length_text(happening.seconds.end - happening.seconds.start);
    let label = format!(
        "{}, {time}, {lasted}, {}",
        happening.title,
        happening.detail()
    );
    let line = |color: u32| {
        div()
            .h(px(ROW_LINE))
            .line_height(px(ROW_LINE))
            .text_color(rgb(color))
    };
    let time = line(ink::LABEL).truncate().child(time);
    let lasted = line(ink::LABEL).truncate().child(lasted);
    let title = line(ink::TEXT).truncate().child(happening.title.clone());
    // What has no room goes to a line no one sees, since a number cut short reads as another.
    let details = happening.details.iter().enumerate();
    let details = details.map(|(place, said)| {
        let parted = if place == 0 { "" } else { ", " };
        let selector = format!("board-happening:{index}:{place}");
        div()
            .debug_selector(move || selector)
            .max_w_full()
            .truncate()
            .child(format!("{parted}{said}"))
    });
    let details = line(ink::LABEL)
        .flex()
        .flex_wrap()
        .overflow_hidden()
        .children(details);

    div()
        .id(("board-happening", index))
        .debug_selector(move || format!("board-happening:{index}"))
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(label))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(MODULE_PADDING))
        .flex()
        .items_center()
        .focusable()
        .focus_visible(charts::focus_ring)
        .lit(Ground::Module)
        .child(
            div()
                .flex_shrink_0()
                .w(px(time_width))
                .child(time)
                .child(lasted),
        )
        .child(div().flex_1().min_w_0().child(title).child(details))
}
