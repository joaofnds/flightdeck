//! The key of a board's chart: the color and the name of each of its lines, in a row under the
//! heading, in columns under the plot or in one beside it, with the readings where they fit.
use gpui::{Context, Div, Pixels, div, prelude::*, px, rgb};

use super::{KEY_TEXT_SIZE, LABEL_LINE, READING_GAP};
use crate::live_board::{
    Frame, KEY_BESIDE_WIDTH, KEY_ROW, Key, Keyed, MODULE_PADDING, TIME_HEIGHT, ink, names_fit,
    text_width,
};
use crate::live_board_format::reads_little;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::AppKeyed;

const KEY_ROW_GAP: f32 = 8.0;
const SWATCH_GAP: f32 = 5.0;
const SWATCH_WIDTH: f32 = 8.0;
const SWATCH_LINE_WIDTH: f32 = 10.0;

/// A line of a chart as its key names it.
pub(super) struct KeyText {
    pub(super) name: String,
    pub(super) color: u32,
    pub(super) reading: String,
    /// The App it names, none for a line of the Mac, of several Apps or of programs.
    pub(super) app: Option<AppKeyed>,
}

impl LiveDashboard {
    /// The names of a chart's lines in one row under its heading.
    fn board_key_row(
        &self,
        chart: &str,
        (keys, keyed): (&[KeyText], Keyed),
        width: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let shape = swatch_of(keyed);
        let swatch = match shape {
            Swatch::Area => SWATCH_WIDTH,
            Swatch::Line => SWATCH_LINE_WIDTH,
        };
        let room = f32::from(width) - 2.0 * MODULE_PADDING + KEY_ROW_GAP;
        let text = |text: &str| text_width(text, KEY_TEXT_SIZE);
        let names: Vec<f32> = keys.iter().map(|key| text(&key.name)).collect();
        let beside = swatch + SWATCH_GAP + KEY_ROW_GAP;
        let read = keys.iter().map(|key| text(&key.reading) + SWATCH_GAP);
        let read: Vec<f32> = read.map(|reading| reading + beside).collect();
        // A short chart by App has room for the names alone. The tooltip has the readings too, and
        // a line has its name nowhere else, so the readings go before a name does.
        let read = names_fit(&names, &read, room);
        let readings = !matches!(keyed, Keyed::Stacked(_) | Keyed::Singled) && read.0 == keys.len();
        let (shown, name_max) = if readings {
            read
        } else {
            names_fit(&names, &vec![beside; names.len()], room)
        };
        let name_max = px(name_max);

        div()
            .absolute()
            .left(px(MODULE_PADDING))
            .right(px(MODULE_PADDING))
            .top(px(30.0))
            .h(px(LABEL_LINE))
            .flex()
            .gap(px(KEY_ROW_GAP))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(KEY_TEXT_SIZE))
            .children(keys[..shown].iter().map(|key| {
                if readings {
                    key_with_reading(chart, key, (shape, name_max)).into_any_element()
                } else {
                    let inline = key_inline(key, (shape, name_max));
                    self.board_single_press(inline, key_press(key), cx)
                }
            }))
    }

    /// What names the lines of `chart`, where `frame` gives its key room.
    pub(super) fn board_key(
        &self,
        chart: &str,
        (keys, keyed): (&[KeyText], Keyed),
        (frame, width): (&Frame, Pixels),
        cx: &Context<Self>,
    ) -> Option<Div> {
        let rows = |wide: Pixels| {
            keys.iter().map(move |key| {
                let named =
                    named_reading((&key.name, key.color, Swatch::Area), key.reading.clone())
                        .debug_selector(|| key_selector(chart, key))
                        .w(wide)
                        .h(px(KEY_ROW));
                self.board_single_press(named, key_press(key), cx)
            })
        };
        match frame.key {
            Key::None => None,
            Key::Row => Some(self.board_key_row(chart, (keys, keyed), width, cx)),
            Key::Below { columns } => {
                let gap = 16.0;
                let gaps = gap * f32::from(columns - 1);
                let column = (width - px(2.0 * MODULE_PADDING + gaps)) / f32::from(columns);
                Some(
                    div()
                        .absolute()
                        .left(px(MODULE_PADDING))
                        .right(px(MODULE_PADDING - 1.0))
                        .top(frame.plot.bottom() + px(TIME_HEIGHT))
                        .flex()
                        .flex_wrap()
                        .gap_x(px(gap))
                        .children(rows(column)),
                )
            }
            Key::Beside => Some(
                div()
                    .absolute()
                    .right(px(MODULE_PADDING))
                    .top(frame.plot.top() - px(LABEL_LINE / 2.0))
                    .w(px(KEY_BESIDE_WIDTH))
                    .children(rows(px(KEY_BESIDE_WIDTH))),
            ),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Swatch {
    Area,
    Line,
}

pub(super) fn swatch_of(keyed: Keyed) -> Swatch {
    match keyed {
        Keyed::Crossing(_) | Keyed::Alone => Swatch::Line,
        Keyed::Singled
        | Keyed::Stacked(_)
        | Keyed::Layered
        | Keyed::Mirrored
        | Keyed::States
        | Keyed::Cores => Swatch::Area,
    }
}

/// The swatch of what `color` fills, as in a table.
pub(in super::super) fn swatch_area(color: u32) -> Div {
    swatch(color, Swatch::Area)
}

fn swatch(color: u32, shape: Swatch) -> Div {
    if shape == Swatch::Line {
        return div()
            .flex_shrink_0()
            .w(px(SWATCH_LINE_WIDTH))
            .h(px(2.0))
            .rounded(px(1.0))
            .bg(rgb(color));
    }

    div()
        .flex_shrink_0()
        .size(px(SWATCH_WIDTH))
        .rounded(px(2.0))
        .bg(rgb(color))
        // A dark layer needs an outline to be found on the module's own dark.
        .when(color == ink::NO_APP, |swatch| {
            swatch.border_1().border_color(rgb(ink::LABEL))
        })
}

fn key_inline(key: &KeyText, (shape, name_max): (Swatch, Pixels)) -> Div {
    let selector = format!("board-key:{}:{}", key.name, key.reading);
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(SWATCH_GAP))
        .child(swatch(key.color, shape))
        .child(
            div()
                .max_w(name_max)
                .truncate()
                .text_color(rgb(ink::LABEL))
                .child(key.name.clone()),
        )
}

/// What a press on `key` is known by, and the App it singles out.
fn key_press(key: &KeyText) -> (String, &str, Option<AppKeyed>) {
    (
        format!("board-key-{}", key.name),
        &key.name,
        key.app.clone(),
    )
}

/// What a test finds the reading of `key` in the key of `chart` by.
fn key_selector(chart: &str, key: &KeyText) -> String {
    format!("board-key-reading:{chart}:{}:{}", key.name, key.reading)
}

fn key_with_reading(chart: &str, key: &KeyText, look: (Swatch, Pixels)) -> Div {
    let reading = div()
        .flex_shrink_0()
        .text_color(rgb(ink::VALUE))
        .child(key.reading.clone());
    key_inline(key, look)
        .debug_selector(|| key_selector(chart, key))
        .child(reading)
}

/// A name with its color at the left of a row and its reading at the right.
pub(super) fn named_reading((name, color, shape): (&str, u32, Swatch), reading: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(READING_GAP))
        .child(swatch(color, shape))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(ink::VALUE))
                .child(name.to_owned()),
        )
        .child(
            div()
                .flex_shrink_0()
                .when(reads_little(&reading), |quiet| {
                    quiet.text_color(rgb(ink::LABEL))
                })
                .child(reading),
        )
}
