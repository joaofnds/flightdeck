//! Whom the graphs of a board draw apart where its table of Apps doesn't rank them, as by a reading
//! the table doesn't list, by program or by process. Such a graph asks the recording twice, first
//! for who read most over the range and then for those apart, since over a long range every process
//! apart is more than one read may keep.
use std::collections::BTreeMap;

use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{By, OwnerProcess, Points, Question};

use super::super::super::core_counts;
use super::super::{AppKeyed, Shown};
use super::{
    Followed, FollowedRanks, LAYERS_MAX, Order, PacedRange, StackRoom, fitted_height_min,
    points_drawn,
};
use crate::live_graphs::{Graph, Graphs, Split};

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
    followed: Followed,
    question: Question,
}

/// Whether `split` draws `singled` alone, as a graph of Apps does an App and one of processes a
/// process.
fn singled_in(split: &Split, singled: &AppKeyed) -> bool {
    match split.by {
        By::App | By::Starter | By::Started => singled.0 != KeyKind::Process,
        By::Process => singled.0 == KeyKind::Process,
        By::Executable => false,
    }
}

/// Whether one of the `shown` ones of `graphs` asks for itself.
pub fn board_asks(graphs: &Graphs, shown: Shown<'_>) -> bool {
    asking(graphs, shown).next().is_some()
}

/// The questions that rank those the `shown` ones of `graphs` split, each once. A graph that draws
/// `singled` alone needs nobody ranked.
pub fn board_rankings(
    graphs: &Graphs,
    shown: Shown<'_>,
    singled: Option<&AppKeyed>,
) -> Vec<Question> {
    let mut questions = Vec::new();
    for ((_, split), question) in asking(graphs, shown) {
        if singled.is_some_and(|singled| singled_in(split, singled)) {
            continue;
        }
        let ranking = question.biggest();
        if !questions.contains(&ranking) {
            questions.push(ranking);
        }
    }
    questions
}

/// The `shown` ones of `graphs` that ask for themselves, each with what it asks of everyone
/// it splits.
fn asking<'a>(
    graphs: &'a Graphs,
    shown: Shown<'a>,
) -> impl Iterator<Item = ((&'a Graph, &'a Split), Question)> {
    graphs
        .splits()
        .filter(move |(graph, _)| shown.shows(&graph.id))
        .filter_map(|split| Some((split, split.1.question()?)))
}

/// What a graph that asks `everyone` for those it splits asks to draw `singled` alone. A process
/// is asked for by its PID, which spares the read the rows of every other, thousands in a minute
/// of builds.
fn asking_alone(everyone: Question, singled: &AppKeyed) -> Question {
    let (kind, key) = singled;
    let everyone = match OwnerProcess::of(*kind, key) {
        Some(process) => everyone.of_process(process.pid),
        None => everyone,
    };
    everyone.apart(std::slice::from_ref(singled))
}

impl BoardAsked {
    /// Whom the `shown` ones of `graphs` draw apart, as `points` answer `board_rankings` over
    /// `range` and those read before them, where each point of a graph stands for
    /// `point_seconds`: the App or the process `singled` out alone in a graph of its kind.
    pub fn ranked(
        &self,
        (graphs, shown): (&Graphs, Shown<'_>),
        (points, range, point_seconds): (&Points, &PacedRange, u64),
        singled: Option<&AppKeyed>,
    ) -> Result<Self, ReadError> {
        let seconds = &range.seconds;
        let mut asked_by_graph = BTreeMap::new();
        for ((graph, split), everyone) in asking(graphs, shown) {
            if let Some(owner) = singled.filter(|owner| singled_in(split, owner)) {
                let asked = GraphAsked {
                    split: split.clone(),
                    followed: Followed {
                        order: Order::alone(owner),
                        ..Followed::default()
                    },
                    question: asking_alone(everyone, owner),
                };
                asked_by_graph.insert(graph.id.clone(), asked);
                continue;
            }
            let Some(units) = split.units.on(core_counts(points)) else {
                continue;
            };
            let biggest = everyone.clone().biggest();
            let ranked = |seconds| points.ranked_in(&biggest, split.measure, seconds);
            let before = self.graph((graph, split));
            let mut followed =
                before.map_or_else(Followed::default, |asked| asked.followed.clone());
            let shown = points_drawn(0..seconds.end, point_seconds);
            let shown = (shown, point_seconds);
            let highest = points.stretch_means_in(&biggest, split.measure, shown)?;
            let ranks = FollowedRanks {
                range: &ranked(seconds.clone())?,
                before: Some(&ranked(0..seconds.start)?),
                point_seconds,
                highest: Some(&highest),
                room: StackRoom::WINDOW,
                height_min: fitted_height_min(units),
            };
            followed.follow(&ranks, (split, range), LAYERS_MAX);
            let question = everyone.apart(&followed.order.keys());
            let asked = GraphAsked {
                split: split.clone(),
                followed,
                question,
            };
            asked_by_graph.insert(graph.id.clone(), asked);
        }
        Ok(Self {
            graphs: asked_by_graph,
        })
    }

    fn graph(&self, (graph, split): (&Graph, &Split)) -> Option<&GraphAsked> {
        let asked = self.graphs.get(&graph.id);
        asked.filter(|asked| asked.split == *split)
    }

    /// Whom a graph draws apart and what it asks to draw them, none before they were ranked.
    pub(super) fn of(&self, split: (&Graph, &Split)) -> Option<(&Order, &Question)> {
        let asked = self.graph(split)?;
        Some((&asked.followed.order, &asked.question))
    }

    /// Whether a graph was ranked, so it knows whom it draws apart.
    pub fn ranks(&self, split: (&Graph, &Split)) -> bool {
        self.graph(split).is_some()
    }

    /// Whether every one of the `shown` ones of `graphs` that asks for itself was ranked.
    pub fn answers(&self, graphs: &Graphs, shown: Shown<'_>) -> bool {
        asking(graphs, shown).all(|(split, _)| self.graph(split).is_some())
    }

    /// What the `shown` ones of `graphs` ask to draw those they draw apart, each once.
    pub fn questions(&self, graphs: &Graphs, shown: Shown<'_>) -> Vec<Question> {
        let mut questions: Vec<Question> = Vec::new();
        for (split, _) in asking(graphs, shown) {
            if let Some((_, question)) = self.of(split)
                && !questions.contains(question)
            {
                questions.push(question.clone());
            }
        }
        questions
    }
}
