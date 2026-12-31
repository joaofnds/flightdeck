//! What the popover draws: the words of `menu_bar_popover`, and its plots among them.
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, Context, Div, Pixels, Render, SharedString, Size, Window, div, point,
    prelude::*, px, rgb, size,
};

use super::Popover;
use super::notice::{self, Notice};
use super::since_epoch;
use crate::chart_axes::clock;
use crate::charts;
use crate::data::Panel;
use crate::live_board::ink;
use crate::live_controls::{NameCut, action};
use crate::live_plot::{Begin, Cover, Look, Motion, Plots, Shown, motion_reduced};
use crate::menu_bar_graph::PROCESSOR_BY_APP;
use crate::menu_bar_popover::{APPS, AppSaid, PLOT, PLOT_SMALL, ROWS, RowSaid, Said};

const PADDING: f32 = 14.0;
const HEADING: f32 = 16.0;
const GRAPH_GAP: f32 = 8.0;
const TIMES_GAP: f32 = 4.0;
const TIMES: f32 = 14.0;
const APPS_GAP: f32 = 12.0;
const APPS_HEADING_GAP: f32 = 4.0;
const APP: f32 = 22.0;
const RULE_GAP: f32 = 10.0;
const RULE: f32 = 1.0;
const ROWS_GAP: f32 = 8.0;
const ROW: f32 = 28.0;
const ROW_NAME: f32 = 82.0;
const OPEN_GAP: f32 = 10.0;
const OPEN: f32 = 30.0;
/// The words of the button that brings the window forward.
pub(super) const OPEN_NAME: &str = "Open Flightdeck";

pub(super) fn width() -> Pixels {
    PLOT.width + px(PADDING * 2.0)
}

/// As large as all it holds. That changes with `notice` alone, so that it stands still while it is
/// read.
pub(super) fn sides(notice: Option<&Notice>, cx: &App) -> Size<Pixels> {
    let notice = notice.map_or(px(0.0), |notice| notice.height(cx));
    let graph = px(HEADING + GRAPH_GAP) + PLOT.height + px(TIMES_GAP + TIMES);
    let apps = px(APPS_GAP + HEADING + APPS_HEADING_GAP) + px(APP) * charts::number(APPS);
    let rows = px(RULE_GAP + RULE + ROWS_GAP) + px(ROW) * charts::number(ROWS);
    let height = px(PADDING * 2.0) + notice + graph + apps + rows + px(OPEN_GAP + OPEN);
    size(width(), height)
}

/// What names the processor's plot among those of the popover.
pub(super) fn processor_key() -> String {
    Look::Mini.key(PROCESSOR_BY_APP)
}

impl Render for Popover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = cx.background_executor().now();
        self.begin_frame(now, window, cx);
        let said = self.said(now);

        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    // It closes once this press is dealt with, since it is being updated now.
                    cx.defer(|cx| {
                        super::close(cx);
                    });
                    cx.stop_propagation();
                }
            }))
            .p(px(PADDING))
            .flex()
            .flex_col()
            .text_color(rgb(ink::TEXT))
            .text_size(notice::FONT_SIZE)
            .line_height(px(HEADING))
            .child(self.plots.ground(ink::MODULE))
            .children(self.notice.as_ref().map(|notice| notice.view(cx)))
            .child(heading("Processor", said.processor))
            .child(self.graph(now, cx))
            .child(self.times(now))
            .child(heading("Apps", said.over).mt(px(APPS_GAP)))
            .child(
                div()
                    .mt(px(APPS_HEADING_GAP))
                    .h(px(APP) * charts::number(APPS))
                    .children(said.apps.into_iter().map(app)),
            )
            .child(
                div()
                    .mt(px(RULE_GAP))
                    .pt(px(ROWS_GAP))
                    .border_t(px(RULE))
                    .border_color(rgb(ink::EDGE))
                    .child(self.rows(said.rows)),
            )
            .child(
                action(OPEN_NAME)
                    .mt(px(OPEN_GAP))
                    .h(px(OPEN))
                    .justify_center()
                    .on_click(cx.listener(|_, _, window, cx| {
                        Self::show_window(None, window, cx);
                    })),
            )
            .child(Plots::finish_frame(cx.weak_entity()))
    }
}

impl Popover {
    /// Says of its plots what the frame about to be drawn needs of them.
    fn begin_frame(&mut self, now: Instant, window: &Window, cx: &Context<Self>) {
        let rows = self.read.iter().flat_map(|read| &read.rows);
        let rows = rows.map(|row| (Look::Mini.key(&row.id), PLOT_SMALL.width));
        let begin = Begin {
            now,
            wall: since_epoch((self.clock)()).as_secs_f64(),
            window: self.read.as_ref().map(|read| read.minutes.window),
            read: self
                .read
                .as_ref()
                .map_or(0..0, |read| read.minutes.seconds.clone()),
            stride_seconds: 1,
            read_every_seconds: 1,
            motion: if motion_reduced(cx) {
                Motion::Steps
            } else {
                Motion::Glides
            },
            picked: None,
            widths: rows.chain([(processor_key(), PLOT.width)]).collect(),
            layered: window.is_visible() && !Cover::raised(cx),
            scale: window.scale_factor(),
        };
        self.plots.begin_frame(&begin);
    }

    /// What it says at `now`.
    pub(super) fn said(&self, now: Instant) -> Said {
        let Some(read) = &self.read else {
            // Its reader is back once the first read ended.
            let began = self.reader.is_some() || self.failed.is_some();
            return Said::unread(if began { "No reading" } else { "" });
        };
        let wall = since_epoch((self.clock)()).as_secs();
        read.said(self.pointed_second(now), wall)
    }

    /// The processor's last minutes. A press opens the window at the second pressed.
    fn graph(&self, now: Instant, cx: &Context<Self>) -> AnyElement {
        let line = || {
            let line = div().absolute().left_0().w_full().h(px(1.0));
            line.bg(rgb(ink::HAIRLINE))
        };
        let pointed = self.pointed.filter(|_| self.pointed_second(now).is_some());
        let mark = pointed.map(|pointed| {
            let mark = div().absolute().top_0().h_full().w(px(1.0));
            mark.left(PLOT.width * pointed).bg(charts::cursor_color())
        });
        let processor = self.read.as_ref().map(|read| &read.processor);

        div()
            .id("popover-graph")
            .debug_selector(|| "popover-graph".to_owned())
            .role(gpui::Role::Button)
            .aria_label("Open Flightdeck at the second pressed")
            .relative()
            .mt(px(GRAPH_GAP))
            .w(PLOT.width)
            .h(PLOT.height)
            .child(line().top_0())
            .children(processor.map(|panel| self.plot(panel, PLOT)))
            .child(line().bottom_0())
            .children(mark)
            .on_mouse_move(cx.listener(|popover, event: &gpui::MouseMoveEvent, _, cx| {
                popover.point(event.position.x, cx);
            }))
            .on_hover(cx.listener(|popover, hovered: &bool, _, cx| {
                if !hovered {
                    popover.pointed = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|popover, _, window, cx| {
                let now = cx.background_executor().now();
                Self::show_window(popover.pointed_second(now), window, cx);
            }))
            .into_any_element()
    }

    /// Takes that the pointer is at `across` of the window, over the processor's plot.
    fn point(&mut self, across: Pixels, cx: &mut Context<Self>) {
        let pointed = ((across - px(PADDING)) / PLOT.width).clamp(0.0, 1.0);
        if self.pointed != Some(pointed) {
            self.pointed = Some(pointed);
            cx.notify();
        }
    }

    /// The times at the ends of the processor's plot at `now`.
    fn times(&self, now: Instant) -> Div {
        let axis = self.plots.axis(&processor_key(), now);
        let ends = [0.0, 1.0].map(|end| {
            let second = axis.and_then(|axis| axis.second_at(end));
            second.map_or_else(String::new, |second| clock(second, true))
        });
        div()
            .mt(px(TIMES_GAP))
            .h(px(TIMES))
            .line_height(px(TIMES))
            .flex()
            .justify_between()
            .text_size(px(11.0))
            .text_color(rgb(ink::LABEL))
            .children(ends)
    }

    /// The other parts of the Mac, which share the room of all of them where one is left out.
    fn rows(&self, said: Vec<RowSaid>) -> Div {
        let rows = (0..).zip(said);
        div()
            .h(px(ROW) * charts::number(ROWS))
            .flex()
            .flex_col()
            .children(rows.map(|(index, row)| self.row(index, row)))
    }

    /// The part of the Mac in row `index`, and what it did over the minutes.
    fn row(&self, index: usize, said: RowSaid) -> Div {
        let panel = self.read.as_ref().and_then(|read| read.rows.get(index));
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(div().w(px(ROW_NAME)).child(said.name))
            .child(
                div()
                    .relative()
                    .w(PLOT_SMALL.width)
                    .h(PLOT_SMALL.height)
                    .children(panel.map(|panel| self.plot(panel, PLOT_SMALL))),
            )
            .child(
                div()
                    .flex_1()
                    .text_right()
                    .whitespace_nowrap()
                    .text_color(rgb(ink::VALUE))
                    .child(said.reading),
            )
    }

    /// The curves of `panel` in a plot of `size` at the upper left corner of what holds it.
    fn plot(&self, panel: &Rc<Panel>, size: Size<Pixels>) -> Div {
        let (plot, _) = self.plots.plot(&Shown {
            panel: Rc::clone(panel),
            look: Look::Mini,
            size,
        });
        let area = charts::plot_area(Bounds::new(point(px(0.0), px(0.0)), size));
        div()
            .absolute()
            .left(area.left())
            .top(area.top())
            .w(area.size.width)
            .h(area.size.height)
            .child(plot)
    }
}

/// `title`, and at the other end of its line what was read.
fn heading(title: &'static str, reading: String) -> Div {
    let title = div()
        .text_size(px(13.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(title);
    div()
        .h(px(HEADING))
        .flex()
        .justify_between()
        .whitespace_nowrap()
        .child(title)
        .child(div().text_color(rgb(ink::LABEL)).child(reading))
}

fn app(said: AppSaid) -> Div {
    let selector = format!("popover-app:{}:{}", said.name, said.reading);
    div()
        .debug_selector(move || selector)
        .h(px(APP))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .size(px(9.0))
                .flex_shrink_0()
                .rounded(px(2.0))
                .bg(rgb(charts::color(&said.color))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .name_cut()
                .child(SharedString::from(said.name)),
        )
        .child(div().text_color(rgb(ink::VALUE)).child(said.reading))
}
