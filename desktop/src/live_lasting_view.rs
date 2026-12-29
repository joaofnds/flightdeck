//! What is still going as it draws: rows over the list of What happened, and the graph beside the
//! Simple page's sentence.
use std::ops::Range;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, PathBuilder, Pixels, Point, SharedString, Size,
    Window, canvas, div, point, prelude::*, px, rgb,
};
use num_traits::ToPrimitive;

use crate::charts;
use crate::live_board::{MODULE_PADDING, ink};
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::LiveDashboard;
use crate::live_lasting::{Lasting, Outgrowing};
use crate::live_simple::Part;

/// The most rows, so the list under them keeps its room.
const ROWS_MAX: usize = 3;
const ROW_HEIGHT: f32 = 46.0;
const ROW_LINE: f32 = 18.0;
/// The room of the words over the rows, and over the list below them.
const LABEL_HEIGHT: f32 = 22.0;
/// The room the list keeps, which is two of its rows.
const LIST_HEIGHT_MIN: f32 = 80.0;
const GRAPH_WIDTH: f32 = 190.0;
const GRAPH_HEIGHT: f32 = 34.0;
/// The least room of the words beside a graph.
const WORDS_WIDTH_MIN: f32 = 250.0;
const DOT: f32 = 7.0;
/// How much of its color the ground of a graph keeps.
const GROUND_OPACITY: f32 = 0.22;

impl LiveDashboard {
    /// Whether the page tells what is still going, which is true of now and of no earlier time.
    pub(crate) fn lasting_wanted(&self) -> bool {
        let tells = self.simple_shown() || !self.happened_charts().is_empty();
        // While a stretch is dragged out, the page still stands on now.
        tells && self.request.second.is_none() && !self.displayed_pause()
    }

    /// What is still going, of the App singled out where one is.
    pub(crate) fn lasting_shown(&self) -> Vec<&Lasting> {
        if !self.lasting_wanted() {
            return Vec::new();
        }
        let singled = self.board_singled();
        let Some(newest) = self.newest_second() else {
            return Vec::new();
        };
        let going = self.board.repeats.still_going(newest).iter();
        going
            .filter(|lasting| singled.is_none_or(|app| *app == lasting.app))
            .collect()
    }

    /// The program whose memory the Simple page has to speak of before anything else.
    pub(crate) fn lasting_outgrowing(&self) -> Option<&Outgrowing> {
        let tells = self.simple_shown() && self.lasting_wanted();
        let newest = self.newest_second()?;
        self.board.repeats.outgrowing(newest).filter(|_| tells)
    }

    /// As `lasting_outgrowing`, while the page shows memory.
    pub(super) fn lasting_spoken(&self) -> Option<&Outgrowing> {
        self.lasting_outgrowing()
            .filter(|_| self.board.part == Part::Memory)
    }

    /// The rows of what is still going in a module of size `module`, under `top`, with how tall
    /// they stand, none where nothing is.
    pub(super) fn lasting_rows(
        &self,
        (module, top): (Size<Pixels>, f32),
        cx: &Context<Self>,
    ) -> Option<(f32, Div)> {
        let going = self.lasting_shown();
        if going.is_empty() {
            return None;
        }
        let room = f32::from(module.height) - top - 2.0 * LABEL_HEIGHT - LIST_HEIGHT_MIN;
        // Rounds down, so no row is cut, and shows one even where the list loses its room to it.
        let count = (room / ROW_HEIGHT).floor().to_usize().unwrap_or(0);
        let count = count.clamp(1, ROWS_MAX).min(going.len());
        let title = if count < going.len() {
            format!("Still going, the first {count} of {}", going.len())
        } else {
            "Still going".into()
        };
        let editing = self.edit().is_some();
        let graphs = f32::from(module.width) - 2.0 * MODULE_PADDING;
        let graphs = graphs >= WORDS_WIDTH_MIN + GRAPH_WIDTH;
        let rows = going.into_iter().take(count).enumerate();
        let rows = rows.map(|(index, lasting)| {
            let seconds = lasting.seconds.clone();
            let color = self.repeats_app_color(Some(&lasting.app));
            lasting_row(index, lasting, graphs.then_some(color))
                .tab_stop(!editing)
                .on_click(cx.listener(move |page, _, _, cx| page.happened_show(&seconds, cx)))
        });
        let height = count.to_f32().unwrap_or(0.0) * ROW_HEIGHT + 2.0 * LABEL_HEIGHT;
        let group = div()
            .absolute()
            .top(px(top))
            .left_0()
            .right_0()
            .h(px(height))
            .child(label(title))
            .children(rows)
            .child(label("In this range".into()));
        Some((height, group))
    }

    /// The graph of the program the Simple page speaks of, beside the sentence in a module of size
    /// `module`. A press shows the program alone over that time.
    pub(super) fn lasting_beside(
        &self,
        module: Size<Pixels>,
        outgrowing: &Outgrowing,
        cx: &Context<Self>,
    ) -> Option<(f32, AnyElement)> {
        /// The least room of the sentence beside the graph.
        const SENTENCE_WIDTH_MIN: f32 = 520.0;
        const PADDING: f32 = 8.0;
        let width = GRAPH_WIDTH + 2.0 * PADDING;
        if f32::from(module.width) < SENTENCE_WIDTH_MIN + width {
            return None;
        }
        let lasting = &outgrowing.lasting;
        let (app, seconds) = (lasting.app.clone(), lasting.seconds.clone());
        let color = self.repeats_app_color(Some(&app));
        let beside = div()
            .id("simple-outgrowing")
            .debug_selector(|| "simple-outgrowing".into())
            .role(gpui::Role::Button)
            .aria_label(format!("{}. Show it in every graph", lasting.title()))
            .absolute()
            .right_0()
            .top(px(PADDING))
            .p(px(PADDING))
            .rounded(px(6.0))
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .lit(Ground::Window)
            .on_click(cx.listener(move |page, _, _, cx| {
                page.board_single(app.clone(), cx);
                page.happened_show(&seconds, cx);
            }))
            .child(graph(lasting, color, 2.0 * GRAPH_HEIGHT - PADDING));
        Some((width, beside.into_any_element()))
    }

    /// What the page lists as still going, for a command that reads it.
    #[cfg(feature = "automation")]
    pub(super) fn lasting_report(&self) -> serde_json::Value {
        let going = self.lasting_shown().into_iter().map(|lasting| {
            serde_json::json!({
                "first": lasting.seconds.start,
                "title": lasting.title(),
                "detail": lasting.detail(),
            })
        });
        serde_json::json!(going.collect::<Vec<_>>())
    }
}

fn label(text: String) -> Div {
    let selector = format!("lasting-label:{text}");
    div()
        .debug_selector(move || selector)
        .h(px(LABEL_HEIGHT))
        .px(px(MODULE_PADDING))
        .line_height(px(LABEL_HEIGHT))
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
        .truncate()
        .child(text)
}

/// The mark of what wants the user's eye.
pub(super) fn dot() -> Div {
    div()
        .flex_shrink_0()
        .size(px(DOT))
        .rounded_full()
        .bg(rgb(ink::ALARM))
}

/// What it is, with its graph in `color` where there is room for one.
fn lasting_row(index: usize, lasting: &Lasting, color: Option<u32>) -> gpui::Stateful<Div> {
    let (title, detail) = (lasting.title(), lasting.detail());
    let label = format!("Still going, {title}, {detail}");
    let line = |color: u32| {
        div()
            .h(px(ROW_LINE))
            .line_height(px(ROW_LINE))
            .text_color(rgb(color))
    };
    let title = line(ink::TEXT)
        .flex()
        .items_center()
        .gap(px(7.0))
        .child(dot())
        .child(div().min_w_0().truncate().child(title));
    let detail = line(ink::LABEL).truncate().child(detail);
    div()
        .id(("board-lasting", index))
        .debug_selector(move || format!("board-lasting:{index}"))
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(label))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(MODULE_PADDING))
        .flex()
        .items_center()
        .gap(px(12.0))
        .focusable()
        .focus_visible(charts::focus_ring)
        .lit(Ground::Module)
        .child(div().flex_1().min_w_0().child(title).child(detail))
        .children(color.map(|color| graph(lasting, color, GRAPH_HEIGHT)))
}

/// What `lasting` read from its beginning until now, from zero to its highest.
fn graph(lasting: &Lasting, color: u32, height: f32) -> Div {
    let reads = lasting.graph.clone();
    let paint = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| graph_paint(&reads, color, bounds, window),
    );
    div()
        .flex_shrink_0()
        .w(px(GRAPH_WIDTH))
        .h(px(height))
        .child(paint.size_full())
}

fn graph_paint(reads: &[Option<f32>], color: u32, bounds: Bounds<Pixels>, window: &mut Window) {
    const LINE_WIDTH: f32 = 1.5;
    let highest = reads.iter().flatten().copied().fold(0.0, f32::max);
    let last = reads.len().saturating_sub(1).to_f32().unwrap_or(0.0);
    if highest <= 0.0 || last <= 0.0 {
        return;
    }
    let at = |(index, value): (usize, f32)| {
        let across = index.to_f32().unwrap_or(0.0) / last;
        // The line keeps its width at the top.
        let room = bounds.size.height - px(LINE_WIDTH);
        point(
            bounds.left() + bounds.size.width * across,
            bounds.bottom() - room * (value / highest),
        )
    };
    for run in runs(reads) {
        let points: Vec<Point<Pixels>> = run
            .filter_map(|index| Some(at((index, reads[index]?))))
            .collect();
        let (Some(first), Some(end)) = (points.first(), points.last()) else {
            continue;
        };
        let mut ground = PathBuilder::fill();
        let mut line = PathBuilder::stroke(px(LINE_WIDTH));
        ground.move_to(point(first.x, bounds.bottom()));
        line.move_to(*first);
        for next in &points {
            ground.line_to(*next);
            line.line_to(*next);
        }
        ground.line_to(point(end.x, bounds.bottom()));
        ground.close();
        for (path, opacity) in [(ground, GROUND_OPACITY), (line, 1.0)] {
            match path.build() {
                Ok(path) => window.paint_path(path, rgb(color).opacity(opacity)),
                Err(error) => eprintln!("Graph of what is still going: {error}"),
            }
        }
    }
}

/// The places of `reads` that were read, each run of them apart.
fn runs(reads: &[Option<f32>]) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    let read = reads.iter().enumerate().filter(|(_, read)| read.is_some());
    for (index, _) in read {
        match runs.last_mut() {
            Some(run) if run.end == index => run.end += 1,
            _ => runs.push(index..index + 1),
        }
    }
    runs
}
