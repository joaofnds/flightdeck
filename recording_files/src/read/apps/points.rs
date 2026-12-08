//! The points of a chart by App: of each App it draws, and of the others together as its Other
//! line (docs/recording-format.md, Summaries).
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::{FileOwners, OwnerMeasure};
use crate::ReadError;
use crate::apps::KeyKind;
use crate::convert::{f64_from_i64, f64_from_u64};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::summary::{AppSummary, MEASURES};

/// The points of a chart by App under one measure, oldest first, each a span of the read's level
/// that holds a second, or at the second level each wall second that holds a reading.
pub struct OwnerPoints {
    measure: usize,
    level: Level,
    /// Each point's first wall second and its sums, oldest first.
    points: Vec<(u64, AppPoint)>,
}

/// One of a chart's lines by App.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerLine {
    /// The drawn App at this place in the order the chart named them.
    Drawn(usize),
    /// Every App the chart does not draw, together.
    Other,
}

/// What one point holds: its seconds, each drawn App's summary over them, none where the App had
/// no member in them, and the others' summary together, none where no other App had one.
struct AppPoint {
    totals: SpanTotals,
    drawn: Vec<Option<AppSummary>>,
    /// Only the sum is the Other line's, since the others' withheld seconds overlap.
    other: Option<AppSummary>,
}

impl OwnerPoints {
    /// The points at `level` of the owners `drawn` and of the others together, from the points of
    /// the owners under measure `measure` of `files`, which may hold other measures' owners and
    /// other kinds of owner too, that start within wall seconds `seconds`: the process groups of
    /// the App whose key `groups_of` holds, or the Apps where it holds none. Refuses a sum past an
    /// `i64`, which only files a hand or a fault made reach.
    ///
    /// # Panics
    ///
    /// Where `drawn` names an owner twice.
    pub(in super::super) fn of(
        ((measure, groups_of), level): (OwnerMeasure<'_>, Level),
        drawn: &[(KeyKind, Vec<u8>)],
        files: &[Arc<FileOwners>],
        seconds: &Range<u64>,
    ) -> Result<Self, ReadError> {
        for (index, app) in drawn.iter().enumerate() {
            assert!(!drawn[..index].contains(app), "a chart draws each App once");
        }
        let kind = MEASURES[measure].kind;
        let mut points: BTreeMap<u64, AppPoint> = BTreeMap::new();
        for file in files.iter().filter(|file| file.holds(measure, groups_of)) {
            let lines: Vec<Option<usize>> = file
                .keys
                .iter()
                .map(|key| drawn.iter().position(|app| app == key))
                .collect();
            for (second, taken) in file.taken(seconds) {
                // Floors the point's second to its span's first.
                let first = second.strict_sub(second.strict_rem(level.span_seconds()));
                let point = points.entry(first).or_insert_with(|| AppPoint {
                    totals: SpanTotals::default(),
                    drawn: vec![None; drawn.len()],
                    other: None,
                });
                point.totals.add(taken.totals)?;
                for (line, summary) in lines.iter().zip(&taken.apps) {
                    let Some(summary) = summary else {
                        continue;
                    };
                    let into = match line {
                        Some(drawn) => &mut point.drawn[*drawn],
                        None => &mut point.other,
                    };
                    into.get_or_insert_default().merge(kind, summary)?;
                }
            }
        }
        Ok(Self {
            measure,
            level,
            points: points.into_iter().collect(),
        })
    }

    /// The level the read read at.
    #[must_use]
    pub fn level(&self) -> Level {
        self.level
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.points.len()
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

    /// What `line` reads at point `index`: a counter's change per second over the point's
    /// elapsed time and a gauge's mean over its seconds, less those in which the line's share was
    /// withheld; none where the line has no member in the point, or no time is left.
    #[must_use]
    pub fn value(&self, index: usize, line: OwnerLine) -> Option<f64> {
        let kind = MEASURES[self.measure].kind;
        let (_, point) = &self.points[index];
        match line {
            OwnerLine::Drawn(app) => {
                let summary = point.drawn[app].as_ref()?;
                app_mean(kind, point.totals, (summary.sum, summary.withheld))
            }
            OwnerLine::Other => app_mean(kind, point.totals, (point.other.as_ref()?.sum, 0)),
        }
    }
}

/// The mean of a sum `sum` over a point whose totals are `totals`, less `withheld`, a counter's
/// elapsed nanoseconds or a gauge's seconds: a counter's change per second, or a gauge's mean;
/// none where no time is left.
fn app_mean(kind: Kind, totals: SpanTotals, (sum, withheld): (i64, u64)) -> Option<f64> {
    match kind {
        Kind::Counter => {
            let known_ns = totals.elapsed_ns.strict_sub(withheld);
            (known_ns > 0).then(|| f64_from_i64(sum) * 1e9 / f64_from_u64(known_ns))
        }
        Kind::Gauge | Kind::Float => {
            let known_seconds = totals.seconds.strict_sub(withheld);
            (known_seconds > 0).then(|| f64_from_i64(sum) / f64_from_u64(known_seconds))
        }
    }
}
