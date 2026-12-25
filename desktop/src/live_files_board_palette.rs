//! The color each App, program or process has for good. There are far more of them than colors a
//! reader can tell apart, so several share one, and nobody's ever changes: a color that did would
//! repaint what the reader follows.
use std::collections::BTreeMap;

use recording_files::apps::KeyKind;

use super::super::{AppKeyed, program_name};

/// How many owners a palette remembers the colors of, past those it draws.
pub(super) const OWNERS_MAX: usize = 512;
/// What an owner in view counts for at least, as a share of its graph. A small one may grow, so two
/// of them weigh a color down more than one does.
const WEIGHT_MIN: f64 = 0.02;
/// What an owner whose layer touches the newcomer's counts for, past what any color can weigh, as
/// two layers of one color look like one.
const WEIGHT_BESIDE: f64 = 1_000.0;

/// An owner of a layer, and the share it has of the graph.
pub(super) type Layer = (AppKeyed, f64);

#[derive(Clone)]
pub(super) struct Palette {
    colors: &'static [&'static str],
    owners: BTreeMap<AppKeyed, OwnColor>,
    /// How many times colors were given out.
    turns: u64,
}

/// The color of an owner.
#[derive(Clone, Copy)]
struct OwnColor {
    /// Its place in the palette.
    place: usize,
    /// The largest share of a graph the owner had while Flightdeck ran.
    share: f64,
    /// The turn a graph last drew the owner in, zero where none has since the app started.
    drawn: u64,
}

impl Palette {
    pub(super) fn of(colors: &'static [&'static str]) -> Self {
        assert!(!colors.is_empty());
        Self {
            colors,
            owners: BTreeMap::new(),
            turns: 0,
        }
    }

    /// The color of `owner`, none for one that no graph ever drew.
    pub(super) fn color(&self, owner: (KeyKind, &[u8])) -> Option<&'static str> {
        let colored = self.owners.get(&color_key(owner))?;
        Some(self.colors[colored.place])
    }

    /// The owners remembered, each with its color.
    pub(super) fn owned(&self) -> impl Iterator<Item = (&AppKeyed, &'static str)> {
        let owners = self.owners.iter();
        owners.map(|(owner, colored)| (owner, self.colors[colored.place]))
    }

    /// Gives `owner` the color it had in an earlier run, unless it is none of these or the owner
    /// has one.
    pub(super) fn own(&mut self, owner: &AppKeyed, color: &str) {
        let place = self.colors.iter().position(|own| *own == color);
        if let Some(place) = place.filter(|_| self.owners.len() < OWNERS_MAX) {
            let colored = OwnColor {
                place,
                share: 0.0,
                drawn: 0,
            };
            let key = color_key((owner.0, &owner.1));
            self.owners.entry(key).or_insert(colored);
        }
    }

    /// Gives each owner of the `stacks` a color where it has none, the lowest layer of each stack
    /// first. It takes the color that shows least now, then the one whose owners were smallest, so
    /// the largest Apps on the page have colors of their own.
    pub(super) fn give(&mut self, stacks: &[Vec<Layer>]) {
        self.turns += 1;
        for (owner, share) in stacks.iter().flatten() {
            if let Some(colored) = self.owners.get_mut(&color_key((owner.0, &owner.1))) {
                colored.drawn = self.turns;
                colored.share = colored.share.max(*share);
            }
        }

        let tallest = stacks.iter().map(Vec::len).max().unwrap_or(0);
        for layer in 0..tallest {
            for stack in stacks {
                if let Some((owner, share)) = stack.get(layer) {
                    self.give_one(owner, *share, stacks);
                }
            }
        }
        self.give_forgets();
    }

    fn give_one(&mut self, owner: &AppKeyed, share: f64, stacks: &[Vec<Layer>]) {
        let key = color_key((owner.0, &owner.1));
        if self.owners.contains_key(&key) {
            return;
        }

        let shown = self.give_shown(&key, stacks);
        let mut known = vec![(0.0, 0_usize); self.colors.len()];
        for colored in self.owners.values() {
            known[colored.place].0 += colored.share;
            known[colored.place].1 += 1;
        }
        let place = (0..self.colors.len()).min_by(|&left, &right| {
            let shown = shown[left].total_cmp(&shown[right]);
            let largest = known[left].0.total_cmp(&known[right].0);
            shown.then(largest).then(known[left].1.cmp(&known[right].1))
        });
        let Some(place) = place else {
            unreachable!("a palette has colors");
        };
        let colored = OwnColor {
            place,
            share,
            drawn: self.turns,
        };
        self.owners.insert(key, colored);
    }

    /// What each color weighs in the `stacks` to a newcomer known by `key`.
    fn give_shown(&self, key: &AppKeyed, stacks: &[Vec<Layer>]) -> Vec<f64> {
        let mut shown = vec![0.0; self.colors.len()];
        for stack in stacks {
            let keys = stack
                .iter()
                .map(|((kind, name), _)| color_key((*kind, name)));
            let keys: Vec<AppKeyed> = keys.collect();
            for (layer, (_, share)) in stack.iter().enumerate() {
                let Some(colored) = self.owners.get(&keys[layer]) else {
                    continue;
                };
                shown[colored.place] += share.max(WEIGHT_MIN);
                let above = layer
                    .checked_sub(1)
                    .is_some_and(|under| keys[under] == *key);
                let under = keys.get(layer + 1).is_some_and(|above| above == key);
                if above || under {
                    shown[colored.place] += WEIGHT_BESIDE;
                }
            }
        }
        shown
    }

    /// Forgets those no graph drew for longest, past as many as are remembered. Those just drawn
    /// stay, however many they are.
    fn give_forgets(&mut self) {
        let past = self.owners.len().saturating_sub(OWNERS_MAX);
        for _ in 0..past {
            let resting = self.owners.iter();
            let resting = resting.filter(|(_, colored)| colored.drawn < self.turns);
            let longest = resting.min_by_key(|(_, colored)| colored.drawn);
            let Some(owner) = longest.map(|(owner, _)| owner.clone()) else {
                return;
            };
            self.owners.remove(&owner);
        }
    }
}

/// What the color of an owner is known by. Every build of a test program ends its name another way,
/// and the reader takes them for one program.
fn color_key((kind, key): (KeyKind, &[u8])) -> AppKeyed {
    let name = match kind {
        KeyKind::Executable => program_name(key),
        KeyKind::Bundle | KeyKind::Ungrouped | KeyKind::Process => key,
    };
    (kind, name.to_vec())
}

#[cfg(test)]
#[path = "live_files_board_palette_tests.rs"]
mod tests;
