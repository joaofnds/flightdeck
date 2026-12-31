//! A module that lists names with a reading each, in as many columns as it has room for.
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, IntoElement, Pixels, ScrollWheelEvent, SharedString,
    UniformListScrollHandle, div, prelude::*, px, rgb, uniform_list,
};
use num_traits::ToPrimitive;

use super::board_view::module_heading;
use super::edit_view::REMOVE_ROOM;
use crate::live_board::{MODULE_PADDING, ink};
use crate::live_board_table::{rows_fade, rows_keep_wheel, rows_scroll};
use crate::live_dashboard::LiveDashboard;
use crate::live_purpose::view::Explained;

#[cfg(test)]
#[path = "live_board_cells_tests.rs"]
mod tests;

const TOP: f32 = 32.0;
const ROW_HEIGHT: f32 = 21.0;
const COLUMN_GAP: f32 = 28.0;
/// Between a name and its reading.
const NAME_GAP: f32 = 8.0;

/// A name and what it reads.
pub(super) type Cell = (SharedString, String);

/// What such a module lists and how.
pub(super) struct Cells {
    pub(super) title: &'static str,
    /// What the heading says after the title.
    pub(super) detail: String,
    pub(super) listed: Rc<[Cell]>,
    /// What a name stands for, none where it says it all.
    pub(super) words: fn(&str) -> Option<&'static str>,
    pub(super) order: Order,
    /// The least room a column takes.
    pub(super) column_width_min: f32,
    pub(super) scroll: UniformListScrollHandle,
}

/// Which way the cells follow each other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    /// Down each of at most as many columns as there are `kinds`, so facts that belong together
    /// stand under each other, and no more columns split them.
    Down { kinds: usize, of_a_kind_max: usize },
    /// Along each row, so the first of many stand in view together.
    Across,
}

impl LiveDashboard {
    /// The module of `cells`, `width` wide.
    pub(super) fn board_cells(
        &self,
        cells: Cells,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let columns = columns(width, cells.column_width_min, cells.order);
        let count = rows(cells.listed.len(), columns, cells.order);
        let (order, listed, words) = (cells.order, cells.listed, cells.words);
        let rows = uniform_list(
            SharedString::from(format!("board-cells-{}", cells.title)),
            count,
            cx.processor(move |_, range: Range<usize>, _, _| {
                let rows = range.map(|row| {
                    let shown = |column: usize| match order {
                        Order::Down { .. } => listed.get(column * count + row),
                        Order::Across => listed.get(row * columns + column),
                    };
                    div()
                        .w_full()
                        .h(px(ROW_HEIGHT))
                        .px(px(MODULE_PADDING))
                        .flex()
                        .gap(px(COLUMN_GAP))
                        // A column that ends higher keeps its room.
                        .children((0..columns).map(|column| {
                            shown(column).map_or_else(blank, |shown| cell(shown, words(&shown.0)))
                        }))
                });
                rows.collect()
            }),
        )
        .track_scroll(&cells.scroll)
        .size_full();
        let fade = rows_fade(rows_scroll(&cells.scroll));
        let scroll = cells.scroll;

        div()
            .size_full()
            .child(
                module_heading(cells.title)
                    .when(self.edit().is_some(), |heading| {
                        heading.right(px(REMOVE_ROOM))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(ink::VALUE))
                            .child(cells.detail),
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
                        move |_: &mut Self, event: &ScrollWheelEvent, window, cx| {
                            rows_keep_wheel(&scroll, event, window, cx);
                        },
                    ))
                    .child(rows),
            )
            .child(fade)
            .into_any_element()
    }
}

/// How many columns at least `width_min` wide a module `width` wide has room for, and no more than
/// `order` may take.
fn columns(width: Pixels, width_min: f32, order: Order) -> usize {
    let room = f32::from(width) - 2.0 * MODULE_PADDING + COLUMN_GAP;
    let columns = (room / (width_min + COLUMN_GAP)).floor().to_usize();
    let columns = columns.unwrap_or(1).max(1);
    match order {
        Order::Down { kinds, .. } => columns.min(kinds),
        Order::Across => columns,
    }
}

/// How many rows `count` cells take in `columns`. A column for each kind is as tall as the longest,
/// so that one with fewer facts moves none of the others.
fn rows(count: usize, columns: usize, order: Order) -> usize {
    match order {
        Order::Down {
            kinds,
            of_a_kind_max,
        } if columns == kinds => {
            assert!(count <= kinds * of_a_kind_max);
            of_a_kind_max
        }
        Order::Down { .. } | Order::Across => count.div_ceil(columns),
    }
}

fn blank() -> AnyElement {
    div().flex_1().into_any_element()
}

fn cell((name, reading): &Cell, says: Option<&'static str>) -> AnyElement {
    let selector = format!("board-fact:{name}:{reading}");
    div()
        .id(name.clone())
        .explained_in(name.clone(), says)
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
                .child(name.clone()),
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
        .into_any_element()
}
