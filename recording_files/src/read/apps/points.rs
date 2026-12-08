//! The points of a chart by App: of each App it draws, and of the others together as its Other
//! line (docs/recording-format.md, Readers group processes into Apps).
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use super::super::plan::Plan;
use super::super::{Reader, SECOND_NS};
use super::{AppsFile, AppsRead};
use crate::apps::KeyKind;
use crate::convert::{f64_from_i64, f64_from_u64};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::second::Tick;
use crate::summary::{AppSecond, AppSummary, MEASURES, Name};
use crate::{ReadError, Refusal};

/// The points of a chart by App under one measure, oldest first, each a span of the read's level
/// that holds a second, or at the second level each wall second that holds a reading.
pub struct AppPoints {
    measure: usize,
    /// The Apps the chart draws, in the order of its lines.
    drawn: Vec<(KeyKind, Vec<u8>)>,
    level: Level,
    /// Each point's first wall second and its sums, oldest first, once a read has taken in every
    /// file.
    points: Vec<(u64, AppPoint)>,
    /// The points by their first wall second, while a read takes in the files.
    taking: BTreeMap<u64, AppPoint>,
}

/// One of a chart's lines by App.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppLine {
    /// The drawn App at this place in the order `AppPoints::new` took them.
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

impl AppPoints {
    /// The points of no range yet, of the Apps `drawn` under measure `measure` of
    /// `crate::summary::MEASURES`.
    ///
    /// # Panics
    ///
    /// Where `measure` names no measure, or `drawn` names an App twice.
    #[must_use]
    pub fn new(measure: usize, drawn: impl IntoIterator<Item = (KeyKind, Vec<u8>)>) -> Self {
        assert!(measure < MEASURES.len());
        let drawn: Vec<_> = drawn.into_iter().collect();
        for (index, app) in drawn.iter().enumerate() {
            assert!(!drawn[..index].contains(app), "a chart draws each App once");
        }
        Self {
            measure,
            drawn,
            level: Level::Second,
            points: Vec::new(),
            taking: BTreeMap::new(),
        }
    }

    /// The level the last read read at.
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

    /// What `line` reads at point `index`: a counter's change per second over the point's
    /// elapsed time and a gauge's mean over its seconds, less those in which the line's share was
    /// withheld; none where the line has no member in the point, or no time is left.
    #[must_use]
    pub fn value(&self, index: usize, line: AppLine) -> Option<f64> {
        let kind = MEASURES[self.measure].kind;
        let (_, point) = &self.points[index];
        match line {
            AppLine::Drawn(app) => {
                let summary = point.drawn[app].as_ref()?;
                app_mean(kind, point.totals, (summary.sum, summary.withheld))
            }
            AppLine::Other => app_mean(kind, point.totals, (point.other.as_ref()?.sum, 0)),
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

/// One file's points, of a read of `AppPoints`.
pub(super) struct PointsFile {
    kind: Kind,
    /// The seconds a point of the read's level spans.
    span_seconds: u64,
    /// Each of the file's Apps' place among the drawn Apps, none for one of the others.
    lines: Vec<Option<usize>>,
    drawn_count: usize,
    points: BTreeMap<u64, AppPoint>,
}

impl PointsFile {
    /// The summary of App `app` in the point that holds wall second `second`.
    fn summary(&mut self, app: usize, second: u64) -> &mut AppSummary {
        let line = self.lines[app];
        let point = self.point(second);
        match line {
            Some(drawn) => point.drawn[drawn].get_or_insert_default(),
            None => point.other.get_or_insert_default(),
        }
    }

    /// The point that holds wall second `second`.
    fn point(&mut self, second: u64) -> &mut AppPoint {
        let first = second.strict_sub(second.strict_rem(self.span_seconds)); // floors to its span
        let drawn_count = self.drawn_count;
        self.points
            .entry(first)
            .or_insert_with(|| AppPoint::new(drawn_count))
    }
}

impl AppsFile for PointsFile {
    fn apps(&self) -> usize {
        self.lines.len()
    }

    fn totals_add(&mut self, second: u64, totals: SpanTotals) {
        self.point(second).totals.add(totals);
    }

    fn merge_span(&mut self, app: usize, second: u64, summary: &AppSummary) -> Result<(), Refusal> {
        let kind = self.kind;
        self.summary(app, second).merge(kind, summary)
    }

    fn add(&mut self, app: usize, one: AppSecond, tick: &Tick, name: Name) -> Result<(), Refusal> {
        let kind = self.kind;
        let second = tick.wall_ns / SECOND_NS; // floors to the second it was taken in
        self.summary(app, second)
            .add(kind, one, tick.elapsed_ns, name)
    }
}

impl AppPoint {
    /// A point of no second yet, of `drawn_count` drawn Apps.
    fn new(drawn_count: usize) -> Self {
        Self {
            totals: SpanTotals::default(),
            drawn: vec![None; drawn_count],
            other: None,
        }
    }

    /// Takes in another file's seconds of the same point, `point`.
    fn merge(&mut self, kind: Kind, point: AppPoint) -> Result<(), Refusal> {
        assert_eq!(self.drawn.len(), point.drawn.len());
        self.totals.add(point.totals);
        for (mine, theirs) in self.drawn.iter_mut().zip(point.drawn) {
            if let Some(theirs) = theirs {
                mine.get_or_insert_default().merge(kind, &theirs)?;
            }
        }
        if let Some(theirs) = point.other {
            self.other.get_or_insert_default().merge(kind, &theirs)?;
        }
        Ok(())
    }
}

impl AppsRead for AppPoints {
    type File = PointsFile;

    fn measure(&self) -> usize {
        self.measure
    }

    fn start(&mut self, plan: &Plan) {
        self.level = plan.level();
        self.points.clear();
        self.taking.clear();
    }

    fn file(&self, keys: Vec<(KeyKind, Vec<u8>)>) -> PointsFile {
        let lines = keys
            .iter()
            .map(|key| self.drawn.iter().position(|drawn| drawn == key));
        PointsFile {
            kind: MEASURES[self.measure].kind,
            span_seconds: self.level.span_seconds(),
            lines: lines.collect(),
            drawn_count: self.drawn.len(),
            points: BTreeMap::new(),
        }
    }

    fn merge(&mut self, file: PointsFile) -> Result<(), ReadError> {
        let kind = MEASURES[self.measure].kind;
        assert_eq!(file.kind, kind);
        for (second, point) in file.points {
            let drawn_count = self.drawn.len();
            self.taking
                .entry(second)
                .or_insert_with(|| AppPoint::new(drawn_count))
                .merge(kind, point)?;
        }
        Ok(())
    }

    fn finish(&mut self) {
        self.points.extend(std::mem::take(&mut self.taking));
    }
}

impl Reader {
    /// Reads into `points` the points of the Apps it draws, and of the others together, of what
    /// the recording at `recording` holds of wall seconds `seconds` at `level`.
    ///
    /// # Panics
    ///
    /// Where `seconds` ends before it starts.
    pub fn read_app_points(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        level: Level,
        points: &mut AppPoints,
    ) -> Result<(), ReadError> {
        self.read_apps_into(recording, seconds, level, points)
    }
}
