//! Where it went: what the whole Mac used of a part, split into a band for each App, and the band
//! of the App that used most into its programs. Where the user asks who started it, each App's band
//! holds the work of everything it started, and the largest splits into those Apps. Of an App
//! singled out it splits only what that one used, or sets it beside the others where it ran one
//! program. This file works out how tall each band is and where it ends. It draws nothing.
use std::ops::Range;

use num_traits::ToPrimitive;

use crate::live_board::ink;
use crate::live_projection::REST_OF_MAC;
use crate::live_simple::Heard;

/// What the smallest Apps are called together, where the module has no room to name each.
pub(crate) const REST: &str = "All other apps";
/// What the processes beside one singled out are called together.
pub(crate) const REST_PROCESSES: &str = "All other processes";
/// The most Apps named beside one singled out, past which their bands draw the eye from its own.
const OTHERS_MAX: usize = 6;
/// What the recording does not say whose it was, or who started it.
pub(crate) const NOT_RECORDED: &str = "Not recorded";
/// The most programs named, past which none is large.
const PROGRAMS_MAX: usize = 9;
/// The least part of the whole a program is named for, as twice the least an App is.
const PROGRAM_SHARE_MIN: f32 = 0.004;
/// The least an App uses for its programs to matter, as a part of what a Mac at work uses.
const PROGRAMS_CALM_MIN: f32 = 0.05;
/// How far a program's color goes from its App's, to white for the largest and to the module's
/// own dark for the smallest.
const TINT_LIGHT: f32 = 0.42;
const TINT_DARK: f32 = 0.45;
/// The least part of the whole worth a band.
const SHARE_MIN: f32 = 0.002;
/// The room a name takes.
const ROW_HEIGHT: f32 = 19.0;
const ROW_GAP: f32 = 2.0;
/// The room each band is to have before the smallest share one, so the widest stays wide.
const ROW_ROOM: f32 = 30.0;
const ROWS_MIN: usize = 4;
/// The most room between two rows where the module has some to spare, past which the bands no
/// longer read as one whole taken apart.
const ROW_SPREAD_MAX: f32 = 22.0;
/// How much of a tall module the bands take together, which leaves room for the bends that part
/// them, and the least and the most that is, past which they no longer read as bands.
const HEIGHT_SHARE: f32 = 0.6;
const HEIGHT_MIN: f32 = 230.0;
const HEIGHT_MAX: f32 = 340.0;
/// How many times the scale's bounds are halved, past what a pixel can show.
const SCALE_STEPS: u8 = 30;

/// A share of what the whole Mac used, named and colored as its layer of the chart.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Share {
    pub(crate) name: String,
    pub(crate) color: u32,
    pub(crate) value: f32,
}

/// A share as it draws, each end as its top and bottom under the top of the room it has.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Band {
    pub(crate) share: Share,
    pub(crate) leaves: Range<f32>,
    pub(crate) arrives: Range<f32>,
    /// The bands it splits into where it arrives, none for a share that is not split.
    pub(crate) inner: Vec<Band>,
}

/// What the module gives each App: the work of its own programs, or that of everything it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FlowBy {
    #[default]
    Program,
    Starter,
}

impl FlowBy {
    pub(crate) const ALL: [Self; 2] = [Self::Program, Self::Starter];

    pub(crate) const fn words(self) -> &'static str {
        match self {
            Self::Program => "By app",
            Self::Starter => "By who started it",
        }
    }

    /// What the smallest things an App splits into are called together.
    const fn rest(self) -> &'static str {
        match self {
            Self::Program => "Other programs",
            Self::Starter => "Other apps",
        }
    }
}

/// What the first of the shares splits into, each a share too.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Inner {
    programs: Vec<Share>,
}

/// The shares of a chart by App, `lines`, that a module `room` tall can name, the App of most
/// first, since the page's headline names that one. The chart draws an App where it first stood.
pub(crate) fn shares(lines: &[Heard], room: f32) -> Vec<Share> {
    let share = |heard: &Heard| Share {
        name: heard.name.clone(),
        color: heard.color,
        value: heard.value.unwrap_or(0.0),
    };
    if let [singled] = lines {
        return vec![share(singled)];
    }
    // Over the Mac's own line a chart stacks no App, the other Apps, and then its Apps.
    let [apps @ .., other, no_app, whole] = lines else {
        return Vec::new();
    };
    let apps = apps.iter().map(share).collect();
    let rest = [share(other), share(no_app)];
    shares_named(apps, rest, (whole.value.unwrap_or(0.0), room))
}

/// The shares of the `starters`, which started what the Apps used of the `whole` Mac's together,
/// `apps`, that a module `room` tall can name, the largest first. A recording that does not say
/// who started some of it has that apart.
pub(crate) fn shares_started(
    starters: Vec<Share>,
    (apps, whole): (f32, f32),
    room: f32,
) -> Vec<Share> {
    let known: f32 = starters.iter().map(|share| share.value).sum();
    let gray = |name: &str, color: u32, value: f32| Share {
        name: name.to_owned(),
        color,
        value: value.max(0.0),
    };
    let rest = [
        gray(REST, ink::OTHER_APPS, 0.0),
        gray(NOT_RECORDED, ink::OTHER_APPS, apps - known),
        gray(REST_OF_MAC, ink::REST_OF_MAC, whole - apps.max(known)),
    ];
    shares_named(starters, rest, (whole, room))
}

/// Those of `apps` with a share of the `whole` worth a band, the largest first, as many as a module
/// `room` tall can name beside `rest`, which name no App and end the list. The first of
/// them takes in every App left out, since together those can use as much as one that is named.
fn shares_named<const REST_COUNT: usize>(
    mut apps: Vec<Share>,
    mut rest: [Share; REST_COUNT],
    (whole, room): (f32, f32),
) -> Vec<Share> {
    const { assert!(REST_COUNT > 0) };
    const { assert!(REST_COUNT < ROWS_MIN) };
    let least = whole * SHARE_MIN;
    apps.sort_by(|left, right| right.value.total_cmp(&left.value));
    let large = apps.partition_point(|share| share.value > least);

    let rows_max = (room / ROW_ROOM).floor().to_usize().unwrap_or(ROWS_MIN);
    // The smallest Apps together take one whenever some have no row of their own.
    let rest_rows = 1 + rest[1..].iter().filter(|share| share.value > least).count();
    let apps_max = rows_max.max(ROWS_MIN) - rest_rows;
    let left_out = apps.drain(large.min(apps_max)..);
    let left_out: f32 = left_out.map(|share| share.value).sum();
    if left_out > 0.0 {
        rest[0].value += left_out;
        REST.clone_into(&mut rest[0].name);
    }
    apps.extend(rest.into_iter().filter(|share| share.value > least));
    apps
}

/// Has `shares`, over a time the recording does not have the Apps of all along, call what it names
/// no App for what it is, since the Apps did most of it.
pub(crate) fn unrecorded(shares: &mut Vec<Share>) {
    let Some(place) = shares.iter().position(|share| share.name == REST_OF_MAC) else {
        return;
    };
    let rest = shares[place].value;
    let mut others = shares.iter_mut();
    if let Some(unknown) = others.find(|share| share.name == NOT_RECORDED) {
        unknown.value += rest;
        shares.remove(place);
    } else {
        NOT_RECORDED.clone_into(&mut shares[place].name);
    }
}

/// What the rest of the Mac used beside the only share of `shares`, which alone would fill the
/// module and say nothing of how much of the Mac's work it is: the biggest of `others` by name, the
/// largest first, the rest of them together as `rest`, and what no App accounts for of the `whole`
/// Mac's. Each is gray, since the one singled out has the only color. None beside several shares,
/// and none where that one used all of it.
pub(crate) fn beside(
    shares: &[Share],
    (mut others, rest): (Vec<(String, f32)>, &str),
    whole: Option<f32>,
) -> Vec<Share> {
    let [singled] = shares else {
        return Vec::new();
    };
    let apps = singled.value + others.iter().map(|(_, value)| value).sum::<f32>();
    // The Apps can pass the whole, as the layers of a chart can.
    let no_app = whole.map_or(0.0, |whole| (whole - apps).max(0.0));
    let least = (apps + no_app) * SHARE_MIN;
    others.sort_by(|(_, left), (_, right)| right.total_cmp(left));
    let large = others.iter().filter(|(_, value)| *value > least).count();
    let named = large.min(OTHERS_MAX);
    let left: f32 = others[named..].iter().map(|(_, value)| value).sum();
    others.truncate(named);
    if left > least {
        others.push((rest.to_owned(), left));
    }

    let gray = |color: u32| move |(name, value)| Share { name, color, value };
    let no_app = (no_app > least).then(|| (REST_OF_MAC.to_owned(), no_app));
    others
        .into_iter()
        .map(gray(ink::OTHER_APPS))
        .chain(no_app.map(gray(ink::REST_OF_MAC)))
        .collect()
}

/// The App of `lines`, those `shares` split, that used most.
pub(crate) fn busiest<'a>(shares: &'a [Share], lines: &[Heard]) -> Option<&'a Share> {
    let apps = match lines {
        [singled] => std::slice::from_ref(singled),
        [apps @ .., _other, _no_app, _whole] => apps,
        _ => &[],
    };
    let first = shares.first()?;
    // Where no App used enough to be named, the others together come first.
    apps.iter()
        .any(|line| line.name == first.name)
        .then_some(first)
}

/// What the first of `shares` splits into `by`, each a part of it in `parts`, the largest first,
/// that a module `room` tall can name beside the other shares. None where the App ran one program
/// or started none but itself, which would say its name twice, or used too little of what a Mac at
/// work does, `calm`.
pub(crate) fn inner(
    shares: &[Share],
    (by, parts): (FlowBy, &[(String, f32)]),
    (room, calm): (f32, f32),
) -> Inner {
    let app = &shares[0];
    if parts.is_empty() || app.value < calm * PROGRAMS_CALM_MIN {
        return Inner::default();
    }
    let whole: f32 = shares.iter().map(|share| share.value).sum();
    let beside = row_height(0.0) * (shares.len() - 1).to_f32().unwrap_or(f32::MAX);
    let rows = ((room - beside) / row_height(0.0)).floor().to_usize();
    let rows = rows.unwrap_or(0).clamp(2, PROGRAMS_MAX);

    let least = whole * PROGRAM_SHARE_MIN;
    let named = parts.iter().filter(|(_, part)| part * app.value > least);
    let named = named.count();
    // The rest takes a row of its own wherever it is worth one, as does what no part names.
    let left_of = |named: usize| 1.0 - parts[..named].iter().map(|(_, part)| part).sum::<f32>();
    let left = left_of(named);
    let named = if named > rows || (named == rows && left * app.value > least) {
        rows - 1
    } else {
        named
    };
    let left = left_of(named);
    let mut programs: Vec<(String, f32)> = parts[..named].to_vec();
    if left * app.value > least {
        programs.push((by.rest().to_owned(), left));
    }

    let count = programs.len();
    // Who started a program is worth saying of one alone.
    let named_once = |(only, _): &(String, f32)| by == FlowBy::Starter && *only != app.name;
    if count < 2 && !programs.first().is_some_and(named_once) {
        return Inner::default();
    }
    let programs = programs.into_iter().enumerate();
    Inner {
        programs: programs
            .map(|(place, (name, part))| Share {
                name,
                color: tint(app.color, place, count),
                value: part * app.value,
            })
            .collect(),
    }
}

/// The color of the program at `place` of `count`, a tint of its App's.
pub(crate) fn tint(color: u32, place: usize, count: usize) -> u32 {
    let last = count.saturating_sub(1).max(1);
    let along = place.to_f32().unwrap_or(0.0) / last.to_f32().unwrap_or(1.0);
    let toward = TINT_LIGHT - along * (TINT_LIGHT + TINT_DARK);
    let (end, part) = if toward >= 0.0 {
        (0x00ff_ffff, toward)
    } else {
        (ink::MODULE, -toward)
    };
    let mixed = [16, 8, 0].map(|shift| {
        let channel = |color: u32| f32::from(u8::try_from((color >> shift) & 0xff).unwrap_or(0));
        let mixed = channel(color) + (channel(end) - channel(color)) * part;
        mixed.round().to_u32().unwrap_or(0) << shift
    });
    mixed.into_iter().sum()
}

/// The bands of `shares` in a room `room` tall, each as tall as its share of them all, with their
/// far ends apart enough to name and spread over the room left, one of them split into `inner`. A
/// Mac that used less than `calm` altogether draws thinner ones, so a quiet Mac doesn't look like a
/// busy one.
pub(crate) fn bands(shares: Vec<Share>, inner: &Inner, (room, calm): (f32, f32)) -> Vec<Band> {
    let total: f32 = shares.iter().map(|share| share.value).sum();
    if total <= 0.0 {
        return Vec::new();
    }

    let scale = bands_scale(&shares, inner, total, room);
    let scale = if total < calm {
        scale * total / calm
    } else {
        scale
    };
    let mut leaves = (room - total * scale) / 2.0;
    let rows = rows_height(&shares, inner, scale);
    let gaps = (shares.len() - 1).to_f32().unwrap_or(f32::MAX);
    let spread = ((room - rows) / gaps.max(1.0)).clamp(0.0, ROW_SPREAD_MAX);
    let mut row = (room - rows - spread * gaps) / 2.0;
    let shares = shares.into_iter().enumerate();
    shares
        .map(|(index, share)| {
            let height = share.value * scale;
            let inner = inner.of(index);
            let room = share_height(height, inner, scale);
            let middle = row + (room - ROW_GAP) / 2.0;
            let arrives = middle - height / 2.0..middle + height / 2.0;
            let band = Band {
                leaves: leaves..leaves + height,
                inner: bands_inner(inner, arrives.start, row, scale),
                arrives,
                share,
            };
            leaves += height;
            row += room + spread;
            band
        })
        .collect()
}

/// The bands of `programs` from where their App's band arrives at `leaves`, their rows from `row`.
fn bands_inner(programs: &[Share], mut leaves: f32, mut row: f32, scale: f32) -> Vec<Band> {
    programs
        .iter()
        .map(|share| {
            let height = share.value * scale;
            let middle = row + height.max(ROW_HEIGHT) / 2.0;
            let band = Band {
                share: share.clone(),
                leaves: leaves..leaves + height,
                arrives: middle - height / 2.0..middle + height / 2.0,
                inner: Vec::new(),
            };
            leaves += height;
            row += row_height(height);
            band
        })
        .collect()
}

impl Inner {
    /// The programs of the share at `index`, none where it is not the one split.
    pub(crate) fn of(&self, index: usize) -> &[Share] {
        if index == 0 { &self.programs } else { &[] }
    }
}

/// The most points a unit can take and leave each band its row.
fn bands_scale(shares: &[Share], inner: &Inner, total: f32, room: f32) -> f32 {
    let mut fits = 0.0;
    let height = (room * HEIGHT_SHARE).clamp(HEIGHT_MIN, HEIGHT_MAX);
    let mut most = room.min(height) / total;
    for _ in 0..SCALE_STEPS {
        let scale = f32::midpoint(fits, most);
        if rows_height(shares, inner, scale) <= room {
            fits = scale;
        } else {
            most = scale;
        }
    }
    fits
}

fn rows_height(shares: &[Share], inner: &Inner, scale: f32) -> f32 {
    let rows = shares.iter().enumerate();
    let rows = rows.map(|(index, share)| share_height(share.value * scale, inner.of(index), scale));
    rows.sum::<f32>() - ROW_GAP
}

/// What a band `height` tall takes with its name, or with the rows of its `programs`.
fn share_height(height: f32, programs: &[Share], scale: f32) -> f32 {
    let rows = programs
        .iter()
        .map(|program| row_height(program.value * scale));
    row_height(height).max(rows.sum())
}

/// What a band `height` tall takes with its name beside it.
fn row_height(height: f32) -> f32 {
    height.max(ROW_HEIGHT) + ROW_GAP
}

#[cfg(test)]
#[path = "live_simple_flow_tests.rs"]
mod tests;
