//! The points of a chart by owner: of each owner it draws, and of the others together as its
//! Other line (docs/recording-format.md, Summaries).
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::{Evidence, FileOwners, FileReadings, Losses, OwnerPlaces, OwnersTotal, Ranking};
use crate::apps::KeyKind;
use crate::convert::{f64_from_i64, f64_from_u64, u32_from_usize, usize_from_u32};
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
    drawn: DrawnReadings,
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

/// What one point holds: its seconds, and what the others and everyone read together.
struct OwnerPoint {
    totals: SpanTotals,
    /// How long of `totals` nobody could be read, which no mean of several owners is taken over.
    unread: u64,
    /// The row of `DrawnReadings` that holds what each drawn owner read.
    row: usize,
    others: Together,
    everyone: Together,
    losses: Losses,
}

/// What each drawn owner read in each point: a row of `count` owners for each point, in the order
/// the files gave the points.
struct DrawnReadings {
    count: usize,
    cells: Vec<DrawnCell>,
    /// The readings of the cells that name one by its place here.
    parts: Vec<DrawnReading>,
}

/// What one drawn owner read in one point. The graphs of a day hold two million of these at once,
/// and ninety-nine in a hundred of those with a reading lost nothing, so only the others keep every
/// count.
#[derive(Clone, Copy)]
enum DrawnCell {
    /// The owner had no member in the point.
    Absent,
    /// Every reading of its members was taken.
    Whole { sum: i64, measured: u32 },
    /// A reading was lost or withheld: its place in `DrawnReadings::parts`.
    Part(u32),
}

const _: () = assert!(size_of::<DrawnCell>() == 16);

impl DrawnReadings {
    /// Adds row `row`, which follows the last, without a reading.
    fn row_add(&mut self, row: usize) {
        assert_eq!(self.cells.len(), row.strict_mul(self.count));
        self.cells
            .resize(self.cells.len().strict_add(self.count), DrawnCell::Absent);
    }

    /// What drawn owner `owner` read in the point of row `row`, none where it had no member in it.
    fn reading(&self, row: usize, owner: usize) -> Option<DrawnReading> {
        self.of_cell(self.cells[self.place(row, owner)])
    }

    /// What each owner that had a member in the point of row `row` read.
    fn row(&self, row: usize) -> impl Iterator<Item = DrawnReading> {
        let start = row.strict_mul(self.count);
        let cells = &self.cells[start..start.strict_add(self.count)];
        cells.iter().filter_map(|&cell| self.of_cell(cell))
    }

    /// Adds `summary` to what drawn owner `owner` read in the point of row `row`.
    fn add(&mut self, row: usize, owner: usize, summary: &AppSummary) -> Result<(), Refusal> {
        let place = self.place(row, owner);
        let cell = self.cells[place];
        let mut reading = self.of_cell(cell).unwrap_or_default();
        reading.add(summary)?;
        self.cells[place] = if let DrawnCell::Part(part) = cell {
            self.parts[usize_from_u32(part)] = reading;
            cell
        } else if reading.whole() {
            DrawnCell::Whole {
                sum: reading.sum,
                measured: reading.counts.measured,
            }
        } else {
            self.parts.push(reading);
            DrawnCell::Part(u32_from_usize(self.parts.len().strict_sub(1)))
        };
        Ok(())
    }

    fn of_cell(&self, cell: DrawnCell) -> Option<DrawnReading> {
        match cell {
            DrawnCell::Absent => None,
            DrawnCell::Whole { sum, measured } => Some(DrawnReading {
                sum,
                counts: Counts {
                    measured,
                    ..Counts::default()
                },
                withheld: 0,
                known: true,
            }),
            DrawnCell::Part(part) => Some(self.parts[usize_from_u32(part)]),
        }
    }

    fn place(&self, row: usize, owner: usize) -> usize {
        assert!(owner < self.count);
        row.strict_mul(self.count).strict_add(owner)
    }
}

/// What a chart draws of a drawn owner's summary over one point. It leaves out the highest
/// reading, which is most of a summary and which a chart asks for apart, and counts in half the
/// bytes.
#[derive(Clone, Copy, Default)]
struct DrawnReading {
    sum: i64,
    withheld: u64,
    counts: Counts,
    /// Whether any of the owner's members had a value.
    known: bool,
}

impl DrawnReading {
    fn add(&mut self, summary: &AppSummary) -> Result<(), Refusal> {
        self.sum = self.sum.checked_add(summary.sum).ok_or(Refusal)?;
        self.withheld = self.withheld.checked_add(summary.withheld).ok_or(Refusal)?;
        self.known |= summary.high.is_some();
        self.counts.add(&summary.evidence)
    }

    /// Whether every reading of the owner's members was taken.
    fn whole(&self) -> bool {
        let Counts {
            measured: _,
            missing,
            refused,
            dropped,
        } = self.counts;
        self.known && self.withheld == 0 && [missing, refused, dropped] == [0; 3]
    }
}

/// The counts of one owner's own readings in half the bytes of `Evidence`. Its members over the
/// longest point, an hour, are thousands of times fewer than 32 bits count, so only a file a hand
/// or a fault made passes.
#[derive(Clone, Copy, Default)]
struct Counts {
    measured: u32,
    missing: u32,
    refused: u32,
    dropped: u32,
}

impl Counts {
    fn add(&mut self, evidence: &Evidence) -> Result<(), Refusal> {
        let added = |count: u32, more: u64| {
            let more = u32::try_from(more).map_err(|_| Refusal)?;
            count.checked_add(more).ok_or(Refusal)
        };
        *self = Self {
            measured: added(self.measured, evidence.measured)?,
            missing: added(self.missing, evidence.missing)?,
            refused: added(self.refused, evidence.refused)?,
            dropped: added(self.dropped, evidence.dropped)?,
        };
        Ok(())
    }

    fn evidence(self) -> Evidence {
        Evidence {
            measured: self.measured.into(),
            missing: self.missing.into(),
            refused: self.refused.into(),
            dropped: self.dropped.into(),
        }
    }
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
        let kind = ranking.kind();
        let mut lines = DrawnLines::new(drawn);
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
            for (key_index, key) in file.keys.iter().enumerate() {
                let Some(line) = lines.of(key) else {
                    continue;
                };
                file.owner_readings(key_index, taken.clone(), None, |point_index, summary| {
                    let taken_index = point_index.strict_sub(taken.start);
                    others[taken_index].remove(summary);
                    points.drawn.add(places[taken_index], line, summary)
                })?;
            }
            for (place, point_others) in places.into_iter().zip(others) {
                points.read[place].1.others.add(&point_others)?;
            }
        }
        points.finish(kind)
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
            OwnerLine::Drawn(place) => {
                let reading = self.drawn.reading(point.row, place);
                let Ok(evidence) = drawn_evidence(&point.losses, reading) else {
                    unreachable!("PointsRead::finish added these up");
                };
                evidence
            }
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
                let reading = self.drawn.reading(point.row, place);
                let reading = reading.filter(|reading| reading.known)?;
                owner_mean(kind, point.totals, (reading.sum, reading.withheld))
            }
            OwnerLine::Other => owner_mean(kind, point.totals, (point.others.sum?, point.unread)),
            OwnerLine::Everyone => {
                owner_mean(kind, point.totals, (point.everyone.sum?, point.unread))
            }
        }
    }
}

/// The line of each owner a chart draws, by the place of its name among all those its files name,
/// so a name that file after file holds is looked up once.
struct DrawnLines<'a> {
    lines: BTreeMap<&'a (KeyKind, Vec<u8>), usize>,
    places: OwnerPlaces<'a>,
    /// That of the name at each place, none where the chart does not draw it.
    at: Vec<Option<usize>>,
}

impl<'a> DrawnLines<'a> {
    /// # Panics
    ///
    /// Where `drawn` names an owner twice.
    fn new(drawn: &'a [(KeyKind, Vec<u8>)]) -> Self {
        let lines: BTreeMap<_, _> = (drawn.iter().enumerate())
            .map(|(line, owner)| (owner, line))
            .collect();
        assert_eq!(lines.len(), drawn.len(), "a chart draws each owner once");
        Self {
            lines,
            places: OwnerPlaces::default(),
            at: Vec::new(),
        }
    }

    fn of(&mut self, key: &'a (KeyKind, Vec<u8>)) -> Option<usize> {
        let place = self.places.of(key);
        if place == self.at.len() {
            self.at.push(self.lines.get(key).copied());
        }
        self.at[place]
    }
}

/// The points of a chart that draws `drawn` owners while its files are read.
struct PointsRead {
    drawn: DrawnReadings,
    /// Each point's first wall second and its sums, in the order the files gave them.
    read: Vec<(u64, OwnerPoint)>,
    /// The place in `read` of the point of each first wall second.
    places: BTreeMap<u64, usize>,
}

impl PointsRead {
    fn new(drawn: usize) -> Self {
        Self {
            drawn: DrawnReadings {
                count: drawn,
                cells: Vec::new(),
                parts: Vec::new(),
            },
            read: Vec::new(),
            places: BTreeMap::new(),
        }
    }

    /// The place of the point whose first wall second is `first`, added with no reading where the
    /// files gave it none yet.
    fn place(&mut self, first: u64) -> usize {
        *self.places.entry(first).or_insert_with(|| {
            let place = self.read.len();
            self.drawn.row_add(place);
            let point = OwnerPoint {
                totals: SpanTotals::default(),
                unread: 0,
                row: place,
                others: Together::default(),
                everyone: Together::default(),
                losses: Losses::default(),
            };
            self.read.push((first, point));
            place
        })
    }

    /// The points of measure kind `kind`, once every file gave its own. A dropped process or
    /// unreadable column can affect any one of the drawn owners. A process macOS refused shortens
    /// only what the others, and so everyone, add up to.
    fn finish(mut self, kind: Kind) -> Result<OwnerPoints, ReadError> {
        for (_, point) in &mut self.read {
            let losses = point.losses.total()?;
            point.others.evidence.merge(&losses)?;
            point.everyone.evidence.merge(&losses)?;
            // What was lost is counted beside each owner's own readings and not in their 32 bits,
            // since a file may count more losses in two seconds than those hold.
            for reading in self.drawn.row(point.row) {
                drawn_evidence(&point.losses, Some(reading))?;
            }
        }
        self.read.sort_unstable_by_key(|(first, _)| *first);
        Ok(OwnerPoints {
            kind,
            points: self.read,
            drawn: self.drawn,
        })
    }
}

/// What is behind the readings `reading` of a drawn owner, none where it had no member, in a point
/// that lost `losses`.
fn drawn_evidence(losses: &Losses, reading: Option<DrawnReading>) -> Result<Evidence, Refusal> {
    let mut evidence = losses.anyone;
    if let Some(reading) = reading {
        evidence.merge(&reading.counts.evidence())?;
    }
    Ok(evidence)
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

#[cfg(test)]
mod tests;
