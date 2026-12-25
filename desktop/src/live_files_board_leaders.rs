//! Whom a graph of a board draws on layers of their own, and in what order, while its range slides.
//! Every change repaints the seconds already drawn, so the reader loses the App they followed by
//! its color. A layer therefore keeps its App and its place until another App has clearly done
//! more for long.
use std::collections::BTreeMap;
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
use recording_files::read::RankedOwners;

use super::super::AppKeyed;

/// The least share of a chart an owner draws a layer for. A thinner one could not be seen.
const SHARE_MIN: f64 = 0.008;
/// How far past an owner's mean another's has to be to take its layer.
const LEAD_MIN: f64 = 1.25;
/// The least seconds the means stand for, the first ones included, though they come from the range
/// alone. The programs of a build come and go within a minute, so means over a short range would
/// trade their layers all the time.
const MEAN_SECONDS_MIN: u64 = 15 * 60;
/// The least mean kept of an owner without a layer, as a share of all of them, which bounds how
/// many are kept.
const MEAN_SHARE_MIN: f64 = 0.001;
/// Those drawn are quiet while they read less than this share of what the biggest did.
const QUIET_SHARE: f64 = 1.0 / 3.0;
/// How long they are quiet before the biggest take their layers.
const QUIET_SECONDS: u64 = 60;

#[derive(Clone, Default)]
pub(super) struct Leaders {
    /// From the lowest layer up.
    layers: Vec<AppKeyed>,
    /// What each owner read in a second. Empty before the first range.
    means: BTreeMap<AppKeyed, f64>,
    quiet_seconds: u64,
    /// The range last followed.
    seconds: Range<u64>,
}

impl Leaders {
    pub(super) fn layers(&self) -> &[AppKeyed] {
        &self.layers
    }

    /// Follows the range to `seconds`, over which `ranked` ranks everyone, and gives at most
    /// `count` of them layers. A range that holds little of the last one starts anew, with the
    /// biggest at the bottom.
    pub(super) fn follow(&mut self, ranked: &RankedOwners, seconds: &Range<u64>, count: usize) {
        let length = seconds.end - seconds.start;
        let slid = slides(&self.seconds, seconds);
        if !slid {
            *self = Self::default();
        }
        let passed = if slid {
            self.seconds.end.abs_diff(seconds.end)
        } else {
            0
        };
        self.seconds = seconds.clone();

        let sums = Sums::of(ranked);
        self.means_follow(&sums, length, passed);
        self.layers.truncate(count);
        self.leading_take(&sums, count);

        self.quiet_seconds = if self.quiet(&sums, count) {
            self.quiet_seconds + passed
        } else {
            0
        };
        if self.quiet_seconds > QUIET_SECONDS {
            self.quiet_seconds = 0;
            // The old means would hand the layers on again within seconds.
            self.means.clear();
            self.means_follow(&sums, length, passed);
            self.quiet_leave(&sums, count);
        }
        assert!(self.layers.len() <= count);
    }

    fn mean(&self, owner: &AppKeyed) -> f64 {
        self.means.get(owner).copied().unwrap_or(0.0)
    }

    /// Takes the `passed` seconds that a range `length` long moved into the means, as its own mean.
    /// The first means are those of the range.
    fn means_follow(&mut self, sums: &Sums, length: u64, passed: u64) {
        let most = MEAN_SECONDS_MIN.max(length);
        let share = if self.means.is_empty() {
            1.0
        } else {
            ratio(passed.min(most), most)
        };
        for mean in self.means.values_mut() {
            *mean *= 1.0 - share;
        }
        for (owner, sum) in &sums.owners {
            let read = sum / ratio(length.max(1), 1);
            *self.means.entry(owner.clone()).or_default() += read * share;
        }

        let least = self.means.values().sum::<f64>() * MEAN_SHARE_MIN;
        let layers = &self.layers;
        self.means
            .retain(|owner, mean| *mean > least || layers.contains(owner));
    }

    /// Gives a layer over the others to each owner in view for which one is free, or whose mean is
    /// well past the least of those drawn, which then leaves its own.
    fn leading_take(&mut self, sums: &Sums, count: usize) {
        let mut leading: Vec<(&AppKeyed, f64)> = sums
            .in_view()
            .filter(|(owner, _)| !self.layers.contains(owner))
            .map(|(owner, _)| (owner, self.mean(owner)))
            .collect();
        leading.sort_by(|(_, left), (_, right)| right.total_cmp(left));

        for (owner, mean) in leading {
            if self.layers.len() == count {
                let means = self.layers.iter().map(|drawn| self.mean(drawn)).enumerate();
                let least = means.min_by(|(_, left), (_, right)| left.total_cmp(right));
                let Some((place, _)) = least.filter(|(_, least)| mean > least * LEAD_MIN) else {
                    return;
                };
                self.layers.remove(place);
            }
            self.layers.push(owner.clone());
        }
    }

    fn quiet(&self, sums: &Sums, count: usize) -> bool {
        let biggest: f64 = sums.in_view().take(count).map(|(_, sum)| sum).sum();
        let drawn = sums.owners.iter();
        let drawn = drawn.filter(|(owner, _)| self.layers.contains(owner));
        drawn.map(|(_, sum)| sum).sum::<f64>() < biggest * QUIET_SHARE
    }

    /// Gives the layers to the biggest in view. Those that had one already stay under the others.
    fn quiet_leave(&mut self, sums: &Sums, count: usize) {
        let biggest: Vec<&AppKeyed> = sums.in_view().take(count).map(|(owner, _)| owner).collect();
        self.layers.retain(|owner| biggest.contains(&owner));
        for owner in biggest {
            if !self.layers.contains(owner) {
                self.layers.push(owner.clone());
            }
        }
    }
}

/// What each owner of a range read, the biggest first.
struct Sums {
    owners: Vec<(AppKeyed, f64)>,
    /// With what no owner has a name for.
    all: f64,
}

impl Sums {
    fn of(ranked: &RankedOwners) -> Self {
        let mut all = 0.0;
        let mut owners = Vec::new();
        for owner in ranked.ranked() {
            let Some(sum) = ranked.reading(owner).sum.to_f64() else {
                unreachable!("every sum fits in a float");
            };
            all += sum;
            if owner.kind != KeyKind::Ungrouped {
                owners.push(((owner.kind, owner.key.clone()), sum));
            }
        }
        owners.sort_by(|(_, left), (_, right)| right.total_cmp(left));
        Self { owners, all }
    }

    /// Those whose layers could be seen.
    fn in_view(&self) -> impl Iterator<Item = (&AppKeyed, f64)> {
        let least = self.all * SHARE_MIN;
        let owners = self.owners.iter();
        owners
            .take_while(move |(_, sum)| *sum > least)
            .map(|(owner, sum)| (owner, *sum))
    }
}

/// Whether the range `next` still shows most of the range `last`, as one that follows the newest
/// second or is dragged does.
pub(super) fn slides(last: &Range<u64>, next: &Range<u64>) -> bool {
    let shared = last
        .end
        .min(next.end)
        .saturating_sub(last.start.max(next.start));
    let longer = (last.end - last.start).max(next.end - next.start);
    shared * 2 > longer
}

fn ratio(count: u64, of: u64) -> f64 {
    let (Some(count), Some(of)) = (count.to_f64(), of.to_f64()) else {
        unreachable!("every count fits in a float");
    };
    count / of
}
