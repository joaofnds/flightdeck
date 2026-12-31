//! How a board says a reading in as few characters as it can, and where the axis of a chart of such
//! readings may end.
use num_traits::ToPrimitive;

use crate::charts::Scale;
use crate::charts::board::Limit;
use crate::data::Panel;
use crate::live_thermal_pressure::{thermal_pressure_level_text, thermal_state_text};

/// How a chart's readings read, each given in the chart's own unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Gigabytes,
    Megabytes,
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
    /// Instructions or cycles a second, which the recording keeps to a million.
    Instructions,
    Milliseconds,
    Count,
    MemoryPressure,
    ThermalPressure,
    ThermalState,
    Charging,
}

impl Format {
    /// The unit the chart's data table gives each reading in.
    pub(crate) const fn unit(self) -> &'static str {
        match self {
            Self::Gigabytes | Self::Swap => "GB",
            Self::Megabytes => "MB",
            Self::Rate => "MB/s",
            Self::Watts => "W",
            Self::Percent => "%",
            Self::Degrees => "°",
            Self::Clock => "GHz",
            Self::Fans => "rpm",
            Self::Events | Self::Instructions => "/s",
            Self::Milliseconds => "ms",
            Self::Load
            | Self::Count
            | Self::MemoryPressure
            | Self::ThermalPressure
            | Self::ThermalState
            | Self::Charging => "",
        }
    }

    /// The limits a chart of these readings prefers over a round one, lowest first.
    pub(crate) const fn limits(self) -> &'static [Limit] {
        const PERCENT: &[Limit] = &[
            Limit::of(10.0, 5.0),
            Limit::of(20.0, 10.0),
            Limit::of(40.0, 20.0),
            Limit::of(100.0, 50.0),
        ];
        const DEGREES: &[Limit] = &[Limit::of(120.0, 40.0)];
        const CLOCK: &[Limit] = &[Limit::of(5.0, 2.5)];
        const FANS: &[Limit] = &[
            Limit::of(4000.0, 2000.0),
            Limit::of(6000.0, 2000.0),
            Limit::of(8000.0, 4000.0),
        ];
        match self {
            Self::Percent => PERCENT,
            Self::Degrees => DEGREES,
            Self::Clock => CLOCK,
            Self::Fans => FANS,
            _ => &[],
        }
    }

    /// The lowest a chart of these readings may end, so an idle Mac's small changes don't fill
    /// it.
    pub(crate) const fn top_min(self) -> f32 {
        match self {
            Self::Percent | Self::Gigabytes | Self::Swap | Self::Milliseconds => 1.0,
            Self::Rate | Self::Watts | Self::Load | Self::Count => 10.0,
            Self::Megabytes | Self::Events | Self::Instructions => 100.0,
            _ => 0.0,
        }
    }

    /// `top_min` for a chart of one App or process alone.
    pub(crate) const fn top_min_alone(self) -> f32 {
        match self {
            Self::Gigabytes | Self::Watts | Self::Rate => 0.1,
            Self::Percent => 1.0,
            _ => 10.0,
        }
    }

    /// Whether the readings name states, which only a chart of states draws.
    pub(crate) const fn names_states(self) -> bool {
        matches!(
            self,
            Self::MemoryPressure | Self::ThermalPressure | Self::ThermalState | Self::Charging
        )
    }

    /// The reading with its unit, as a module's heading and a tooltip give it.
    pub(crate) fn reading(self, value: Option<f32>) -> String {
        let Some(value) = value else {
            return "No reading".into();
        };
        match self {
            Self::Swap if value == 0.0 => "None used".into(),
            Self::Gigabytes | Self::Swap => format!("{} GB", number(value)),
            Self::Megabytes => format!("{} MB", number(value)),
            Self::Rate => rate(value),
            Self::Watts => format!("{} W", number(value)),
            Self::Percent => format!("{}%", percent(value)),
            Self::Degrees => format!("{} °C", whole(value)),
            Self::Clock => format!("{value:.1} GHz"),
            Self::Fans if value == 0.0 => "Off".into(),
            Self::Fans => format!("{} rpm", whole(value)),
            Self::Load => format!("{value:.1}"),
            Self::Instructions if value > 0.0 && value < 1e6 => "<1M/s".into(),
            Self::Events | Self::Instructions => format!("{}/s", count(value)),
            Self::Milliseconds => format!("{} ms", number(value)),
            Self::Count => count(value),
            Self::MemoryPressure => pressure_level_text(value.to_u64()).to_lowercase(),
            Self::ThermalPressure => thermal_pressure_level_text(value.to_u64()).to_lowercase(),
            Self::ThermalState => thermal_state_text(value.to_u64()).to_lowercase(),
            Self::Charging if value == 0.0 => "no".into(),
            Self::Charging => "yes".into(),
        }
    }

    /// The unit a column of these readings says once over them, none where each says its own, since
    /// it goes with the size of the reading or takes no more room than its absence.
    pub(crate) const fn column_unit(self) -> Option<&'static str> {
        match self {
            Self::Gigabytes | Self::Watts | Self::Clock => Some(self.unit()),
            _ => None,
        }
    }

    /// The reading in a column under its `column_unit`, to a tenth at any size, so the decimals
    /// stand in line.
    pub(crate) fn in_column(self, value: Option<f32>) -> String {
        match (self.column_unit(), value) {
            (Some(_), Some(value)) => tenths(value),
            _ => self.reading(value),
        }
    }

    /// The reading as the row under a chart gives it.
    pub(crate) fn fact(self, value: Option<f32>) -> String {
        match (self, value) {
            (_, None) => "–".into(),
            (Self::Gigabytes | Self::Swap, Some(0.0)) => "none".into(),
            _ => self.reading(value),
        }
    }

    /// The reading as short as a key can give it, without the unit where the chart's axis has it.
    pub(crate) fn short(self, value: Option<f32>) -> String {
        let Some(value) = value else {
            return "–".into();
        };
        match self {
            Self::Gigabytes | Self::Watts => number(value),
            Self::Degrees => format!("{}°", whole(value)),
            Self::Clock => format!("{value:.1}"),
            _ => self.reading(Some(value)),
        }
    }

    /// The end of a chart's axis, or all the Mac has of what the chart measures.
    pub(crate) fn limit(self, value: f32) -> String {
        let value = value.abs();
        if value == 0.0 {
            return trimmed(value);
        }
        match self {
            Self::Gigabytes | Self::Swap => format!("{} GB", trimmed(value)),
            Self::Megabytes => format!("{} MB", trimmed(value)),
            Self::Rate => {
                let (unit, name) = decimal_unit(value);
                format!("{} {name}/s", trimmed(value / unit))
            }
            Self::Watts => format!("{} W", trimmed(value)),
            Self::Percent => format!("{}%", trimmed(value)),
            Self::Degrees => format!("{}°", trimmed(value)),
            Self::Clock => format!("{} GHz", trimmed(value)),
            Self::Fans | Self::Load => trimmed(value),
            Self::Events | Self::Instructions => format!("{}/s", count(value)),
            Self::Milliseconds => format!("{} ms", trimmed(value)),
            Self::Count => count(value),
            Self::MemoryPressure | Self::ThermalPressure | Self::ThermalState | Self::Charging => {
                unreachable!("no axis measures a state")
            }
        }
    }

    /// A limit between the ends of an axis that reaches `maximum`, counted in the unit its end
    /// names.
    pub(crate) fn limit_within(self, value: f32, maximum: f32) -> String {
        let value = value.abs();
        match self {
            Self::Rate => trimmed(value / decimal_unit(maximum).0),
            Self::Events | Self::Instructions | Self::Count if value > 0.0 => {
                let (unit, suffix) = count_unit(maximum);
                format!("{}{suffix}", trimmed(value / unit))
            }
            _ => trimmed(value),
        }
    }
}

/// What the limit `value` of the axis of `panel` says. Each end has the unit, the lower one too
/// where the chart draws below zero.
pub(crate) fn limit_label(panel: &Panel, format: Format, scale: Scale, value: f32) -> String {
    let upper = value > scale.maximum - scale.step / 2.0;
    let lower = panel.board.mirrored && value < scale.minimum + scale.step / 2.0;
    let label = if upper || lower {
        format.limit(value)
    } else {
        format.limit_within(value, scale.maximum)
    };
    // A line drawn downwards only to stand apart from the other has readings without a sign.
    let downwards = panel.lines.iter().any(|line| line.negative == Some(true));
    if value < 0.0 && !downwards {
        format!("−{label}")
    } else {
        label
    }
}

/// How a chart says its readings. One that draws an App or a process alone keeps the hundredths the
/// table of Apps tells its rows apart by, since most of them do little.
#[derive(Clone, Copy)]
pub(crate) struct ChartFormat {
    pub(crate) format: Format,
    pub(crate) alone: bool,
}

impl ChartFormat {
    /// The number of a reading that keeps its hundredths, without its unit.
    fn hundredths(self, value: Option<f32>) -> Option<String> {
        let kept = matches!(self.format, Format::Gigabytes | Format::Watts);
        value.filter(|_| self.alone && kept).map(hundredths)
    }

    /// As `Format::reading`.
    pub(crate) fn reading(self, value: Option<f32>) -> String {
        match self.hundredths(value) {
            Some(number) => format!("{number} {}", self.format.unit()),
            None => self.format.reading(value),
        }
    }

    /// As `reading`, against all the Mac has of it, `installed`, where that has an end.
    pub(crate) fn whole(self, value: Option<f32>, installed: Option<f32>) -> String {
        match installed.filter(|_| value.is_some()) {
            Some(installed) => {
                format!("{} of {}", self.short(value), self.format.limit(installed))
            }
            None => self.reading(value),
        }
    }

    /// As `Format::in_column`.
    pub(crate) fn in_column(self, value: Option<f32>) -> String {
        let number = self.hundredths(value);
        number.unwrap_or_else(|| self.format.in_column(value))
    }

    /// As `Format::short`.
    pub(crate) fn short(self, value: Option<f32>) -> String {
        let number = self.hundredths(value);
        number.unwrap_or_else(|| self.format.short(value))
    }
}

/// macOS's name for the memory pressure `level`, or "Unavailable" where the collector read none.
fn pressure_level_text(level: Option<u64>) -> &'static str {
    match level {
        Some(0) => "Normal",
        Some(1) => "Warning",
        Some(2) => "Critical",
        _ => "Unavailable",
    }
}

/// `value` to one decimal under ten and whole above it. A small reading is not a zero, so it
/// says so.
pub(crate) fn number(value: f32) -> String {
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

/// `value` in two digits, since most of a Mac's processes use less than a hundredth of its
/// processor and a list tells them apart by what they read.
fn percent(value: f32) -> String {
    if value == 0.0 || value.abs() >= 0.995 {
        return number(value);
    }
    if value.abs() < 0.005 {
        return "<0.01".into();
    }
    format!("{value:.2}")
}

/// `value` to one decimal at any size.
fn tenths(value: f32) -> String {
    if value.abs() < 9.95 {
        return number(value);
    }
    format!("{value:.1}")
}

/// Whether the text `reading` says that next to nothing was done, or that nothing is known, so a
/// column of readings may quiet it beside those that say more.
pub(crate) fn reads_little(reading: &str) -> bool {
    let number = reading.split(' ').next();
    matches!(number, Some("0" | "0%" | "–")) || reading.starts_with('<')
}

/// `value` to two decimals under ten and one above it, for the columns of a table, whose rows are
/// told apart by their hundredths: most of a Mac's processes draw less than a tenth of a watt.
pub(crate) fn hundredths(value: f32) -> String {
    if value == 0.0 {
        return "0".into();
    }
    if value >= 9.995 {
        return format!("{value:.1}");
    }
    let text = format!("{value:.2}");
    if text == "0.00" {
        return "<0.01".into();
    }
    text
}

/// An axis's limit, which is round, so it shows the decimal it has and no other.
fn trimmed(value: f32) -> String {
    if value >= 1000.0 {
        return whole(value);
    }
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').into()
}

pub(crate) fn whole(value: f32) -> String {
    let Some(rounded) = value.round().to_i64() else {
        return "–".into();
    };
    let digits = grouped(rounded.unsigned_abs());
    if rounded < 0 {
        format!("−{digits}")
    } else {
        digits
    }
}

/// `count` with a comma between its thousands.
pub(crate) fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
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
    let (unit, suffix) = count_unit(value);
    if unit < 1e6 {
        return format!("{}{suffix}", whole(value / unit));
    }
    let text = format!("{:.1}", value / unit);
    format!("{}{suffix}", text.strip_suffix(".0").unwrap_or(&text))
}

/// What a count of the size of `value` is given in, and the suffix that says so.
fn count_unit(value: f32) -> (f32, &'static str) {
    match value {
        value if value < 9950.0 => (1.0, ""),
        value if value < 999_500.0 => (1e3, "k"),
        value if value < 999.5e6 => (1e6, "M"),
        _ => (1e9, "G"),
    }
}

fn rate(megabytes: f32) -> String {
    format!("{}/s", decimal_bytes(megabytes))
}

/// Bytes counted in powers of ten, as disks and networks are, given in megabytes.
pub(crate) fn decimal_bytes(megabytes: f32) -> String {
    decimal(megabytes, BYTES)
}

/// A rate given in megabytes a second as the bits that networks are sold by.
pub(crate) fn bit_rate(megabytes: f32) -> String {
    decimal(megabytes * 8.0, BIT_RATES)
}

/// The names of a thousand, a million and a billion of what is counted.
const BYTES: [&str; 3] = ["KB", "MB", "GB"];
const BIT_RATES: [&str; 3] = ["kbps", "Mbps", "Gbps"];

/// `millions` in the one of the units `names` that suits its size.
fn decimal(millions: f32, names: [&'static str; 3]) -> String {
    if millions == 0.0 {
        return format!("0 {}", names[0]);
    }
    let (unit, name) = decimal_unit_of(millions, names);
    let amount = millions / unit;
    if unit < 1.0 {
        return format!("{} {name}", whole(amount.max(1.0)));
    }
    format!("{} {name}", number(amount))
}

/// How many megabytes make the unit that bytes of the size of `megabytes` are given in, and its
/// name.
fn decimal_unit(megabytes: f32) -> (f32, &'static str) {
    decimal_unit_of(megabytes, BYTES)
}

/// How many millions make the one of the units `names` that `millions` are given in, and its name.
fn decimal_unit_of(millions: f32, names: [&'static str; 3]) -> (f32, &'static str) {
    let [thousand, million, billion] = names;
    match millions {
        millions if millions < 0.95 => (0.001, thousand),
        millions if millions < 999.5 => (1.0, million),
        _ => (1000.0, billion),
    }
}

#[cfg(test)]
#[path = "live_board_format_tests.rs"]
mod tests;
