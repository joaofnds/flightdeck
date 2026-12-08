use std::sync::Arc;

use serde_json::{Value, json};

use collector::recording::{identity_text, parse_identity};
use collector::ring::Identity;
use viewer::apps::Stamp;
use viewer::live_app_response::{KeyKind, Rank, Ranks};

use crate::live_source::{AppKey, app_key_bytes_hex, identity_signature};

#[path = "live_rankings_view.rs"]
pub(crate) mod view;

/// The viewer's bound, so the selected second and a hover show as many Apps.
pub const RANKS_MAX: usize = viewer::live_app_response::RANKS_MAX;
const _: () = {
    assert!(RANKS_MAX <= 10);
};

#[derive(Debug, PartialEq)]
pub enum Rankings {
    Ready(Box<TopApps>),
    Unavailable(String),
}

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

/// The selected observation's top Apps, or a bounded notice of why the viewer could not rank
/// them.
pub fn from_selected(ranks: Result<Ranks, String>) -> Rankings {
    match ranks {
        Ok(ranks) => Rankings::Ready(Box::new(from_ranks(&ranks))),
        Err(error) => Rankings::Unavailable(crate::bounded::bounded(&error, 512)),
    }
}

/// The top Apps of an observation the viewer ranked, in the shape the pages draw.
pub fn from_ranks(ranks: &Ranks) -> TopApps {
    TopApps {
        selected: stamp_identity(&ranks.selected.stamp),
        app_count: ranks.app_count,
        membership_complete: Some(ranks.membership_complete),
        ungrouped_members: ranks.ungrouped_members,
        metrics: ranks.metrics.each_ref().map(|ranking| Ranking {
            metric: ranking.metric.into(),
            entries: ranking.entries.iter().map(from_ranks_entry).collect(),
            unavailable: ranking.unavailable,
            overflowed: ranking.overflowed,
            partial: ranking.partial,
        }),
    }
}

/// The retained sample's rankings, copied into the page's bounded presentation rows.
pub fn from_sampled(sample: &viewer::store::SampledSecond) -> Rankings {
    let ranks = match sample.ranks() {
        Ok(ranks) => ranks,
        Err(viewer::store::Missing::Refused(reason)) => {
            return Rankings::Unavailable(crate::bounded::bounded(reason, 512));
        }
        Err(error) => return Rankings::Unavailable(error.to_string()),
    };
    if !from_sampled_fits(&ranks) {
        return Rankings::Unavailable(
            "retained rankings exceed the presentation byte limit".into(),
        );
    }
    Rankings::Ready(Box::new(TopApps {
        selected: stamp_identity(&ranks.selected.stamp),
        app_count: ranks.app_count,
        membership_complete: Some(ranks.membership_complete),
        ungrouped_members: ranks.ungrouped_members,
        metrics: ranks.metrics.each_ref().map(|ranking| Ranking {
            metric: ranking.metric.into(),
            entries: ranking
                .entries()
                .map(|rank| Entry {
                    app: from_ranks_app(rank.app),
                    amount: rank.amount,
                    rate: rank.rate,
                    measured_members: rank.measured_members,
                    unavailable_members: rank.unavailable_members,
                })
                .collect(),
            unavailable: ranking.unavailable,
            overflowed: ranking.overflowed,
            partial: ranking.partial,
        }),
    }))
}

fn from_sampled_fits(ranks: &viewer::store::SampledRanks<'_>) -> bool {
    let mut bytes = size_of::<TopApps>();
    let row_bytes = size_of::<Entry>() + size_of::<App>() + "executable".len();
    for ranking in ranks.metrics.iter().take(5) {
        if ranking.entries().len() > RANKS_MAX {
            return false;
        }
        for rank in ranking.entries().take(RANKS_MAX) {
            let names = rank
                .app
                .bytes
                .len()
                .checked_mul(2)
                .and_then(|key| key.checked_add(rank.app.display_name.len()));
            let next = names
                .and_then(|names| names.checked_add(row_bytes))
                .and_then(|row| bytes.checked_add(row));
            let Some(next) = next else {
                return false;
            };
            if next > viewer::live_app_response::RESPONSE_BYTES_MAX {
                return false;
            }
            bytes = next;
        }
    }
    true
}

/// The identity the pages name the tick of `stamp` by, as the worker names it.
pub fn stamp_identity(stamp: &Stamp) -> Value {
    json!({
        "run": identity_text(Identity(stamp.run)).to_string(),
        "boot": identity_text(Identity(stamp.boot)).to_string(),
        "publication": stamp.publication,
    })
}

fn from_ranks_entry(rank: &Rank) -> Entry {
    Entry {
        app: from_ranks_app(&rank.app),
        amount: rank.amount,
        rate: rank.rate,
        measured_members: rank.measured_members,
        unavailable_members: rank.unavailable_members,
    }
}

fn from_ranks_app(app: &viewer::live_app_response::RankedApp) -> Arc<App> {
    Arc::new(App {
        key: AppKey {
            kind: match app.kind {
                KeyKind::Bundle => "bundle",
                KeyKind::Executable => "executable",
            }
            .into(),
            bytes_hex: app_key_bytes_hex(&app.bytes),
        },
        name: app.display_name.clone(),
    })
}

impl From<viewer::live_app_response::Metric> for Metric {
    fn from(metric: viewer::live_app_response::Metric) -> Self {
        match metric {
            viewer::live_app_response::Metric::Cpu => Self::Cpu,
            viewer::live_app_response::Metric::Resident => Self::Resident,
            viewer::live_app_response::Metric::Power => Self::Power,
            viewer::live_app_response::Metric::Disk => Self::Disk,
            viewer::live_app_response::Metric::Gpu => Self::Gpu,
        }
    }
}

/// The key the viewer ranks an observation under.
pub fn observation_key(identity: &Value) -> Result<viewer::ObservationKey, String> {
    let (run, boot, publication) = identity_signature(identity)?;

    Ok(viewer::ObservationKey {
        run: parse_identity(&run).map_err(|error| error.to_string())?.0,
        boot: parse_identity(&boot).map_err(|error| error.to_string())?.0,
        publication,
    })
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

#[cfg(test)]
#[path = "live_rankings_fixture.rs"]
pub(crate) mod fixture;

#[cfg(test)]
#[path = "live_rankings_tests.rs"]
mod tests;
