//! How much of what a plot shows a later drawing of it changes. That tells a chart that goes on
//! with its next readings from one that shows something else, and lets a command prove that the
//! seconds a user follows stay as they are.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::content::{Content, Dot};
use crate::live_plot::time::seconds_f64;

/// What is drawn of the seconds one point stands for.
#[derive(Default)]
struct Drawn {
    /// Each line of its own, as its color and where it stands.
    lines: BTreeSet<(u32, [u32; 2])>,
    /// The layers with any height, from the lowest up.
    layers: Vec<Layer>,
}

/// A layer of a stack at one point.
#[derive(Clone, Copy, PartialEq)]
struct Layer {
    bottom: f32,
    top: f32,
    color: u32,
}

/// How many of the seconds within `seen` look another way in `after` than in `before`. The layers
/// of a stack do where a stretch taller than a point has another color, since nobody sees less.
pub(crate) fn redrawn(before: &Content, after: &Content, seen: &Range<f64>) -> usize {
    let point = after.scale.map_or(0.0, |scale| {
        (scale.maximum - scale.minimum) / f32::from(after.strip.height)
    });
    let (before, after) = (redrawn_marks(before, seen), redrawn_marks(after, seen));
    let kept = |(seconds, drawn): &(&(u64, u64), &Drawn)| {
        after.get(*seconds).is_some_and(|next| {
            drawn.lines == next.lines && !redrawn_layers(&drawn.layers, &next.layers, point)
        })
    };
    let parted = before.iter().filter(|mark| !kept(mark));
    let parted = parted.map(|((start, _), _)| *start);
    let new = after
        .keys()
        .filter(|seconds| !before.contains_key(*seconds));
    let new = new.map(|(start, _)| *start);
    parted.chain(new).collect::<BTreeSet<u64>>().len()
}

/// What `content` draws of each point within `seen`, by the seconds the point stands for.
fn redrawn_marks(content: &Content, seen: &Range<f64>) -> BTreeMap<(u64, u64), Drawn> {
    let within =
        |dot: &&Dot| seen.start <= seconds_f64(dot.start) && seconds_f64(dot.end) <= seen.end;
    let mut marks: BTreeMap<(u64, u64), Drawn> = BTreeMap::new();
    for trace in content.traces() {
        for dot in trace.dots.iter().filter(within) {
            let mark = marks.entry((dot.start, dot.end)).or_default();
            if !trace.look.layered {
                let heights = [dot.bottom.to_bits(), dot.top.to_bits()];
                mark.lines.insert((trace.look.tint, heights));
            } else if dot.top > dot.bottom {
                mark.layers.push(Layer {
                    bottom: dot.bottom,
                    top: dot.top,
                    color: trace.look.tint,
                });
            }
        }
    }
    for mark in marks.values_mut() {
        let layers = &mut mark.layers;
        layers.sort_by(|left, right| left.bottom.total_cmp(&right.bottom));
    }
    marks
}

/// Whether a stretch taller than `least` has one color in `before` and another in `after`.
fn redrawn_layers(before: &[Layer], after: &[Layer], least: f32) -> bool {
    if before == after {
        return false;
    }
    let ends = |layers: &[Layer]| {
        let ends = layers.iter().flat_map(|layer| [layer.bottom, layer.top]);
        ends.collect::<Vec<f32>>()
    };
    let mut cuts = ends(before);
    cuts.extend(ends(after));
    cuts.sort_by(f32::total_cmp);

    let (mut left, mut right) = (before, after);
    let mut parted = 0.0;
    for cut in cuts.windows(2) {
        let (low, high) = (cut[0], cut[1]);
        let colors = [&mut left, &mut right].map(|layers| {
            // Those that end under this stretch are done with.
            let under = layers.iter().take_while(|layer| layer.top <= low).count();
            *layers = &layers[under..];
            let here = layers.first().filter(|layer| layer.bottom < high);
            here.map(|layer| layer.color)
        });
        parted = if colors[0] == colors[1] {
            0.0
        } else {
            parted + (high - low)
        };
        if parted > least {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[path = "charts_redrawn_tests.rs"]
mod tests;
