//! The board's layout and colors, and the columns of its table. A board shows the whole Mac on
//! one page, so its modules stand close together.
use std::cmp::{Ordering, Reverse};
use std::sync::Arc;

use gpui::{Bounds, FontFeatures, Pixels, SharedString, Size, point, px, size};
use num_traits::ToPrimitive;

use crate::live_board_format::{Format, count, decimal_bytes, two_digits, whole};
use crate::live_projection::{BoardApp, TableList};

/// The colors of a board. Color is for what was read, so the board itself takes none.
pub(crate) mod ink {
    pub(crate) const WINDOW: u32 = 0x000b_0d11;
    pub(crate) const MODULE: u32 = 0x0014_161b;
    pub(crate) const RAISED: u32 = 0x001f_2229;
    pub(crate) const SELECTED: u32 = 0x002b_2f38;
    pub(crate) const HAIRLINE: u32 = 0x0023_262d;
    pub(crate) const EDGE: u32 = 0x0034_3841;
    pub(crate) const TEXT: u32 = 0x00f1_f2f5;
    pub(crate) const VALUE: u32 = 0x00c3_c7d0;
    pub(crate) const LABEL: u32 = 0x0097_9ca8;
    pub(crate) const LIVE: u32 = 0x004c_c38a;
    pub(crate) const OTHER_APPS: u32 = 0x0070_737a;
    pub(crate) const REST_OF_MAC: u32 = 0x0045_4a55;
    /// What wants the user's eye.
    pub(crate) const ALARM: u32 = 0x00e9_a23b;
    /// All the Mac has of something, on a graph that reaches past it.
    pub(crate) const LIMIT: u32 = 0x00e9_c07a;

    /// The clearest color that looks as `ink` over the window's own, so what lies under it shows
    /// through.
    pub(crate) fn over_window(ink: u32) -> gpui::Rgba {
        let (window, ink) = (gpui::rgb(WINDOW), gpui::rgb(ink));
        let channels = [(window.r, ink.r), (window.g, ink.g), (window.b, ink.b)];
        let shares = channels.map(|(under, over)| (over - under) / (1.0 - under));
        let opacity = shares.into_iter().fold(0.0, f32::max);
        assert!(opacity > 0.0);
        let [r, g, b] = channels.map(|(under, over)| under + (over - under) / opacity);
        gpui::Rgba {
            r,
            g,
            b,
            a: opacity,
        }
    }
}

pub(crate) const COLUMNS: u16 = 12;
/// The most rows a module takes.
pub(crate) const ROWS_MAX: u16 = 24;
/// The last row a module may end on, so a page has an end.
pub(crate) const ROW_LAST: u16 = 240;
pub(crate) const ROW_PITCH: f32 = 30.0;
pub(crate) const GAP: f32 = 8.0;
pub(crate) const PAGE_PADDING: f32 = 12.0;
/// The least live window, which macOS holds the window to. Every page is whole in it, and half of
/// the narrowest display of a Mac laptop is as wide.
pub(crate) const WINDOW_SIZE_MIN: Size<Pixels> = size(px(720.0), px(480.0));
/// The window's width under which the modules flow in two columns, since a quarter of a narrower
/// one leaves a chart no room.
pub(crate) const FLOW_WIDTH: f32 = 1000.0;
const FLOW_TABLE_ROWS: u16 = 12;

/// What one module shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Module {
    /// The chart of that id.
    Chart(SharedString),
    Apps,
    /// The Simple page's list of the Mac's parts.
    Parts,
    /// What the Simple page says of the part it shows.
    Answer,
    /// Where what the Mac used of one part went, by App and by the busiest App's programs.
    Flow,
    /// The stretches of the range in which something stood out.
    Happened,
    /// What the Mac is, and its readings that are one number.
    ThisMac,
    /// What every temperature sensor reads.
    Sensors,
    /// How many times each thing that stands out came back, over a day or a week.
    Repeats,
}

/// A module's place in the board's grid, in columns and rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) column: u16,
    pub(crate) row: u16,
    pub(crate) columns: u16,
    pub(crate) rows: u16,
}

pub(crate) type Placed = (Module, Place);

pub(crate) const fn place(column: u16, row: u16, columns: u16, rows: u16) -> Place {
    Place {
        column,
        row,
        columns,
        rows,
    }
}

impl Place {
    pub(crate) fn overlaps(self, other: Self) -> bool {
        self.column < other.column + other.columns
            && other.column < self.column + self.columns
            && self.row < other.row + other.rows
            && other.row < self.row + self.rows
    }
}

/// Whether a module `height` tall has room to name its lines apart from its heading.
pub(crate) fn tall(height: Pixels) -> bool {
    height >= px(KEY_HEIGHT_MIN)
}

/// The `wide` board's modules in a window `width` wide.
pub(crate) fn modules(wide: &[Placed], width: Pixels) -> Vec<Placed> {
    if width >= px(FLOW_WIDTH) {
        return wide.to_vec();
    }

    let mut placed = Vec::with_capacity(wide.len());
    let (mut column, mut row, mut tallest) = (0, 0, 0);
    for (module, wide) in wide {
        let columns = if wide.columns > COLUMNS / 3 {
            COLUMNS
        } else {
            COLUMNS / 2
        };
        let rows = match module {
            Module::Apps => FLOW_TABLE_ROWS,
            Module::Chart(_)
            | Module::Parts
            | Module::Answer
            | Module::Flow
            | Module::Happened
            | Module::ThisMac
            | Module::Sensors
            | Module::Repeats => wide.rows,
        };
        if column + columns > COLUMNS {
            row += tallest;
            (column, tallest) = (0, 0);
        }
        placed.push((module.clone(), place(column, row, columns, rows)));
        column += columns;
        tallest = tallest.max(rows);
    }
    placed
}

/// The most a board's rows grow to fill the window, past which its graphs stand taller than they
/// read well.
const ROW_GROWTH_MAX: f32 = 2.0;

/// How far apart the columns and the rows of a board stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Grid {
    column: f32,
    row: f32,
}

impl Grid {
    /// The grid of a board `width` wide on which the user arranges its modules.
    pub(crate) fn of(width: Pixels) -> Self {
        let gaps = f32::from(COLUMNS - 1) * GAP;
        let column = (f32::from(width) - 2.0 * PAGE_PADDING - gaps) / f32::from(COLUMNS);
        Self {
            column: column + GAP,
            row: ROW_PITCH,
        }
    }

    /// The grid on which `modules` reach the end of `room`, where the rows they were arranged on
    /// would leave it empty.
    pub(crate) fn filling(room: gpui::Size<Pixels>, modules: &[Placed]) -> Self {
        let rows = f32::from(rows_end(modules).max(1));
        let row = (f32::from(room.height) - PAGE_PADDING + GAP) / rows;
        Self {
            row: row.clamp(ROW_PITCH, ROW_PITCH * ROW_GROWTH_MAX),
            ..Self::of(room.width)
        }
    }

    pub(crate) fn cell(self) -> gpui::Size<Pixels> {
        size(px(self.column), px(self.row))
    }

    /// Where the module at `place` stands. Its top and its bottom lie on whole points, so that
    /// the edges and the text of a row stay sharp.
    pub(crate) fn bounds(self, place: Place) -> Bounds<Pixels> {
        assert!(place.columns > 0);
        assert!(place.column + place.columns <= COLUMNS);
        let top = self.row_top(place.row);

        Bounds::new(
            point(
                px(PAGE_PADDING + f32::from(place.column) * self.column),
                px(top),
            ),
            size(
                px(f32::from(place.columns) * self.column - GAP),
                px(self.row_top(place.row + place.rows) - GAP - top),
            ),
        )
    }

    /// How tall `modules` stand, with the room under the last.
    pub(crate) fn height(self, modules: &[Placed]) -> Pixels {
        px(self.row_top(rows_end(modules)) - GAP + PAGE_PADDING)
    }

    fn row_top(self, row: u16) -> f32 {
        (f32::from(row) * self.row).floor()
    }
}

/// The row under the last of `modules`.
fn rows_end(modules: &[Placed]) -> u16 {
    let ends = modules.iter().map(|(_, place)| place.row + place.rows);
    ends.max().unwrap_or(0)
}

/// Where a chart's module puts the names of its lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Key {
    None,
    /// In a row under the heading.
    Row,
    /// In columns under the plot, with the reading of each.
    Below {
        columns: u16,
    },
    /// Beside the plot, with the reading of each.
    Beside,
}

/// The lines a chart's key names, by how the chart draws them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Keyed {
    Alone,
    /// The App or the process singled out, which the key names.
    Singled,
    /// By App, under the line it ends at.
    Stacked(usize),
    /// By the parts of one whole of the Mac, which no reading gives.
    Layered,
    Mirrored,
    Crossing(usize),
    /// A row for each, named at its left.
    States,
    /// A row for each core, by its performance level, whose name stands at its left.
    Cores,
}

/// How a chart's module divides its room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) key: Key,
    /// The plot, within the module.
    pub(crate) plot: Bounds<Pixels>,
}

pub(crate) const KEY_ROW: f32 = 24.0;
/// Room for a name of about thirty characters, such as `WebKit.WebContent.Development`, beside its
/// reading.
pub(crate) const KEY_BESIDE_WIDTH: f32 = 240.0;
pub(crate) const FACTS_HEIGHT: f32 = 26.0;
pub(crate) const TIME_HEIGHT: f32 = 24.0;
const KEY_COLUMN_WIDTH: f32 = 176.0;
const PLOT_TOP: f32 = 38.0;
/// The key ends 12 points above, so the limit of the axis beside the plot's top reads as no part
/// of it.
const PLOT_TOP_KEYED: f32 = 58.0;
/// Where every plot with an axis begins, so that those under each other line up. A rate's limit,
/// such as "400 MB/s", is the widest and just fits between it and the module's padding.
const PLOT_LEFT: f32 = 68.0;
/// The widest name of a row of states.
const PLOT_LEFT_STATES: f32 = 120.0;
/// The widest name of a performance level.
const PLOT_LEFT_CORES: f32 = 88.0;
/// How round the corners of a module are.
pub(crate) const MODULE_RADIUS: f32 = 8.0;
pub(crate) const MODULE_PADDING: f32 = 12.0;
const KEY_HEIGHT_MIN: f32 = 300.0;
const KEY_BESIDE_MODULE_WIDTH_MIN: f32 = 945.0;

pub(crate) fn frame(module: gpui::Size<Pixels>, keyed: Keyed, facts: bool) -> Frame {
    let tall = tall(module.height);
    let key = match keyed {
        Keyed::Alone | Keyed::States => Key::None,
        Keyed::Stacked(_) if tall && module.width >= px(KEY_BESIDE_MODULE_WIDTH_MIN) => Key::Beside,
        Keyed::Stacked(lines) if tall => Key::Below {
            columns: frame_columns(module.width, lines),
        },
        Keyed::Singled
        | Keyed::Stacked(_)
        | Keyed::Layered
        | Keyed::Mirrored
        | Keyed::Cores
        | Keyed::Crossing(_) => Key::Row,
    };
    let top = if key == Key::Row {
        PLOT_TOP_KEYED
    } else {
        PLOT_TOP
    };
    let left = match keyed {
        Keyed::States => PLOT_LEFT_STATES,
        Keyed::Cores => PLOT_LEFT_CORES,
        Keyed::Alone
        | Keyed::Singled
        | Keyed::Stacked(_)
        | Keyed::Layered
        | Keyed::Mirrored
        | Keyed::Crossing(_) => PLOT_LEFT,
    };
    let right = if key == Key::Beside {
        KEY_BESIDE_WIDTH + 2.0 * MODULE_PADDING
    } else {
        MODULE_PADDING
    };
    let mut bottom = TIME_HEIGHT;
    if facts {
        bottom += FACTS_HEIGHT;
    }
    if let (Key::Below { columns }, Keyed::Stacked(lines)) = (key, keyed) {
        let rows = lines.div_ceil(usize::from(columns)).to_f32();
        bottom += rows.map_or(0.0, |rows| rows * KEY_ROW);
    }

    Frame {
        key,
        plot: Bounds::new(
            point(px(left), px(top)),
            size(
                (module.width - px(left + right)).max(px(1.0)),
                (module.height - px(top + bottom)).max(px(1.0)),
            ),
        ),
    }
}

/// How many columns a key of `lines` names takes under a plot in a module `width` wide: the fewest
/// that take no more rows than as many as fit, so that five names stand three over two rather than
/// one alone under four.
fn frame_columns(width: Pixels, lines: usize) -> u16 {
    let fit = (f32::from(width) / KEY_COLUMN_WIDTH).floor().to_u16();
    let fit = usize::from(fit.map_or(1, |columns| columns.clamp(1, 4)));
    let rows = lines.div_ceil(fit).max(1);
    let columns = lines.div_ceil(rows).to_u16();
    columns.map_or(1, |columns| columns.max(1))
}

impl Frame {
    /// The frame with its plot as low as that of a module beside it whose key takes a row, so
    /// that the plots of one row start on one line.
    pub(crate) fn level_with_key_row(mut self) -> Self {
        let lower = px(PLOT_TOP_KEYED) - self.plot.top();
        if lower > px(0.0) {
            self.plot.origin.y += lower;
            self.plot.size.height = (self.plot.size.height - lower).max(px(1.0));
        }
        self
    }
}

/// The widest a name may stand in a row of `room` that holds names `widths` wide, so the longest
/// give way first and a short one stays whole.
pub(crate) fn name_width_max(widths: &[f32], room: f32) -> f32 {
    let mut widths = widths.to_vec();
    widths.sort_by(f32::total_cmp);
    let mut left = room.max(0.0);
    for (index, width) in widths.iter().enumerate() {
        let share = (widths.len() - index)
            .to_f32()
            .map_or(left, |names| left / names);
        if *width > share {
            return share;
        }
        left -= width;
    }
    room
}

/// The narrowest a long name is cut to beside others, about twelve characters. Cut any shorter, two
/// names may read the same.
pub(crate) const NAME_WIDTH_MIN: f32 = 74.0;

/// How many of the names `widths` wide, from the first, a row of `room` holds, each with what
/// stands `beside` it, and the widest one of those may stand. The last drop out whole before a
/// name is cut narrower than `cut_min`.
pub(crate) fn names_fit(widths: &[f32], beside: &[f32], room: f32, cut_min: f32) -> (usize, f32) {
    assert_eq!(widths.len(), beside.len());
    let fit = (1..=widths.len()).rev().find_map(|count| {
        let widths = &widths[..count];
        let width_max = name_width_max(widths, room - beside[..count].iter().sum::<f32>());
        let longest = widths.iter().copied().fold(0.0, f32::max);
        (width_max >= longest.min(cut_min)).then_some((count, width_max))
    });
    fit.unwrap_or_else(|| {
        let beside = beside.first().copied().unwrap_or(0.0);
        (widths.len().min(1), (room - beside).max(0.0))
    })
}

/// Digits that all stand as wide, so a reading that changes moves nothing beside it.
pub(crate) fn digits_even() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// About how wide `text` stands at `size`, never less than it does.
pub(crate) fn text_width(text: &str, size: f32) -> f32 {
    text.chars().map(glyph_width).sum::<f32>() * size
}

/// The most of its size `character` takes in the font of the Mac at any size a board writes in,
/// whose digits stand equally wide here. Measured with `AppKit` from 10 to 13 points, where the
/// smallest text stands widest for its size, and rounded up by a hair.
fn glyph_width(character: char) -> f32 {
    match character {
        'i' | 'j' | 'l' | 'I' | '|' => 0.29,
        ' ' | ',' | '.' | ':' | ';' | '\'' | '/' | '!' => 0.33,
        'f' | 't' | 'r' | '(' | ')' | '[' | ']' => 0.40,
        'a' | 'c' | 'e' | 'k' | 's' | 'v' | 'x' | 'y' | 'z' | '-' | '*' => 0.59,
        'b' | 'd' | 'g' | 'h' | 'n' | 'o' | 'p' | 'q' | 'u' => 0.63,
        '0'..='9' => 0.66,
        'w' | 'C' | 'D' | 'G' | 'H' | 'N' | 'O' | 'Q' | 'U' | '&' => 0.79,
        'm' | 'M' | 'W' | '%' | '@' | '…' => 0.99,
        character if character.is_ascii() => 0.71,
        // A character of another script may take a full square.
        _ => 1.0,
    }
}

/// Bytes counted in powers of two, as memory is.
pub(crate) fn binary_bytes(bytes: f64) -> String {
    if bytes == 0.0 {
        return "0 KB".into();
    }
    let Some(megabytes) = (bytes / 1_048_576.0).to_f32() else {
        return "–".into();
    };
    if megabytes < 0.95 {
        return format!("{} KB", count(megabytes * 1024.0));
    }
    if megabytes < 999.5 {
        return format!("{} MB", whole(megabytes));
    }
    Format::Gigabytes.reading(Some(megabytes / 1024.0))
}

/// A column of the table of Apps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Column {
    Name,
    Processor,
    Memory,
    Disk,
    Network,
    Power,
    Processes,
    Pid,
}

pub(crate) const COLUMNS_MEASURED_MAX: usize = 6;
const GIBIBYTE: f64 = 1_073_741_824.0;
const MEGABYTE: f64 = 1e6;

impl Column {
    /// The columns of `list` after the names. A process is one, so its PID stands where the others
    /// count theirs.
    pub(crate) fn measured(list: TableList) -> [Self; COLUMNS_MEASURED_MAX] {
        let of_its_own = match list {
            TableList::Apps | TableList::Programs => Self::Processes,
            TableList::Processes => Self::Pid,
        };
        [
            Self::Processor,
            Self::Memory,
            Self::Disk,
            Self::Network,
            Self::Power,
            of_its_own,
        ]
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Processor => "CPU",
            Self::Memory => "Memory",
            Self::Disk => "Disk/s",
            Self::Network => "Network/s",
            Self::Power => "Power",
            Self::Processes => "Processes",
            Self::Pid => "PID",
        }
    }

    /// What `app` reads in this column, none where the recording holds no such reading of it.
    pub(crate) fn value(self, app: &BoardApp) -> Option<f64> {
        match self {
            Self::Name => None,
            Self::Processor => app.processor_percent,
            Self::Memory => app.memory_bytes,
            Self::Disk => app.disk_bytes,
            Self::Network => app.network_bytes,
            Self::Power => app.watts,
            Self::Processes => app.processes,
            Self::Pid => app.pid.map(f64::from),
        }
    }

    /// What `app` reads in this column, in the unit the graph of the same part gives it.
    pub(crate) fn graphed(self, app: &BoardApp) -> Option<f64> {
        let unit = match self {
            Self::Memory => GIBIBYTE,
            Self::Disk | Self::Network => MEGABYTE,
            _ => 1.0,
        };
        self.value(app).map(|value| value / unit)
    }

    /// What the row of `app` says in this column.
    pub(crate) fn says(self, app: &BoardApp) -> String {
        if self == Self::Name {
            app.name.clone()
        } else {
            self.reading(app)
        }
    }

    /// What the table says of `app` in this column, a dash where the recording holds no reading.
    pub(crate) fn reading(self, app: &BoardApp) -> String {
        // A process is one, so a mean below one would only say how much of the range it ran.
        if self == Self::Processes && app.pid.is_some() {
            return String::new();
        }
        let Some(value) = self.value(app) else {
            return "–".into();
        };
        if value == 0.0 {
            return "0".into();
        }
        let Some(small) = value.to_f32() else {
            return "–".into();
        };
        match self {
            Self::Name => unreachable!("a name has no reading"),
            Self::Processor => Format::Percent.reading(Some(small)),
            Self::Memory => binary_bytes(value),
            Self::Disk | Self::Network => decimal_bytes(small / 1e6),
            Self::Power => format!("{} W", two_digits(small)),
            Self::Processes if value < 0.95 => "<1".into(),
            Self::Processes => whole(small),
            // Its digits name the process, so nothing groups or rounds them.
            Self::Pid => value.to_string(),
        }
    }
}

/// How the table of Apps is sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sort {
    pub(crate) column: Column,
    pub(crate) reversed: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: Column::Processor,
            reversed: false,
        }
    }
}

impl Sort {
    /// The sort after a press on the heading of `column`.
    pub(crate) fn pressed(self, column: Column) -> Self {
        Self {
            column,
            reversed: self.column == column && !self.reversed,
        }
    }

    /// Whether the smallest reading, or the first name, comes first.
    pub(crate) fn ascending(self) -> bool {
        (self.column == Column::Name) != self.reversed
    }

    /// The order of `apps`: the biggest reading first, or the names from A, each reversed by a
    /// second press. An App with no reading comes last in either, since it has no place in one.
    pub(crate) fn order(self, apps: &[BoardApp]) -> Vec<usize> {
        let mut order: Vec<usize> = (0..apps.len()).collect();
        let name = |&app: &usize| apps[app].name.to_lowercase();
        if self.column == Column::Name {
            if self.reversed {
                order.sort_by_cached_key(|app| Reverse(name(app)));
            } else {
                order.sort_by_cached_key(name);
            }
            return order;
        }
        let values = |&left: &usize, &right: &usize| self.order_values(&apps[left], &apps[right]);
        order.sort_by(values);
        // Every frame puts hundreds of Apps in order, and few of them read alike, so only the names
        // of those are lowered.
        for alike in order.chunk_by_mut(|left, right| values(left, right).is_eq()) {
            alike.sort_by_cached_key(name);
        }
        order
    }

    /// The order of what two Apps read.
    fn order_values(self, left: &BoardApp, right: &BoardApp) -> Ordering {
        match (self.column.value(left), self.column.value(right)) {
            (Some(left), Some(right)) if self.reversed => left.total_cmp(&right),
            (Some(left), Some(right)) => right.total_cmp(&left),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    }
}

#[cfg(test)]
#[path = "live_board_tests.rs"]
mod tests;
