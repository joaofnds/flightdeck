//! Goes on with minutes from what the recorder told of each second. A read of the files decodes
//! every reading of every process, which costs a closed app most of what it may take all day.
use std::collections::{BTreeMap, BTreeSet};

use collector::files::told::LINES;
use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::bounds::OWNERS_MAX;
use recording_files::read::{Points, ToldSecond};
use recording_files::work::{AppHash, WORK_MEASURE};

use crate::live_graphs::Graphs;
use crate::live_projection::{AppKeyed, Shown, page_lines};
use crate::menu_bar_recent::{WholeSecond, Worked};

/// Whether the recorder tells all that `graphs` draw.
pub(crate) fn tells(graphs: &Graphs) -> bool {
    let mut lines = page_lines(graphs, Shown::Every).into_iter();
    let mut splits = graphs.splits();
    lines.all(|line| LINES.contains(&line))
        && splits.all(|(_, split)| split.measure == WORK_MEASURE && split.question().is_none())
}

/// The seconds of `told` after those that `points` hold, none where one between is missing.
pub(super) fn after<'a>(points: &Points, told: &'a [WholeSecond]) -> Option<&'a [WholeSecond]> {
    let newest = points.goes_on_from()?;
    let held = told.iter().position(|one| {
        let one = one.readings;
        (one.tick, one.wall_second) == (newest.tick, newest.wall_second)
    })?;
    Some(&told[held + 1..])
}

/// The seconds of `told` that lie less than `reach` before the end of its newest.
pub(super) fn newest(told: &[WholeSecond], reach: u64) -> &[WholeSecond] {
    let end = told.last().map_or(0, |last| last.readings.wall_second + 1);
    let past = told.partition_point(|one| one.readings.wall_second + reach < end);
    &told[past..]
}

/// The keys of the Apps that reads of the files found, `OWNERS_MAX` at most. The recorder tells of
/// an App by the hash of its key alone, since a line has no room for its path. A name stays once no
/// second held has its App, so that one which works now and then needs one read and not many.
#[derive(Default)]
pub(super) struct Names(BTreeMap<AppHash, AppKeyed>);

impl Names {
    /// Learns the names of the Apps that `points` rank, all of whose seconds the files told.
    pub(super) fn learn(&mut self, points: &Points) -> Result<(), ReadError> {
        if !ranks(points) {
            return Ok(());
        }
        let ranked = points.ranked_apps(WORK_MEASURE)?;
        if self.0.len() + ranked.ranked().len() > OWNERS_MAX {
            self.0.clear();
        }
        let apps = ranked.ranked().iter();
        self.0.extend(apps.map(|app| {
            let hash = AppHash::of(app.kind, &app.key);
            (hash, (app.kind, app.key.clone()))
        }));
        Ok(())
    }

    /// Whether each App that `points` rank and that is as large as `least` over `told` has a name.
    /// The others are too small to draw, and count together.
    pub(super) fn know(&self, points: &Points, told: &[WholeSecond], least: Least) -> bool {
        let named = |app: AppHash| self.0.contains_key(&app);
        !ranks(points) || least.reached(told).all(named)
    }

    /// Has `points` go on over `later` and let go of what lies before wall second `first`. Each App
    /// that has a name goes by it, and the others are one.
    pub(super) fn go_on(
        &self,
        points: &mut Points,
        first: u64,
        later: &[WholeSecond],
    ) -> Result<(), ReadError> {
        let mut apart = Vec::new();
        let mut owners = Vec::new();
        if ranks(points) {
            let worked = later.iter().flat_map(|told| &told.apps.apps);
            let worked: BTreeSet<_> = worked.map(|(app, _)| *app).collect();
            let named = |app| Some((self.0.get(&app)?.clone(), app));
            apart.extend(worked.into_iter().filter_map(named));
            apart.sort();
            owners.extend(apart.iter().map(|(name, _)| name.clone()));
            owners.push((KeyKind::Ungrouped, Vec::new()));
        }

        let lines = points.lines().to_vec();
        let seconds = later.iter().map(|told| {
            let apps = &told.apps;
            let mut owners: Vec<_> = apart.iter().map(|(_, app)| worked(apps, *app)).collect();
            if ranks(points) {
                owners.push(others(apps, &apart));
            }
            ToldSecond {
                wall_second: told.readings.wall_second,
                tick: told.readings.tick,
                elapsed_ns: told.apps.elapsed_ns,
                values: lines
                    .iter()
                    .map(|line| told.readings.value(*line))
                    .collect(),
                owners,
            }
        });
        let seconds: Vec<_> = seconds.collect();
        points.take_told(first, &owners, &seconds)
    }
}

/// The least an App worked to have a layer, by the rule the layers go by.
#[derive(Clone, Copy)]
pub(super) struct Least {
    /// In its busiest second, as a rate.
    pub second_ns: f64,
    /// In all of the seconds.
    pub sum_ns: f64,
}

impl Least {
    /// The Apps that worked as much over `told`.
    fn reached(self, told: &[WholeSecond]) -> impl Iterator<Item = AppHash> {
        let mut worked: BTreeMap<AppHash, (f64, f64)> = BTreeMap::new();
        for one in told {
            for (app, ns) in &one.apps.apps {
                let (busiest, sum) = worked.entry(*app).or_default();
                *busiest = busiest.max(second_ns(*ns, &one.apps));
                *sum += float(ns);
            }
        }
        let reached = worked
            .into_iter()
            .filter(move |(_, (busiest, sum))| *busiest >= self.second_ns && *sum >= self.sum_ns);
        reached.map(|(app, _)| app)
    }
}

/// What `ns` of work in the time of `apps` comes to in a second.
fn second_ns(ns: i64, apps: &Worked) -> f64 {
    float(&ns) * 1e9 / float(&apps.elapsed_ns)
}

/// `count` to compare with a share of another.
pub(super) fn float(count: &impl ToPrimitive) -> f64 {
    let Some(count) = count.to_f64() else {
        unreachable!("every whole number has a float beside it");
    };
    count
}

fn ranks(points: &Points) -> bool {
    points.app_measures() == [WORK_MEASURE]
}

/// What `app` did by `apps`, none where it did too little for the recorder to tell it apart, which
/// counts among the others.
fn worked(apps: &Worked, app: AppHash) -> i64 {
    let mut apps = apps.apps.iter();
    apps.find(|(worked, _)| *worked == app)
        .map_or(0, |(_, ns)| *ns)
}

/// What all but `apart` did by `apps`.
fn others(apps: &Worked, apart: &[(AppKeyed, AppHash)]) -> i64 {
    let mut others = apps.others_ns;
    for (app, ns) in &apps.apps {
        if !apart.iter().any(|(_, apart)| apart == app) {
            others = others.saturating_add(*ns);
        }
    }
    others
}

#[cfg(test)]
#[path = "live_minutes_told_tests.rs"]
mod tests;
