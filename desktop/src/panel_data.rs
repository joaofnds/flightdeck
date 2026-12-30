use std::ops::Range;
use std::sync::Arc;

use serde::Deserialize;

pub const LIVE_SAMPLE_LIMIT: usize = 4096;

fn tick_seconds() -> u64 {
    crate::charts::TICK_SECONDS
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    pub selected_index: Option<usize>,
    pub positions: Option<Vec<f32>>,
    pub segments: Option<Vec<u64>>,
    pub id: String,
    pub title: String,
    pub unit: String,
    pub lines: Lines,
    pub stack: Option<bool>,
    pub fill: Option<f32>,
    pub help: Option<String>,
    /// The wall-clock seconds the positions span, which puts each reading at its own second. A
    /// panel with none draws each reading on its own.
    #[serde(skip)]
    pub window: Option<crate::chart_axes::TimeWindow>,
    /// The reading at each position, which holding a maximum of a reading on its own holds. A panel
    /// with none holds a maximum by its second alone.
    #[serde(skip)]
    pub places: Option<Arc<[Peak]>>,
    /// How many seconds of those each reading stands for the recording holds, fewer than all where
    /// the Mac slept or the recorder did not run. None where each reading is one second's, and on a
    /// chart of states.
    #[serde(skip)]
    pub recorded: Option<Arc<[u64]>>,
    /// Where the panel's readings are thinned, before which they stand further apart.
    #[serde(skip)]
    pub thinning: Option<Thinning>,
    /// How the panel draws.
    #[serde(skip)]
    pub board: crate::charts::board::BoardPlot,
    /// The seconds between two of the panel's readings where none is missed: a tick for the
    /// readings of each tick, longer for reports the collector writes every few ticks, each of
    /// which names the second this app read it, the end of the seconds it covers. Thinned
    /// readings stand further apart.
    #[serde(skip, default = "tick_seconds")]
    pub reading_seconds: u64,
    /// The same chart over the seconds past both ends of its window too, which its plot draws
    /// from, since what a plot shows trails the newest second. None where only the window's
    /// readings were read.
    #[serde(skip)]
    pub reach: Option<Arc<Self>>,
}

/// The lines of a chart, which its copies share until one of them changes its own. A range that
/// follows the newest second copies every chart each second to move it, and the lines of a day of
/// many Apps are most of a chart.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(transparent)]
pub struct Lines(Arc<Vec<Line>>);

impl std::ops::Deref for Lines {
    type Target = Vec<Line>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Lines {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl From<Vec<Line>> for Lines {
    fn from(lines: Vec<Line>) -> Self {
        Self(Arc::new(lines))
    }
}

impl FromIterator<Line> for Lines {
    fn from_iter<Each: IntoIterator<Item = Line>>(lines: Each) -> Self {
        Self::from(lines.into_iter().collect::<Vec<_>>())
    }
}

impl<'lines> IntoIterator for &'lines Lines {
    type Item = &'lines Line;
    type IntoIter = std::slice::Iter<'lines, Line>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'lines> IntoIterator for &'lines mut Lines {
    type Item = &'lines mut Line;
    type IntoIter = std::slice::IterMut<'lines, Line>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl Panel {
    /// The chart with the readings past its window, which an inspected point is one of.
    #[must_use]
    pub fn reached(&self) -> &Self {
        self.reach.as_deref().unwrap_or(self)
    }
}

/// Where a chart's readings are thinned: each reading before `detail_first`, the first second of
/// full-detail readings, stands for `seconds`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thinning {
    pub detail_first: u64,
    pub seconds: u64,
}

/// The highest reading each value of a line stands for, where it names it.
pub type LineExtremes = Vec<Option<LineReach>>;

/// What the readings one point of a line stands for reached.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineReach {
    /// Keep the recording's precision until the table has picked a tick.
    pub high: f64,
    /// The reading that read `high`.
    pub peak: Peak,
}

/// The reading that read a line's highest value, named as the recording's files name it, by its
/// run, part and tick.
pub type Peak = recording_files::read::ReadingName;

/// A point on an App or process group line may combine ticks. Only the exact
/// reading from the Data table's lookup can be held as that line's maximum.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OwnerData {
    pub peak: Option<NamedReading>,
    pub latest: Option<NamedReading>,
    /// The named tick when the plotted point covers a span.
    pub selected: Option<NamedReading>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NamedReading<Value = f32> {
    pub value: Value,
    pub place: Peak,
    pub partial: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub name: String,
    /// Identity of a line whose display name can pass to a different App.
    #[serde(skip)]
    pub legend_id: Option<String>,
    pub color: String,
    pub values: Vec<Option<f32>>,
    pub stack: Option<bool>,
    pub negative: Option<bool>,
    pub fill: Option<f32>,
    /// The lowest and highest reading each of `values` stands for, on the chart's own scale, where
    /// a value stands for more than itself. A stacked line's reach is the whole stack beneath it at
    /// one reading, and `None` leaves each value standing for itself alone.
    #[serde(skip)]
    pub extremes: Option<LineExtremes>,
    /// Points with incomplete evidence, in index order. Complete lines allocate nothing here.
    #[serde(skip)]
    pub losses: Vec<(usize, recording_files::read::Evidence)>,
    /// Points that hold under half as many readings as the line's fullest, in index order, as
    /// beside a gap.
    #[serde(skip)]
    pub scant: Vec<usize>,
    /// Indices where the counters recorded no work to average.
    #[serde(skip)]
    pub idle: Vec<u16>,
    /// The points, in index order, whose tick read the Mac and not the process the line draws
    /// alone, which was not running. Empty on every other line.
    #[serde(skip)]
    pub absent: Vec<usize>,
    /// The points, in index order, whose tick read the process the line draws alone and gave the
    /// line nothing, as macOS gives no memory of a process that has exited. Empty on every other
    /// line.
    #[serde(skip)]
    pub unread: Vec<usize>,
    /// Which App points combine several ticks, shared by lines of the same measure.
    #[serde(skip)]
    pub combined: Option<Arc<[bool]>>,
    #[serde(skip)]
    pub owner: Option<OwnerData>,
    /// Which recording line and scale supply the individual ticks behind a span.
    #[serde(skip)]
    pub machine: Option<(recording_files::lines::Line, f32)>,
    /// A stack layer's own peaks, separate from the reach drawn for the stack.
    #[serde(skip)]
    pub layer: Option<LineExtremes>,
    /// The line's highest reading in the cut spans.
    #[serde(skip)]
    pub edge_peak: Option<NamedReading<f64>>,
}

impl Line {
    /// The line at the points `places` alone, which the others leave as they were.
    pub(crate) fn cut(&self, places: &Range<usize>) -> Self {
        let marks = |marks: &[usize]| -> Vec<usize> {
            let kept = marks_within(marks, places, |&mark| mark);
            kept.iter().map(|mark| mark - places.start).collect()
        };
        let extremes = |line: &Option<LineExtremes>| {
            let kept = line.as_ref().map(|line| line[places.clone()].to_vec());
            kept.filter(|line| line.iter().any(Option::is_some))
        };
        let combined = self.combined.as_ref().map(|line| &line[places.clone()]);
        let idle = marks_within(&self.idle, places, |&mark| usize::from(mark));
        let idle = idle.iter().map(|&mark| {
            let Ok(mark) = u16::try_from(usize::from(mark) - places.start) else {
                unreachable!("a mark moved toward the start still fits");
            };
            mark
        });
        let losses = marks_within(&self.losses, places, |&(index, _)| index);
        Self {
            name: self.name.clone(),
            legend_id: self.legend_id.clone(),
            color: self.color.clone(),
            values: self.values[places.clone()].to_vec(),
            stack: self.stack,
            negative: self.negative,
            fill: self.fill,
            extremes: extremes(&self.extremes),
            losses: losses
                .iter()
                .map(|(index, evidence)| (index - places.start, *evidence))
                .collect(),
            scant: marks(&self.scant),
            idle: idle.collect(),
            absent: marks(&self.absent),
            unread: marks(&self.unread),
            combined: combined.filter(|line| line.contains(&true)).map(Into::into),
            owner: self.owner,
            machine: self.machine,
            layer: extremes(&self.layer),
            edge_peak: self.edge_peak,
        }
    }

    /// An idle tick has no value to average, but the counters were read.
    pub fn idle_at(&self, index: usize) -> bool {
        u16::try_from(index).is_ok_and(|index| self.idle.binary_search(&index).is_ok())
    }

    /// Whether the process the line draws alone was not running at `index`.
    pub fn absent_at(&self, index: usize) -> bool {
        self.absent.binary_search(&index).is_ok()
    }

    /// Whether the process the line draws alone ran and the line has no reading of it, so nothing
    /// says how much it used.
    pub fn unread(&self) -> bool {
        !self.unread.is_empty() && self.values.iter().all(Option::is_none)
    }

    /// Evidence for a point that lost observations, including a point with no value.
    pub fn loss(&self, index: usize) -> Option<&recording_files::read::Evidence> {
        let Ok(at) = self
            .losses
            .binary_search_by_key(&index, |(place, _)| *place)
        else {
            return None;
        };
        Some(&self.losses[at].1)
    }
}

/// Those of `marks` that mark a point of `places`, where `point` gives each one's and they run in
/// the order of their points.
fn marks_within<'line, Mark>(
    marks: &'line [Mark],
    places: &Range<usize>,
    point: impl Fn(&Mark) -> usize,
) -> &'line [Mark] {
    let first = marks.partition_point(|mark| point(mark) < places.start);
    let end = marks.partition_point(|mark| point(mark) < places.end);
    &marks[first..end]
}
