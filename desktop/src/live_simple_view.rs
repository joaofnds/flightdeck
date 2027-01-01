//! The Simple page as it draws: the list of the Mac's parts, and the sentence over the chart.
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, Font, FontWeight, IntoElement, Pixels, Size, TextRun, Window, div,
    font, point, prelude::*, px, rgb, size,
};
use num_traits::ToPrimitive;
use recording_files::lines::Line;

use super::{chart_line_value, chart_marks};
use crate::chart_axes::interval_dated;
use crate::charts;
use crate::charts::facts::LineFacts;
use crate::charts::rest::rest_of;
use crate::data::Panel;
use crate::live_board::{Grid, Module, Placed, digits_even, frame, ink, modules};
use crate::live_board_bar::{HEIGHT as BAR_HEIGHT, clock_on_day, day_unnamed, today_or};
use crate::live_board_ids as id;
use crate::live_chart_view::board_view::keyed;
use crate::live_chart_view::lasting_view::dot;
use crate::live_controls::{STEPPED, whole_parts};
use crate::live_dashboard::{AppsUsed, LiveDashboard, PAGE_FONT, STRIP_HEIGHT};
use crate::live_plot::{Look, Shown};
use crate::live_projection::AppKeyed;
use crate::live_purpose::purpose;
use crate::live_simple::{
    self, Fans, Heard, Part, Readings, SIMPLE_ROUTE, Spoken, When, format_of,
};
use crate::live_split_recorded::SplitRecorded;

#[path = "live_simple_flow_view.rs"]
pub(crate) mod flow_view;

/// The tallest a part stands in the list, past which its small chart gains nothing.
const PART_HEIGHT_MAX: f32 = 168.0;
const PART_GAP: f32 = 4.0;
const PART_PADDING: f32 = 10.0;
/// The room over a part's small chart, for its name and reading.
const PART_HEADING: f32 = 32.0;
/// The least height a small chart is worth drawing at.
const MINI_HEIGHT_MIN: f32 = 14.0;
const ANSWER_PADDING: f32 = 12.0;
const ANSWER_SIZE: f32 = 13.0;
/// The sizes of a headline, each for one too long for its line at the size before. One too long at
/// the last takes two lines.
const HEADLINE_SIZES: [f32; 3] = [22.0, 18.0, 15.0];
const HEADLINE_HEIGHT: f32 = 28.0;
/// The room over a headline of one line. Two lines take of it what they need, so the lines under
/// them stand where they always do.
const HEADLINE_TOP: f32 = 9.0;
const HEADLINE_HEIGHT_TWO: f32 = 34.0;
const _: () = assert!(HEADLINE_HEIGHT_TWO < HEADLINE_TOP + HEADLINE_HEIGHT);
const HEADLINE_WEIGHT: FontWeight = FontWeight::SEMIBOLD;

/// How wide the plot of a part of the Mac is in a list as wide as `list`.
pub(super) fn mini_width(list: Size<Pixels>) -> Pixels {
    (list.width - px(2.0 * PART_PADDING)).max(px(1.0))
}

impl LiveDashboard {
    pub(crate) fn simple_shown(&self) -> bool {
        self.request.route == SIMPLE_ROUTE && self.board_shown()
    }

    /// The modules of the page shown, where the board places them.
    pub(super) fn board_modules(&self) -> Vec<Placed> {
        let viewport = self.viewport_size;
        if self.edit().is_some() {
            return self.board.dashboard.modules.clone();
        }
        if !self.simple_shown() {
            return modules(&self.board.dashboard.modules, viewport.width);
        }
        live_simple::modules(self.board_room(), self.board.part)
    }

    /// The room the window leaves for modules under its bars.
    fn board_room(&self) -> gpui::Size<Pixels> {
        let strip = if self.board_follows_range() {
            STRIP_HEIGHT
        } else {
            0.0
        };
        let bars = BAR_HEIGHT + strip;
        size(
            self.viewport_size.width,
            self.viewport_size.height - px(bars),
        )
    }

    /// The grid the page draws `modules` on, which fills the window with them. While the user
    /// arranges them it is the one they are arranged on, since a row must keep its height as
    /// modules come and go.
    pub(super) fn board_grid(&self, modules: &[Placed]) -> Grid {
        if self.edit().is_some() {
            return Grid::of(self.board_width());
        }
        let filling = match modules {
            // The page may be taller for one part than for another, and its list stands still.
            [list @ (Module::Parts, _), ..] => std::slice::from_ref(list),
            _ => modules,
        };
        Grid::filling(self.board_room(), filling)
    }

    /// Shows `part` in the Simple page's chart.
    pub(crate) fn simple_pick(&mut self, part: Part, cx: &mut Context<Self>) {
        self.board.part = part;
        self.board.part_picked = true;
        cx.notify();
    }

    /// The charts whose readings the page gives apart from drawing them: the fans the Simple page
    /// speaks of beside the temperature and each way of the network, or what Where it went splits
    /// and What happened looks through. The Simple page reads them whichever part is picked, so its
    /// words about a part are whole in the frame that picks it.
    pub(crate) fn board_charts_behind(&self) -> BTreeSet<String> {
        let mut behind = BTreeSet::new();
        if self.simple_shown() {
            behind.extend([id::FANS, id::NETWORK_DIRECTIONS]);
        } else {
            behind.extend(self.flow_part().map(Part::chart));
            behind.extend(self.happened_charts());
        }
        behind.into_iter().map(str::to_owned).collect()
    }

    /// The charts that stand on the dashboard, with those its other modules read and those the user
    /// may add while they edit it.
    pub(crate) fn board_placed(&self) -> BTreeSet<String> {
        let mut placed = self.board.dashboard.placed();
        if self.simple_shown() {
            placed.extend(self.flow_part().map(|part| part.chart().to_owned()));
        } else {
            placed.extend(self.board_charts_behind());
        }
        placed.extend(self.edit_charts());
        placed
    }

    /// The list of the Mac's parts, one of which the chart shows. It is one stop for the keyboard,
    /// whose up and down keys pick.
    pub(super) fn simple_parts(&self, module: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let count = Part::ALL.len().to_f32().unwrap_or(f32::MAX);
        let height = (f32::from(module.height) / count).floor();
        let cell = size(module.width, px(height.min(PART_HEIGHT_MAX) - PART_GAP));
        let parts = Part::ALL.map(|part| self.simple_part(part, cell, cx));

        div()
            .id("simple-parts")
            .role(gpui::Role::TabList)
            .aria_label("Parts of this Mac")
            .size_full()
            .rounded(px(8.0))
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .key_context(STEPPED)
            .on_key_down(cx.listener(|page, event: &gpui::KeyDownEvent, window, cx| {
                let down = match event.keystroke.key.as_str() {
                    "down" => true,
                    "up" => false,
                    _ => return,
                };
                page.simple_pick(page.board.part.step(down), cx);
                window.prevent_default();
                cx.stop_propagation();
            }))
            .children(parts)
            .into_any_element()
    }

    fn simple_part(&self, part: Part, cell: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let picked = part == self.board.part;
        let name = part.name();
        let panel = self.board_panel(part.chart());
        let plot = size(
            mini_width(cell),
            cell.height - px(PART_HEADING + PART_PADDING),
        );
        let chart = panel
            .filter(|_| plot.height >= px(MINI_HEIGHT_MIN))
            .map(|panel| {
                let corner = point(px(PART_PADDING), px(PART_HEADING));
                self.mini_chart(panel, gpui::Bounds::new(corner, plot), cx)
            });
        // The chart is laid out by now, whose axis says whether programs asked for more than fits.
        let reading = self.simple_part_text(part);
        let label = format!("{name}, {reading}");
        let shown = reading.clone();
        let outgrowing = self.lasting_outgrowing().filter(|_| part == Part::Memory);
        let label = match outgrowing {
            Some(outgrowing) => format!("{label}, {}", outgrowing.lasting.title()),
            None => label,
        };

        div()
            .id(name)
            .debug_selector(move || format!("simple-part:{name}:{reading}"))
            .role(gpui::Role::Tab)
            .aria_label(label)
            .aria_selected(picked)
            .relative()
            .w_full()
            .h(cell.height)
            .mb(px(PART_GAP))
            .rounded(px(8.0))
            .overflow_hidden()
            .map(|tab| {
                // The plot lies under the window's own drawing, which must let it through.
                if picked {
                    tab.bg(ink::over_window(ink::RAISED))
                } else {
                    tab.hover(|style| style.bg(ink::over_window(ink::MODULE)))
                        .active(|style| style.bg(ink::over_window(ink::RAISED)))
                }
            })
            .on_click(cx.listener(move |page, _, _, cx| page.simple_pick(part, cx)))
            .child(simple_part_heading(
                (name, outgrowing.is_some()),
                shown,
                picked,
            ))
            .children(chart)
            .into_any_element()
    }

    /// The part's reading, blank before the files gave any, since a dash says that none was read.
    pub(crate) fn simple_part_text(&self, part: Part) -> String {
        self.board_panel(part.chart())
            .map_or_else(String::new, |panel| self.simple_part_reading(part, panel))
    }

    fn simple_part_reading(&self, part: Part, panel: &Panel) -> String {
        let unread = self.files_summary().is_none() || self.board_awaits(part.chart());
        if unread || self.board_goes_on() {
            return String::new();
        }
        let format = format_of(part);
        let index = self.chart_inspection_index(panel);
        if let Some(installed) = self.board_passed(panel) {
            let asked = Self::board_asked(panel, |line| self.board_value(panel, line, index));
            return asked.map_or_else(
                || "–".into(),
                |asked| {
                    let format = self.board_format(&panel.id);
                    format.whole(Some(asked), Some(installed))
                },
            );
        }
        let last = panel.lines.len().checked_sub(1);
        let value = last.and_then(|last| self.board_value(panel, last, index));
        value.map_or_else(|| "–".into(), |value| format.reading(Some(value)))
    }

    /// The lines of `panel` alone, too small to read a value from, in `bounds`. It lies under what
    /// the window draws, so whatever stands behind it there has to let it through, as
    /// `ink::over_window` does.
    pub(super) fn mini_chart(
        &self,
        panel: &std::rc::Rc<Panel>,
        bounds: gpui::Bounds<Pixels>,
        cx: &Context<Self>,
    ) -> Div {
        let marked = self.chart_look(panel, Look::Mini, cx);
        let (plot, _) = self.plots.plot(&Shown {
            panel: std::rc::Rc::clone(panel),
            look: Look::Mini,
            size: bounds.size,
        });
        let area = charts::plot_area(bounds);

        div().absolute().inset_0().child(
            div()
                .debug_selector(|| format!("mini-plot:{}", panel.id))
                .absolute()
                .left(area.left())
                .top(area.top())
                .w(area.size.width)
                .h(area.size.height)
                .child(plot)
                .child(chart_marks(marked, self.chart_hover.clone())),
        )
    }

    /// The sentence over the chart, and the lines that explain it.
    pub(super) fn simple_answer(
        &self,
        module: Size<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(spoken) = self.simple_spoken() else {
            return div().into_any_element();
        };
        let outgrowing = self.lasting_spoken();
        let beside = outgrowing.and_then(|outgrowing| self.lasting_beside(module, outgrowing, cx));
        let (taken, beside) = beside.unzip();
        let taken = taken.unwrap_or(0.0);
        let room = f32::from(module.width) - 2.0 * ANSWER_PADDING - taken;
        let headline = simple_headline(&spoken.headline, room, window);
        let sentence = |text: &String| {
            let selector = format!("simple-sentence:{text}");
            div()
                .debug_selector(|| selector)
                .max_w_full()
                .truncate()
                .child(text.clone())
        };
        let regular = (ANSWER_SIZE, FontWeight::NORMAL);
        let line = |sentences: &Vec<String>| {
            let whole =
                sentences_whole(sentences, room, |text| answer_width(text, regular, window));
            whole_parts(20.0)
                .gap_x(px(4.0))
                .children(whole.into_iter().map(sentence))
        };

        div()
            .size_full()
            .pl(px(ANSWER_PADDING))
            .pr(px(ANSWER_PADDING + taken))
            .child(headline)
            .child(
                div()
                    .pt(px(5.0))
                    .text_size(px(ANSWER_SIZE))
                    .text_color(rgb(ink::LABEL))
                    .children(spoken.lines.iter().take(2).map(line)),
            )
            .children(beside)
            .into_any_element()
    }

    /// What the page says of the part it shows, none before the files were read for it.
    pub(crate) fn simple_spoken(&self) -> Option<Spoken> {
        self.files_summary()?;
        if self.files_begin() {
            // Before its first tick a recorder may not have started, and the bar says so.
            return self.files_newest_second().map(|_| live_simple::begun());
        }
        let part = self.board.part;
        if self.board_awaits(part.chart()) {
            return None;
        }
        let mut spoken = live_simple::spoken(part, &self.simple_readings(part)?);
        if let Some(outgrowing) = self.lasting_spoken() {
            // What it says of the App that held most is said by the first line already.
            let about_the_mac = spoken.lines.pop();
            spoken.headline = outgrowing.headline();
            let started = self.started_sentence((part, &outgrowing.lasting.app));
            spoken.lines = vec![outgrowing.sentences(started)];
            spoken.lines.extend(about_the_mac);
        }
        Some(spoken)
    }

    /// The part the page shows and the App its headline names, none where it names none.
    pub(crate) fn simple_leader(&self) -> Option<(Part, AppKeyed)> {
        if !self.simple_shown() || self.files_begin() {
            return None;
        }
        let part = self.board.part;
        if let Some(outgrowing) = self.lasting_spoken() {
            return Some((part, outgrowing.lasting.app.clone()));
        }
        part.column()?;
        let when = self.simple_when()?;
        let lines = self.simple_heard(self.board_panel(part.chart())?, &when);
        Some((part, self.flow_app(part, live_simple::leader(&lines)?)?))
    }

    fn simple_readings(&self, part: Part) -> Option<Readings> {
        let when = self.simple_when()?;
        let panel = self.board_panel(part.chart())?;
        let all = matches!(part, Part::Processor | Part::Memory)
            .then_some(panel.board.installed)
            .flatten();
        let verdict = match part {
            Part::Memory => Some("pressure"),
            Part::Temperature => Some("thermal_pressure"),
            _ => None,
        };
        // macOS's verdict is one of the moment, and says nothing of a range long past.
        let verdict = verdict
            .filter(|_| when.second || self.following_live_charts())
            .and_then(|key| self.shown_summary()[key].as_u64());
        let (fans, busy) = if part == Part::Temperature {
            let fans = self.simple_fans(&when);
            let work = self.board_panel(id::CPU);
            (
                fans,
                work.and_then(|panel| live_simple::busiest(&self.simple_heard(panel, &when))),
            )
        } else {
            (None, None)
        };
        let program = self
            .board_programs()
            .filter(|_| self.board.part == part)
            .and_then(|programs| programs.parts.first().filter(|_| programs.parts.len() > 1))
            .cloned();
        let lines = self.simple_heard(panel, &when);
        let leader = live_simple::leader(&lines).and_then(|name| self.flow_app(part, name));
        let started = leader
            .as_ref()
            .and_then(|app| self.started_sentence((part, app)));
        Some(Readings {
            program,
            purpose: leader.as_ref().and_then(purpose),
            started,
            split: simple_split((part, panel), &lines, when.second),
            ways: self.simple_ways(part, &when),
            lines,
            when,
            all,
            verdict,
            fans,
            busy,
        })
    }

    /// What the whole Mac received and what it sent, where `part` is the network.
    fn simple_ways(&self, part: Part, when: &When) -> Option<[Heard; 2]> {
        let panel = self.board_panel(id::NETWORK_DIRECTIONS)?;
        let ways = (part == Part::Network).then(|| self.simple_heard(panel, when))?;
        ways.try_into().ok()
    }

    fn simple_fans(&self, when: &When) -> Option<Fans> {
        let panel = self.board_panel(id::FANS)?;
        let line = self.simple_heard(panel, when).pop()?;

        let ranged = self.files_board_line_range(Line::FanMean);

        Some(Fans {
            line,
            seconds_fast: ranged.map_or(0, |ranged| ranged.seconds_fast),
        })
    }

    /// Each line of `panel` at the second or over the range of `when`, with a line of its own for
    /// each App that used enough then and that the chart draws among the others.
    fn simple_heard(&self, panel: &Rc<Panel>, when: &When) -> Vec<Heard> {
        let index = self.files_point_index(when.last, None);
        let width = self.simple_plot_width(panel);
        let held = self.files_board_held().filter(|_| when.second);
        let part = Part::ALL.into_iter().find(|part| part.chart() == panel.id);
        let used = part.filter(|_| !when.second);
        let used = used.and_then(|part| self.files_board_apps_used(part.chart()));
        let mut lines: Vec<Heard> = (0..panel.lines.len())
            .map(|line| {
                let facts = if when.second {
                    LineFacts::default()
                } else {
                    self.simple_facts((panel, line), width, part)
                };
                let alone = held.and_then(|held| held.line(&panel.id, &panel.lines[line].name));
                let value = match alone {
                    Some(alone) => alone.value.map(f32::abs),
                    None if when.second => {
                        chart_line_value(panel.reached(), line, index).map(f32::abs)
                    }
                    None => used.and_then(|used| used.layer(line)).or(facts.mean),
                };
                Heard {
                    name: panel.lines[line].name.clone(),
                    color: charts::color(&panel.lines[line].color),
                    value,
                    facts,
                }
            })
            .collect();
        if let Some(part) = part {
            if let Some(used) = used {
                simple_rest_ranged(&mut lines, used);
            }
            live_simple::others_named(&mut lines, self.flow_apps_uncharted(part));
        }
        lines
    }

    /// What line `line` of `panel` comes to on a plot `width` wide. A line of the whole Mac counts
    /// what the range cuts at its ends too, which the chart does not draw.
    fn simple_facts(
        &self,
        (panel, line): (&Rc<Panel>, usize),
        width: Pixels,
        part: Option<Part>,
    ) -> LineFacts {
        let format = part.map(format_of);
        let mut means = self.panel_means.borrow_mut();
        let facts = means.facts((panel, line), width, format);
        let ranged = panel.lines[line].machine.and_then(|(source, divisor)| {
            let ranged = self.files_board_line_range(source)?;
            Some(LineFacts {
                mean: Some((ranged.mean / f64::from(divisor)).to_f32()?),
                seconds_read: ranged.seconds,
                ..facts
            })
        });
        ranged.unwrap_or(facts)
    }

    /// How wide the page's chart of `panel` draws its plot, which sets the seconds its highest
    /// point is the mean of. Only the Simple page tells of that point, and it always has a chart.
    /// On a dashboard without one the plot is as wide as its first module.
    fn simple_plot_width(&self, panel: &Panel) -> Pixels {
        let modules = self.board_modules();
        let chart = modules
            .iter()
            .find(|(module, _)| matches!(module, Module::Chart(_)));
        let Some((_, place)) = chart.or(modules.first()) else {
            unreachable!("the module that tells of the chart is on the page");
        };
        let module = self.board_grid(&modules).bounds(*place).size;
        frame(module, keyed(panel), false).plot.size.width
    }

    /// When the page speaks of: the second the user picked, once a read brought all it says of it,
    /// or the range the charts show. The pointer never changes it, since the words would then
    /// change under a reader's eyes.
    fn simple_when(&self) -> Option<When> {
        let newest = self.files_anchor()?.context_last;
        let today = today_or(newest);
        if let Some(held) = self.files_board_held() {
            let second = held.second;
            let words = match &held.span {
                Some(span) => format!("on average from {}", interval_dated(span, today)),
                None => format!("at {}", clock_on_day(second)),
            };
            return Some(When {
                words,
                second: true,
                seconds: 1,
                last: second,
                day: second,
                young: None,
            });
        }

        let window = self.view_window()?;
        let following = self.following_live_charts();
        let last = window.first + window.span - 1;
        let last = if following { last.min(newest) } else { last };
        let began = self.recording_began().filter(|began| *began > window.first);
        let resumed = self.files_resumed_in(&window);
        let first = began.or(resumed).unwrap_or(window.first).min(last);
        let ran = last - first + 1;
        let words = if self.shows_everything() {
            "in the whole recording".into()
        } else if !following {
            format!("from {}", interval_dated(&(first..last + 1), today))
        } else if began.is_some() {
            "since the recording began".into()
        } else if resumed.is_some() {
            "since the recording resumed".into()
        } else {
            format!("in the {}", self.range_label().replacen('L', "l", 1))
        };
        Some(When {
            words,
            second: false,
            // The seconds shown may be of the range before, until its own are read.
            seconds: ran.saturating_sub(self.files_board_seconds_cut()).max(1),
            last,
            day: day_unnamed(first, last),
            young: (following && began.is_some() && ran < live_simple::YOUNG_SECONDS)
                .then_some(ran),
        })
    }

    /// What the page shows, for a command that reads it.
    #[cfg(feature = "automation")]
    pub(super) fn simple_report(&self) -> serde_json::Value {
        if !self.simple_shown() {
            return serde_json::Value::Null;
        }
        let spoken = self.simple_spoken();
        let lines = spoken.as_ref().map(|spoken| {
            let lines = spoken.lines.iter();
            lines.map(|line| line.join(" ")).collect::<Vec<_>>()
        });
        let parts = Part::ALL.map(|part| {
            serde_json::json!({
                "name": part.name(),
                "reading": self.simple_part_text(part),
                "picked": part == self.board.part,
            })
        });
        serde_json::json!({
            "headline": spoken.map(|spoken| spoken.headline),
            "lines": lines,
            "parts": parts,
        })
    }
}

/// How much of the time the page speaks of has the Apps of `part`, whose chart draws `panel`. At
/// one `second` its `lines` say whether any was read.
fn simple_split((part, panel): (Part, &Panel), lines: &[Heard], second: bool) -> SplitRecorded {
    if part.column().is_none() || panel.board.alone {
        return SplitRecorded::Whole;
    }
    let [layers @ .., whole] = lines else {
        return SplitRecorded::Whole;
    };
    if !second {
        return SplitRecorded::of(panel);
    }
    let read = layers.iter().any(|layer| layer.value.is_some());
    if whole.value.is_some() && !read {
        SplitRecorded::Nothing
    } else {
        SplitRecorded::Whole
    }
}

/// Gives what `lines`, those of a chart by App, stack over their Apps the means of the range that
/// the Apps have, which used `apps`.
fn simple_rest_ranged(lines: &mut [Heard], apps: &AppsUsed) {
    let [.., together, no_app, whole] = lines else {
        return;
    };
    together.value = Some(apps.others);
    no_app.value = whole.value.map(|all| rest_of(all, apps.all));
}

/// The page's first sentence, on a line as wide as `room`, or on two where it needs them.
fn simple_headline(words: &str, room: f32, window: &Window) -> impl IntoElement + use<> {
    let selector = format!("simple-headline:{words}");
    let headline = div()
        .id("simple-headline")
        .debug_selector(move || selector)
        .role(gpui::Role::Heading)
        .aria_label(words.to_owned())
        .font_weight(HEADLINE_WEIGHT);
    let wide = |size| answer_width(words, (size, HEADLINE_WEIGHT), window);
    let words = words.to_owned();
    if let Some(size) = headline_size(room, wide) {
        headline
            .mt(px(HEADLINE_TOP))
            .h(px(HEADLINE_HEIGHT))
            .line_height(px(HEADLINE_HEIGHT))
            .truncate()
            .text_size(px(size))
            .child(words)
    } else {
        let [.., size] = HEADLINE_SIZES;
        // One that takes a single line after all stands right over the lines under it.
        headline
            .mt(px(HEADLINE_TOP + HEADLINE_HEIGHT - HEADLINE_HEIGHT_TWO))
            .h(px(HEADLINE_HEIGHT_TWO))
            .line_height(px(HEADLINE_HEIGHT_TWO / 2.0))
            .text_size(px(size))
            .flex()
            .flex_col()
            .justify_end()
            .child(
                div()
                    .overflow_hidden()
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(words),
            )
    }
}

/// How wide `text` stands over the chart. An estimate would leave out a sentence that has room.
fn answer_width(text: &str, (size, weight): (f32, FontWeight), window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: Font {
            features: digits_even(),
            weight,
            ..font(PAGE_FONT)
        },
        color: rgb(ink::TEXT).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_owned().into(), px(size), &[run], None);
    f32::from(line.width.ceil())
}

/// The largest size at which a headline as `wide` as it is told fits a line of `room`, none where
/// it needs a second line.
fn headline_size(room: f32, wide: impl Fn(f32) -> f32) -> Option<f32> {
    HEADLINE_SIZES.into_iter().find(|size| wide(*size) <= room)
}

/// The sentences of a line that stand whole in its `room`, since one cut short tells less than the
/// one after it. The first stays where none does.
fn sentences_whole(sentences: &[String], room: f32, wide: impl Fn(&str) -> f32) -> Vec<&String> {
    let fits = |text: &&String| wide(text) <= room;
    let whole: Vec<&String> = sentences.iter().filter(fits).collect();
    if whole.is_empty() {
        return sentences.iter().take(1).collect();
    }
    whole
}

/// The name of a part and its reading, over its small chart, with a mark where it is `alarmed`.
fn simple_part_heading(
    (name, alarmed): (&'static str, bool),
    reading: String,
    picked: bool,
) -> Div {
    let (name_ink, reading_ink, weight) = if picked {
        (ink::TEXT, ink::VALUE, FontWeight::SEMIBOLD)
    } else {
        (ink::VALUE, ink::LABEL, FontWeight::MEDIUM)
    };
    div()
        .absolute()
        .left(px(PART_PADDING))
        .right(px(PART_PADDING))
        .top(px(8.0))
        .h(px(20.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .whitespace_nowrap()
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(13.0))
                .font_weight(weight)
                .text_color(rgb(name_ink))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(name)
                .children(
                    alarmed
                        .then(|| dot().debug_selector(move || format!("simple-part-alarm:{name}"))),
                ),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(reading_ink))
                .child(reading),
        )
}

#[cfg(test)]
#[path = "live_simple_view_tests.rs"]
mod tests;
