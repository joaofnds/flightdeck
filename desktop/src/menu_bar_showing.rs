//! What the menu bar says of each reading now, from the last seconds the recorder told of.
use num_traits::ToPrimitive;
use recording_files::lines::Line;

use crate::live_board_format::{ChartFormat, Format, bit_rate, whole};
use crate::live_graph_readings::line_units;
use crate::menu_bar_choice::reading::Figure;
use crate::menu_bar_choice::{Form, Reading, ReadingChoice};
use crate::menu_bar_recent::Recent;

/// Stands in the place of a number nobody read.
const MISSING: &str = "–";
/// A number that is not a zero and would read as one.
const NEXT_TO_NOTHING: &str = "<0.1";
/// What the names of what a disk and a network move stand for, the way in first.
const DISK_WAYS: [&str; 2] = ["R", "W"];
const NETWORK_WAYS: [&str; 2] = ["↓", "↑"];
/// From where on a processor and a graphics processor work hard, and from where on they have next
/// to nothing left.
const BUSY: [f64; 2] = [0.8, 0.95];
/// From where down a battery is low, and from where down it is about to end.
const LOW: [f64; 2] = [0.2, 0.1];

/// One reading as the menu bar shows it.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub(crate) struct Showing {
    pub reading: Reading,
    /// How full its bar and its ring are, from 0 to 1. None where nobody read it, and where it has
    /// no end.
    pub share: Option<f64>,
    /// How busy each core was, from 0 to 1, where it shows a bar for each. None for one nobody
    /// read.
    pub cores: Vec<Option<f64>>,
    pub level: Level,
    /// Its number, a line for each way where it has one for each.
    pub number: Vec<String>,
    /// What it reads in words, which its name begins.
    pub says: String,
}

/// How much a reading asks for attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub(crate) enum Level {
    Usual,
    High,
    Critical,
}

/// How large the Mac is, which says how wide its numbers get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mac {
    pub cores: u64,
    pub memory_gigabytes: u64,
}

impl Showing {
    /// What the menu bar shows of the reading `choice` is of, whose name stands beside it where it
    /// is `named`. A missing reading says that it is missing, and never looks like a zero.
    pub(crate) fn of(choice: &ReadingChoice, named: bool, recent: &Recent) -> Self {
        let reading = choice.reading;
        let share = share(reading, recent);
        let cores = choice.shows(Form::Cores).then(|| recent.cores());
        Self {
            reading,
            share,
            cores: cores.unwrap_or_default(),
            level: level(reading, share, recent),
            number: number(choice, named, recent),
            says: says(choice, recent).unwrap_or_else(|| "no reading".to_owned()),
        }
    }

    pub(crate) fn words(&self) -> String {
        format!("{} {}", self.reading.name(), self.says)
    }
}

/// `line` in the unit its number is given in.
fn mean(line: Line, recent: &Recent) -> Option<f32> {
    let value = recent.mean(line)?.to_f32()?;
    Some(value / line_units(line).divisor)
}

fn share(reading: Reading, recent: &Recent) -> Option<f64> {
    let share = match reading {
        Reading::Processor => {
            recent.mean(Line::CpuBusySum)? / 100.0 / recent.newest(Line::LogicalCpus)?
        }
        Reading::Memory => recent.mean(Line::MemoryUsed)? / recent.newest(Line::MemoryTotal)?,
        Reading::Graphics => recent.mean(Line::GpuActive)? / 100.0,
        Reading::Battery => recent.mean(Line::BatteryCharge)? / 100.0,
        Reading::Temperature
        | Reading::Fans
        | Reading::Power
        | Reading::Disk
        | Reading::Network => return None,
    };
    share.is_finite().then(|| share.clamp(0.0, 1.0))
}

fn level(reading: Reading, share: Option<f64>, recent: &Recent) -> Level {
    let Some(share) = share else {
        return Level::Usual;
    };
    let [high, critical] = match reading {
        // macOS knows best when a Mac runs out of memory, since a full one may be at ease.
        Reading::Memory => [1.0, 2.0].map(|level| {
            let pressure = recent.newest(Line::MemoryPressure);
            pressure.is_some_and(|pressure| pressure >= level)
        }),
        Reading::Battery => LOW.map(|end| share <= end),
        _ => BUSY.map(|end| share >= end),
    };
    match (critical, high) {
        (true, _) => Level::Critical,
        (false, true) => Level::High,
        (false, false) => Level::Usual,
    }
}

fn number(choice: &ReadingChoice, named: bool, recent: &Recent) -> Vec<String> {
    let reading = choice.reading;
    if choice.figure.lines() == 2 {
        let ways = ways(reading).into_iter().zip(reading.lines());
        let said = ways.map(|(way, line)| {
            let rate = mean(*line, recent).map(|value| rate(choice.figure, value));
            format!("{way} {}", rate.as_deref().unwrap_or(MISSING))
        });
        return said.collect();
    }
    vec![figure(choice, named, recent).unwrap_or_else(|| MISSING.to_owned())]
}

fn ways(reading: Reading) -> [&'static str; 2] {
    if reading == Reading::Disk {
        DISK_WAYS
    } else {
        NETWORK_WAYS
    }
}

/// `megabytes` a second in what `figure` gives a rate in.
fn rate(figure: Figure, megabytes: f32) -> String {
    match figure {
        Figure::SplitBits | Figure::TotalBits => bit_rate(megabytes),
        _ => Format::Rate.reading(Some(megabytes)),
    }
}

/// The one number of `choice`, none where nobody read it.
fn figure(choice: &ReadingChoice, named: bool, recent: &Recent) -> Option<String> {
    let reading = choice.reading;
    let first = || mean(reading.lines()[0], recent);
    Some(match choice.figure {
        Figure::Cores if named => Format::Cores.short(Some(first()?)),
        Figure::Cores => Format::Cores.reading(Some(first()?)),
        Figure::Percent => percent(share(reading, recent)?),
        Figure::Used => Format::Gigabytes.reading(Some(first()?)),
        Figure::Free => {
            let free = mean(Line::MemoryTotal, recent)? - first()?;
            Format::Gigabytes.reading(Some(free.max(0.0)))
        }
        Figure::Celsius => Format::Degrees.short(Some(first()?)),
        Figure::Fahrenheit => Format::Degrees.short(Some(fahrenheit(first()?))),
        Figure::Speed => Format::Fans.reading(Some(first()?)),
        Figure::Watts => Format::Watts.reading(Some(first()?)),
        Figure::Total | Figure::TotalBits => rate(choice.figure, total(reading, recent)?),
        Figure::Split | Figure::SplitBits => unreachable!("each way has a number of its own"),
    })
}

/// `share` in whole percent. A small one is not a zero, so it says so.
fn percent(share: f64) -> String {
    let percent = share * 100.0;
    if percent > 0.0 && percent < 0.5 {
        return "<1%".to_owned();
    }
    let percent = percent.to_f32().map(whole);
    percent.map_or_else(|| MISSING.to_owned(), |percent| format!("{percent}%"))
}

fn fahrenheit(celsius: f32) -> f32 {
    celsius * 9.0 / 5.0 + 32.0
}

/// Both ways together, none where one of them is missing.
fn total(reading: Reading, recent: &Recent) -> Option<f32> {
    let ways = reading.lines().iter().map(|line| mean(*line, recent));
    ways.sum()
}

/// What `choice` reads in words, none where nobody read it.
fn says(choice: &ReadingChoice, recent: &Recent) -> Option<String> {
    let reading = choice.reading;
    let first = || mean(reading.lines()[0], recent);
    let of = |format, value, all: Option<f32>| {
        let format = ChartFormat {
            format,
            alone: false,
        };
        format.whole(Some(value), all)
    };
    Some(match reading {
        Reading::Processor => {
            let cores = recent
                .newest(Line::LogicalCpus)
                .and_then(|cores| cores.to_f32());
            of(Format::Cores, first()?, cores)
        }
        Reading::Memory => of(Format::Gigabytes, first()?, mean(Line::MemoryTotal, recent)),
        Reading::Graphics | Reading::Battery => percent(share(reading, recent)?),
        Reading::Temperature if choice.figure == Figure::Fahrenheit => {
            format!("{} °F", whole(fahrenheit(first()?)))
        }
        Reading::Temperature => Format::Degrees.reading(Some(first()?)),
        Reading::Fans => Format::Fans.reading(Some(first()?)).to_lowercase(),
        Reading::Power => Format::Watts.reading(Some(first()?)),
        Reading::Disk | Reading::Network => {
            let [into, out] = [0, 1].map(|way| mean(reading.lines()[way], recent));
            let [into, out] = [into?, out?].map(|way| rate(choice.figure, way));
            match reading {
                Reading::Disk => format!("reads {into}, writes {out}"),
                _ => format!("{into} in, {out} out"),
            }
        }
    })
}

/// The texts of which one is as wide as any number of `figure` gets on `mac`, whose name stands
/// beside it where it is `named`. A number that kept no more room than it takes would push the
/// whole menu bar about.
pub(crate) fn widest(choice: &ReadingChoice, named: bool, mac: Mac) -> Vec<String> {
    let text = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
    match choice.figure {
        Figure::Cores => {
            let most = if mac.cores < 10 { "8.8" } else { "88.8" };
            let texts = [most, NEXT_TO_NOTHING].map(|cores| {
                if named {
                    cores.to_owned()
                } else {
                    format!("{cores} cores")
                }
            });
            texts.into()
        }
        Figure::Percent => text(&["100%"]),
        Figure::Used | Figure::Free if mac.memory_gigabytes < 100 => text(&["88 GB", "8.8 GB"]),
        Figure::Used | Figure::Free => text(&["888 GB"]),
        Figure::Celsius | Figure::Fahrenheit => text(&["188°"]),
        Figure::Speed => text(&["8,888 rpm"]),
        Figure::Watts => text(&["188 W"]),
        Figure::Total => text(&["888 MB/s"]),
        Figure::TotalBits => text(&["888 Mbps"]),
        Figure::Split => each_way(choice.reading, "888 MB/s"),
        Figure::SplitBits => each_way(choice.reading, "888 Mbps"),
    }
}

fn each_way(reading: Reading, rate: &str) -> Vec<String> {
    let ways = ways(reading).into_iter();
    ways.map(|way| format!("{way} {rate}")).collect()
}

#[cfg(test)]
#[path = "menu_bar_showing_tests.rs"]
mod tests;
