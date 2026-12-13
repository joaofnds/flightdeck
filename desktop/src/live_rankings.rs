use std::sync::Arc;

use serde_json::Value;

use crate::live_request::AppKey;

#[path = "live_rankings_view.rs"]
pub(crate) mod view;

/// The viewer's bound, so the selected second and a hover show as many Apps.
pub const RANKS_MAX: usize = viewer::live_app_response::RANKS_MAX;
const _: () = {
    assert!(RANKS_MAX <= 10);
};

#[derive(Debug, PartialEq)]
pub struct TopApps {
    /// The reading the Apps were ranked at, as the worker names it, null where the files ranked
    /// them, since they name no reading of the worker's.
    pub selected: Value,
    pub app_count: u32,
    /// Whether the reading saw every process of the Apps, none where it does not say, as the
    /// files do not.
    pub membership_complete: Option<bool>,
    pub ungrouped_members: u32,
    pub metrics: [Ranking; 5],
}

#[derive(Debug, PartialEq)]
pub struct Ranking {
    pub metric: Metric,
    pub entries: Vec<Entry>,
    pub unavailable: u32,
    pub overflowed: u32,
    pub partial: u32,
}

/// The measures a ranking card shows, by index, in the order the viewer ranks them, which is the
/// order of `TopApps::metrics`.
pub const RANKED_METRICS: [Metric; 5] = [
    Metric::Cpu,
    Metric::Resident,
    Metric::Power,
    Metric::Disk,
    Metric::Gpu,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Metric {
    Cpu,
    Resident,
    Power,
    Disk,
    Gpu,
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub app: Arc<App>,
    /// What ranks the App: its resident memory, or how much its measure changed over the
    /// reading's interval, a second's change where the files ranked it, since the Apps of one
    /// second share its interval and rank in the same order.
    pub amount: u64,
    pub rate: Option<f64>,
    pub measured_members: u32,
    pub unavailable_members: u32,
}

#[derive(Debug, PartialEq)]
pub struct App {
    pub key: AppKey,
    pub name: String,
}

impl Metric {
    pub fn title(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Resident => "Resident memory",
            Self::Power => "Process power",
            Self::Disk => "Disk I/O",
            Self::Gpu => "GPU time",
        }
    }
}
