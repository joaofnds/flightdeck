//! The module of This Mac: its facts at the second the page shows, in as many columns as it has
//! room for.
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, IntoElement, Pixels, ScrollWheelEvent, div, prelude::*, px, rgb,
    uniform_list,
};
use num_traits::ToPrimitive;

use super::board_view::module_heading;
use super::edit_view::REMOVE_ROOM;
use crate::live_board::{MODULE_PADDING, ink};
use crate::live_board_table::{rows_fade, rows_go_on, rows_keep_wheel};
use crate::live_dashboard::LiveDashboard;
use crate::live_this_mac::{Fact, facts};

pub(crate) const THIS_MAC_TITLE: &str = "This Mac";

const TOP: f32 = 32.0;
const ROW_HEIGHT: f32 = 21.0;
/// The least room a column takes, and what stands between two.
const COLUMN_WIDTH_MIN: f32 = 205.0;
const COLUMN_GAP: f32 = 28.0;
/// Between a fact's name and its reading.
const NAME_GAP: f32 = 8.0;

impl LiveDashboard {
    /// The module of the Mac's facts, in a module `width` wide.
    pub(super) fn this_mac(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let room = f32::from(width) - 2.0 * MODULE_PADDING + COLUMN_GAP;
        let columns = (room / (COLUMN_WIDTH_MIN + COLUMN_GAP)).floor().to_usize();
        let columns = columns.unwrap_or(1).max(1);
        // The facts wait for the first reading, as the graphs do.
        let facts: Rc<[Fact]> = match self.files_summary() {
            Some(summary) => Rc::from(facts(summary)),
            None => Rc::from([]),
        };
        let count = facts.len().div_ceil(columns);
        let rows = uniform_list(
            "board-this-mac-rows",
            count,
            cx.processor(move |_, range: Range<usize>, _, _| {
                let rows = range.map(|row| {
                    let cells = facts.iter().skip(row).step_by(count).map(cell);
                    let blank = columns - facts.iter().skip(row).step_by(count).count();
                    div()
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .px(px(MODULE_PADDING))
                        .flex()
                        .gap(px(COLUMN_GAP))
                        .children(cells)
                        // A column that ends higher keeps its room.
                        .children((0..blank).map(|_| div().flex_1()))
                });
                rows.collect()
            }),
        )
        .track_scroll(&self.board.this_mac)
        .size_full();

        div()
            .size_full()
            .child(
                module_heading(THIS_MAC_TITLE)
                    .when(self.edit().is_some(), |heading| {
                        heading.right(px(REMOVE_ROOM))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(ink::VALUE))
                            .child(self.board_when()),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(TOP))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .on_scroll_wheel(cx.listener(
                        |page: &mut Self, event: &ScrollWheelEvent, window, cx| {
                            rows_keep_wheel(&page.board.this_mac, event, window, cx);
                        },
                    ))
                    .child(rows),
            )
            .children(rows_go_on(&self.board.this_mac).then(rows_fade))
            .into_any_element()
    }

    /// What the module says, for a command that reads it.
    #[cfg(feature = "automation")]
    pub(super) fn this_mac_report(&self) -> serde_json::Value {
        let facts = self.files_summary().map(|summary| {
            let facts = facts(summary).into_iter();
            facts
                .map(|(name, reading)| serde_json::json!({"name": name, "reading": reading}))
                .collect::<Vec<_>>()
        });
        serde_json::json!(facts)
    }
}

fn cell((name, reading): &Fact) -> Div {
    let selector = format!("board-fact:{name}:{reading}");
    div()
        .debug_selector(move || selector)
        .flex_1()
        .min_w_0()
        .flex()
        .gap(px(NAME_GAP))
        .line_height(px(ROW_HEIGHT))
        .whitespace_nowrap()
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(ink::LABEL))
                .child(*name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_color(rgb(ink::VALUE))
                .child(reading.clone()),
        )
}
