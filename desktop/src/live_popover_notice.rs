//! What stands at the top of the popover while something is wrong with the recording: what it is,
//! and a button where the user can start the recording again.
use gpui::{
    App, Context, Div, FontWeight, IndentAdjustment, LineFragment, Pixels, TextStyle, div,
    prelude::*, px, rgb,
};

use super::Popover;
use crate::chart_axes::{clock, other_day};
use crate::charts;
use crate::live_board::ink;
use crate::live_controls::action;
use crate::live_icons::{Icon, icon};
use crate::menu_bar_popover::PLOT;

pub(super) const FONT_SIZE: Pixels = px(12.0);
const LINE: Pixels = px(16.0);
/// The most lines of its title and of the words under it.
const TITLE_LINES_MAX: usize = 2;
const DETAIL_LINES_MAX: usize = 3;
const ICON: Pixels = px(16.0);
const GAP: Pixels = px(10.0);
const RETRY_WIDTH: Pixels = px(76.0);
const RETRY_HEIGHT: Pixels = px(26.0);
/// The room above the line that ends it, and between that line and the graph.
const PADDING: Pixels = px(12.0);
const RULE: Pixels = px(1.0);
/// The words of the button that starts the recording again.
const RETRY_NAME: &str = "Try again";

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub(super) struct Notice {
    title: String,
    /// What is known beyond the title, empty where that says all.
    detail: String,
    /// Whether the recording waits for the user to start it again.
    retry: bool,
}

impl Notice {
    /// Words the recording's `status`, and which second it read last where that is long before the
    /// second `now`.
    pub(super) fn new((status, retry): (String, bool), last: Option<u64>, now: u64) -> Self {
        let mut lines = status.lines();
        let first = lines.next().unwrap_or_default();
        let ends = [": ", ". "].map(|end| first.split_once(end));
        let ends = ends.into_iter().flatten();
        let (title, rest) = ends
            .min_by_key(|(title, _)| title.len())
            .unwrap_or((first, ""));
        let last = last.map(|last| format!("The last reading is from {}", dated(last, now)));
        let details = [rest].into_iter().chain(lines).map(str::to_owned);
        let details = details.chain(last).filter(|detail| !detail.is_empty());
        let details: Vec<_> = details.map(|detail| sentence(&detail)).collect();
        Self {
            title: title.trim_end_matches('.').to_owned(),
            detail: details.join(" "),
            retry,
        }
    }

    pub(super) fn retries(&self) -> bool {
        self.retry
    }

    /// How much taller it makes the popover.
    pub(super) fn height(&self, cx: &App) -> Pixels {
        self.words_height(cx) + PADDING * 2.0 + RULE
    }

    fn words_height(&self, cx: &App) -> Pixels {
        let title = lines_of(&self.title, FontWeight::SEMIBOLD, self.words_width(), cx);
        let detail = lines_of(&self.detail, FontWeight::NORMAL, self.words_width(), cx);
        let lines = title.min(TITLE_LINES_MAX) + detail.min(DETAIL_LINES_MAX);
        let words = LINE * charts::number(lines);
        if self.retry {
            words.max(RETRY_HEIGHT)
        } else {
            words
        }
    }

    fn words_width(&self) -> Pixels {
        let retry = if self.retry {
            GAP + RETRY_WIDTH
        } else {
            px(0.0)
        };
        PLOT.width - ICON - GAP - retry
    }

    pub(super) fn view(&self, cx: &Context<Popover>) -> Div {
        let retry = self.retry.then(|| {
            action(RETRY_NAME)
                .w(RETRY_WIDTH)
                .h(RETRY_HEIGHT)
                .justify_center()
                .on_click(cx.listener(|popover, _, window, cx| {
                    crate::live_launch::retry_collector(cx);
                    popover.follow_status(window, cx);
                }))
        });
        let words = div().w(self.words_width()).flex_shrink_0().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .line_clamp(TITLE_LINES_MAX)
                .text_ellipsis()
                .child(self.title.clone()),
        );
        let detail = (!self.detail.is_empty()).then(|| {
            div()
                .text_color(rgb(ink::LABEL))
                .line_clamp(DETAIL_LINES_MAX)
                .text_ellipsis()
                .child(self.detail.clone())
        });

        div()
            .debug_selector(|| "popover-notice".to_owned())
            .h(self.words_height(cx) + PADDING + RULE)
            .mb(PADDING)
            .pb(PADDING)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(GAP)
            .border_b(RULE)
            .border_color(rgb(ink::EDGE))
            .child(
                div()
                    .text_color(rgb(charts::ORANGE))
                    .child(icon(Icon::Warning)),
            )
            .child(words.children(detail))
            .children(retry)
    }
}

/// The time of `second`, with its day where that is not the day of `now`.
fn dated(second: u64, now: u64) -> String {
    let time = clock(second, false);
    match other_day(second, now) {
        Some(day) => format!("{day} {time}"),
        None => time,
    }
}

/// `words` with a capital letter and a full stop.
fn sentence(words: &str) -> String {
    let mut letters = words.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    let sentence = first.unwrap_or_default() + letters.as_str();
    if sentence.ends_with('.') {
        sentence
    } else {
        sentence + "."
    }
}

/// How many lines `words` take in a column of `width`.
fn lines_of(words: &str, weight: FontWeight, width: Pixels, cx: &App) -> usize {
    if words.is_empty() {
        return 0;
    }
    let mut font = TextStyle::default().font();
    font.weight = weight;
    let mut wrapper = cx.text_system().line_wrapper(font, FONT_SIZE);
    let words = [LineFragment::text(words)];
    let breaks = wrapper.wrap_line(&words, width, IndentAdjustment::NoIndent);
    breaks.count() + 1
}

#[cfg(test)]
#[path = "live_popover_notice_tests.rs"]
mod tests;
