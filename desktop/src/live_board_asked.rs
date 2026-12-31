//! What a board says and marks where programs asked for more memory than the Mac has. A graph by
//! App ends at what the Mac has in use until its layers pass all the Mac has. From then on it ends
//! at what they asked for.
use gpui::{Bounds, Div, Pixels, Window, canvas, div, fill, point, prelude::*, px, rgb, size};

use super::{BOARD_TEXT_SIZE, keyed};
use crate::charts::{self, Scale};
use crate::data::Panel;
use crate::live_board::{Keyed, ink, text_width};
use crate::live_board_format::ChartFormat;
use crate::live_dashboard::LiveDashboard;
use crate::live_plot::Look;

/// What the card calls the line a graph then ends at.
pub(super) const ASKED_FOR: &str = "Asked for";
/// The room the name of the line needs above it and below.
const LABEL_HEIGHT: f32 = 18.0;
const LABEL_PADDING: f32 = 5.0;
const LABEL_LEFT: f32 = 6.0;
const DASH: f32 = 5.0;
const DASH_GAP: f32 = 4.0;
const DASH_THICKNESS: f32 = 1.5;
/// How far the dark under the dashes reaches past them, which parts them from any layer.
const DASH_SHADE: f32 = 1.0;
/// The most dashes a line has, well past those a plot across the widest screen takes.
const DASHES_MAX: u16 = 2_048;

/// A reading of the memory programs asked for, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AskedText {
    pub(super) asked: String,
    /// How much more that is than the Mac has, none where it is not.
    pub(super) more: Option<String>,
}

impl AskedText {
    /// What `value` says where the Mac has `installed`, taken `when`, which is empty where the
    /// graph does not say.
    pub(super) fn of(
        format: ChartFormat,
        (value, installed): (f32, f32),
        when: Option<&str>,
    ) -> Self {
        let reading = format.reading(Some(value));
        let asked = match when {
            Some(when) => format!("{reading} asked for {when}"),
            None => format!("{reading} asked for"),
        };
        // From the reading as it is said, so that the three numbers add up.
        let more = value.round() - installed;
        let more = (more >= 1.0).then(|| format.format.limit(more));
        Self {
            asked,
            more: more.map(|more| format!("{more} more than fits")),
        }
    }

    /// Both parts where they are no wider than `room`, or the first alone.
    pub(super) fn within(self, room: impl Fn(&str) -> bool) -> String {
        let whole = self.clone().whole();
        if room(&whole) { whole } else { self.asked }
    }

    pub(super) fn whole(self) -> String {
        match self.more {
            Some(more) => format!("{}, {more}", self.asked),
            None => self.asked,
        }
    }
}

impl LiveDashboard {
    /// All the Mac has of what the stack `panel` draws, where its axis reaches past that.
    pub(crate) fn board_passed(&self, panel: &Panel) -> Option<f32> {
        if !matches!(keyed(panel), Keyed::Stacked(_)) {
            return None;
        }
        // A list draws the chart small where no larger one of it stands.
        let scales = [Look::Page, Look::Mini].map(|look| self.plots.scale(&look.key(&panel.id)));
        let scale = scales.into_iter().flatten().next()?;
        panel.board.installed_within(scale)
    }

    /// What the layers of the stack `panel` add up to where each line reads `value`, none where
    /// the line it ends at has no reading.
    pub(crate) fn board_asked(panel: &Panel, value: impl Fn(usize) -> Option<f32>) -> Option<f32> {
        let whole = panel.lines.len().checked_sub(1)?;
        value(whole)?;
        Some((0..whole).filter_map(value).sum())
    }

    /// As `board_asked`, none where that is what is in use. The layers add up to no less, since the
    /// rest of the Mac is one of them, and nobody asked for that one.
    pub(super) fn board_asked_past(
        panel: &Panel,
        value: impl Fn(usize) -> Option<f32>,
    ) -> Option<f32> {
        let used = value(panel.lines.len().checked_sub(1)?)?;
        Self::board_asked(panel, value).filter(|asked| asked.round() > used.round())
    }

    /// The mark at all the Mac has over the plot of `panel`, which lies at `plot` in the box the
    /// mark is drawn in, none where the axis ends there or the chart draws nothing yet.
    pub(super) fn board_installed_mark(&self, panel: &Panel, plot: Bounds<Pixels>) -> Option<Div> {
        if panel.lines.is_empty() || self.board_awaits(&panel.id) {
            return None;
        }
        let scale = self.plots.scale(&panel.id)?;
        let installed = panel.board.installed_within(scale)?;
        let format = self.board_chart_format(panel);
        Some(installed_mark((panel, format), (installed, scale), plot))
    }

    /// The heading of the stack `panel` at its point `index` while its axis reaches past all the
    /// Mac has, and of an App alone that asked for more than that.
    pub(super) fn board_asked_text(
        &self,
        panel: &Panel,
        index: Option<usize>,
    ) -> Option<AskedText> {
        let value = |line| self.board_value(panel, line, index);
        let (asked, installed) = match keyed(panel) {
            Keyed::Stacked(_) => {
                let installed = self.board_passed(panel)?;
                (Self::board_asked_past(panel, value)?, installed)
            }
            Keyed::Singled => {
                let installed = panel.board.installed?;
                (
                    value(0).filter(|value| value.round() > installed)?,
                    installed,
                )
            }
            _ => return None,
        };
        let when = self.board_large(&panel.id).then(|| self.board_when());
        let format = self.board_chart_format(panel);
        Some(AskedText::of(format, (asked, installed), when.as_deref()))
    }
}

/// The dashes at all the Mac has, `installed`, with their name, over a plot that lies at `plot` in
/// the box they are drawn in and whose axis is `scale`.
fn installed_mark(
    (panel, format): (&Panel, ChartFormat),
    (installed, scale): (f32, Scale),
    plot: Bounds<Pixels>,
) -> Div {
    let line = plot.top() + plot.size.height * (1.0 - scale.fraction(installed));
    let label = format!("All {}", format.format.limit(installed));
    let above = line - plot.top() >= px(LABEL_HEIGHT);
    let top = if above {
        line - px(LABEL_HEIGHT)
    } else {
        line + px(2.0)
    };
    let dashes = canvas(
        |_, _, _| {},
        |bounds, (), window, _| dashes_paint(bounds, window),
    );
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(
            dashes
                .absolute()
                .left(plot.left())
                .top(line - px(2.0))
                .w(plot.size.width)
                .h(px(4.0)),
        )
        .child(
            installed_label(panel, label)
                .left(plot.left() + px(LABEL_LEFT))
                .top(top),
        )
}

/// Dashes across the middle of `bounds`, on a dark that parts them from any layer.
fn dashes_paint(bounds: Bounds<Pixels>, window: &mut Window) {
    let middle = bounds.center().y;
    let across = |left: Pixels, width: Pixels, thickness: f32| {
        Bounds::new(
            point(left, middle - px(thickness / 2.0)),
            size(width, px(thickness)),
        )
    };
    let shade = DASH_THICKNESS + 2.0 * DASH_SHADE;
    let under = across(bounds.left(), bounds.size.width, shade);
    window.paint_quad(fill(under, charts::alpha(ink::MODULE, 0.7)));
    for dash in 0..DASHES_MAX {
        let left = bounds.left() + px(f32::from(dash) * (DASH + DASH_GAP));
        if left >= bounds.right() {
            break;
        }
        let width = px(DASH).min(bounds.right() - left);
        let dash = across(left, width, DASH_THICKNESS);
        window.paint_quad(fill(dash, rgb(ink::LIMIT)));
    }
}

/// The name of the dashes over the plot of `panel`, on a dark of its own.
fn installed_label(panel: &Panel, label: String) -> Div {
    let selector = format!("board-installed:{}:{label}", panel.id);
    let width = text_width(&label, BOARD_TEXT_SIZE) + 2.0 * LABEL_PADDING;
    div()
        .debug_selector(move || selector)
        .absolute()
        .w(px(width))
        .h(px(LABEL_HEIGHT - 2.0))
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .rounded(px(3.0))
        .bg(charts::alpha(ink::MODULE, 0.85))
        .text_size(px(BOARD_TEXT_SIZE))
        .text_color(rgb(ink::LIMIT))
        .child(label)
}

#[cfg(test)]
#[path = "live_board_asked_tests.rs"]
mod tests;
