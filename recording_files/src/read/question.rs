//! What a read asks of each file: its lines, and the owners it ranks.
use std::sync::Arc;

use super::Losses;
use crate::apps::KeyKind;
use crate::lines::Line;
use crate::machine::Kind;
use crate::summary::{MEASURES, MEASURES_ALL, Measure, measure};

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

    /// The questions the files keep sums for, each with whose sums it asks.
    pub(super) fn saved(self) -> impl Iterator<Item = (&'a Arc<Question>, Owners<'a>)> {
        self.questions
            .iter()
            .filter_map(|question| Some((question, question.saved()?)))
    }

    /// The questions only the rows of each second answer.
    pub(super) fn unsaved(self) -> impl Iterator<Item = &'a Arc<Question>> {
        self.questions
            .iter()
            .filter(|question| question.saved().is_none())
    }

    /// The rankings that lost something to `losses`, and what each lost. The recording names no
    /// App for a refused process, so only all Apps together count it.
    pub(super) fn lost(self, losses: &Losses) -> impl Iterator<Item = (Ranking<'a>, Losses)> {
        self.rankings().filter_map(move |ranking| {
            let lost = if ranking.question.app.is_none() {
                *losses
            } else {
                Losses {
                    processes_refused: 0,
                    ..*losses
                }
            };
            lost.incomplete().then_some((ranking, lost))
        })
    }
}

/// The owners a read ranks, and the measures it ranks them under, each by its number in
/// `crate::summary::measure`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    measures: Vec<usize>,
    by: By,
    /// The key of the one App it asks about, none where it asks about every App.
    app: Option<(KeyKind, Vec<u8>)>,
}

/// What the owners a question ranks are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    App,
    /// Each executable name, which processes of several Apps may share.
    Executable,
}

/// Whose saved sums answer a question: every App's, those of the process groups of the App whose
/// key it holds, or that App's alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owners<'a> {
    Apps,
    GroupsOf(&'a (KeyKind, Vec<u8>)),
    App(&'a (KeyKind, Vec<u8>)),
}

impl Question {
    /// Ranks what `by` groups processes into under each of `measures`, over every App.
    ///
    /// # Panics
    ///
    /// Where `measures` names no measure, a measure twice, or a number no measure has.
    #[must_use]
    pub fn new(by: By, measures: &[usize]) -> Self {
        assert!(!measures.is_empty());
        for (index, measure) in measures.iter().enumerate() {
            assert!(*measure < MEASURES_ALL);
            assert!(!measures[..index].contains(measure));
        }
        Self {
            measures: measures.to_vec(),
            by,
            app: None,
        }
    }

    /// The question about the App whose key is `app` alone.
    #[must_use]
    pub fn of_app(self, app: (KeyKind, Vec<u8>)) -> Self {
        Self {
            app: Some(app),
            ..self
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

    /// Whose saved sums answer it, none where a file keeps no sums of one of its measures or its
    /// owners. Its measures then all come from the rows, since they take one pass together.
    pub(super) fn saved(&self) -> Option<Owners<'_>> {
        if self
            .measures
            .iter()
            .any(|&measure| measure >= MEASURES.len())
        {
            return None;
        }
        match (self.by, &self.app) {
            (By::App, None) => Some(Owners::Apps),
            (By::App, Some(app)) => Some(Owners::App(app)),
            (By::Executable, Some(app)) => Some(Owners::GroupsOf(app)),
            (By::Executable, None) => None,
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
    /// The number of the measure in `crate::summary::measure`.
    pub(super) measure: usize,
}

impl Ranking<'_> {
    pub(super) fn kind(self) -> Kind {
        self.measured().kind
    }

    pub(super) fn measured(self) -> &'static Measure {
        measure(self.measure)
    }
}
