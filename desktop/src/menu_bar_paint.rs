//! The colors the menu bar draws a reading in.
use crate::charts;
use crate::data::{Line, Panel};
use crate::menu_bar_choice::Paint;
use crate::menu_bar_showing::{Level, Showing};

/// What the menu bar writes in over a dark wallpaper and over a light one.
const INK_LIGHT: u32 = 0x00ff_ffff;
const INK_DARK: u32 = 0x0000_0000;
/// What asks for attention over each, since a color that shows on one hardly shows on the other.
const HIGH_ON_DARK: u32 = charts::ORANGE;
const HIGH_ON_LIGHT: u32 = 0x008a_4b00;
const CRITICAL_ON_DARK: u32 = 0x00ff_5a4d;
const CRITICAL_ON_LIGHT: u32 = 0x00b3_261e;
/// What no App of its own fills, light enough to stand apart from the ground of a bar.
const OTHERS: u32 = 0x008b_919e;
/// An App with less than this share of what a bar shows would be thinner than a point.
const SHARE_MIN: f64 = 0.06;

/// Which ink the menu bar writes in now, which goes by the wallpaper behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ink {
    Light,
    Dark,
}

impl Ink {
    pub(crate) const fn color(self) -> u32 {
        match self {
            Self::Light => INK_LIGHT,
            Self::Dark => INK_DARK,
        }
    }

    /// What draws a reading of `level` in `paint`, none for one in the colors of its Apps.
    pub(crate) const fn paint(self, paint: Paint, level: Level) -> Option<u32> {
        match paint {
            Paint::Apps => None,
            Paint::Level => Some(self.level(level)),
            Paint::Ink => Some(self.color()),
            Paint::Fixed(color) => Some(color),
        }
    }

    /// What draws a reading that asks for as much attention as `level`.
    pub(crate) const fn level(self, level: Level) -> u32 {
        match (level, self) {
            (Level::Usual, _) => self.color(),
            (Level::High, Self::Light) => HIGH_ON_DARK,
            (Level::High, Self::Dark) => HIGH_ON_LIGHT,
            (Level::Critical, Self::Light) => CRITICAL_ON_DARK,
            (Level::Critical, Self::Dark) => CRITICAL_ON_LIGHT,
        }
    }
}

/// A part of a bar or a ring in one color, from where to where of its whole length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slice {
    pub color: u32,
    pub from: f64,
    pub to: f64,
}

impl Slice {
    /// The slice with its ends at the nearest of `steps` even steps, so that a change too small to
    /// see is none.
    pub(crate) fn stepped(self, steps: f64) -> Self {
        let nearest = |end: f64| (end * steps).round() / steps;
        Self {
            color: self.color,
            from: nearest(self.from),
            to: nearest(self.to),
        }
    }
}

/// What an App has of a reading, of all that was read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AppShare {
    pub color: u32,
    pub share: f64,
}

/// What fills a bar or a ring that shows `showing` in `paint`, from its foot up. `apps` is what
/// each App has of the reading, none before that was read. Empty where nobody read it.
pub(crate) fn slices(
    showing: &Showing,
    paint: Paint,
    ink: Ink,
    apps: Option<&[AppShare]>,
) -> Vec<Slice> {
    let Some(share) = showing.share else {
        return Vec::new();
    };
    let Some(color) = ink.paint(paint, showing.level) else {
        return slices_by_app(share, apps.unwrap_or_default());
    };
    vec![Slice {
        color,
        from: 0.0,
        to: share,
    }]
}

fn slices_by_app(share: f64, apps: &[AppShare]) -> Vec<Slice> {
    let mut slices = Vec::with_capacity(apps.len() + 1);
    let mut from = 0.0;
    for app in apps.iter().filter(|app| app.share >= SHARE_MIN) {
        // A mean of the last seconds may differ from the sum of the Apps' own.
        let to = (from + app.share * share).min(share);
        slices.push(Slice {
            color: app.color,
            from,
            to,
        });
        from = to;
    }
    if from < share {
        slices.push(Slice {
            color: OTHERS,
            from,
            to: share,
        });
    }
    slices
}

/// What each App of `panel`, a graph that stacks them, had of the reading over the last `seconds`
/// read, from the lowest up. Empty where nothing was used then.
pub(crate) fn app_shares(panel: &Panel, seconds: u64) -> Vec<AppShare> {
    let panel = panel.reached();
    let count = panel.positions.as_ref().map_or(0, Vec::len);
    let Some(newest) = (0..count).rev().find_map(|index| panel.second_at(index)) else {
        return Vec::new();
    };
    let recent = |index: &usize| {
        let second = panel.second_at(*index);
        second.is_some_and(|second| newest.saturating_sub(second) < seconds)
    };
    let recent: Vec<_> = (0..count).filter(recent).collect();
    let used = |line: &Line| -> f64 {
        let values = recent.iter().filter_map(|index| line.values[*index]);
        values.map(f64::from).sum()
    };
    let layers = panel.lines.iter().filter(|line| line.stack != Some(false));
    let whole: f64 = layers.clone().map(used).sum();
    if whole <= 0.0 {
        return Vec::new();
    }

    let apps = layers.filter(|line| line.legend_id.is_some());
    let shares = apps.map(|line| AppShare {
        color: charts::color(&line.color),
        share: used(line) / whole,
    });
    shares.collect()
}

#[cfg(test)]
#[path = "menu_bar_paint_tests.rs"]
mod tests;
