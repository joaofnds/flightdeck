//! The color each App, program or process has for good. There are far more of them than colors a
//! reader can tell apart, so several share one, and nobody's changes once it is drawn: a color that
//! did would repaint what the reader follows. Where two of the largest in a graph share one from an
//! earlier run, the smaller takes another before this run first draws it. The Apps a reader looks
//! for have full colors and the many small tools quiet ones, and a tool that grew to lead a graph
//! has a full one from the next run on.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

use model::programs::AppKey;
use recording_files::apps::KeyKind;

use super::super::{AppKeyed, app_known};

/// The share of all a graph adds up to from which an owner has a full color. With a lower bar more
/// tools of a build had one than there are colors, and two of one color stood side by side. Over a
/// day of several builds those that ever passed this one drew four fifths of a graph of the
/// processor and were 17 of its 243 layers.
const LEADS_SUM: f64 = 0.2;
/// The share of the graph's height such an owner has at least. On a Mac at rest a fifth of what
/// little there is makes no tool one to look for.
const LEADS_HEIGHT: f64 = 0.1;
/// The share of a graph's height from which an owner of an earlier set of colors has a full one of
/// these, where nobody kept what it added up to.
const LED_HEIGHT: f64 = 0.4;
const _: () = assert!(LED_HEIGHT > LEADS_HEIGHT);
/// How many owners a palette remembers the colors of, past those it draws.
pub(super) const OWNERS_MAX: usize = 2_048;
/// What an owner in view counts for at least, as a share of its graph. A small one may grow, so two
/// of them weigh a color down more than one does.
const WEIGHT_MIN: f64 = 0.02;
/// What one of those that read most of a graph the newcomer is in counts for besides, however low
/// its layer is, since the graph's key and the top of the table name them side by side.
const WEIGHT_NAMED: f64 = 1.0;
/// The owners of a graph that are named side by side.
const NAMED: usize = 10;
/// What an owner whose layer touches the newcomer's counts for, past what any color can weigh, as
/// two layers of one color look like one.
const WEIGHT_BESIDE: f64 = 1_000.0;

/// What an owner out of view weighs, as a share of its size, since it may come back beside the
/// newcomer but what the page shows now counts for more.
const WEIGHT_RESTING: f64 = 0.25;
/// What is left of an owner's size at each turn that draws it smaller or not at all, so that one
/// burst does not count for good.
const SIZE_KEPT: f64 = 1.0 - 1.0 / 512.0;
/// How much less a color has to weigh, as a share of what the one an owner has weighs, before a new
/// run gives it to them instead, so that no run repaints an App for little.
const WEIGHT_BETTER: f64 = 0.5;

/// The palette of the Apps, which every board of the app draws from, on any thread. Two that each
/// gave out colors would give one App two.
#[derive(Clone)]
pub(super) struct AppsPalette(Arc<Mutex<Palette>>);

impl AppsPalette {
    pub(super) fn of(palette: Palette) -> Self {
        Self(Arc::new(Mutex::new(palette)))
    }

    pub(super) fn color(&self, app: (KeyKind, &[u8])) -> Option<&'static str> {
        self.held().color(app)
    }

    pub(super) fn color_ran(&self, name: &[u8]) -> Option<&'static str> {
        self.held().color_ran(name)
    }

    pub(super) fn give(&self, stacks: &[Vec<Layer>]) {
        self.held().give(stacks);
    }

    pub(super) fn held(&self) -> MutexGuard<'_, Palette> {
        let Ok(palette) = self.0.lock() else {
            unreachable!("nothing panics while it holds the palette");
        };
        palette
    }
}

/// An owner's layer of a graph.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layer {
    pub(super) owner: AppKeyed,
    /// The share it has of the graph's height.
    pub(super) share: f64,
    /// The owner's readings added up. A program that ran for a moment stands higher than one that
    /// read far more in all, whom the graph's key names.
    pub(super) sum: f64,
}

impl Layer {
    /// That of a graph which draws `owner` and nobody else.
    pub(super) fn alone(owner: &AppKeyed) -> Self {
        Self {
            owner: owner.clone(),
            share: 1.0,
            sum: 1.0,
        }
    }
}

/// The colors a palette gives out. A place counts the full ones first.
#[derive(Clone, Copy)]
pub(super) struct Colors {
    /// Those of the Apps a reader looks for.
    pub(super) full: &'static [&'static str],
    /// Those of the many small tools between them, none where every owner has a full one. A build
    /// runs some sixty, and in full colors they turned each of its peaks into confetti.
    pub(super) quiet: &'static [&'static str],
}

impl Colors {
    const fn count(self) -> usize {
        self.full.len() + self.quiet.len()
    }

    fn at(self, place: usize) -> &'static str {
        let quiet = place.checked_sub(self.full.len());
        quiet.map_or_else(|| self.full[place], |quiet| self.quiet[quiet])
    }

    fn place(self, color: &str) -> Option<usize> {
        (0..self.count()).find(|place| self.at(*place) == color)
    }

    const fn full_places(self) -> Range<usize> {
        0..self.full.len()
    }

    const fn quiet_places(self) -> Range<usize> {
        self.full.len()..self.count()
    }

    fn is_quiet(self, place: usize) -> bool {
        self.quiet_places().contains(&place)
    }
}

#[derive(Clone)]
pub(super) struct Palette {
    colors: Colors,
    owners: BTreeMap<AppKeyed, OwnColor>,
    /// How many times colors were given out.
    turns: u64,
}

/// What the graphs draw at once, with each owner under the key its color is known by.
struct View {
    stacks: Vec<Vec<Layer>>,
    /// The least sum of each stack's owners that its graph names.
    named: Vec<f64>,
    keys: BTreeSet<AppKeyed>,
    /// Those that lead a graph, and those the user opens by an icon of their own.
    leading: BTreeSet<AppKeyed>,
}

impl View {
    fn of(stacks: &[Vec<Layer>]) -> Self {
        let keyed = |layer: &Layer| Layer {
            owner: app_known((layer.owner.0, &layer.owner.1)),
            ..*layer
        };
        let stacks = stacks.iter().map(|stack| stack.iter().map(keyed).collect());
        let stacks: Vec<Vec<Layer>> = stacks.collect();
        let keys = stacks.iter().flatten().map(|layer| layer.owner.clone());
        let named = stacks.iter().map(|stack| {
            let mut sums: Vec<f64> = stack.iter().map(|layer| layer.sum).collect();
            sums.sort_by(|left, right| right.total_cmp(left));
            sums.get(NAMED - 1).copied().unwrap_or(0.0)
        });
        let leading = stacks.iter().flat_map(|stack| {
            let all: f64 = stack.iter().map(|layer| layer.sum).sum();
            let leads = move |layer: &&Layer| {
                let much = layer.share >= LEADS_HEIGHT && layer.sum >= all * LEADS_SUM;
                much || layer.owner.0 == KeyKind::Bundle
            };
            stack.iter().filter(leads).map(|layer| layer.owner.clone())
        });
        Self {
            keys: keys.collect(),
            named: named.collect(),
            leading: leading.collect(),
            stacks,
        }
    }
}

/// The color of an owner.
#[derive(Clone, Copy)]
struct OwnColor {
    /// Its place in the palette.
    place: usize,
    /// The place it has from the next run on, none where that is the one it has. This run keeps the
    /// one it drew, since a change would repaint what is in view.
    next: Option<usize>,
    /// The share of a graph the owner had at its largest, which fades while it draws less.
    size: f64,
    /// The turn a graph last drew the owner in, zero where none has since the app started.
    drawn: u64,
}

impl OwnColor {
    /// The place of its color and that of the one it has from the next run on.
    fn places(&self) -> impl Iterator<Item = usize> {
        std::iter::once(self.place).chain(self.next)
    }
}

impl Palette {
    pub(super) fn of(colors: Colors) -> Self {
        assert!(!colors.full.is_empty());
        Self {
            colors,
            owners: BTreeMap::new(),
            turns: 0,
        }
    }

    /// The color of `owner`, none for one that no graph ever drew.
    pub(super) fn color(&self, owner: (KeyKind, &[u8])) -> Option<&'static str> {
        let colored = self.owners.get(&app_known(owner))?;
        Some(self.colors.at(colored.place))
    }

    /// The color of the App that ran the program `name`, none where no graph ever drew one. Only
    /// the name of a process says which App that is: the bundle named as it is, or whose name
    /// begins its own, as in a helper's, and otherwise the App of that program alone.
    pub(super) fn color_ran(&self, name: &[u8]) -> Option<&'static str> {
        let bundles = self.owners.iter().filter_map(|((kind, path), colored)| {
            let bundle = (*kind == KeyKind::Bundle).then_some(AppKey::Bundle(path).name())?;
            Some((bundle.strip_suffix(b".app").unwrap_or(bundle), colored))
        });
        let ran = bundles.filter(|(bundle, _)| {
            let rest = name.strip_prefix(*bundle);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(b" "))
        });
        let closest = ran.max_by_key(|(bundle, _)| bundle.len());
        closest.map_or_else(
            || self.color((KeyKind::Executable, name)),
            |(_, colored)| Some(self.colors.at(colored.place)),
        )
    }

    /// The owners remembered, each with the color the next run has for it and its size.
    pub(super) fn owned(&self) -> impl Iterator<Item = (&AppKeyed, &'static str, f64)> {
        let owners = self.owners.iter();
        owners.map(|(owner, colored)| {
            let place = colored.next.unwrap_or(colored.place);
            (owner, self.colors.at(place), colored.size)
        })
    }

    /// Gives `owner` the color and the size it had in an earlier run, unless the owner has one. A
    /// color that is none of these is of another Flightdeck. A large owner of one has the full
    /// color here that shows least, and a small one waits until it is drawn.
    pub(super) fn own(&mut self, owner: &AppKeyed, (color, size): (&str, f64)) {
        let key = app_known((owner.0, &owner.1));
        let place = self.colors.place(color).or_else(|| {
            (size >= LED_HEIGHT).then(|| {
                let weights = self.give_weights(&key, &View::of(&[]));
                lightest(&weights, self.colors.full_places())
            })
        });
        if let Some(place) = place.filter(|_| self.owners.len() < OWNERS_MAX) {
            let colored = OwnColor {
                place,
                next: None,
                size,
                drawn: 0,
            };
            self.owners.entry(key).or_insert(colored);
        }
    }

    /// Gives each owner of the `stacks` a color where it has none, the lowest layer of each stack
    /// first. It takes the color that shows least now and whose owners out of view are smallest, so
    /// the largest Apps have colors of their own.
    pub(super) fn give(&mut self, stacks: &[Vec<Layer>]) {
        let view = View::of(stacks);
        for (stack, named) in view.stacks.iter().zip(&view.named) {
            self.give_apart((stack, *named), &view);
        }

        self.turns += 1;
        for colored in self.owners.values_mut() {
            colored.size *= SIZE_KEPT;
        }
        for layer in view.stacks.iter().flatten() {
            if let Some(colored) = self.owners.get_mut(&layer.owner) {
                colored.drawn = self.turns;
                colored.size = colored.size.max(layer.share);
            }
        }

        let tallest = view.stacks.iter().map(Vec::len).max().unwrap_or(0);
        for place in 0..tallest {
            for stack in &view.stacks {
                if let Some(layer) = stack.get(place) {
                    self.give_one(layer, &view);
                }
            }
        }
        self.give_next(&view);
        self.give_forgets();
    }

    /// Takes the color of an earlier run from each owner the graph of `stack` names, those of at
    /// least the sum `named`, the smallest first, that shares it with a larger one named there
    /// while another color weighs much less. One this run has drawn keeps its color, whoever shares
    /// it, and so does one of a quiet color, whose repainting would tell a reader nothing.
    fn give_apart(&mut self, (stack, named): (&[Layer], f64), view: &View) {
        let known = stack.iter().filter(|layer| layer.sum >= named);
        let known = known.filter_map(|layer| {
            let colored = *self.owners.get(&layer.owner)?;
            Some((&layer.owner, colored, colored.size.max(layer.share)))
        });
        let mut known: Vec<_> = known.collect();
        known.sort_by(|(_, _, left), (_, _, right)| left.total_cmp(right));
        for (index, (key, colored, _)) in known.iter().enumerate() {
            let mut larger = known[index + 1..].iter();
            let shared =
                larger.any(|(other, owner, _)| other != key && owner.place == colored.place);
            if !shared || colored.drawn > 0 || self.colors.is_quiet(colored.place) {
                continue;
            }

            self.owners.remove(*key);
            let weights = self.give_weights(key, view);
            let least = lightest(&weights, self.colors.full_places());
            let better = weights[least].0 < weights[colored.place].0 * WEIGHT_BETTER;
            let place = if better { least } else { colored.place };
            self.owners
                .insert((*key).clone(), OwnColor { place, ..*colored });
        }
    }

    fn give_one(&mut self, layer: &Layer, view: &View) {
        if self.owners.contains_key(&layer.owner) {
            return;
        }

        let leads = view.leading.contains(&layer.owner);
        let places = if leads || self.colors.quiet.is_empty() {
            self.colors.full_places()
        } else {
            self.colors.quiet_places()
        };
        let colored = OwnColor {
            place: lightest(&self.give_weights(&layer.owner, view), places),
            next: None,
            size: layer.share,
            drawn: self.turns,
        };
        self.owners.insert(layer.owner.clone(), colored);
    }

    /// Has each owner of a quiet color that leads a graph have a full one from the next run on.
    fn give_next(&mut self, view: &View) {
        for owner in &view.leading {
            let colored = self.owners.get(owner);
            let waits = colored.is_some_and(|colored| {
                self.colors.is_quiet(colored.place) && colored.next.is_none()
            });
            if !waits {
                continue;
            }

            let weights = self.give_weights(owner, view);
            let next = lightest(&weights, self.colors.full_places());
            if let Some(colored) = self.owners.get_mut(owner) {
                colored.next = Some(next);
            }
        }
    }

    /// What each color weighs to a newcomer known by `newcomer`, and how many owners it has.
    fn give_weights(&self, newcomer: &AppKeyed, view: &View) -> Vec<(f64, usize)> {
        let mut weights = vec![(0.0, 0); self.colors.count()];
        for (key, colored) in &self.owners {
            for place in colored.places() {
                if !view.keys.contains(key) {
                    weights[place].0 += colored.size * WEIGHT_RESTING;
                }
                weights[place].1 += 1;
            }
        }
        for (stack, named) in view.stacks.iter().zip(&view.named) {
            let joins = stack.iter().any(|layer| layer.owner == *newcomer);
            for (index, layer) in stack.iter().enumerate() {
                let Some(colored) = self.owners.get(&layer.owner) else {
                    continue;
                };
                let under = index.checked_sub(1).and_then(|under| stack.get(under));
                let beside = [under, stack.get(index + 1)];
                let mut beside = beside.into_iter().flatten();
                let mut weight = layer.share.max(WEIGHT_MIN);
                if joins && layer.sum >= *named {
                    weight += WEIGHT_NAMED;
                }
                if beside.any(|layer| layer.owner == *newcomer) {
                    weight += WEIGHT_BESIDE;
                }
                for place in colored.places() {
                    weights[place].0 += weight;
                }
            }
        }
        weights
    }

    /// Forgets those no graph drew for longest, past as many as are remembered, the smallest first
    /// of those that no graph drew since the app started. Those just drawn stay, however many they
    /// are.
    fn give_forgets(&mut self) {
        let past = self.owners.len().saturating_sub(OWNERS_MAX);
        for _ in 0..past {
            let resting = self.owners.iter();
            let resting = resting.filter(|(_, colored)| colored.drawn < self.turns);
            let longest = resting.min_by(|(_, left), (_, right)| {
                let drawn = left.drawn.cmp(&right.drawn);
                drawn.then(left.size.total_cmp(&right.size))
            });
            let Some(owner) = longest.map(|(owner, _)| owner.clone()) else {
                return;
            };
            self.owners.remove(&owner);
        }
    }
}

/// The one of `places` whose color weighs least, and of those that weigh the same the one that
/// fewest owners have.
fn lightest(weights: &[(f64, usize)], places: Range<usize>) -> usize {
    let least = places.min_by(|&left, &right| {
        let (left, right) = (weights[left], weights[right]);
        left.0.total_cmp(&right.0).then(left.1.cmp(&right.1))
    });
    let Some(least) = least else {
        unreachable!("a palette has colors of each kind it gives out");
    };
    least
}

#[cfg(test)]
#[path = "live_files_board_palette_tests.rs"]
mod tests;
