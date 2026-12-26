//! Which owners a stacked graph draws on layers of their own, and in what order, while its range
//! slides. Everyone who takes a height that can be seen has a layer from before their first second
//! comes into view until their last one has left, so no second that was drawn changes its color or
//! its place.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
use recording_files::read::RankedOwners;

use super::super::AppKeyed;
use super::leaders::{ratio, slides};
use super::palette::Layer;

/// How many times a graph's height the least layer it draws goes into it. On a plot 250 points tall
/// that one is a point.
const HEIGHTS_MAX: f64 = 250.0;

#[derive(Clone, Default)]
pub(super) struct Layers {
    /// From the lowest up.
    owners: Vec<AppKeyed>,
    /// The range last followed.
    seconds: Range<u64>,
}

impl Layers {
    pub(super) fn owners(&self) -> &[AppKeyed] {
        &self.owners
    }

    /// Follows the range to `seconds`, over which each owner draws as `sizes` say, and gives at
    /// most `count` of them layers, the `named` that read most whatever their height, since a key
    /// names them on a Mac that rests. A newcomer goes on top of the others, and has no layer while
    /// `count` have one. A range that holds little of the last one starts anew, with the owner of
    /// most at the bottom.
    pub(super) fn follow(
        &mut self,
        sizes: &Sizes,
        seconds: &Range<u64>,
        (count, named): (usize, usize),
    ) {
        assert!(count > 0);
        assert!(named <= count);
        if !slides(&self.seconds, seconds) {
            self.owners.clear();
        }
        self.seconds = seconds.clone();
        // One that read nothing in view leaves no trace of its layer.
        self.owners.retain(|owner| sizes.size(owner).sum > 0.0);

        let drawn: BTreeSet<&AppKeyed> = self.owners.iter().collect();
        let newcomers = sizes
            .above(sizes.least(), named)
            .filter(|owner| !drawn.contains(owner));
        let newcomers = newcomers.take(count - drawn.len()).cloned();
        let newcomers: Vec<AppKeyed> = newcomers.collect();
        self.owners.extend(newcomers);
        assert!(self.owners.len() <= count);
    }
}

/// What an owner takes of a graph, in the unit of its measure.
#[derive(Clone, Copy, Default)]
pub(super) struct Size {
    /// The owner's readings added up.
    pub(super) sum: f64,
    /// About the highest point of its layer.
    pub(super) height: f64,
}

/// What each owner takes of a graph over the seconds its plot shows.
pub(super) struct Sizes {
    /// Those who have a name.
    owners: BTreeMap<AppKeyed, Size>,
    /// About how high the graph reaches.
    height: f64,
}

impl Sizes {
    /// Those of a graph whose axis never ends under `height_min`, whose points stand for
    /// `point_seconds` each, and whose owners `ranked` ranks over one stretch after another.
    pub(super) fn of(ranked: &[&RankedOwners], point_seconds: u64, height_min: f64) -> Self {
        let mut owners: BTreeMap<AppKeyed, Size> = BTreeMap::new();
        let (mut all, mut seconds) = (0.0, 0);
        for ranked in ranked {
            seconds += ranked.seconds();
            for owner in ranked.ranked() {
                let sum = sum_float(ranked.reading(owner).sum);
                all += sum;
                if owner.kind == KeyKind::Ungrouped {
                    continue;
                }
                let size = owners.entry((owner.kind, owner.key.clone())).or_default();
                size.sum += sum;
                size.height = size.height.max(ranked.highest(owner).unwrap_or(0.0));
            }
        }

        let point_seconds = ratio(point_seconds.max(1), 1);
        for size in owners.values_mut() {
            // A second's reading shows at its height only where a point stands for no more.
            size.height = size.height.min(size.sum / point_seconds);
        }
        let highest = owners.values().map(|size| size.height);
        let mean = all / ratio(seconds.max(1), 1);
        Self {
            height: highest.fold(height_min.max(mean), f64::max),
            owners,
        }
    }

    /// The layer `owner` has of the graph.
    pub(super) fn layer(&self, owner: &AppKeyed) -> Layer {
        let size = self.size(owner);
        Layer {
            owner: owner.clone(),
            share: if self.height > 0.0 {
                size.height / self.height
            } else {
                0.0
            },
            sum: size.sum,
        }
    }

    fn size(&self, owner: &AppKeyed) -> Size {
        self.owners.get(owner).copied().unwrap_or_default()
    }

    /// The least height that can be seen.
    fn least(&self) -> f64 {
        self.height / HEIGHTS_MAX
    }

    /// The `named` that read most and the others whose layers stand above `least`, the owner of
    /// most first.
    fn above(&self, least: f64, named: usize) -> impl Iterator<Item = &AppKeyed> {
        let owners = self.owners.iter();
        let mut above: Vec<_> = owners.filter(|(_, size)| size.sum > 0.0).collect();
        above.sort_by(|(_, left), (_, right)| right.sum.total_cmp(&left.sum));
        let above = above.into_iter().enumerate();
        let above = above.filter(move |(place, (_, size))| *place < named || size.height > least);
        above.map(|(_, (owner, _))| owner)
    }
}

fn sum_float(sum: i64) -> f64 {
    let Some(sum) = sum.to_f64() else {
        unreachable!("every sum fits in a float");
    };
    sum
}

#[cfg(test)]
#[path = "live_files_board_layers_tests.rs"]
mod tests;
