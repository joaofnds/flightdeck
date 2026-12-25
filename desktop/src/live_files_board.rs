//! The Apps of a board, in its stacked graphs and its table. The graphs share one color for each
//! App, so a color means the same App in every graph and in the table.
use std::collections::BTreeMap;
use std::ops::Range;

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::read::{By, OwnerProcess, Points, RankedOwners};

use super::super::files_whole_spans;
use super::{AppKeyed, Owners, OwnersDrawn, Shown, measure_index};
use crate::live_graphs::{Graph, Graphs, Split};

#[path = "live_files_board_asked.rs"]
mod asked;
#[path = "live_files_board_kept.rs"]
mod kept;
#[path = "live_files_board_leaders.rs"]
mod leaders;
#[path = "live_files_board_stack.rs"]
mod stack;
#[path = "live_files_board_table.rs"]
mod table;

pub use asked::{BoardAsked, board_asks, board_rankings};
pub use kept::{COLORS_KEPT_BYTES_MAX, ColorsKept};
use leaders::{Leaders, slides};
pub(super) use stack::{NO_OWNER_KEY, StackObservations, StackPoint};
pub use stack::{REST_OF_MAC, owner_name};
pub use table::{BoardApp, BoardTable, Opened, TABLE_MEASURES, TableList, TableListed};
pub(super) use table::{TableRead, table_ranks_at, table_ranks_in};

/// The colors the Apps of a board share, the first for the App that led its first chart the first
/// time the user saw one. The second ten are deeper, for the Apps met once the first ten have
/// owners, the dullest last. No two are closer to each other than the closest two of the first ten.
const COLORS: [&str; 20] = [
    "#5b9bff", "#ffb552", "#4fd0e0", "#e79be8", "#a9cc62", "#ff8b61", "#b58cff", "#e6d56a",
    "#79dcae", "#c9a27a", "#9656ba", "#2e8f83", "#b03968", "#3a65c7", "#b47579", "#16a356",
    "#048aad", "#8f5f3c", "#66733b", "#9b7802",
];
/// The colors of a graph's programs or processes, paler than the Apps' own, since a full color on
/// a board names an App.
const PART_COLORS: [&str; 8] = [
    "#adcdff", "#ffdaa8", "#a7e8f0", "#f3cdf4", "#d4e6b0", "#ffc5b0", "#dac6ff", "#f2eab4",
];

/// The whole-Mac lines those of `graphs` that split what the Mac read end at.
pub(in super::super) fn board_total_lines(
    graphs: &Graphs,
    shown: Shown<'_>,
) -> impl Iterator<Item = Line> {
    let splits = graphs.splits();
    let drawn = splits.filter(move |(graph, _)| shown.shows(&graph.id));
    drawn.filter_map(|(_, split)| Some(split.whole.as_ref()?.line))
}

/// The measures the board ranks its Apps under, whichever graphs are in view, since its table
/// shows them all.
#[must_use]
pub fn app_measures() -> Vec<usize> {
    TABLE_MEASURES.map(measure_index).into()
}

/// The App of `ranked` that read most, none where none read anything.
pub fn board_leader(ranked: &RankedOwners) -> Option<AppKeyed> {
    let apps = ranked.ranked().iter();
    let app = apps
        .filter(|owner| owner.kind != KeyKind::Ungrouped)
        .max_by_key(|owner| ranked.reading(owner).sum)?;
    (ranked.reading(app).sum > 0).then(|| (app.kind, app.key.clone()))
}

/// The colors a board's Apps hold, those the programs or processes of each graph hold, and the
/// order each graph last drew its owners in, both by the graph's id.
#[derive(Clone, Default)]
pub(super) struct BoardColors {
    apps: Holders,
    parts: BTreeMap<String, Holders>,
    orders: BTreeMap<String, Vec<AppKeyed>>,
    /// The wall seconds the colors were last given over.
    seconds: Range<u64>,
    /// Those that lead each graph the table of Apps ranks, with what it split when they were
    /// ranked, since another dashboard may give its id to another graph.
    leaders: BTreeMap<String, (Split, Leaders)>,
    /// The one App or process the graphs draw apart, with every other among the others, none where
    /// each draws those that lead it.
    singled: Option<AppKeyed>,
}

impl BoardColors {
    /// The color of `app`, none for an App no graph draws apart. The others keep the colors they
    /// held while one is singled out, and have them again once it is let go.
    pub(super) fn color(&self, app: (KeyKind, &[u8])) -> Option<&'static str> {
        let singled = self.singled.as_ref();
        if singled.is_some_and(|(kind, key)| (*kind, key.as_slice()) != app) {
            return None;
        }
        if app.0 == KeyKind::Process {
            // A process takes no color from an App, which has its own again once the process is let
            // go. It draws in that of the App named as it is, or in the first, since every App is
            // gray beside it.
            singled?;
            let process = OwnerProcess::of(app.0, app.1)?;
            let named = (KeyKind::Executable, process.executable_name);
            return self.apps.color(&COLORS, named).or(Some(COLORS[0]));
        }
        self.apps.color(&COLORS, app)
    }

    pub(super) fn singled(&self) -> Option<&AppKeyed> {
        self.singled.as_ref()
    }

    pub(super) fn single_out(&mut self, app: Option<AppKeyed>) {
        self.singled = app;
    }

    /// The App the layer `layer` of the graph `graph` last drew, counted from the lowest.
    pub(super) fn app_at(&self, graph: &str, layer: usize) -> Option<&AppKeyed> {
        self.orders.get(graph)?.get(layer)
    }

    /// Those a graph draws apart from its lowest layer up, or the App singled out alone where the
    /// graph splits Apps.
    fn order(&self, (graph, split): (&Graph, &Split), asked: &BoardAsked) -> Vec<AppKeyed> {
        if split.question().is_some() {
            let asked = asked.of((graph, split));
            return asked.map_or_else(Vec::new, |(layers, _)| layers.to_vec());
        }
        if let Some(singled) = &self.singled {
            return vec![singled.clone()];
        }
        let led = self.leaders.get(&graph.id);
        led.map_or_else(Vec::new, |(_, led)| led.layers().to_vec())
    }

    /// The color of `owner` in a graph, one of the board's own where the graph splits Apps and for
    /// the one singled out, which has that color in every graph.
    fn color_in(
        &self,
        (graph, split): (&Graph, &Split),
        owner: (KeyKind, &[u8]),
    ) -> Option<&'static str> {
        let singled = self.singled.as_ref();
        let alone = singled.is_some_and(|(kind, key)| (*kind, key.as_slice()) == owner);
        if split.by == By::App || alone {
            return self.color(owner);
        }
        self.parts.get(&graph.id)?.color(&PART_COLORS, owner)
    }
}

/// The most owners whose first color a palette remembers.
const FIRSTS_MAX: usize = 100;

/// Who holds each color of a palette.
#[derive(Clone, Default)]
struct Holders {
    /// By the color's place in the palette, none for one nobody holds.
    held: Vec<Option<Holder>>,
    /// The color each owner had first, or was moved to since. It is the owner's own, to have again
    /// wherever another isn't using it.
    firsts: BTreeMap<AppKeyed, First>,
    /// How many times colors were given out.
    turns: u64,
}

#[derive(Clone)]
struct Holder {
    owner: AppKeyed,
    /// The turn a chart last drew it in.
    drawn: u64,
}

#[derive(Clone)]
struct First {
    /// The color's place in the palette.
    place: usize,
    /// The turn the owner had it first in, zero where an earlier run gave it.
    given: u64,
    /// The turn a chart last drew the owner in, zero where none has since the app started.
    drawn: u64,
}

impl Holders {
    fn color(&self, colors: &[&'static str], owner: (KeyKind, &[u8])) -> Option<&'static str> {
        let holds = |holder: &Holder| (holder.owner.0, holder.owner.1.as_slice()) == owner;
        let mut held = self.held.iter();
        let place = held.position(|holder| holder.as_ref().is_some_and(holds))?;
        Some(colors[place])
    }

    /// Gives each of `wanted` one of `count` colors. While the range slides, one that has a color
    /// keeps it, since a color that changed would repaint what the reader follows. In another
    /// range each has its own again. There can be more Apps than colors, so two can own one, and
    /// where both are wanted the one known for longer keeps it. The other's own is from then on the
    /// one it gets, so the two never trade again and coming back to a range finds it as it was.
    /// Those without one take the color no chart has drawn for longest.
    fn give(&mut self, wanted: &[AppKeyed], count: usize, slides: bool) {
        assert!(wanted.len() <= count);
        self.turns += 1;
        self.held.resize_with(count, || None);

        let places = self.give_places(wanted, slides);
        let settles = |owner: &AppKeyed| !slides || self.give_yields(owner, (wanted, &places));
        let settled: Vec<bool> = wanted.iter().map(settles).collect();
        for holder in &mut self.held {
            if holder
                .as_ref()
                .is_some_and(|holder| wanted.contains(&holder.owner))
            {
                *holder = None;
            }
        }
        for ((owner, place), settled) in wanted.iter().zip(places).zip(settled) {
            self.held[place] = Some(Holder {
                owner: owner.clone(),
                drawn: self.turns,
            });
            let first = self.firsts.entry(owner.clone()).or_insert(First {
                place,
                given: self.turns,
                drawn: 0,
            });
            first.drawn = self.turns;
            if settled {
                first.place = place;
            }
        }
        self.give_forgets();
        assert!(self.firsts.len() <= FIRSTS_MAX);
    }

    /// Forgets the first color of those no chart drew for longest, past as many as are remembered.
    fn give_forgets(&mut self) {
        let forgotten = self.firsts.len().saturating_sub(FIRSTS_MAX);
        for _ in 0..forgotten {
            let longest = self.firsts.iter().min_by_key(|(_, first)| first.drawn);
            if let Some(owner) = longest.map(|(owner, _)| owner.clone()) {
                self.firsts.remove(&owner);
            }
        }
    }

    /// The place in the palette of the color each of `wanted` gets, no two the same.
    fn give_places(&self, wanted: &[AppKeyed], slides: bool) -> Vec<usize> {
        let mut places: Vec<Option<usize>> = vec![None; wanted.len()];
        let mut longest_known: Vec<usize> = (0..wanted.len()).collect();
        longest_known.sort_by_key(|&index| {
            let first = self.firsts.get(&wanted[index]);
            first.map_or(self.turns, |first| first.given)
        });
        let settle = |places: &mut Vec<Option<usize>>, of: &dyn Fn(&AppKeyed) -> Option<usize>| {
            for &index in &longest_known {
                let place = of(&wanted[index]).filter(|place| !places.contains(&Some(*place)));
                places[index] = places[index].or(place);
            }
        };
        let holds = |owner: &AppKeyed| self.holds(owner);
        let first = |owner: &AppKeyed| self.first(owner);
        if slides {
            settle(&mut places, &holds);
            settle(&mut places, &first);
        } else {
            settle(&mut places, &first);
            settle(&mut places, &holds);
        }

        for index in 0..places.len() {
            let free = (0..self.held.len()).filter(|place| !places.contains(&Some(*place)));
            let longest_free = free.min_by_key(|&place| self.give_places_used(place));
            places[index] = places[index].or(longest_free);
        }
        let places: Vec<usize> = places.into_iter().flatten().collect();
        assert_eq!(places.len(), wanted.len());
        places
    }

    /// Whether `owner` leaves its own color for good to the one of `wanted` that draws in it, each
    /// in the color at its index of `places`. It does where the other was known for as long, and
    /// else has it back in another range.
    fn give_yields(&self, owner: &AppKeyed, (wanted, places): (&[AppKeyed], &[usize])) -> bool {
        assert_eq!(wanted.len(), places.len());
        let Some(own) = self.firsts.get(owner) else {
            return true;
        };
        let mut drawn = wanted.iter().zip(places);
        let drawn = drawn.find(|(_, place)| **place == own.place);
        let other = drawn.and_then(|(other, _)| self.firsts.get(other));
        other.is_some_and(|other| other.given <= own.given)
    }

    /// The turn a chart last drew the color at `place` in, and how many own it.
    fn give_places_used(&self, place: usize) -> (u64, usize) {
        let drawn = self.held[place].as_ref().map_or(0, |holder| holder.drawn);
        let own = self.firsts.values().filter(|first| first.place == place);
        (drawn, own.count())
    }

    /// The place of the color `owner` holds.
    fn holds(&self, owner: &AppKeyed) -> Option<usize> {
        let mut held = self.held.iter();
        held.position(|holder| holder.as_ref().is_some_and(|holder| holder.owner == *owner))
    }

    /// The place of the color that is `owner`'s own.
    fn first(&self, owner: &AppKeyed) -> Option<usize> {
        self.firsts.get(owner).map(|first| first.place)
    }
}

/// The Apps of a board ranked under each of its measures, over one stretch of seconds.
pub struct BoardRanks {
    by_measure: BTreeMap<usize, RankedOwners>,
}

impl BoardRanks {
    /// The App that reads most under `measure`, none where none read anything.
    pub fn leader(&self, measure: usize) -> Option<AppKeyed> {
        board_leader(&self.by_measure[&measure])
    }

    fn each(
        measures: Vec<usize>,
        ranked: impl Fn(usize) -> Result<RankedOwners, ReadError>,
    ) -> Result<Self, ReadError> {
        let mut by_measure = BTreeMap::new();
        for measure in measures {
            by_measure.insert(measure, ranked(measure)?);
        }
        Ok(Self { by_measure })
    }
}

/// Who leads the graphs of a board over the range shown: the Apps its table ranks too, none before
/// a read took them, and those the other graphs ask for themselves.
#[derive(Clone, Copy)]
pub struct BoardLeaders<'a> {
    pub ranks: Option<&'a BoardRanks>,
    /// The wall seconds `ranks` ranks them over.
    pub seconds: &'a Range<u64>,
    pub asked: &'a BoardAsked,
}

/// Those of `graphs` that split what processes read, of `points`, whose biggest are `leaders`.
pub(super) fn board_apps(
    graphs: &Graphs,
    points: &Points,
    by: BoardLeaders<'_>,
    visible: Shown<'_>,
    colors: &mut BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let mut wanted: Vec<AppKeyed> = Vec::with_capacity(COLORS.len());
    // The table names the App singled out in its color even where no graph splits Apps.
    let singled = colors.singled.iter();
    wanted.extend(
        singled
            .filter(|(kind, _)| *kind != KeyKind::Process)
            .cloned(),
    );
    let slid = slides(&colors.seconds, by.seconds);
    colors.seconds = by.seconds.clone();
    let mut leaders = std::mem::take(&mut colors.leaders);
    let mut orders = BTreeMap::new();
    let mut parts = BTreeMap::new();
    for (graph, split) in graphs.splits() {
        if let Some(ranks) = by.ranks.filter(|_| split.question().is_none()) {
            let before = leaders.remove(&graph.id);
            let (_, mut led) = before
                .filter(|(before, _)| before == split)
                .unwrap_or_else(|| (split.clone(), Leaders::default()));
            led.follow(&ranks.by_measure[&split.measure], by.seconds, split.apart);
            colors
                .leaders
                .insert(graph.id.clone(), (split.clone(), led));
        }
        let mut order = colors.order((graph, split), by.asked);
        if split.by == By::App {
            order.retain(|app| board_apps_room(&mut wanted, app));
        } else {
            let mut held = colors.parts.remove(&graph.id).unwrap_or_default();
            held.give(&order, PART_COLORS.len(), slid);
            parts.insert(graph.id.clone(), held);
        }
        orders.insert(graph.id.clone(), order);
    }
    colors.orders = orders;
    colors.parts = parts;
    colors.apps.give(&wanted, COLORS.len(), slid);
    board_apps_beside(graphs, points, (visible, by.asked), colors)
}

/// Whether `app` may draw a layer of its own beside the Apps `wanted` hold, which then holds it.
/// One past the last color draws among the others, since two Apps of one color would look like one.
fn board_apps_room(wanted: &mut Vec<AppKeyed>, app: &AppKeyed) -> bool {
    if wanted.contains(app) {
        return true;
    }
    let room = wanted.len() < COLORS.len();
    if room {
        wanted.push(app.clone());
    }
    room
}

/// Those of `graphs` that split what processes read, of `points`, seconds apart from those
/// the graphs drew, with the owners and the colors `colors` last gave them. `asked` holds what the
/// graphs asked for themselves.
pub(super) fn board_apps_beside(
    graphs: &Graphs,
    points: &Points,
    shown: (Shown<'_>, &BoardAsked),
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    board_apps_of(graphs, (points, &Owners::Apps), shown, colors)
}

/// As `board_apps_beside`, where the graphs that ask nothing for themselves draw the Apps `apps`
/// of `points`.
pub(super) fn board_apps_of(
    graphs: &Graphs,
    (points, apps): (&Points, &Owners),
    (visible, asked): (Shown<'_>, &BoardAsked),
    colors: &BoardColors,
) -> Result<Vec<OwnersDrawn>, ReadError> {
    let charts = graphs.splits().map(|split| {
        let visible = visible.shows(&split.0.id);
        stack::board_stack(split, (points, apps, visible), asked, colors)
    });
    charts.collect()
}

/// The Apps of `points` ranked over wall seconds `shown`, none where the read took no Apps, as
/// before its first reading. The charts and the table share one ranking, which costs more than
/// either of them.
pub fn board_ranked(points: &Points, shown: &Range<u64>) -> Result<Option<BoardRanks>, ReadError> {
    let measures = app_measures();
    let read = points.app_measures();
    if !measures.iter().all(|measure| read.contains(measure)) {
        return Ok(None);
    }
    let spans = files_whole_spans(points, shown);
    let ranked = |measure| points.ranked_apps_in(measure, spans.clone());
    BoardRanks::each(measures, ranked).map(Some)
}

#[cfg(test)]
#[path = "live_files_board_tests.rs"]
mod tests;
