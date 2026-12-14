use std::fmt::Write;
use std::sync::Arc;

use recording_files::read::Evidence;

use crate::live_request::AppKey;

/// Counts for a ranking or a group, including any reading lost before grouping.
pub(crate) fn coverage_text(counts: &Evidence) -> String {
    let mut text = format!("{} measured", counts.measured);
    for (count, reason) in [
        (counts.missing, "missing"),
        (counts.refused, "refused"),
        (counts.dropped, "dropped"),
    ] {
        if count > 0 && write!(text, " · {count} {reason}").is_err() {
            unreachable!("writing into a string cannot fail");
        }
    }
    text
}

#[path = "live_rankings_view.rs"]
pub(crate) mod view;

/// The most Apps a ranking lists, so the selected second and a hover show as many.
pub const RANKS_MAX: usize = 10;
const _: () = {
    assert!(RANKS_MAX <= 10);
};

#[derive(Debug, PartialEq)]
pub struct TopApps {
    pub app_count: u32,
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
    pub evidence: Evidence,
}

/// The measures a ranking card shows, by index, in the order of `TopApps::metrics`.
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
    pub evidence: Evidence,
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
