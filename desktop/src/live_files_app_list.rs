//! The Apps page's list of the Apps of the newest second the files hold, in the shape the page
//! reads.
use std::collections::BTreeMap;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
use recording_files::read::{OwnerReading, Points, RankedOwner, RankedOwners, ReadingName};
use serde_json::{Value, json};

use super::FilesError;
use super::rankings::{
    NO_MEMBER, app_kind, coalitions_refused, processes_counted, reading_known, reading_members,
    reading_sum, with_coalitions_refused,
};
use crate::live_projection::{APP_LIST_MEASURES, app_display_name, measure_index};
use crate::live_request::{APP_KEY_BYTES_MAX, app_key_bytes_hex};

/// The Apps page's list, and the key of its first App, the App of highest CPU, whose totals the
/// page draws where it chose none: none where the list holds no App.
#[derive(Debug, PartialEq)]
pub struct AppList {
    pub listed: Value,
    pub first: Option<(KeyKind, Vec<u8>)>,
}

/// The first named App may come from a later column if the CPU column was lost.
/// Keep just the rankings needed to find it until the charts confirm the tick.
#[derive(Default)]
pub(super) struct AppChoice {
    pub key: Option<(KeyKind, Vec<u8>)>,
    pub ranked: Option<AppRanks>,
}

/// Consecutive columns from the start of `APP_LIST_MEASURES` for one exact tick.
pub(super) struct AppRanks {
    reading: ReadingName,
    columns: Vec<RankedOwners>,
}

impl AppChoice {
    pub(super) fn first(seconds: &Points, reading: ReadingName) -> Result<Self, FilesError> {
        let mut key = None;
        let mut columns = Vec::new();
        for name in APP_LIST_MEASURES {
            let column = ranked_column(seconds, reading, name)?;
            key = column
                .ranked()
                .iter()
                .find(|app| app.kind != KeyKind::Ungrouped)
                .map(|app| (app.kind, app.key.clone()));
            columns.push(column);
            if key.is_some() {
                break;
            }
        }

        Ok(Self {
            key,
            ranked: Some(AppRanks { reading, columns }),
        })
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static COLUMNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn ranked_column(
    seconds: &Points,
    reading: ReadingName,
    name: &str,
) -> Result<RankedOwners, FilesError> {
    #[cfg(test)]
    COLUMNS.set(COLUMNS.get() + 1);
    seconds
        .ranked_apps_of(measure_index(name), reading)
        .map_err(FilesError::Read)
}

/// The Apps of the reading `shown` names, of those `seconds` hold, a read at the second level,
/// highest CPU first, each with its readings, and the processes of no App counted apart: no App
/// where it names no reading, as at a second the collector missed.
pub(super) fn second_app_list(
    seconds: &Points,
    shown: Option<ReadingName>,
    ranked: Option<AppRanks>,
) -> Result<AppList, FilesError> {
    let (apps, ungrouped_members) = match shown {
        Some(reading) => listed_apps(seconds, reading, ranked)?,
        None => (Vec::new(), 0),
    };

    let rows: Vec<Value> = apps
        .iter()
        .enumerate()
        .map(|(index, app)| app.row(index))
        .collect::<Result<_, _>>()?;
    let listed = json!({
        "apps": rows,
        "app_count": apps.len(),
        "ungrouped_members": ungrouped_members,
    });
    let first = apps.first().map(|app| (app.kind, app.key.clone()));
    Ok(AppList { listed, first })
}

/// The Apps of the reading `reading` names, of those `seconds` hold, highest CPU first, and the
/// processes of no App among them.
fn listed_apps(
    seconds: &Points,
    reading: ReadingName,
    ranked: Option<AppRanks>,
) -> Result<(Vec<ListedApp>, u64), FilesError> {
    let mut apps: Vec<ListedApp> = Vec::new();
    let mut places: BTreeMap<(KeyKind, Vec<u8>), usize> = BTreeMap::new();
    let mut ungrouped_members: u64 = 0;
    let mut losses = [None; APP_LIST_MEASURES.len()];
    let mut prepared = ranked
        .filter(|ranks| ranks.reading == reading)
        .into_iter()
        .flat_map(|ranks| ranks.columns);
    for (place, name) in APP_LIST_MEASURES.into_iter().enumerate() {
        let ranked = match prepared.next() {
            Some(column) => column,
            None => ranked_column(seconds, reading, name)?,
        };
        losses[place] = super::rankings::column_loss(&ranked);
        for app in ranked.ranked() {
            let reading = ranked.reading(app);
            if app.kind == KeyKind::Ungrouped {
                ungrouped_members = ungrouped_members.max(reading_members(&reading));
                continue;
            }
            let index = *places
                .entry((app.kind, app.key.clone()))
                .or_insert_with(|| {
                    apps.push(ListedApp::of(app));
                    apps.len() - 1
                });
            apps[index].readings[place] = Some(reading);
        }
    }

    for app in &mut apps {
        app.complete(&losses);
    }
    Ok((apps, ungrouped_members))
}

// CPU time comes first, so the list holds the Apps in its order, highest first, and an App with no
// CPU time read after them.
const _: () = assert!(matches!(APP_LIST_MEASURES[0].as_bytes(), b"cpu_ns"));
// The page reads back the key of every App the list writes, so the files keep no key longer than
// the page reads.
const _: () = assert!(recording_files::bounds::NAME_BYTES_MAX <= APP_KEY_BYTES_MAX);

/// An App of the list and what it read at the list's second under each of `APP_LIST_MEASURES`,
/// in that order, none under a measure that holds no reading of it.
struct ListedApp {
    kind: KeyKind,
    key: Vec<u8>,
    readings: [Option<OwnerReading>; APP_LIST_MEASURES.len()],
    /// How many of the App's coalitions macOS gave only the totals of.
    coalitions_refused: u64,
}

impl ListedApp {
    /// `app` before any of its readings.
    fn of(app: &RankedOwner) -> Self {
        Self {
            kind: app.kind,
            key: app.key.clone(),
            readings: [None; APP_LIST_MEASURES.len()],
            coalitions_refused: 0,
        }
    }

    /// Gives the App the loss of each measure the recording lost, which `losses` holds, and marks
    /// each other measure that misses a coalition macOS refused.
    fn complete(&mut self, losses: &[Option<OwnerReading>; APP_LIST_MEASURES.len()]) {
        let measures = APP_LIST_MEASURES.map(measure_index);
        let kept = (0..measures.len()).filter(|place| losses[*place].is_none());
        self.coalitions_refused = coalitions_refused(kept.map(|place| {
            let reading = self.readings[place].as_ref();
            (measures[place], reading.map_or(0, reading_members))
        }));

        for (place, loss) in losses.iter().enumerate() {
            if loss.is_some() {
                self.readings[place] = *loss;
            } else {
                let reading = self.readings[place].get_or_insert(NO_MEMBER);
                reading.evidence = with_coalitions_refused(
                    measures[place],
                    reading.evidence,
                    self.coalitions_refused,
                );
            }
        }
    }

    /// The App's row at place `index` of the list: its key and name, its processes, null where
    /// macOS refused each of them and gave their coalition's totals, which `members_refused`
    /// says, or where the recording lost their count, each measure the list reads, and the rates
    /// the page shows.
    fn row(&self, index: usize) -> Result<Value, FilesError> {
        let reading = |name| self.readings[list_place(name)].as_ref();
        let cpu = reading("cpu_ns");
        let energy = reading("energy_nj");
        let disk = reading("disk_bytes");
        let mut key_display = String::with_capacity(self.key.len().strict_mul(4));
        model::byte_display::append(&mut key_display, &self.key);
        let counts = APP_LIST_MEASURES.iter().zip(&self.readings);
        let members = counts
            .filter_map(|(name, reading)| processes_counted(measure_index(name), reading.as_ref()?))
            .max();
        let rate = |reading: Option<&OwnerReading>, divisor: f64| {
            reading
                .and_then(|reading| reading.value)
                .map(|value| value / divisor)
        };

        Ok(json!({
            "app_index": index,
            "display_name": app_display_name(self.kind, &self.key),
            "key": {
                "kind": app_kind(self.kind),
                "bytes_hex": app_key_bytes_hex(&self.key),
                "display": key_display,
            },
            "members": members,
            "members_refused": members.is_none() && self.coalitions_refused > 0,
            "cpu_ns": measure(cpu)?,
            "energy_nj": measure(energy)?,
            "disk_io_bytes": measure(disk)?,
            "resident_bytes": measure(reading("resident_bytes"))?,
            "footprint_bytes": measure(reading("footprint_bytes"))?,
            // Nanoseconds of CPU time a second, of which one core's 1e9 is 100%.
            "cpu_percent_one_core": rate(cpu, 1e7),
            // Nanojoules over the second, to joules.
            "energy_joules": energy
                .filter(|energy| energy.value.is_some())
                .and_then(|energy| energy.sum.to_f64())
                .map(|nanojoules| nanojoules / 1e9),
            // Nanojoules a second, to watts.
            "energy_watts": rate(energy, 1e9),
            // Bytes a second.
            "disk_io_bps": rate(disk, 1.0),
        }))
    }
}

/// A measure of an App's readings in the shape the page reads: the readings of its processes
/// the second knew added up, how many processes those were, and how many it did not know, all
/// none where the second holds no reading of the App under it.
fn measure(reading: Option<&OwnerReading>) -> Result<Value, FilesError> {
    let Some(reading) = reading else {
        return Ok(Value::Null);
    };
    let measured = reading_known(reading.known);
    let known = (measured > 0)
        .then(|| reading_sum(reading.sum))
        .transpose()?;
    let mut result = json!({
        "known": known,
        "measured_members": measured,
        "unavailable_members": reading.unknown,
        "overflowed": false,
    });
    // The usual complete row already carries its measured count. Allocate the breakdown
    // only where there is a loss to explain.
    if reading.evidence.incomplete() {
        result["evidence"] =
            crate::live_projection::files_projection::evidence_counts(&reading.evidence);
    }
    Ok(result)
}

/// The place in `APP_LIST_MEASURES` of the measure named `name`.
fn list_place(name: &str) -> usize {
    let Some(place) = APP_LIST_MEASURES
        .iter()
        .position(|measure| *measure == name)
    else {
        unreachable!("the Apps page lists no {name} measure");
    };
    place
}
