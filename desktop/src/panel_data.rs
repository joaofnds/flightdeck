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
    pub kind: String,
    pub lines: Vec<Line>,
    pub minimum: Option<f32>,
    pub maximum: Option<f32>,
    pub stack: Option<bool>,
    pub fill: Option<f32>,
    pub caption: Option<String>,
    pub help: Option<String>,
    pub source: Option<String>,
    pub quantities: Option<Vec<Vec<String>>>,
    pub states: Option<Vec<String>>,
    pub table_headings: Option<Vec<String>>,
    pub table_rows: Option<Vec<Vec<String>>>,
    /// The wall-clock seconds the positions span, which puts each reading at its own second. A
    /// panel with none draws each reading on its own.
    #[serde(skip)]
    pub window: Option<crate::chart_axes::TimeWindow>,
    /// The reading at each position, which holding a maximum of a reading on its own holds. A panel
    /// with none holds a maximum by its second alone.
    #[serde(skip)]
    pub places: Option<Arc<[Peak]>>,
    /// The stack's highest reading in the cut spans.
    #[serde(skip)]
    pub edge_total: Option<NamedReading<f64>>,
    /// Where the panel's readings are thinned, before which they stand further apart.
    #[serde(skip)]
    pub thinning: Option<Thinning>,
    /// How the panel draws on a board, none on a page of its own.
    #[serde(skip)]
    pub board: Option<crate::charts::board::BoardPlot>,
    /// The seconds between two of the panel's readings where none is missed: a tick for the
    /// readings of each tick, longer for reports the collector writes every few ticks, each of
    /// which names the second this app read it, the end of the seconds it covers. Thinned
    /// readings stand further apart.
    #[serde(skip, default = "tick_seconds")]
    pub reading_seconds: u64,
}

/// Where a chart's readings are thinned: each reading before `detail_first`, the first second of
/// full-detail readings, stands for `seconds`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thinning {
    pub detail_first: u64,
    pub seconds: u64,
}

impl Thinning {}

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
    pub dashed: Option<bool>,
    pub axis: Option<String>,
    /// The name of the line whose values this one restates in another unit, so the two axes
    /// mark the same heights.
    pub follows: Option<String>,
    pub unit: Option<String>,
    pub fill: Option<f32>,
    /// The lowest and highest reading each of `values` stands for, on the chart's own scale, where
    /// a value stands for more than itself. A stacked line's reach is the whole stack beneath it at
    /// one reading, and `None` leaves each value standing for itself alone.
    #[serde(skip)]
    pub extremes: Option<LineExtremes>,
    /// Points with incomplete evidence, in index order. Complete lines allocate nothing here.
    #[serde(skip)]
    pub losses: Vec<(usize, recording_files::read::Evidence)>,
    /// Indices where the counters recorded no work to average.
    #[serde(skip)]
    pub idle: Vec<u16>,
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
    /// An idle tick has no value to average, but the counters were read.
    pub fn idle_at(&self, index: usize) -> bool {
        u16::try_from(index).is_ok_and(|index| self.idle.binary_search(&index).is_ok())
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
