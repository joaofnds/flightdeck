//! The key of a board's chart: the color and the name of each of its lines, in a row under the
//! heading, in columns under the plot or in one beside it, with the readings where they fit.
use gpui::{Context, Div, Pixels, SharedString, Stateful, div, prelude::*, px, rgb};
use recording_files::apps::KeyKind;

use super::{BOARD_TEXT_SIZE, KEY_TEXT_SIZE, LABEL_LINE, READING_GAP};
use crate::charts;
use crate::live_board::{
    Frame, KEY_BESIDE_WIDTH, KEY_ROW, Key, Keyed, MODULE_PADDING, Module, NAME_WIDTH_MIN,
    TIME_HEIGHT, ink, name_width_max, names_fit, text_width,
};
use crate::live_board_format::reads_little;
use crate::live_controls::{Ground, Lit, NameCut};
use crate::live_dashboard::{LiveDashboard, PRESS_OUTSET};
use crate::live_projection::{AppKeyed, REST_OF_MAC, owner_name};

/// What a row calls the rest of the Mac where it has no other room to name an owner.
const REST_SHORT: &str = "Rest";
const KEY_ROW_GAP: f32 = 8.0;
pub(super) const SWATCH_GAP: f32 = 5.0;
const SWATCH_WIDTH: f32 = 8.0;
pub(super) const SWATCH_LINE_WIDTH: f32 = 10.0;
/// The room between two columns of a key under its plot.
const KEY_COLUMN_GAP: f32 = 16.0;
/// The room a key under its plot keeps for a reading, about the widest it gives, such as
/// "123 MB/s", so that its columns stand still while the readings change.
const KEY_READING_WIDTH: f32 = 60.0;

/// The buttons of a graph's key are as tall as its text needs, so that it stays a line of text.
const BUTTON_HEIGHT: f32 = 20.0;
const BUTTON_PADDING: f32 = 6.0;
const BUTTON_GAP: f32 = 6.0;

/// A line of a chart as its key names it.
#[derive(Clone)]
pub(super) struct KeyText {
    pub(super) name: String,
    pub(super) color: u32,
    /// Whether it sums several layers, each in a color of its own.
    pub(super) sums: bool,
    /// Whether it stands for every owner of a stack that the key does not name, or for no owner.
    pub(super) remains: bool,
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
            Swatch::Area | Swatch::Several => SWATCH_WIDTH,
            Swatch::Line => SWATCH_LINE_WIDTH,
        };
        let room = f32::from(width) - 2.0 * MODULE_PADDING + KEY_ROW_GAP;
        let text = |text: &str| text_width(text, KEY_TEXT_SIZE);
        let beside = swatch + SWATCH_GAP + KEY_ROW_GAP;
        let keys = key_folded(keys, (beside, room));
        let names: Vec<f32> = keys.iter().map(|key| text(&key.name)).collect();
        // A short chart by App has room for the names alone.
        let readable = match keyed {
            Keyed::Stacked(_) | Keyed::Singled => 0,
            _ => keys.len(),
        };
        let read: Vec<f32> = keys[..readable]
            .iter()
            .map(|key| text(&key.reading) + SWATCH_GAP)
            .collect();
        let (shown, name_max, readings) = key_fit_counted(&names, &read, (beside, room));
        let name_max = px(name_max);
        // A layer no name stands for would look like one of those named beside it.
        let more = (shown < keys.len()).then(|| {
            let selector = format!("board-key-more:{chart}");
            div()
                .debug_selector(move || selector)
                .text_color(rgb(ink::LABEL))
                .child(names_left_out(keys.len() - shown))
        });

        key_row()
            // What the row cuts off starts past the ground of its first name.
            .left(px(MODULE_PADDING - PRESS_OUTSET))
            .pl(px(PRESS_OUTSET))
            .overflow_hidden()
            .gap(px(KEY_ROW_GAP))
            .children(keys[..shown].iter().enumerate().map(|(place, key)| {
                if place < readings {
                    key_with_reading(chart, key, (shape, name_max)).into_any_element()
                } else {
                    let inline = key_inline(key, (shape, name_max));
                    self.board_single_press(inline, key_press(key), cx)
                }
            }))
            .children(more)
    }

    /// What names the lines of `chart`, where `frame` gives its key room.
    pub(super) fn board_key(
        &self,
        chart: &str,
        (keys, keyed): (&[KeyText], Keyed),
        (frame, width): (&Frame, Pixels),
        cx: &Context<Self>,
    ) -> Option<Div> {
        let row = |(place, key): (usize, &KeyText), columns: &[f32]| {
            let swatch = key_swatch(key, Swatch::Area);
            let named = named_reading((&key.name, key.color, swatch), key.reading.clone())
                .debug_selector(|| key_selector(chart, key))
                .h(px(KEY_ROW));
            let column = div().w(px(columns[place % columns.len()]));
            column.child(self.board_single_press(named, key_press(key), cx))
        };
        let rows = |columns: Vec<f32>| {
            let keys = keys.iter().enumerate();
            keys.map(move |key| row(key, &columns))
        };
        if let (Keyed::Singled, [key]) = (keyed, keys) {
            return self.board_key_singled(chart, key, frame, cx);
        }
        match frame.key {
            Key::None => None,
            Key::Row if keyed == Keyed::Cores => Some(cores_key()),
            Key::Row => Some(self.board_key_row(chart, (keys, keyed), width, cx)),
            Key::Below { columns } => {
                let names: Vec<f32> = keys
                    .iter()
                    .map(|key| text_width(&key.name, BOARD_TEXT_SIZE))
                    .collect();
                let room = f32::from(width) - 2.0 * MODULE_PADDING;
                let columns = key_columns(&names, columns, room);
                let below = key_below(frame).flex_wrap().gap_x(px(KEY_COLUMN_GAP));
                Some(below.children(rows(columns)))
            }
            Key::Beside => Some(key_beside(frame).children(rows(vec![KEY_BESIDE_WIDTH]))),
        }
    }

    /// The key of `chart` while it draws `key` alone, which a press on it ends.
    fn board_key_singled(
        &self,
        chart: &str,
        key: &KeyText,
        frame: &Frame,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let place = match frame.key {
            Key::None => return None,
            Key::Row => key_row(),
            Key::Below { .. } => key_below(frame).h(px(KEY_ROW)).items_center(),
            Key::Beside => key_beside(frame).h(px(KEY_ROW)).flex().items_center(),
        };
        // The one card of a process opens from the first graph that draws it.
        let first = self
            .board_singled_first()
            .is_some_and(|first| first == *chart);
        let details = first.then(|| self.board_single_details_button(cx));
        let place = place
            .child(Self::board_single_end_button(chart, key, cx))
            .children(details.flatten());
        Some(place)
    }

    /// The first graph of the dashboard shown that draws what is singled out alone.
    fn board_singled_first(&self) -> Option<SharedString> {
        let modules = self.board_modules();
        let mut graphs = modules.into_iter().filter_map(|(module, _)| match module {
            Module::Chart(id) => Some(id),
            _ => None,
        });
        graphs.find(|id| self.board_singles(id))
    }

    /// What names the App or process `chart` draws alone, as `key` does, and ends that.
    fn board_single_end_button(chart: &str, key: &KeyText, cx: &Context<Self>) -> Stateful<Div> {
        let selector = format!("board-single-end:{chart}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(gpui::Role::Button)
            .aria_label(format!("Only {} in the graphs. Show every App", key.name))
            .min_w_0()
            .h(px(BUTTON_HEIGHT))
            .px(px(BUTTON_PADDING))
            // The swatch keeps the place it has in the key of a stack.
            .ml(px(-BUTTON_PADDING))
            .flex()
            .items_center()
            .gap(px(BUTTON_GAP))
            .rounded(px(4.0))
            .lit(Ground::Module)
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .text_color(rgb(ink::VALUE))
            .on_click(cx.listener(|page, _, _, cx| {
                page.board_single_end(cx);
            }))
            .child(swatch_area(key.color))
            .child(div().min_w_0().name_cut().child(key.name.clone()))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(14.0))
                    .text_color(rgb(ink::LABEL))
                    .child("×"),
            )
    }

    /// What opens the card of the process singled out, none where none is.
    fn board_single_details_button(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let singled = self.board_singled()?;
        if singled.0 != KeyKind::Process {
            return None;
        }
        let name = owner_name(singled.0, &singled.1);
        let button = div()
            .id("board-single-details")
            .debug_selector(|| "board-single-details".into())
            .role(gpui::Role::Button)
            .aria_label(format!("Details of {name}"))
            .flex_shrink_0()
            .h(px(BUTTON_HEIGHT))
            .px(px(BUTTON_PADDING))
            .flex()
            .items_center()
            .rounded(px(4.0))
            .lit(Ground::Module)
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .text_color(rgb(ink::VALUE))
            .on_click(cx.listener(|page, _, window, cx| {
                page.board_single_details(window, cx);
            }))
            .child("Details");
        Some(button)
    }
}

/// Where the key stands under the plot of `frame`.
fn key_below(frame: &Frame) -> Div {
    div()
        .absolute()
        .left(px(MODULE_PADDING))
        .right(px(MODULE_PADDING - 1.0))
        .top(frame.plot.bottom() + px(TIME_HEIGHT))
        .flex()
}

/// Where the key stands beside the plot of `frame`.
fn key_beside(frame: &Frame) -> Div {
    div()
        .absolute()
        .right(px(MODULE_PADDING))
        .top(frame.plot.top() - px(LABEL_LINE / 2.0))
        .w(px(KEY_BESIDE_WIDTH))
}

/// How many of the lines `names` wide a row of `room` names, the widest a name may stand, and how
/// many of them, from the first, have the room for a reading `readings` wide too. Each stands with
/// its swatch and the gap after it, `beside`. The tooltip has the readings too, and a line has its
/// name nowhere else, so the readings go before a name does, the last first.
fn key_fit(names: &[f32], readings: &[f32], (beside, room): (f32, f32)) -> (usize, f32, usize) {
    let read = (1..=readings.len()).rev().find_map(|read| {
        let reading = |place: usize| readings.get(place).filter(|_| place < read);
        let beside: Vec<f32> = (0..names.len())
            .map(|place| beside + reading(place).copied().unwrap_or(0.0))
            .collect();
        let (shown, name_max) = names_fit(names, &beside, room, NAME_WIDTH_MIN);
        (shown == names.len()).then_some((shown, name_max, read))
    });
    read.unwrap_or_else(|| {
        let (shown, name_max) = names_fit(names, &vec![beside; names.len()], room, NAME_WIDTH_MIN);
        (shown, name_max, 0)
    })
}

/// `keys` as a row of `room` has them, each with what stands `beside` its name. Where a stack has
/// more owners named than fit, the last of them join those the key has one line for, so that the
/// row still names every color of the plot.
fn key_folded(keys: &[KeyText], (beside, room): (f32, f32)) -> Vec<KeyText> {
    let owners = keys.iter().take_while(|key| !key.remains).count();
    let (named, remaining) = keys.split_at(owners);
    if named.is_empty() || remaining.is_empty() {
        return keys.to_vec();
    }
    let short: Vec<KeyText> = remaining.iter().map(key_short).collect();
    let fits = |remaining: &[KeyText]| key_owners_fit(named, remaining, (beside, room));
    let whole = fits(remaining).filter(|count| *count > 0);
    let folded = whole.map(|count| (count, remaining));
    let folded = folded.or_else(|| Some((fits(&short)?.min(1), &short[..])));
    let Some((count, remaining)) = folded else {
        return keys.to_vec();
    };

    let mut folded = [&named[..count], remaining].concat();
    if count == owners {
        return folded;
    }
    let others = &mut folded[count];
    others.sums = true;
    // It read what those the key names in more room did not, which this row says of nobody.
    others.reading.clear();
    folded
}

/// `key` by the shortest name that still says what it stands for.
fn key_short(key: &KeyText) -> KeyText {
    let mut short = key.clone();
    if short.name == REST_OF_MAC {
        short.name = REST_SHORT.into();
    }
    short
}

/// How many of the owners `named`, from the first, stand in a row of `room` with `remaining` whole
/// after them. None where not even those fit.
fn key_owners_fit(
    named: &[KeyText],
    remaining: &[KeyText],
    (beside, room): (f32, f32),
) -> Option<usize> {
    let width = |key: &KeyText| text_width(&key.name, KEY_TEXT_SIZE);
    let longest = remaining.iter().map(width).fold(0.0, f32::max);
    let fits = |count: &usize| {
        let shown = named[..*count].iter().chain(remaining);
        let widths: Vec<f32> = shown.map(width).collect();
        let (fit, name_max) = names_fit(&widths, &vec![beside; widths.len()], room, NAME_WIDTH_MIN);
        fit == widths.len() && name_max >= longest
    };
    (0..=named.len()).rev().find(fits)
}

/// As `key_fit`, with room for the count of the names left out where the row has none for all.
fn key_fit_counted(
    names: &[f32],
    readings: &[f32],
    (beside, room): (f32, f32),
) -> (usize, f32, usize) {
    let fit = key_fit(names, readings, (beside, room));
    let left_out = names.len() - fit.0;
    if left_out == 0 {
        return fit;
    }
    let count = text_width(&names_left_out(left_out), KEY_TEXT_SIZE) + KEY_ROW_GAP;
    key_fit(names, &[], (beside, room - count))
}

fn names_left_out(count: usize) -> String {
    format!("+{count}")
}

/// How wide each of `columns` columns stands in a key of `room`, whose lines `names` wide go row by
/// row: enough for its longest name, the longest of all cut first, with the room left shared.
fn key_columns(names: &[f32], columns: u16, room: f32) -> Vec<f32> {
    let count = usize::from(columns);
    let longest = |column: usize| {
        let names = names.iter().skip(column).step_by(count);
        names.copied().fold(0.0, f32::max)
    };
    let widths: Vec<f32> = (0..count).map(longest).collect();
    let gaps = KEY_COLUMN_GAP * f32::from(columns - 1);
    let beside = SWATCH_WIDTH + 2.0 * READING_GAP + KEY_READING_WIDTH;
    let room = room - gaps - beside * f32::from(columns);
    let name_max = name_width_max(&widths, room);
    let widths: Vec<f32> = widths.iter().map(|width| width.min(name_max)).collect();
    let left = (room - widths.iter().sum::<f32>()).max(0.0) / f32::from(columns);
    let widths = widths.into_iter();
    widths.map(|width| beside + width + left).collect()
}

/// The row under a chart's heading, which holds its key.
fn key_row() -> Div {
    div()
        .absolute()
        .left(px(MODULE_PADDING))
        .right(px(MODULE_PADDING))
        .top(px(30.0))
        .h(px(LABEL_LINE))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_size(px(KEY_TEXT_SIZE))
}

/// What the colors of the cores mean, from a core at rest to one that was busy all the time.
fn cores_key() -> Div {
    let label = |text: &'static str| div().text_color(rgb(ink::LABEL)).child(text);
    let shades = [0.0, 25.0, 50.0, 75.0, 100.0].map(|percent| {
        div()
            .size(px(SWATCH_WIDTH))
            .bg(rgb(charts::cores::core_color(percent)))
    });
    key_row()
        .overflow_hidden()
        .debug_selector(|| "board-key:cores".into())
        .gap(px(SWATCH_GAP))
        .child(label("0%"))
        .child(div().flex().gap(px(1.0)).children(shades))
        .child(label("100%"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Swatch {
    Area,
    Line,
    /// Of layers in as many colors.
    Several,
}

/// The colors a swatch of several layers shows, by its quarters, the last that of the layer which
/// draws the smallest together.
const SEVERAL: [[u32; 2]; 2] = [[0x005f_a1f3, 0x00e6_b55d], [0x006c_c185, ink::OTHER_APPS]];

/// The swatch of `key`, which is `shape` where it stands for one line.
fn key_swatch(key: &KeyText, shape: Swatch) -> Swatch {
    if key.sums { Swatch::Several } else { shape }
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

/// The swatch of a line in `color`.
pub(super) fn swatch_line(color: u32) -> Div {
    swatch(color, Swatch::Line)
}

fn swatch(color: u32, shape: Swatch) -> Div {
    if shape == Swatch::Several {
        let quarter = |color: &u32| div().flex_1().bg(rgb(*color));
        let row = |row: &[u32; 2]| div().flex_1().flex().children(row.iter().map(quarter));
        return div()
            .flex_shrink_0()
            .size(px(SWATCH_WIDTH))
            .flex()
            .flex_col()
            .rounded(px(2.0))
            .overflow_hidden()
            .children(SEVERAL.iter().map(row));
    }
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
        .when(color == ink::REST_OF_MAC, |swatch| {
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
        .child(swatch(key.color, key_swatch(key, shape)))
        .child(
            div()
                .max_w(name_max)
                .name_cut()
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
        .text_color(rgb(if reads_little(&key.reading) {
            ink::LABEL
        } else {
            ink::VALUE
        }))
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
                .name_cut()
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

#[cfg(test)]
#[path = "live_board_key_tests.rs"]
mod tests;
