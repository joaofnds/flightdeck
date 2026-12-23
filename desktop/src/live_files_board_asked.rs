//! Whom the graphs of a board draw apart where its table of Apps doesn't rank them, as by a reading
//! the table doesn't list, by program or by process. Such a graph asks the recording twice, first
//! for who read most over the range and then for those few apart, since over a long range every
//! process apart is more than one read may keep.
use std::collections::BTreeMap;

use recording_files::ReadError;
use recording_files::read::{Points, Question};

use super::super::{AppKeyed, Shown};
use super::leaders;
use crate::live_graphs::{Dashboard, Graph, Split};

/// Whom each graph that asks for itself draws apart, by the graph's id.
#[derive(Clone, Default)]
pub struct BoardAsked {
    graphs: BTreeMap<String, GraphAsked>,
}

#[derive(Clone)]
struct GraphAsked {
    /// What the graph split when they were ranked, since another dashboard may give its id to
    /// another graph.
    split: Split,
    /// The biggest first.
    leaders: Vec<AppKeyed>,
    question: Question,
}

/// The questions that rank those the `shown` graphs of `dashboard` split, each once.
pub fn board_rankings(dashboard: &Dashboard, shown: Shown<'_>) -> Vec<Question> {
    let mut questions = Vec::new();
    for (_, question) in asking(dashboard, shown) {
        let ranking = question.biggest();
        if !questions.contains(&ranking) {
            questions.push(ranking);
        }
    }
    questions
}

/// The `shown` graphs of `dashboard` that ask for themselves, each with what it asks of everyone
/// it splits.
fn asking<'a>(
    dashboard: &'a Dashboard,
    shown: Shown<'a>,
) -> impl Iterator<Item = ((&'a Graph, &'a Split), Question)> {
    dashboard
        .splits()
        .filter(move |(graph, _)| shown.shows(&graph.id))
        .filter_map(|split| Some((split, split.1.question()?)))
}

impl BoardAsked {
    /// Whom the `shown` graphs of `dashboard` draw apart, as `points` answer `board_rankings`.
    pub fn ranked(
        &self,
        dashboard: &Dashboard,
        shown: Shown<'_>,
        points: &Points,
    ) -> Result<Self, ReadError> {
        let mut graphs = BTreeMap::new();
        for ((graph, split), everyone) in asking(dashboard, shown) {
            let ranked = points.ranked(&everyone.clone().biggest(), split.measure)?;
            let before = self.graph((graph, split));
            let before = before.map_or(&[][..], |asked| asked.leaders.as_slice());
            let leaders = leaders(&ranked, before, split.apart);
            // Two that trade places leave the question as it was, so the files are not read again.
            let mut apart = leaders.clone();
            apart.sort();
            let asked = GraphAsked {
                split: split.clone(),
                leaders,
                question: everyone.apart(&apart),
            };
            graphs.insert(graph.id.clone(), asked);
        }
        Ok(Self { graphs })
    }

    fn graph(&self, (graph, split): (&Graph, &Split)) -> Option<&GraphAsked> {
        let asked = self.graphs.get(&graph.id);
        asked.filter(|asked| asked.split == *split)
    }

    /// Whom a graph draws apart, the biggest first, and what it asks to draw them, none before they
    /// were ranked.
    pub(super) fn of(&self, split: (&Graph, &Split)) -> Option<(&[AppKeyed], &Question)> {
        let asked = self.graph(split)?;
        Some((&asked.leaders, &asked.question))
    }

    /// Whether every one of the `shown` graphs of `dashboard` that asks for itself was ranked.
    pub fn answers(&self, dashboard: &Dashboard, shown: Shown<'_>) -> bool {
        asking(dashboard, shown).all(|(split, _)| self.graph(split).is_some())
    }

    /// What the `shown` graphs of `dashboard` ask to draw those they draw apart, each once.
    pub fn questions(&self, dashboard: &Dashboard, shown: Shown<'_>) -> Vec<Question> {
        let mut questions: Vec<Question> = Vec::new();
        for (split, _) in asking(dashboard, shown) {
            if let Some((_, question)) = self.of(split)
                && !questions.contains(question)
            {
                questions.push(question.clone());
            }
        }
        questions
    }
}
