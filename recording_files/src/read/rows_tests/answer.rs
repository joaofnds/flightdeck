//! What a read answers a question with, whole, so a test compares two answers at once.
use std::path::Path;

use super::super::apps::{OwnerLine, OwnerPoints, OwnerReading, RankedOwners};
use super::super::question::Ranking;
use super::super::{Evidence, Points, Question, Reader};
use super::Range;
use crate::apps::KeyKind;
use crate::level::Level;
use crate::lines::Line;

pub(super) type Key = (KeyKind, Vec<u8>);

/// Everything a chart takes of one ranking.
#[derive(Debug, PartialEq)]
pub(super) struct Answer {
    /// The owners in the order they rank in, each with what it read over the range.
    pub(super) owners: Vec<(Key, OwnerReading)>,
    evidence: Evidence,
    pub(super) losses: Evidence,
    elapsed_ns: u64,
    seconds: u64,
    pub(super) points: Vec<Point>,
}

/// One point of a chart that draws the first two owners and the others together.
#[derive(Debug, PartialEq)]
pub(super) struct Point {
    pub(super) wall_second: u64,
    ticks: u64,
    lines: Vec<(Option<f64>, Evidence)>,
}

impl Point {
    pub(super) fn measures_nothing(&self) -> bool {
        self.lines.iter().all(|(value, _)| value.is_none())
    }
}

impl Answer {
    pub(super) fn of(points: &Points, ranking: Ranking<'_>) -> Self {
        Self::drawn(points, ranking, None)
    }

    /// The same with the points of the owners `other` draws, whatever they rank here.
    pub(super) fn drawing(points: &Points, ranking: Ranking<'_>, other: &Self) -> Self {
        let keys: Vec<Key> = other.owners.iter().map(|(key, _)| key.clone()).collect();
        Self::drawn(points, ranking, Some(&keys))
    }

    fn drawn(points: &Points, ranking: Ranking<'_>, ranked_as: Option<&[Key]>) -> Self {
        let owners = RankedOwners::of(ranking, &points.owners, &points.seconds).unwrap();
        let keys: Vec<Key> = (owners.ranked().iter())
            .map(|owner| (owner.kind, owner.key.clone()))
            .collect();
        let ranked = ranked_as.unwrap_or(&keys);
        let drawn = &ranked[..ranked.len().min(2)];
        let series = OwnerPoints::of(
            (ranking, points.level()),
            drawn,
            &points.owners,
            &points.seconds,
        )
        .unwrap();
        let lines: Vec<OwnerLine> = (0..drawn.len())
            .map(OwnerLine::Drawn)
            .chain([OwnerLine::Other])
            .collect();
        Self {
            evidence: owners.evidence(),
            losses: owners.losses(),
            elapsed_ns: owners.elapsed_ns(),
            seconds: owners.seconds(),
            points: (0..series.count())
                .map(|index| Point {
                    wall_second: series.wall_second(index),
                    ticks: series.ticks(index),
                    lines: (lines.iter())
                        .map(|&line| (series.value(index, line), series.evidence(index, line)))
                        .collect(),
                })
                .collect(),
            owners: keys
                .into_iter()
                .zip(owners.ranked().iter().map(|owner| owners.reading(owner)))
                .collect(),
        }
    }

    /// The answer to `question` under `measure` of a read that took it.
    pub(super) fn to(points: &Points, question: &Question, measure: usize) -> Self {
        Self::of(points, points.ranking(question, measure))
    }
}

/// Points of a line of the whole Mac that ask `question` too.
pub(super) fn asking(question: &Question) -> Points {
    Points::new(&[Line::CpuBusy]).asking(question.clone())
}

/// `points` read by a new reader.
pub(super) fn read(path: &Path, seconds: Range<u64>, level: Level, mut points: Points) -> Points {
    Reader::new()
        .read_at(path, seconds, level, &mut points)
        .unwrap();
    points
}
