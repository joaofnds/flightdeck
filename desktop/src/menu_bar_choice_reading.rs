//! What the menu bar can show of the Mac, and what each of those can look like.
use recording_files::lines::Line;
use serde::{Deserialize, Serialize};

/// A reading the menu bar can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reading {
    Processor,
    Memory,
    Graphics,
    Temperature,
    Fans,
    Power,
    Disk,
    Network,
    Battery,
}

impl Reading {
    /// In the order a new user finds them.
    pub(crate) const ALL: &'static [Self] = &[
        Self::Processor,
        Self::Memory,
        Self::Graphics,
        Self::Temperature,
        Self::Fans,
        Self::Power,
        Self::Disk,
        Self::Network,
        Self::Battery,
    ];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Processor => "Processor",
            Self::Memory => "Memory",
            Self::Graphics => "Graphics",
            Self::Temperature => "Temperature",
            Self::Fans => "Fans",
            Self::Power => "Power",
            Self::Disk => "Disk",
            Self::Network => "Network",
            Self::Battery => "Battery",
        }
    }

    /// The three letters that name it in the menu bar, one over the other.
    pub(crate) const fn letters(self) -> &'static str {
        match self {
            Self::Processor => "CPU",
            Self::Memory => "RAM",
            Self::Graphics => "GPU",
            Self::Temperature => "TMP",
            Self::Fans => "FAN",
            Self::Power => "PWR",
            Self::Disk => "DSK",
            Self::Network => "NET",
            Self::Battery => "BAT",
        }
    }

    /// The symbol of macOS that names it in the menu bar. The usual one of a battery shows a
    /// charge, which would say another than the battery has.
    pub(crate) const fn symbol(self) -> &'static str {
        match self {
            Self::Processor => "cpu",
            Self::Memory => "memorychip",
            Self::Graphics => "cube",
            Self::Temperature => "thermometer.medium",
            Self::Fans => "fan",
            Self::Power => "bolt",
            Self::Disk => "internaldrive",
            Self::Network => "network",
            Self::Battery => "minus.plus.batteryblock",
        }
    }

    /// The forms it can take. One that has no end cannot fill a bar.
    pub(crate) fn forms(self) -> impl Iterator<Item = Form> {
        let ends = matches!(
            self,
            Self::Processor | Self::Memory | Self::Graphics | Self::Battery
        );
        let forms = Form::ALL.iter().copied();
        forms.filter(move |form| match form {
            Form::Bar | Form::Ring => ends,
            Form::Cores => self == Self::Processor,
            Form::Number | Form::Graph => true,
        })
    }

    /// The figures its number can give, the usual one first.
    pub(crate) const fn figures(self) -> &'static [Figure] {
        match self {
            Self::Memory => &[Figure::Used, Figure::Free, Figure::Percent],
            Self::Processor | Self::Graphics | Self::Battery => &[Figure::Percent],
            Self::Temperature => &[Figure::Celsius, Figure::Fahrenheit],
            Self::Fans => &[Figure::Speed],
            Self::Power => &[Figure::Watts],
            Self::Disk => &[Figure::Total, Figure::Split],
            Self::Network => &[
                Figure::Split,
                Figure::Total,
                Figure::SplitBits,
                Figure::TotalBits,
            ],
        }
    }

    /// The paint a new user has it in.
    pub(crate) const fn paint(self) -> Paint {
        match self {
            Self::Processor => Paint::Apps,
            _ => Paint::Ink,
        }
    }

    pub(crate) const fn takes_paint(self, paint: Paint) -> bool {
        match paint {
            Paint::Apps => matches!(
                self,
                Self::Processor | Self::Memory | Self::Power | Self::Disk | Self::Network
            ),
            Paint::Level => matches!(
                self,
                Self::Processor | Self::Memory | Self::Graphics | Self::Battery
            ),
            Paint::Ink | Paint::Fixed(_) => true,
        }
    }

    /// The lines it reads of the whole Mac, whose sum it is.
    pub(crate) const fn lines(self) -> &'static [Line] {
        match self {
            Self::Processor => &[Line::CpuBusy],
            Self::Memory => &[Line::MemoryUsed],
            Self::Graphics => &[Line::GpuActive],
            Self::Temperature => &[Line::CpuCelsius],
            Self::Fans => &[Line::FanMean],
            Self::Power => &[Line::Power],
            Self::Disk => &[Line::DiskRead, Line::DiskWritten],
            Self::Network => &[Line::NetworkReceived, Line::NetworkSent],
            Self::Battery => &[Line::BatteryCharge],
        }
    }
}

/// How the menu bar draws a reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Form {
    Bar,
    Ring,
    /// A thin bar for each core.
    Cores,
    Number,
    Graph,
}

impl Form {
    /// In the order they stand in beside each other.
    pub(crate) const ALL: &'static [Self] = &[
        Self::Bar,
        Self::Ring,
        Self::Cores,
        Self::Number,
        Self::Graph,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Bar => "Bar",
            Self::Ring => "Ring",
            Self::Cores => "Cores",
            Self::Number => "Number",
            Self::Graph => "Graph",
        }
    }
}

/// What the number of a reading gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Figure {
    /// Until Flightdeck 0.8.19 the processor's number could count cores.
    #[serde(alias = "cores")]
    Percent,
    Used,
    Free,
    Celsius,
    Fahrenheit,
    Speed,
    Watts,
    /// Both ways together.
    Total,
    TotalBits,
    /// Each way on its own, one over the other.
    Split,
    SplitBits,
}

impl Figure {
    /// How many numbers it has, which stand one over the other.
    pub(crate) const fn lines(self) -> usize {
        match self {
            Self::Split | Self::SplitBits => 2,
            _ => 1,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Percent => "Percent",
            Self::Used => "Used",
            Self::Free => "Free",
            Self::Celsius => "Celsius",
            Self::Fahrenheit => "Fahrenheit",
            Self::Speed => "Speed",
            Self::Watts => "Watts",
            Self::Total => "Together",
            Self::TotalBits => "Together, in bits",
            Self::Split => "Each way",
            Self::SplitBits => "Each way, in bits",
        }
    }
}

/// What a reading's bar, ring, number and graph are drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) enum Paint {
    /// Each App's part in the color the App has in the window.
    Apps,
    /// The menu bar's own, until the reading runs high.
    Level,
    /// The color the menu bar writes in, which follows the wallpaper.
    Ink,
    /// Red, green and blue, a byte each.
    Fixed(u32),
}

impl From<Paint> for String {
    fn from(paint: Paint) -> Self {
        match paint {
            Paint::Apps => "apps".into(),
            Paint::Level => "level".into(),
            Paint::Ink => "ink".into(),
            Paint::Fixed(color) => format!("#{color:06x}"),
        }
    }
}

impl TryFrom<String> for Paint {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let fixed = || {
            let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
            u32::from_str_radix(digits, 16).ok().map(Self::Fixed)
        };
        match text.as_str() {
            "apps" => Ok(Self::Apps),
            "level" => Ok(Self::Level),
            "ink" => Ok(Self::Ink),
            _ => fixed().ok_or_else(|| format!("no paint is called {text:?}")),
        }
    }
}
