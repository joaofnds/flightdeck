//! Where it went: what the whole Mac used of a part, split into a band for each App. This file
//! works out how tall each band is and where it ends. It draws nothing.
use std::ops::Range;

use num_traits::ToPrimitive;

use crate::live_simple::Heard;

/// What the smallest Apps are called together, where the module has no room to name each.
const REST: &str = "All other apps";
/// The least part of the whole worth a band.
const SHARE_MIN: f32 = 0.002;
/// The room a name takes.
const ROW_HEIGHT: f32 = 19.0;
const ROW_GAP: f32 = 2.0;
/// The room each band is to have before the smallest share one, so the widest stays wide.
const ROW_ROOM: f32 = 30.0;
const ROWS_MIN: usize = 4;
/// The tallest the bands stand together, past which they no longer read as bands.
const HEIGHT_MAX: f32 = 190.0;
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
}

/// The shares of a chart by App, `lines`, that a module `room` tall can name, in the chart's order.
pub(crate) fn shares(lines: &[Heard], room: f32) -> Vec<Share> {
    // Over the Mac's own line a chart stacks no App, the other Apps, and then its Apps.
    let [apps @ .., other, no_app, whole] = lines else {
        return Vec::new();
    };
    let least = whole.value.unwrap_or(0.0) * SHARE_MIN;
    let share = |heard: &Heard| Share {
        name: heard.name.clone(),
        color: heard.color,
        value: heard.value.unwrap_or(0.0),
    };
    let mut shares: Vec<Share> = apps.iter().map(share).collect();
    shares.retain(|share| share.value > least);
    let (mut other, no_app) = (share(other), share(no_app));

    let rows_max = (room / ROW_ROOM).floor().to_usize().unwrap_or(ROWS_MIN);
    // The two that name no App keep a row each.
    let apps_max = rows_max.max(ROWS_MIN) - 2;
    while shares.len() > apps_max {
        let smallest = (0..shares.len())
            .min_by(|&left, &right| shares[left].value.total_cmp(&shares[right].value));
        let Some(smallest) = smallest else {
            unreachable!("more Apps than the module has rows for are at least one");
        };
        other.value += shares.remove(smallest).value;
        REST.clone_into(&mut other.name);
    }
    shares.extend(
        [other, no_app]
            .into_iter()
            .filter(|share| share.value > least),
    );
    shares
}

/// The bands of `shares` in a room `room` tall, each as tall as its share of them all, with their
/// far ends apart enough to name. A Mac that used less than `calm` altogether draws thinner ones,
/// so a quiet Mac doesn't look like a busy one.
pub(crate) fn bands(shares: Vec<Share>, room: f32, calm: f32) -> Vec<Band> {
    let total: f32 = shares.iter().map(|share| share.value).sum();
    if total <= 0.0 {
        return Vec::new();
    }

    let scale = bands_scale(&shares, total, room);
    let scale = if total < calm {
        scale * total / calm
    } else {
        scale
    };
    let mut leaves = (room - total * scale) / 2.0;
    let mut row = (room - rows_height(&shares, scale)) / 2.0;
    shares
        .into_iter()
        .map(|share| {
            let height = share.value * scale;
            let middle = row + height.max(ROW_HEIGHT) / 2.0;
            let band = Band {
                leaves: leaves..leaves + height,
                arrives: middle - height / 2.0..middle + height / 2.0,
                share,
            };
            leaves += height;
            row += row_height(height);
            band
        })
        .collect()
}

/// The most points a unit can take and leave each band its row.
fn bands_scale(shares: &[Share], total: f32, room: f32) -> f32 {
    let mut fits = 0.0;
    let mut most = room.min(HEIGHT_MAX) / total;
    for _ in 0..SCALE_STEPS {
        let scale = f32::midpoint(fits, most);
        if rows_height(shares, scale) <= room {
            fits = scale;
        } else {
            most = scale;
        }
    }
    fits
}

fn rows_height(shares: &[Share], scale: f32) -> f32 {
    let rows = shares.iter().map(|share| row_height(share.value * scale));
    rows.sum::<f32>() - ROW_GAP
}

/// What a band `height` tall takes with its name beside it.
fn row_height(height: f32) -> f32 {
    height.max(ROW_HEIGHT) + ROW_GAP
}

#[cfg(test)]
#[path = "live_simple_flow_tests.rs"]
mod tests;
