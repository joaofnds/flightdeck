//! What a read asks of each file: its lines, and the owners it ranks.
use std::sync::Arc;

use super::Losses;
use crate::apps::KeyKind;
use crate::lines::Line;
use crate::summary::{MEASURES, Measure};

/// What a read asks of each file: its lines, and its questions about owners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Asked<'a> {
    pub(super) lines: &'a [Line],
    pub(super) questions: &'a [Arc<Question>],
}

impl<'a> Asked<'a> {
    /// Each ranking the questions ask, in their order.
    pub(super) fn rankings(self) -> impl Iterator<Item = Ranking<'a>> {
        self.questions.iter().flat_map(Question::rankings)
    }

    /// The rankings that lost something to `losses`, and what each lost. The recording names no
    /// App for a refused process, so only all Apps together count it.
    pub(super) fn lost(self, losses: &Losses) -> impl Iterator<Item = (Ranking<'a>, Losses)> {
        self.rankings().filter_map(move |ranking| {
            let lost = match ranking.question.owners() {
                Owners::Apps => *losses,
                Owners::GroupsOf(_) | Owners::App(_) => Losses {
                    processes_refused: 0,
                    ..*losses
                },
            };
            lost.incomplete().then_some((ranking, lost))
        })
    }
}

/// The owners a read ranks, and the measures of `crate::summary::MEASURES` it ranks them under.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Question {
    measures: Vec<usize>,
    by: By,
    /// The key of the one App it asks about, none where it asks about every App.
    app: Option<(KeyKind, Vec<u8>)>,
}

/// What the owners a question ranks are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    App,
    /// Each executable name of the one App the question asks about, its process groups.
    Executable,
}

/// Whose owners a question ranks: the Apps, the process groups of the App whose key it holds, or
/// that App alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owners<'a> {
    Apps,
    GroupsOf(&'a (KeyKind, Vec<u8>)),
    App(&'a (KeyKind, Vec<u8>)),
}

impl Question {
    /// # Panics
    ///
    /// Where `measures` names no measure, a measure twice, or a measure `MEASURES` lacks.
    pub(super) fn apps(measures: &[usize]) -> Self {
        assert!(!measures.is_empty());
        for (index, measure) in measures.iter().enumerate() {
            assert!(*measure < MEASURES.len());
            assert!(!measures[..index].contains(measure));
        }
        Self {
            measures: measures.to_vec(),
            by: By::App,
            app: None,
        }
    }

    pub(super) fn app_alone(measures: &[usize], app: (KeyKind, Vec<u8>)) -> Self {
        Self {
            app: Some(app),
            ..Self::apps(measures)
        }
    }

    pub(super) fn groups_of(measures: &[usize], app: (KeyKind, Vec<u8>)) -> Self {
        Self {
            by: By::Executable,
            ..Self::app_alone(measures, app)
        }
    }

    pub(super) fn measures(&self) -> &[usize] {
        &self.measures
    }

    pub(super) fn by(&self) -> By {
        self.by
    }

    pub(super) fn app(&self) -> Option<&(KeyKind, Vec<u8>)> {
        self.app.as_ref()
    }

    pub(super) fn owners(&self) -> Owners<'_> {
        match (self.by, &self.app) {
            (By::App, None) => Owners::Apps,
            (By::App, Some(app)) => Owners::App(app),
            (By::Executable, Some(app)) => Owners::GroupsOf(app),
            (By::Executable, None) => unreachable!("a read ranks the process groups of one App"),
        }
    }

    /// Whether its measures take one App's member statuses together.
    pub(super) fn shares_statuses(&self) -> bool {
        self.app.is_some() && self.measures.len() > 1
    }

    /// The ranking of each measure of `question`, in their order.
    pub(super) fn rankings(question: &Arc<Self>) -> impl Iterator<Item = Ranking<'_>> {
        question
            .measures
            .iter()
            .map(move |&measure| Ranking { question, measure })
    }

    /// The ranking of `question` under `measure`, none where it asks none.
    pub(super) fn ranking(question: &Arc<Self>, measure: usize) -> Option<Ranking<'_>> {
        Self::rankings(question).find(|ranking| ranking.measure == measure)
    }
}

/// A question's owners under one of its measures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ranking<'a> {
    pub(super) question: &'a Arc<Question>,
    /// An index into `crate::summary::MEASURES`.
    pub(super) measure: usize,
}

impl Ranking<'_> {
    pub(super) fn kind(self) -> crate::machine::Kind {
        self.measured().kind
    }

    pub(super) fn measured(self) -> &'static Measure {
        let measures: &'static [Measure] = &MEASURES;
        &measures[self.measure]
    }
}
