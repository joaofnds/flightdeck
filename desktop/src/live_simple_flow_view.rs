//! Where it went as it draws: a band from what the whole Mac used to each App, and from the App
//! that used most to each of its programs.
use std::collections::BTreeMap;
use std::ops::Range;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, Path, PathBuilder, Pixels, SharedString, Size,
    Stateful, Window, canvas, div, fill, point, prelude::*, px, rgb, rgba, size,
};
use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
use recording_files::read::OwnerProcess;

use super::super::board_view::{board_notice, module_heading};
use crate::charts;
use crate::live_board::{MODULE_PADDING, Module, Sort, ink};
use crate::live_board_format::ChartFormat;
use crate::live_chart_view::edit_view::REMOVE_ROOM;
use crate::live_controls::{Ground, Lit, whole_parts};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::APPS_ROUTE;
use crate::live_projection::{AppKeyed, BoardTable};
use crate::live_purpose::view::Explained;
use crate::live_simple::flow::{self, Band, FlowBy, Inner, Share};
use crate::live_simple::{Heard, Part, When, flow_note, format_of};
use crate::live_started::Subject;

#[path = "live_simple_flow_started.rs"]
mod started;

/// What the module is called.
pub(crate) const FLOW_TITLE: &str = "Where it went";
const NOTE_HEIGHT: f32 = 20.0;
/// Where the choice of whose work a band holds stands, under the heading.
const BY_TOP: f32 = 32.0;
const BY_HEIGHT: f32 = 20.0;
const TOP: f32 = BY_TOP + BY_HEIGHT + 10.0;
/// The room at each side of the words of a button in the heading.
const BUTTON_PADDING: f32 = 6.0;
/// The bar each end of a band closes with, in the band's full color.
const END_WIDTH: f32 = 5.0;
const NAME_GAP: f32 = 7.0;
const SPLIT_GAP: f32 = 9.0;
/// The least room a name and its reading take, where the module can spare it, and the most.
const NAME_WIDTH_MIN: f32 = 196.0;
const NAME_WIDTH_MAX: f32 = 320.0;
const NAME_LINE: f32 = 18.0;
/// The least height of a split App's band that holds its name within.
const BLOCK_HEIGHT_MIN: f32 = 24.0;
/// How much of the room the bands have goes to those of the Apps, where one splits further.
const APPS_SHARE: f32 = 0.43;
/// The most of the module its names take, and how much they take beside a split App, whose names
/// stand in the way of its programs' bands.
const NAME_SHARE_MAX: f32 = 0.35;
const NAME_SHARE_SPLIT: f32 = 0.2;
/// How solid a band draws between its ends.
const BAND_OPACITY: u32 = 0xbf;

/// Where bands leave from and arrive at, across the module.
#[derive(Clone, Copy)]
struct Reach {
    from: Pixels,
    to: Pixels,
}

/// What the module splits, and into what.
struct Split {
    shares: Vec<Share>,
    inner: Inner,
    /// What they are the shares of.
    whole: Option<f32>,
    format: ChartFormat,
    /// What a Mac at work uses of it, under which the bands thin out.
    calm: f32,
}

/// Where the bands of the Apps reach, those of one App's programs, and how wide each's names are.
#[derive(Clone, Copy)]
struct Reaches {
    apps: Reach,
    programs: Reach,
    names: Pixels,
}

impl Reaches {
    /// Those in a module `width` wide, whose programs have a place where one of its Apps `splits`.
    fn of(width: Pixels, splits: bool) -> Self {
        let from = px(MODULE_PADDING);
        let share = if splits {
            NAME_SHARE_SPLIT
        } else {
            NAME_SHARE_MAX
        };
        let names = (width * share)
            .clamp(px(NAME_WIDTH_MIN), px(NAME_WIDTH_MAX))
            .min(width * NAME_SHARE_MAX);
        let end = width - px(MODULE_PADDING) - names;
        let apps_end = if splits {
            from + (end - names - from) * APPS_SHARE
        } else {
            end
        };
        Self {
            apps: Reach { from, to: apps_end },
            programs: Reach {
                from: apps_end + names,
                to: end,
            },
            names,
        }
    }
}

impl LiveDashboard {
    /// The part Where it went splits on the page shown: the one the Simple page is about, where the
    /// recording has it by App, or the one picked on a dashboard that has the module.
    pub(crate) fn flow_part(&self) -> Option<Part> {
        if !self.board_shown() {
            return None;
        }
        if self.simple_shown() {
            return Some(self.board.part).filter(|part| part.column().is_some());
        }
        let mut modules = self.board.dashboard.modules.iter();
        modules
            .any(|(module, _)| *module == Module::Flow)
            .then_some(self.board.flow)
    }

    /// Has the dashboard's Where it went split `part`.
    pub(crate) fn flow_pick(&mut self, part: Part, cx: &mut Context<Self>) {
        assert!(part.column().is_some());
        self.board.flow = part;
        self.submit();
        cx.notify();
    }

    /// The lines of the chart of `part` over the time the page speaks of, none before the files
    /// gave a reading of it. The pointer never changes that time, since each second it passes
    /// would have its programs read.
    fn flow_lines(&self, part: Part) -> Option<(Vec<Heard>, When)> {
        self.files_summary()?;
        let when = self.simple_when()?;
        let panel = self.board_panel(part.chart())?;
        Some((self.simple_heard(panel, &when), when))
    }

    /// Where what the Mac used of a part went, over the time the page speaks of.
    pub(in super::super) fn flow(
        &self,
        module: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(picked) = self.flow_part() else {
            unreachable!("only a page that splits a part has the module");
        };
        let part = self.programs_part_drawn(picked);
        let Some((lines, when)) = self.flow_lines(part) else {
            return module_heading(FLOW_TITLE).into_any_element();
        };
        let room = module.height - px(TOP + MODULE_PADDING);
        let by = self.flow_by_drawn(part);
        let split = self.flow_split((part, by), &lines, f32::from(room));
        let (whole, format) = (split.whole, split.format);
        let bands = flow::bands(split.shares, &split.inner, (f32::from(room), split.calm));
        let splits = bands.iter().any(|band| !band.inner.is_empty());
        let reaches = Reaches::of(module.width, splits);
        let labels = self.flow_labels((part, by), (&bands, format), reaches, cx);
        let notice = match by {
            FlowBy::Program => self.flow_notice(part, whole, &bands),
            FlowBy::Starter => self.flow_started_notice(part),
        };
        let notice = notice.map(|notice| {
            let area = Bounds::new(point(px(0.0), px(TOP)), size(module.width, room));
            board_notice(notice, area)
        });

        div()
            .size_full()
            .child(
                module_heading(FLOW_TITLE)
                    .when(self.edit().is_some(), |heading| {
                        heading.right(px(REMOVE_ROOM))
                    })
                    .child(
                        whole_parts(NOTE_HEIGHT)
                            .min_w_0()
                            .gap_x(px(4.0))
                            .text_color(rgb(ink::VALUE))
                            .children(flow_note(format, whole, &when)),
                    )
                    .child(if self.simple_shown() {
                        see_all(cx).into_any_element()
                    } else {
                        self.flow_parts(picked, cx).into_any_element()
                    }),
            )
            .child(self.flow_choice(cx))
            .child(flow_canvas(bands, reaches))
            .children(labels)
            .children(notice)
            .into_any_element()
    }

    /// The name and reading at the end of each of `bands`, into which `part` splits `by`.
    fn flow_labels(
        &self,
        (part, by): (Part, FlowBy),
        (bands, format): (&[Band], ChartFormat),
        reaches: Reaches,
        cx: &Context<Self>,
    ) -> Vec<Div> {
        let programs = bands.iter().flat_map(|band| &band.inner);
        // The bands of a split App's programs leave where its reading ends.
        let splits = bands.iter().any(|band| !band.inner.is_empty());
        let gap = if splits { px(SPLIT_GAP) } else { px(0.0) };
        let shares = bands
            .iter()
            .map(|band| {
                let place = flow_name_place(band, (reaches.apps.to, reaches.names - gap));
                let name = &band.share.name;
                let pressed = (
                    format!("flow-single-{name}"),
                    name.as_str(),
                    self.flow_named((part, by), name),
                );
                place.child(self.board_single_press(flow_name(band, format), pressed, cx))
            })
            .chain(programs.map(|band| {
                flow_name_place(band, (reaches.programs.to, reaches.names)).child(match by {
                    FlowBy::Program => self.flow_program(part, (band, format), cx),
                    FlowBy::Starter => self.flow_started(part, (band, format), cx),
                })
            }));
        shares.collect()
    }

    /// The name and reading of `band`, one of the programs of the App of `part` that splits.
    fn flow_program(
        &self,
        part: Part,
        (band, format): (&Band, ChartFormat),
        cx: &Context<Self>,
    ) -> AnyElement {
        let name = &band.share.name;
        let named = flow_name(band, format);
        let read = self.programs_of(part);
        let Some((read, program)) = read.and_then(|read| Some((read, read.key(name)?))) else {
            return named.into_any_element();
        };
        let subject = Subject::Program {
            app: read.app.clone(),
            executable: program.1.clone(),
        };
        named
            .id(SharedString::from(format!("flow-program-{name}")))
            .explained_as((program, Some(subject)), cx.weak_entity())
            .into_any_element()
    }

    /// Whether the chart of `part` draws an App or a process alone, so this splits only that one.
    fn flow_singled(&self, part: Part) -> bool {
        let panel = self.board_panel(part.chart());
        panel.is_some_and(|panel| panel.board.alone)
    }

    /// What the module says where it draws no band of `part`.
    fn flow_notice(&self, part: Part, whole: Option<f32>, bands: &[Band]) -> Option<&'static str> {
        match whole {
            None if self.board_awaits(part.chart()) => None,
            None => Some("No readings"),
            // An App singled out may have used none of the part.
            Some(_) => bands.is_empty().then_some("None used"),
        }
    }

    fn flow_format(&self, part: Part) -> ChartFormat {
        ChartFormat {
            format: format_of(part),
            alone: self.flow_singled(part),
        }
    }

    /// What a Mac at work uses of `part`, under which the bands thin out. One App is none, since
    /// most use little however hard the Mac works.
    fn flow_calm(&self, part: Part) -> f32 {
        if self.flow_singled(part) {
            0.0
        } else {
            part.calm()
        }
    }

    /// The App the chart of `part` calls `name`, or the table where the chart draws it among the
    /// others, none for a layer of several.
    pub(in super::super) fn flow_app(&self, part: Part, name: &str) -> Option<AppKeyed> {
        let panel = self.board_panel(part.chart())?;
        if let Some(layer) = panel.lines.iter().position(|line| line.name == name) {
            return self.board_app_at(part.chart(), layer).cloned();
        }
        let mut apps = self.flow_apps()?.apps.iter();
        let named = apps.find(|app| app.name == name)?;
        Some(named.key.clone())
    }

    /// What each App used of `part` over the range, as the table says it: none where the table does
    /// not list them. The chart draws no span its range cuts, so its own means leave out what an
    /// App did at the ends.
    pub(in super::super) fn flow_apps_ranged(&self, part: Part) -> BTreeMap<&AppKeyed, f32> {
        let read = part.column().zip(self.files_board_apps_range());
        let read = read.into_iter().flat_map(|(column, table)| {
            let apps = table.apps.iter();
            apps.filter_map(move |app| Some((&app.key, column.graphed(app)?.to_f32()?)))
        });
        read.collect()
    }

    /// Each App the chart of `part` draws among the others and what it used of `part` over the time
    /// the module speaks of, none where the recording does not have the part by App.
    pub(in super::super) fn flow_apps_uncharted(
        &self,
        part: Part,
    ) -> impl Iterator<Item = (&str, f32)> {
        self.flow_uncharted_of(part, self.flow_apps())
    }

    /// What the Apps the chart of `part` draws among the others used of it together over the range,
    /// whatever second the module speaks of.
    pub(in super::super) fn flow_uncharted_ranged(&self, part: Part) -> f32 {
        let apps = self.flow_uncharted_of(part, self.files_board_apps_range());
        apps.map(|(_, used)| used).sum()
    }

    /// The Apps `table` lists that the chart of `part` draws among the others, and what each used
    /// of it there.
    fn flow_uncharted_of<'a>(
        &'a self,
        part: Part,
        table: Option<&'a BoardTable>,
    ) -> impl Iterator<Item = (&'a str, f32)> {
        let layers = self
            .board_panel(part.chart())
            .map_or(0, |panel| panel.lines.len());
        let charted = (0..layers).filter_map(move |layer| self.board_app_at(part.chart(), layer));
        let charted: Vec<&AppKeyed> = charted.collect();
        let read = part.column().zip(table);
        read.into_iter().flat_map(move |(column, table)| {
            let charted = charted.clone();
            let apps = table
                .apps
                .iter()
                .filter(move |app| !charted.contains(&&app.key));
            apps.filter_map(move |app| {
                let value = column.graphed(app)?.to_f32()?;
                Some((app.name.as_str(), value))
            })
        })
    }

    /// The parts the module can split, the one it does chosen.
    fn flow_parts(&self, picked: Part, cx: &mut Context<Self>) -> Div {
        let parts = Part::ALL.into_iter().filter(|part| part.column().is_some());
        let editing = self.edit().is_some();
        let parts = parts.map(|part| {
            let name = part.name();
            flow_button(format!("flow-part:{name}"), name)
                .role(gpui::Role::Tab)
                .aria_selected(part == picked)
                .tab_stop(!editing)
                .map(|tab| {
                    if part == picked {
                        tab.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
                    } else {
                        tab.lit_words(Ground::Module)
                    }
                })
                .on_click(cx.listener(move |page, _, _, cx| page.flow_pick(part, cx)))
        });
        div()
            .ml_auto()
            .flex_shrink_0()
            .flex()
            .gap(px(2.0))
            // Its last name ends where the notes of the other modules do.
            .mr(px(-BUTTON_PADDING))
            .children(parts)
    }

    /// What a module with `room` for its bands splits `part` into `by`, whose chart has `lines`.
    fn flow_split(&self, (part, by): (Part, FlowBy), lines: &[Heard], room: f32) -> Split {
        if by == FlowBy::Starter {
            return self.flow_split_started(part, lines, room);
        }
        let calm = self.flow_calm(part);
        let (shares, inner) = self.flow_shares(part, lines, (room, calm));
        Split {
            shares,
            inner,
            whole: lines.last().and_then(|line| line.value),
            format: self.flow_format(part),
            calm,
        }
    }

    /// The App whose name stands on a band of `part` split `by`, none on one of several.
    fn flow_named(&self, (part, by): (Part, FlowBy), name: &str) -> Option<AppKeyed> {
        match by {
            FlowBy::Program => self.flow_app(part, name),
            FlowBy::Starter => {
                let starter = self.flow_starter(part, name)?;
                Some(starter.app.key.clone())
            }
        }
    }

    /// The Apps of the chart of `part`, `lines`, that a module `room` tall names, and the
    /// programs of the one that used most.
    fn flow_shares(
        &self,
        part: Part,
        lines: &[Heard],
        (room, calm): (f32, f32),
    ) -> (Vec<Share>, Inner) {
        let mut shares = flow::shares(lines, room);
        let inner = flow::busiest(&shares, lines).and_then(|app| {
            let programs = self.programs_of(part)?;
            let parts = &programs.parts;
            // The chart numbers an App whose name another has, so its name is not the App's own.
            (programs.app == self.flow_app(part, &app.name))
                .then(|| flow::inner(&shares, (FlowBy::Program, parts), (room, calm)))
        });
        let awaits_programs = inner.is_none() && self.board_singled_app().is_some();
        let inner = inner.unwrap_or_default();
        if !awaits_programs && inner.of(0).is_empty() {
            let (others, whole) = (self.flow_others(part, &shares), self.flow_whole(part));
            shares.extend(flow::beside(&shares, others, whole));
        }
        (shares, inner)
    }

    /// What the whole Mac used of `part` over the time the module speaks of.
    fn flow_whole(&self, part: Part) -> Option<f32> {
        let chart = part.chart();
        match self.files_board_held() {
            Some(held) => held.whole(chart),
            None => self.files_board_whole_range(self.board_graphs().graph(chart)?),
        }
    }

    /// Every App and what it used over the time the module speaks of, which the pointer never
    /// changes.
    fn flow_apps(&self) -> Option<&BoardTable> {
        match self.files_board_held() {
            Some(held) => held.apps.as_ref(),
            None => self.files_board_apps_range(),
        }
    }

    /// What each App but the one singled out used of `part`, and what the smallest are called
    /// together. A process singled out leaves its own App what the App's other processes used. The
    /// table knows that App only by the program it runs, so beside a process of a bundle all the
    /// others are one.
    fn flow_others(&self, part: Part, shares: &[Share]) -> (Vec<(String, f32)>, &'static str) {
        let read = self.board_singled().zip(part.column());
        let (Some(((kind, key), column)), Some(table), [singled]) =
            (read, self.flow_apps(), shares)
        else {
            return (Vec::new(), flow::REST);
        };
        let process = OwnerProcess::of(*kind, key);
        let own = process.as_ref().map_or((*kind, key.as_slice()), |process| {
            (KeyKind::Executable, process.executable_name)
        });
        let (mut others, mut left) = (Vec::with_capacity(table.apps.len()), None);
        for app in &table.apps {
            let value = column.graphed(app).and_then(|value| value.to_f32());
            let value = value.unwrap_or(0.0);
            if (app.key.0, app.key.1.as_slice()) == own {
                left = Some((
                    format!("Other {} processes", app.name),
                    value - singled.value,
                ));
            } else {
                others.push((app.name.clone(), value));
            }
        }
        if process.is_none() {
            return (others, flow::REST);
        }
        if let Some((name, value)) = left {
            others.push((name, value.max(0.0)));
            return (others, flow::REST);
        }
        let all: f32 = others.iter().map(|(_, value)| value).sum();
        let all = (all - singled.value).max(0.0);
        (
            vec![(flow::REST_PROCESSES.into(), all)],
            flow::REST_PROCESSES,
        )
    }

    /// The split the page shows, for a command that reads it, none where it shows none.
    #[cfg(feature = "automation")]
    pub(in super::super) fn flow_report(&self) -> serde_json::Value {
        let modules = self.board_modules();
        let flow = modules.iter().find(|(module, _)| *module == Module::Flow);
        let (Some((_, place)), Some(part)) = (flow, self.flow_part()) else {
            return serde_json::Value::Null;
        };
        let Some((lines, when)) = self.flow_lines(part) else {
            return serde_json::Value::Null;
        };
        let height = self.board_grid(&modules).bounds(*place).size.height;
        let room = f32::from(height) - TOP - MODULE_PADDING;
        let by = self.flow_by_drawn(part);
        let Split {
            shares,
            inner,
            whole,
            format,
            ..
        } = self.flow_split((part, by), &lines, room);
        let said = |share: &Share| {
            serde_json::json!({
                "name": share.name,
                "reading": format.reading(Some(share.value)),
            })
        };
        let shares = shares.iter().enumerate().map(|(index, share)| {
            let mut said_share = said(share);
            let programs = inner.of(index);
            if !programs.is_empty() {
                said_share["programs"] = programs.iter().map(said).collect();
            }
            said_share
        });
        let note = flow_note(format, whole, &when);
        let notice = (by == FlowBy::Starter).then(|| self.flow_started_notice(part));
        serde_json::json!({
            "part": part.name(),
            "by": by.words(),
            "notice": notice.flatten(),
            "note": note.join(" "),
            "shares": shares.collect::<Vec<_>>(),
        })
    }

    /// Opens the page of every App, about what this one shows.
    pub(crate) fn simple_see_all(&mut self, cx: &mut Context<Self>) {
        let part = self.board.part;
        self.navigate(APPS_ROUTE, cx);
        if let Some(column) = part.column() {
            self.board.sort = Sort {
                column,
                reversed: false,
            };
            self.flow_pick(part, cx);
        }
    }
}

/// What the Apps that used `apps` together leave of `all`. They can pass the whole, as the layers
/// of a chart can.
pub(crate) fn flow_no_app(all: f32, apps: f32) -> f32 {
    (all - apps).max(0.0)
}

fn see_all(cx: &mut Context<LiveDashboard>) -> impl IntoElement {
    flow_button("simple-see-all".into(), "See all apps")
        .role(gpui::Role::Button)
        .tab_stop(true)
        .ml_auto()
        .lit_words(Ground::Module)
        // Its text ends where the notes of the other modules do.
        .mr(px(-BUTTON_PADDING))
        .on_click(cx.listener(|page, _, _, cx| page.simple_see_all(cx)))
}

/// A button of the module's heading that says `label`.
fn flow_button(id: String, label: &'static str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .aria_label(label)
        .flex_shrink_0()
        .px(px(BUTTON_PADDING))
        .rounded(px(5.0))
        .focusable()
        .focus_visible(charts::focus_ring)
        .text_color(rgb(ink::LABEL))
        .child(label)
}

/// An App's name and reading beside the end of its band.
fn flow_name(band: &Band, format: ChartFormat) -> Div {
    let reading = format.reading(Some(band.share.value));
    let selector = format!("flow:{}:{reading}", band.share.name);
    let (name_ink, reading_ink) = if within(band) {
        (ink::WINDOW, ink::WINDOW)
    } else {
        (ink::TEXT, ink::VALUE)
    };
    div()
        .debug_selector(move || selector)
        .h(px(NAME_LINE))
        .flex()
        .items_center()
        .gap(px(8.0))
        .whitespace_nowrap()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(name_ink))
                .when(within(band), |name| {
                    name.font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .child(band.share.name.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(reading_ink))
                .child(reading),
        )
}

/// Where the name of `band` stands, in the `width` after the end of the band, which is at `left`.
fn flow_name_place(band: &Band, (left, width): (Pixels, Pixels)) -> Div {
    let middle = f32::midpoint(band.arrives.start, band.arrives.end);
    div()
        .absolute()
        .left(left + px(END_WIDTH + NAME_GAP))
        .top(px(TOP + middle - NAME_LINE / 2.0))
        .w(width - px(END_WIDTH + NAME_GAP))
}

/// Whether the band's name stands on it, between where it arrives and where its programs leave.
fn within(band: &Band) -> bool {
    !band.inner.is_empty() && band.arrives.end - band.arrives.start >= BLOCK_HEIGHT_MIN
}

fn flow_canvas(bands: Vec<Band>, reaches: Reaches) -> impl IntoElement {
    let Reaches { apps, programs, .. } = reaches;
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for band in &bands {
                band_paint(band, (bounds, apps), window);
                if within(band) {
                    let across = apps.to..programs.from;
                    bar_paint(band, (bounds, &band.arrives), across, window);
                }
                for program in &band.inner {
                    band_paint(program, (bounds, programs), window);
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

fn band_paint(band: &Band, (bounds, reach): (Bounds<Pixels>, Reach), window: &mut Window) {
    let color = band.share.color;
    if let Some(path) = band_path(PathBuilder::fill(), band, (bounds, reach)) {
        window.paint_path(path, rgba(color << 8 | BAND_OPACITY));
    }
    // A gray band needs an outline to be found on the module's own dark.
    if [ink::OTHER_APPS, ink::REST_OF_MAC].contains(&color)
        && let Some(path) = band_path(PathBuilder::stroke(px(0.75)), band, (bounds, reach))
    {
        window.paint_path(path, rgb(ink::LABEL));
    }
    for (left, end) in [(reach.from, &band.leaves), (reach.to, &band.arrives)] {
        bar_paint(band, (bounds, end), left..left + px(END_WIDTH), window);
    }
}

/// Fills `across` the module, as tall as the band is at `end`, in the band's own color.
fn bar_paint(
    band: &Band,
    (bounds, end): (Bounds<Pixels>, &Range<f32>),
    across: Range<Pixels>,
    window: &mut Window,
) {
    let origin = point(
        bounds.left() + across.start,
        bounds.top() + px(TOP + end.start),
    );
    let height = px((end.end - end.start).max(1.0));
    let bar = Bounds::new(origin, size(across.end - across.start, height));
    window.paint_quad(fill(bar, rgb(band.share.color)));
}

/// The outline of `band`, level where it leaves and where it arrives.
fn band_path(
    mut path: PathBuilder,
    band: &Band,
    (bounds, reach): (Bounds<Pixels>, Reach),
) -> Option<Path<Pixels>> {
    let down = |end: &Range<f32>| {
        let top = bounds.top() + px(TOP);
        top + px(end.start)..top + px(end.end)
    };
    let across = bounds.left() + reach.from + px(END_WIDTH)..bounds.left() + reach.to;
    ribbon(&mut path, across, (down(&band.leaves), down(&band.arrives)));
    match path.build() {
        Ok(path) => Some(path),
        Err(error) => {
            eprintln!("Band of an App: {error}");
            None
        }
    }
}

/// Outlines a band `across` the window that runs level where it `leaves` and where it `arrives`.
pub(crate) fn ribbon(
    path: &mut PathBuilder,
    across: Range<Pixels>,
    (leaves, arrives): (Range<Pixels>, Range<Pixels>),
) {
    let middle = (across.start + across.end) / 2.0;
    path.move_to(point(across.start, leaves.start));
    path.cubic_bezier_to(
        point(across.end, arrives.start),
        point(middle, leaves.start),
        point(middle, arrives.start),
    );
    path.line_to(point(across.end, arrives.end));
    path.cubic_bezier_to(
        point(across.start, leaves.end),
        point(middle, arrives.end),
        point(middle, leaves.end),
    );
    path.close();
}
