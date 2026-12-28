//! The points of a chart by owner: of each owner it draws, and of the others together as its
//! Other line (docs/recording-format.md, Summaries).
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::{Evidence, FileOwners, FileReadings, Losses, OwnersTotal, Ranking};
use crate::apps::KeyKind;
use crate::convert::{f64_from_i64, f64_from_u64};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::summary::AppSummary;
use crate::{ReadError, Refusal};

/// The points of a chart by owner under one measure, oldest first, each a span of the read's level
/// that holds a second, or at the second level each wall second that holds a reading.
pub struct OwnerPoints {
    kind: Kind,
    /// Each point's first wall second and its sums, oldest first.
    points: Vec<(u64, OwnerPoint)>,
}

/// One of a chart's lines by owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerLine {
    /// The drawn owner at this place in the order the chart named them.
    Drawn(usize),
    /// Every owner the chart does not draw, together.
    Other,
    /// Every owner, drawn or not, together.
    Everyone,
}

/// What one point holds: its seconds, each drawn owner's summary over them, none where the owner
/// had no member in them, and what the others and everyone read together.
struct OwnerPoint {
    totals: SpanTotals,
    /// How long of `totals` nobody could be read, which no mean of several owners is taken over.
    unread: u64,
    drawn: Vec<Option<AppSummary>>,
    others: Together,
    everyone: Together,
    losses: Losses,
}

/// What several owners read in one point: their sum, none where none of them had a value. It holds
/// no withheld time, since theirs overlaps, and the point holds the time all of them withheld.
#[derive(Default)]
struct Together {
    sum: Option<i64>,
    evidence: Evidence,
}

impl Together {
    fn add(&mut self, total: &OwnersTotal) -> Result<(), Refusal> {
        self.evidence.merge(&total.evidence)?;
        if total.evidence.measured > 0 {
            let added = i64::try_from(total.sum).map_err(|_| Refusal)?;
            let sum = self.sum.get_or_insert(0);
            *sum = sum.checked_add(added).ok_or(Refusal)?;
        }
        Ok(())
    }
}

impl OwnerPoints {
    /// The points at `level` of the owners `drawn` and of the others together, from the points of
    /// the owners `ranking` asks of `files`, which may hold other questions' owners too, that
    /// start within wall seconds `seconds`.
    /// Refuses a sum past an `i64`, which only files a hand or a fault made reach.
    ///
    /// # Panics
    ///
    /// Where `drawn` names an owner twice.
    pub(in super::super) fn of(
        (ranking, level): (Ranking<'_>, Level),
        drawn: &[(KeyKind, Vec<u8>)],
        files: &[Arc<FileOwners>],
        seconds: &Range<u64>,
    ) -> Result<Self, ReadError> {
        for (index, owner) in drawn.iter().enumerate() {
            assert!(
                !drawn[..index].contains(owner),
                "a chart draws each owner once"
            );
        }
        let kind = ranking.kind();
        let mut points = PointsRead::new(drawn.len());
        for file in files.iter().filter(|file| file.holds(ranking)) {
            if let FileReadings::Loss { second, losses, .. } = &file.readings {
                if seconds.contains(second) {
                    let first = second.strict_sub(second.strict_rem(level.span_seconds()));
                    let place = points.place(first);
                    points.read[place].1.losses.merge(losses)?;
                }
                continue;
            }
            let taken = file.taken(seconds);
            // Where each point taken goes, which every owner's readings then share.
            let mut places = Vec::with_capacity(taken.len());
            for read in &file.points[taken.clone()] {
                // Floors a point's second to its span's first.
                let first = read
                    .second
                    .strict_sub(read.second.strict_rem(level.span_seconds()));
                let place = points.place(first);
                let point = &mut points.read[place].1;
                point.totals.add(read.totals)?;
                if read.owners_total.unread() {
                    point.unread = point.unread.strict_add(mean_time(kind, read.totals));
                }
                point.everyone.add(&read.owners_total)?;
                places.push(place);
            }
            // The readings of the owners the chart does not draw, in each point taken.
            let mut others: Vec<OwnersTotal> = file.points[taken.clone()]
                .iter()
                .map(|point| point.owners_total)
                .collect();
            for (line, owner) in drawn.iter().enumerate() {
                let Some(key_index) = file.keys.iter().position(|key| key == owner) else {
                    continue;
                };
                file.owner_readings(key_index, taken.clone(), None, |point_index, summary| {
                    let taken_index = point_index.strict_sub(taken.start);
                    others[taken_index].remove(summary);
                    points.read[places[taken_index]].1.drawn[line]
                        .get_or_insert_default()
                        .merge(kind, summary)
                })?;
            }
            for (place, point_others) in places.into_iter().zip(others) {
                points.read[place].1.others.add(&point_others)?;
            }
        }
        let mut points = points.read;
        points.sort_unstable_by_key(|(first, _)| *first);
        of_losses(&mut points)?;
        Ok(Self { kind, points })
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.points.len()
    }

    /// How many distinct ticks this point combines, even if the clock repeated a second.
    #[must_use]
    pub fn ticks(&self, index: usize) -> u64 {
        self.points[index].1.totals.seconds
    }

    /// The first wall second point `index` stands for.
    #[must_use]
    pub fn wall_second(&self, index: usize) -> u64 {
        self.points[index].0
    }

    /// The index of the point that starts at wall second `second`, none where none does.
    #[must_use]
    pub fn index_at(&self, second: u64) -> Option<usize> {
        self.points
            .binary_search_by_key(&second, |(first, _)| *first)
            .ok()
    }

    /// The process observations a line includes, also where none yielded a value.
    #[must_use]
    pub fn evidence(&self, index: usize, line: OwnerLine) -> Evidence {
        let point = &self.points[index].1;
        match line {
            OwnerLine::Drawn(place) => point.drawn[place]
                .as_ref()
                .map_or(point.losses.anyone, |summary| summary.evidence),
            OwnerLine::Other => point.others.evidence,
            OwnerLine::Everyone => point.everyone.evidence,
        }
    }

    /// Whether an owner could be read at point `index`. A counter's change needs a tick before it,
    /// so the first tick of a run reads none, and an earlier Flightdeck recorded who ran and not
    /// each reading there is now. An owner without a value there was not idle.
    #[must_use]
    pub fn reads(&self, index: usize) -> bool {
        let point = &self.points[index].1;
        owner_mean(self.kind, point.totals, (0, point.unread)).is_some()
    }

    /// What `line` reads at point `index`: a counter's change per second over the point's
    /// elapsed time and a gauge's mean over its seconds, less those in which the line's share was
    /// withheld, or nobody was read where the line is several owners; none where the line has no
    /// member in the point, or no time is left.
    #[must_use]
    pub fn value(&self, index: usize, line: OwnerLine) -> Option<f64> {
        let kind = self.kind;
        let (_, point) = &self.points[index];
        match line {
            OwnerLine::Drawn(place) => {
                let summary = point.drawn[place].as_ref()?;
                summary.high?;
                owner_mean(kind, point.totals, (summary.sum, summary.withheld))
            }
            OwnerLine::Other => owner_mean(kind, point.totals, (point.others.sum?, point.unread)),
            OwnerLine::Everyone => {
                owner_mean(kind, point.totals, (point.everyone.sum?, point.unread))
            }
        }
    }
}

/// A dropped process or unreadable column can affect any one of the drawn owners. A process macOS
/// refused shortens only what the others, and so everyone, add up to.
fn of_losses(points: &mut [(u64, OwnerPoint)]) -> Result<(), Refusal> {
    for (_, point) in points {
        let losses = point.losses.total()?;
        point.others.evidence.merge(&losses)?;
        point.everyone.evidence.merge(&losses)?;
        for summary in point.drawn.iter_mut().flatten() {
            summary.evidence.merge(&point.losses.anyone)?;
        }
    }
    Ok(())
}

/// The points of a chart that draws `drawn` owners while its files are read.
struct PointsRead {
    drawn: usize,
    /// Each point's first wall second and its sums, in the order the files gave them.
    read: Vec<(u64, OwnerPoint)>,
    /// The place in `read` of the point of each first wall second.
    places: BTreeMap<u64, usize>,
}

impl PointsRead {
    fn new(drawn: usize) -> Self {
        Self {
            drawn,
            read: Vec::new(),
            places: BTreeMap::new(),
        }
    }

    /// The place of the point whose first wall second is `first`, added with no reading where the
    /// files gave it none yet.
    fn place(&mut self, first: u64) -> usize {
        *self.places.entry(first).or_insert_with(|| {
            let point = OwnerPoint {
                totals: SpanTotals::default(),
                unread: 0,
                drawn: vec![None; self.drawn],
                others: Together::default(),
                everyone: Together::default(),
                losses: Losses::default(),
            };
            let place = self.read.len();
            self.read.push((first, point));
            place
        })
    }
}

/// The mean of a sum `sum` over a point whose totals are `totals`, less `withheld`, a counter's
/// elapsed nanoseconds or a gauge's seconds: a counter's change per second, or a gauge's mean;
/// none where no time is left.
fn owner_mean(kind: Kind, totals: SpanTotals, (sum, withheld): (i64, u64)) -> Option<f64> {
    let known = mean_time(kind, totals).strict_sub(withheld);
    let sum_by_time = match kind {
        Kind::Counter => f64_from_i64(sum) * 1e9,
        Kind::Gauge | Kind::Float => f64_from_i64(sum),
    };
    (known > 0).then(|| sum_by_time / f64_from_u64(known))
}

/// What a mean over a point whose totals are `totals` is taken over: a counter's elapsed
/// nanoseconds, or a gauge's seconds.
fn mean_time(kind: Kind, totals: SpanTotals) -> u64 {
    match kind {
        Kind::Counter => totals.elapsed_ns,
        Kind::Gauge | Kind::Float => totals.seconds,
    }
}
