//! What each App started, for Where it went to split a part of the Mac by who started it. One
//! question adds up what each App started, however little each of its programs did. A second tells
//! those programs' Apps apart, and over a long range leaves out those that did little.
use std::collections::BTreeMap;

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{By, OwnerStarted, Question, RankedOwner};

use super::super::super::{AppKeyed, app_name, owner_line_name};
use super::super::BoardColors;
use super::{BoardApp, TableOwners};

/// The least part of all that was started which an App has a color for, as no band of less draws.
const SHARE_MIN: f64 = 0.001;

/// The Apps that started what ran, under one measure.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardStarters {
    pub measure: usize,
    pub each: Vec<BoardStarter>,
}

/// An App with what its processes and all those it started read together.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardStarter {
    pub app: BoardApp,
    /// Each App it started, itself among them, without those that did little.
    pub started: Vec<BoardApp>,
}

/// What a read asks of what each App started, all of it together and then its Apps apart.
pub(super) fn questions(measure: usize) -> [Question; 2] {
    // Over a long range a Mac runs more pairs of Apps than one read may keep.
    let apart = Question::new(By::Started, &[measure]).biggest();
    [Question::new(By::Starter, &[measure]), apart]
}

/// What a list calls `owner`, an App or one with the App that started it, none for those counted
/// together and for the processes that show no App.
fn name(owner: &RankedOwner) -> Option<String> {
    let (kind, key) = match owner.started() {
        Some(started) => started.app,
        None => (owner.kind, owner.key.as_slice()),
    };
    (kind != KeyKind::Ungrouped).then(|| app_name(kind, key))
}

impl BoardStarters {
    /// Those of `owners` under `measure`, none where their points were not made to ask for them.
    pub(super) fn of(measure: usize, owners: &TableOwners<'_>) -> Result<Option<Self>, ReadError> {
        let [all, apart] =
            questions(measure).map(|question| owners.under(vec![measure], &question, &name));
        let read = all?.zip(apart?);
        Ok(read.map(|(all, apart)| Self {
            measure,
            each: starters(all, apart, owners.colors),
        }))
    }
}

/// Those of `all`, which read what each App started together, with the Apps each started of
/// `apart`. Each has the color it has in every graph, and gets one where it has none, since it may
/// have done nothing itself.
fn starters(all: Vec<BoardApp>, apart: Vec<BoardApp>, colors: &BoardColors) -> Vec<BoardStarter> {
    let mut by_starter = BTreeMap::<AppKeyed, Vec<BoardApp>>::new();
    for mut app in apart {
        let Some(pair) = OwnerStarted::of(app.key.0, &app.key.1) else {
            unreachable!("each was asked for with what started it");
        };
        let own = |(kind, key): (KeyKind, &[u8])| (kind, key.to_vec());
        let (starter, key) = (own(pair.starter), own(pair.app));
        app.key = key;
        by_starter.entry(starter).or_default().push(app);
    }

    let read = |app: &BoardApp| app.readings().into_iter().flatten().next().unwrap_or(0.0);
    let whole: f64 = all.iter().map(read).sum();
    let shares = all.iter().map(|app| (app.key.clone(), read(app) / whole));
    let shares: Vec<_> = shares.filter(|(_, share)| *share > SHARE_MIN).collect();
    let bare = |((kind, key), _): &(AppKeyed, f64)| colors.color_own((*kind, key)).is_none();
    if shares.iter().any(bare) {
        colors.give(&[shares]);
    }
    let mut names: Vec<String> = Vec::with_capacity(all.len());
    for app in &all {
        let taken = |name: &str| names.iter().any(|other| other == name);
        let name = owner_line_name(app.name.clone(), names.len(), taken);
        names.push(name);
    }
    let each = all.into_iter().zip(names).map(|(app, name)| BoardStarter {
        started: by_starter.remove(&app.key).unwrap_or_default(),
        app: BoardApp {
            name,
            color: colors.color_own((app.key.0, &app.key.1)),
            ..app
        },
    });
    each.collect()
}
