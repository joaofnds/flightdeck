//! The readings of a board's table of Apps.
use std::collections::BTreeMap;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{OwnerReading, Points, ReadingName};

use super::super::{AppKeyed, app_name, measure_index};
use super::{BoardColors, BoardRanks};

/// The measures the table of Apps lists, in the order of its columns.
pub const TABLE_MEASURES: [&str; 4] = ["cpu_ns", "footprint_bytes", "disk_bytes", "energy_nj"];

/// The Apps of a board's table: their means over the range shown, or their readings at the
/// second the page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardTable {
    /// The second the readings are of, none for means over the range.
    pub second: Option<u64>,
    pub apps: Vec<BoardApp>,
}

/// One App of a board's table, each reading none where the recording holds none of it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardApp {
    pub key: AppKeyed,
    pub name: String,
    /// The color the App has in the board's charts, none where no chart draws it apart.
    pub color: Option<&'static str>,
    pub cores: Option<f64>,
    pub memory_bytes: Option<f64>,
    pub disk_bytes: Option<f64>,
    pub watts: Option<f64>,
    pub processes: Option<f64>,
}

impl BoardTable {
    /// The Apps' means over the seconds `ranks` ranks them over.
    pub(in super::super) fn over(ranks: &BoardRanks, colors: &BoardColors) -> Self {
        Self {
            second: None,
            apps: table_apps(ranks, colors),
        }
    }

    /// The Apps' readings at the reading `name`, or no App at `second` where the recording holds
    /// no reading of it.
    pub(in super::super) fn at(
        points: &Points,
        (second, name): (u64, Option<ReadingName>),
        colors: &BoardColors,
    ) -> Result<Self, ReadError> {
        let apps = match name {
            Some(name) => {
                let measures = TABLE_MEASURES.map(measure_index).into();
                let ranked = |measure| points.ranked_apps_of(measure, name);
                table_apps(&BoardRanks::each(measures, ranked)?, colors)
            }
            None => Vec::new(),
        };
        Ok(Self {
            second: Some(second),
            apps,
        })
    }
}

fn table_apps(ranks: &BoardRanks, colors: &BoardColors) -> Vec<BoardApp> {
    let mut apps = BTreeMap::<AppKeyed, BoardApp>::new();
    for measure in TABLE_MEASURES {
        let ranked = &ranks.by_measure[&measure_index(measure)];
        let seconds = ranked.seconds().to_f64().filter(|seconds| *seconds > 0.0);
        let owners = ranked.ranked().iter();
        for owner in owners.filter(|owner| owner.kind != KeyKind::Ungrouped) {
            let key = (owner.kind, owner.key.clone());
            let app = apps.entry(key.clone()).or_insert_with(|| BoardApp {
                name: app_name(owner.kind, &owner.key),
                color: colors.color((owner.kind, &owner.key)),
                key,
                cores: None,
                memory_bytes: None,
                disk_bytes: None,
                watts: None,
                processes: None,
            });
            let reading = ranked.reading(owner);
            match measure {
                "cpu_ns" => app.cores = reading.value.map(|value| value / 1e9),
                "footprint_bytes" => {
                    app.memory_bytes = seconds.and_then(|seconds| mean(&reading, seconds));
                    app.processes = seconds.and_then(|seconds| processes(&reading, seconds));
                }
                "disk_bytes" => app.disk_bytes = reading.value,
                _ => app.watts = reading.value.map(|value| value / 1e9),
            }
        }
    }
    apps.into_values().collect()
}

fn mean(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    reading.value?;
    Some(reading.sum.to_f64()? / seconds)
}

/// Each second counts every process of the App once, whether its memory could be read or not.
fn processes(reading: &OwnerReading, seconds: f64) -> Option<f64> {
    let counted = reading.known?.checked_add(reading.unknown)?;
    Some(counted.to_f64()? / seconds)
}
