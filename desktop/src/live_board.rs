//! The board's layout, colors and number formats. A board shows the whole Mac on one page, so
//! its modules stand close together, and each says its reading in as few characters as it can.
use gpui::{Bounds, Pixels, point, px, size};
use num_traits::ToPrimitive;

use crate::live_board_ids as id;
use crate::live_projection::BoardApp;

/// The colors of a board. Color names an App or a direction, so the board itself takes none.
pub(crate) mod ink {
    pub(crate) const WINDOW: u32 = 0x0014_1518;
    pub(crate) const MODULE: u32 = 0x001d_1f23;
    pub(crate) const RAISED: u32 = 0x0028_2a30;
    pub(crate) const SELECTED: u32 = 0x0034_373f;
    pub(crate) const HAIRLINE: u32 = 0x002b_2e34;
    pub(crate) const EDGE: u32 = 0x003b_3f48;
    pub(crate) const TEXT: u32 = 0x00f1_f2f5;
    pub(crate) const VALUE: u32 = 0x00c3_c7d0;
    pub(crate) const LABEL: u32 = 0x0097_9ca8;
    pub(crate) const LIVE: u32 = 0x004c_c38a;
    pub(crate) const OTHER_APPS: u32 = 0x006d_7380;
    pub(crate) const NO_APP: u32 = 0x0045_4a55;
}

pub(crate) const COLUMNS: u16 = 12;
pub(crate) const ROW_PITCH: f32 = 30.0;
const GAP: f32 = 8.0;
pub(crate) const PAGE_PADDING: f32 = 12.0;
/// The window's width under which the modules flow in two columns, since a quarter of a narrower
/// one leaves a chart no room.
const FLOW_WIDTH: f32 = 1000.0;
const FLOW_TABLE_ROWS: u16 = 12;

/// What one module shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Module {
    /// The chart of that id.
    Chart(&'static str),
    Apps,
    /// The Simple page's list of the Mac's parts.
    Parts,
    /// What the Simple page says of the part it shows.
    Answer,
    /// Where what the Simple page shows went, by App.
    Flow,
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

const EVERYTHING: [Placed; 16] = [
    (Module::Chart(id::CPU), place(0, 0, 7, 12)),
    (Module::Apps, place(7, 0, 5, 18)),
    (Module::Chart(id::MEMORY), place(0, 12, 4, 6)),
    (Module::Chart(id::POWER), place(4, 12, 3, 6)),
    (Module::Chart(id::DISK), place(0, 18, 3, 5)),
    (Module::Chart(id::NETWORK), place(3, 18, 3, 5)),
    (Module::Chart(id::GRAPHICS), place(6, 18, 3, 5)),
    (Module::Chart(id::TEMPERATURE), place(9, 18, 3, 5)),
    (Module::Chart(id::CLOCK), place(0, 23, 3, 5)),
    (Module::Chart(id::FANS), place(3, 23, 3, 5)),
    (Module::Chart(id::LOAD), place(6, 23, 3, 5)),
    (Module::Chart(id::OPERATIONS), place(9, 23, 3, 5)),
    (Module::Chart(id::BATTERY), place(0, 28, 3, 5)),
    (Module::Chart(id::SWAP), place(3, 28, 3, 5)),
    (Module::Chart(id::PAGE_INS), place(6, 28, 3, 5)),
    (Module::Chart(id::PACKETS), place(9, 28, 3, 5)),
];

/// The board's modules in a window `width` wide.
pub(crate) fn modules(width: Pixels) -> Vec<Placed> {
    if width >= px(FLOW_WIDTH) {
        return EVERYTHING.into();
    }

    let mut placed = Vec::with_capacity(EVERYTHING.len());
    let (mut column, mut row, mut tallest) = (0, 0, 0);
    for (module, wide) in EVERYTHING {
        let columns = if wide.columns > COLUMNS / 3 {
            COLUMNS
        } else {
            COLUMNS / 2
        };
        let rows = match module {
            Module::Apps => FLOW_TABLE_ROWS,
            Module::Chart(_) | Module::Parts | Module::Answer | Module::Flow => wide.rows,
        };
        if column + columns > COLUMNS {
            row += tallest;
            (column, tallest) = (0, 0);
        }
        placed.push((module, place(column, row, columns, rows)));
        column += columns;
        tallest = tallest.max(rows);
    }
    placed
}

/// Where the module at `place` stands on a board as wide as a window `width` wide.
pub(crate) fn module_bounds(place: Place, width: Pixels) -> Bounds<Pixels> {
    assert!(place.columns > 0);
    assert!(place.column + place.columns <= COLUMNS);
    let gaps = f32::from(COLUMNS - 1) * GAP;
    let column = (f32::from(width) - 2.0 * PAGE_PADDING - gaps) / f32::from(COLUMNS);
    let pitch = column + GAP;

    Bounds::new(
        point(
            px(PAGE_PADDING + f32::from(place.column) * pitch),
            px(f32::from(place.row) * ROW_PITCH),
        ),
        size(
            px(f32::from(place.columns) * pitch - GAP),
            px(f32::from(place.rows) * ROW_PITCH - GAP),
        ),
    )
}

pub(crate) fn board_height(modules: &[Placed]) -> Pixels {
    let rows = modules
        .iter()
        .map(|(_, place)| place.row + place.rows)
        .max()
        .unwrap_or(0);
    px(f32::from(rows) * ROW_PITCH - GAP + PAGE_PADDING)
}

/// Where a chart's module puts the names of its lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Key {
    None,
    /// At the right of the module's heading.
    Heading,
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
    Stacked(usize),
    Mirrored,
    Crossing(usize),
}

/// How a chart's module divides its room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) key: Key,
    /// The plot, within the module.
    pub(crate) plot: Bounds<Pixels>,
}

pub(crate) const KEY_ROW: f32 = 24.0;
pub(crate) const KEY_BESIDE_WIDTH: f32 = 196.0;
pub(crate) const FACTS_HEIGHT: f32 = 26.0;
pub(crate) const TIME_HEIGHT: f32 = 24.0;
const KEY_COLUMN_WIDTH: f32 = 176.0;
const PLOT_TOP: f32 = 38.0;
const PLOT_TOP_KEYED: f32 = 54.0;
const PLOT_LEFT: f32 = 56.0;
/// A rate's limit, such as "400 MB/s", is the widest.
const PLOT_LEFT_RATE: f32 = 66.0;
pub(crate) const MODULE_PADDING: f32 = 12.0;
const KEY_HEADING_LINES_MAX: usize = 2;
const KEY_HEIGHT_MIN: f32 = 300.0;
const KEY_BESIDE_MODULE_WIDTH_MIN: f32 = 945.0;

pub(crate) fn frame(
    module: gpui::Size<Pixels>,
    (keyed, format): (Keyed, Format),
    facts: bool,
) -> Frame {
    let tall = module.height >= px(KEY_HEIGHT_MIN);
    let key = match keyed {
        Keyed::Alone => Key::None,
        // A third name has no room beside the title of a narrow module.
        Keyed::Crossing(lines) if lines <= KEY_HEADING_LINES_MAX => Key::Heading,
        Keyed::Stacked(_) if tall && module.width >= px(KEY_BESIDE_MODULE_WIDTH_MIN) => Key::Beside,
        Keyed::Stacked(_) if tall => Key::Below {
            columns: (f32::from(module.width) / KEY_COLUMN_WIDTH)
                .floor()
                .to_u16()
                .map_or(1, |columns| columns.clamp(1, 4)),
        },
        Keyed::Stacked(_) | Keyed::Mirrored | Keyed::Crossing(_) => Key::Row,
    };
    let top = if key == Key::Row {
        PLOT_TOP_KEYED
    } else {
        PLOT_TOP
    };
    let left = if format == Format::Rate {
        PLOT_LEFT_RATE
    } else {
        PLOT_LEFT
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

/// How a chart's readings read, each given in the chart's own unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Cores,
    Gigabytes,
    Swap,
    /// Bytes a second, given in megabytes.
    Rate,
    Watts,
    Percent,
    Degrees,
    Clock,
    Fans,
    Load,
    /// Events a second.
    Events,
}

impl Format {
    pub(crate) fn of(chart: &str) -> Self {
        match chart {
            id::CPU => Self::Cores,
            id::MEMORY => Self::Gigabytes,
            id::SWAP => Self::Swap,
            id::DISK | id::NETWORK => Self::Rate,
            id::POWER => Self::Watts,
            id::GRAPHICS | id::BATTERY => Self::Percent,
            id::TEMPERATURE => Self::Degrees,
            id::CLOCK => Self::Clock,
            id::FANS => Self::Fans,
            id::LOAD => Self::Load,
            id::OPERATIONS | id::PACKETS | id::PAGE_INS => Self::Events,
            _ => unreachable!("a board draws no chart {chart}"),
        }
    }

    /// The reading with its unit, as a module's heading and a tooltip give it.
    pub(crate) fn reading(self, value: Option<f32>) -> String {
        let Some(value) = value else {
            return "No reading".into();
        };
        match self {
            Self::Cores => with_cores(&cores(value)),
            Self::Swap if value == 0.0 => "None used".into(),
            Self::Gigabytes | Self::Swap => format!("{} GB", number(value)),
            Self::Rate => rate(value),
            Self::Watts => format!("{} W", number(value)),
            Self::Percent => format!("{}%", number(value)),
            Self::Degrees => format!("{} °C", whole(value)),
            Self::Clock => format!("{value:.1} GHz"),
            Self::Fans if value == 0.0 => "Off".into(),
            Self::Fans => format!("{} rpm", whole(value)),
            Self::Load => format!("{value:.1}"),
            Self::Events => format!("{}/s", count(value)),
        }
    }

    /// The reading as short as a key can give it, without the unit where the chart's axis has it.
    pub(crate) fn short(self, value: Option<f32>) -> String {
        let Some(value) = value else {
            return "–".into();
        };
        match self {
            Self::Cores => cores(value),
            Self::Gigabytes => number(value),
            Self::Degrees => format!("{}°", whole(value)),
            Self::Clock => format!("{value:.1}"),
            _ => self.reading(Some(value)),
        }
    }

    /// A limit of the chart's axis. Only the outermost one carries the unit.
    pub(crate) fn limit(self, value: f32, outermost: bool) -> String {
        let value = value.abs();
        if !outermost || value == 0.0 {
            return trimmed(value);
        }
        match self {
            Self::Cores => with_cores(&trimmed(value)),
            Self::Gigabytes | Self::Swap => format!("{} GB", trimmed(value)),
            Self::Rate => rate(value),
            Self::Watts => format!("{} W", trimmed(value)),
            Self::Percent => format!("{}%", trimmed(value)),
            Self::Degrees => format!("{}°", trimmed(value)),
            Self::Clock => format!("{} GHz", trimmed(value)),
            Self::Fans | Self::Load => trimmed(value),
            Self::Events => format!("{}/s", count(value)),
        }
    }
}

/// `value` to one decimal under ten and whole above it. A small reading is not a zero, so it
/// says so.
fn number(value: f32) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value.abs() < 0.05 {
        return "<0.1".into();
    }
    if value.abs() < 9.95 {
        return format!("{value:.1}");
    }
    whole(value)
}

/// Cores keep their decimal past ten, since a tenth of a core is a program's work.
fn cores(value: f32) -> String {
    if value < 9.95 {
        return number(value);
    }
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_owned)
}

fn with_cores(count: &str) -> String {
    let unit = if count == "1" { "core" } else { "cores" };
    format!("{count} {unit}")
}

/// An axis's limit, which is round, so it shows the decimal it has and no other.
fn trimmed(value: f32) -> String {
    if value >= 1000.0 {
        return whole(value);
    }
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').into()
}

fn whole(value: f32) -> String {
    let Some(rounded) = value.round().to_i64() else {
        return "–".into();
    };
    let digits = rounded.unsigned_abs().to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if rounded < 0 {
        text.push('−');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn count(value: f32) -> String {
    if value > 0.0 && value < 0.5 {
        return "<1".into();
    }
    if value < 9950.0 {
        return whole(value);
    }
    format!("{}k", whole(value / 1000.0))
}

fn rate(megabytes: f32) -> String {
    format!("{}/s", decimal_bytes(megabytes))
}

/// Bytes counted in powers of ten, as disks and networks are, given in megabytes.
pub(crate) fn decimal_bytes(megabytes: f32) -> String {
    if megabytes == 0.0 {
        return "0 KB".into();
    }
    if megabytes < 0.95 {
        return format!("{} KB", whole((megabytes * 1000.0).max(1.0)));
    }
    if megabytes < 1000.0 {
        return format!("{} MB", number(megabytes));
    }
    format!("{} GB", number(megabytes / 1000.0))
}

/// Bytes counted in powers of two, as memory is.
fn binary_bytes(bytes: f64) -> String {
    let Some(megabytes) = (bytes / 1_048_576.0).to_f32() else {
        return "–".into();
    };
    if megabytes < 0.95 {
        return format!("{} KB", whole((megabytes * 1024.0).max(1.0)));
    }
    if megabytes < 1000.0 {
        return format!("{} MB", whole(megabytes));
    }
    format!("{} GB", number(megabytes / 1024.0))
}

/// A column of the table of Apps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Column {
    Name,
    Processor,
    Memory,
    Disk,
    Power,
    Processes,
}

pub(crate) const COLUMNS_MEASURED: [Column; 5] = [
    Column::Processor,
    Column::Memory,
    Column::Disk,
    Column::Power,
    Column::Processes,
];

impl Column {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Processor => "CPU",
            Self::Memory => "Memory",
            Self::Disk => "Disk/s",
            Self::Power => "Power",
            Self::Processes => "Processes",
        }
    }

    /// What `app` reads in this column, none where the recording holds no such reading of it.
    pub(crate) fn value(self, app: &BoardApp) -> Option<f64> {
        match self {
            Self::Name => None,
            Self::Processor => app.cores,
            Self::Memory => app.memory_bytes,
            Self::Disk => app.disk_bytes,
            Self::Power => app.watts,
            Self::Processes => app.processes,
        }
    }

    pub(crate) fn reading(self, app: &BoardApp) -> String {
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
            Self::Processor => number(small),
            Self::Memory => binary_bytes(value),
            Self::Disk => decimal_bytes(small / 1e6),
            Self::Power => format!("{} W", number(small)),
            Self::Processes if value < 0.95 => "<1".into(),
            Self::Processes => whole(small),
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
        // Lowering a name inside the comparison would do it again for each of its comparisons.
        let lowered: Vec<String> = apps.iter().map(|app| app.name.to_lowercase()).collect();
        let mut order: Vec<usize> = (0..apps.len()).collect();
        order.sort_by(|&left, &right| {
            let names = lowered[left].cmp(&lowered[right]);
            let (left, right) = (&apps[left], &apps[right]);
            if self.column == Column::Name {
                return if self.reversed {
                    names.reverse()
                } else {
                    names
                };
            }
            match (self.column.value(left), self.column.value(right)) {
                (Some(left), Some(right)) if self.reversed => left.total_cmp(&right),
                (Some(left), Some(right)) => right.total_cmp(&left),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then(names)
        });
        order
    }
}

#[cfg(test)]
#[path = "live_board_tests.rs"]
mod tests;
