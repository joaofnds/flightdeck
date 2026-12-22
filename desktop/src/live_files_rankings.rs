//! The Top apps cards of the pages the files draw: the Apps of the reading the readouts read,
//! ranked under each measure the cards show, in the shape the live Mac's cards draw.
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::read::{Evidence, OwnerReading, Points, RankedOwners, ReadingName};
use recording_files::summary::MEASURES;

use super::FilesError;
use crate::live_projection::{AppsPower, app_name, measure_index};
use crate::live_rankings::{App, Entry, Metric, RANKED_METRICS, RANKS_MAX, Ranking, TopApps};
use crate::live_request::{AppKey, app_key_bytes, app_key_bytes_hex};

/// The Top apps of one reading the files ranked, and the name of that reading.
#[derive(Debug, PartialEq)]
pub struct SecondApps {
    pub top: TopApps,
    pub power: Option<AppsPower>,
    pub reading: ReadingName,
}

/// The Top apps of the reading `shown` names, of those `seconds` hold, a read at the second
/// level, under each measure it ranks the Apps under. None where it names no reading or ranks no
/// App, as on a page with no Top apps card.
pub fn second_apps(
    seconds: &Points,
    shown: Option<ReadingName>,
) -> Result<Option<SecondApps>, FilesError> {
    let Some(reading) = shown else {
        return Ok(None);
    };
    let mut ranked: [Option<RankedOwners>; 5] = [None, None, None, None, None];
    for (place, metric) in ranked.iter_mut().zip(RANKED_METRICS) {
        let Some(measure) = metric_measure(metric) else {
            continue;
        };
        if seconds.app_measures().contains(&measure) {
            let apps = seconds.ranked_apps_of(measure, reading);
            *place = Some(apps.map_err(FilesError::Read)?);
        }
    }
    if ranked.iter().all(Option::is_none) {
        return Ok(None);
    }

    let (app_count, ungrouped_members) = second_apps_members(&ranked)?;
    let mut metrics = RANKED_METRICS.map(|metric| Ranking {
        metric,
        entries: Vec::new(),
        unavailable: app_count,
        overflowed: 0,
        partial: 0,
        evidence: Evidence::default(),
    });
    for (ranking, apps) in metrics.iter_mut().zip(&ranked) {
        if let Some(apps) = apps {
            second_apps_rank(ranking, apps, app_count)?;
        }
    }
    let top = TopApps {
        app_count,
        ungrouped_members,
        metrics,
    };
    let index = crate::live_app_charts::Metric::Power.ranking_index();
    let power = ranked[index]
        .as_ref()
        .map(AppsPower::of)
        .transpose()
        .map_err(FilesError::Read)?;
    Ok(Some(SecondApps {
        top,
        power,
        reading,
    }))
}

/// How many Apps `ranked` counts at its second and how many processes of no App, the most any of
/// its measures counts, since a measure whose column failed its checks counts none.
fn second_apps_members(ranked: &[Option<RankedOwners>]) -> Result<(u32, u32), FilesError> {
    let mut app_count = 0;
    let mut ungrouped_members = 0;
    for apps in ranked.iter().flatten() {
        let grouped = apps
            .ranked()
            .iter()
            .filter(|app| app.kind != KeyKind::Ungrouped);
        app_count = app_count.max(grouped.count());
        let ungrouped = apps
            .ranked()
            .iter()
            .find(|app| app.kind == KeyKind::Ungrouped);
        if let Some(app) = ungrouped {
            let reading = apps.reading(app);
            let members = reading_known(reading.known).strict_add(reading.unknown);
            ungrouped_members = ungrouped_members.max(members);
        }
    }
    Ok((counted(app_count)?, counted(ungrouped_members)?))
}

/// Ranks in `ranking` the Apps of `apps`, of the `app_count` Apps of their second, highest first:
/// as many as a card shows, each with a reading, and the others counted unavailable. The
/// processes of no App rank as no App.
fn second_apps_rank(
    ranking: &mut Ranking,
    apps: &RankedOwners,
    app_count: u32,
) -> Result<(), FilesError> {
    // A row omitted from the tick has no known owner. Count it once across this measure.
    ranking.evidence = apps.evidence();
    let mut ranked: u32 = 0;
    for app in apps
        .ranked()
        .iter()
        .filter(|app| app.kind != KeyKind::Ungrouped)
    {
        let reading = apps.reading(app);
        let Some(value) = reading.value else {
            continue;
        };

        ranked = ranked.strict_add(1);
        if reading.evidence.incomplete() {
            ranking.partial = ranking.partial.strict_add(1);
        }
        if ranking.entries.len() < RANKS_MAX {
            let amount = value
                .round()
                .to_u64()
                .ok_or(FilesError::Read(ReadError::Refused))?;
            ranking.entries.push(Entry {
                app: Arc::new(App {
                    key: page_app_key(app.kind, &app.key),
                    name: app_name(app.kind, &app.key),
                }),
                amount,
                rate: metric_rate(ranking.metric, value),
                evidence: reading.evidence,
            });
        }
    }
    ranking.unavailable = app_count.strict_sub(ranked);
    Ok(())
}

/// A failed column can lose every owner name. The other columns still name the rows
/// that need the explanation. The loss supplies no members and no measured zero.
pub(super) fn column_loss(apps: &RankedOwners) -> Option<OwnerReading> {
    let evidence = apps.evidence();
    if !apps.ranked().is_empty() || !evidence.incomplete() {
        return None;
    }
    Some(OwnerReading {
        value: None,
        sum: 0,
        known: Some(0),
        unknown: 0,
        evidence,
    })
}

/// What an owner reads under a measure macOS gives of each process alone, where it refused each
/// of the owner's processes and gave their coalition's totals.
pub(super) const REFUSED: OwnerReading = OwnerReading {
    value: None,
    sum: 0,
    known: Some(0),
    unknown: 0,
    evidence: Evidence {
        measured: 0,
        missing: 0,
        refused: 1,
        dropped: 0,
    },
};

/// The processes of an owner that `reading`, of the measure at `measure` in `MEASURES`, counts,
/// known or not, none where it counts none. A measure a coalition has too counts the coalition
/// beside the processes, so it tells no count of them.
pub(super) fn processes_counted(measure: usize, reading: &OwnerReading) -> Option<u64> {
    if !MEASURES[measure].coalition_readings.is_empty() {
        return None;
    }
    let count = reading_known(reading.known).strict_add(reading.unknown);
    (count > 0).then_some(count)
}

/// `count`, a count of one second's Apps or processes, in the width a card counts in, refused as
/// bytes of the files that fail their checks where it is wider, since no Mac runs that many.
pub(super) fn counted(count: impl TryInto<u32>) -> Result<u32, FilesError> {
    count
        .try_into()
        .map_err(|_| FilesError::Read(ReadError::Refused))
}

/// An owner's readings added up, `sum`, refused as bytes of the files that fail their checks where
/// it is below zero, which no reading of a Mac is.
pub(super) fn reading_sum(sum: i64) -> Result<u64, FilesError> {
    u64::try_from(sum).map_err(|_| FilesError::Read(ReadError::Refused))
}

/// The count of an App's processes whose value one second's readings knew, which the files keep
/// for every second.
pub(super) fn reading_known(known: Option<u64>) -> u64 {
    let Some(known) = known else {
        unreachable!("the files keep the count of each second's processes");
    };
    known
}

/// The place in `MEASURES` of the measure the files rank `metric`'s Apps under, none where they
/// keep no such measure, as for GPU time.
fn metric_measure(metric: Metric) -> Option<usize> {
    match metric {
        Metric::Cpu => Some(measure_index("cpu_ns")),
        Metric::Resident => Some(measure_index("resident_bytes")),
        Metric::Power => Some(measure_index("energy_nj")),
        Metric::Disk => Some(measure_index("disk_bytes")),
        Metric::Gpu => None,
    }
}

/// The rate the card of `metric` shows for an App whose measure changed by `value` a second, in
/// the card's unit, none for resident memory, which is no rate.
fn metric_rate(metric: Metric, value: f64) -> Option<f64> {
    match metric {
        // Nanoseconds of CPU time a second, of which one core's 1e9 is 100%.
        Metric::Cpu => Some(value / 1e7),
        Metric::Resident => None,
        // Nanojoules a second, to watts.
        Metric::Power => Some(value / 1e9),
        // Bytes a second.
        Metric::Disk => Some(value),
        Metric::Gpu => unreachable!("the files keep no GPU time"),
    }
}

/// The kind and bytes of App key `key`, as the files keep an App's key, refused where its kind is
/// neither a bundle nor an executable or its bytes do not read.
pub(super) fn files_app_key(key: &AppKey) -> Result<(KeyKind, Vec<u8>), String> {
    let kind = match key.kind.as_str() {
        "bundle" => KeyKind::Bundle,
        "executable" => KeyKind::Executable,
        _ => return Err("Invalid live App key kind".to_owned()),
    };

    Ok((kind, app_key_bytes(&key.bytes_hex)?))
}

/// The key of the App whose key the files keep as kind `kind` and bytes `key`, as the pages key
/// an App.
pub(crate) fn page_app_key(kind: KeyKind, key: &[u8]) -> AppKey {
    AppKey {
        kind: app_kind(kind).into(),
        bytes_hex: app_key_bytes_hex(key),
    }
}

/// The kind of App key `kind` as the pages name it.
pub(super) fn app_kind(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Bundle => "bundle",
        KeyKind::Executable => "executable",
        KeyKind::Ungrouped => unreachable!("the processes of no App rank as no App"),
    }
}
