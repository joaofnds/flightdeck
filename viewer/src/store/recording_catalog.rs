//! Complete bounded catalog discovery for the Store's loads of sealed minutes.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use collector::recording::{Registry, RegistryBuffer, read_identity};
use collector::ring::{Identity, RunIdentity};
use persistence::canonical::ReadWork;
use persistence::canonical::catalog::{Catalog, KnownReading};
use persistence::retention::Retained;
use persistence::{Error, Manifest};

use super::{CheckedCatalog, Found, LoadWindow, MINUTES_MAX, find_predecessor};
use crate::cancellation::Operation;
use crate::session::registered::{catalog_retry, first_retained_ns};
use crate::session::{LEAD_IN_SECONDS, LOADED_SECONDS};
use crate::store::Failure;

pub(super) fn find(
    root: &Path,
    found: &mut Vec<Found>,
    window: &LoadWindow<'_>,
    operation: &Operation,
) -> Result<CheckedCatalog, Failure> {
    assert!(window.seconds > 0);
    assert!(window.seconds <= LOADED_SECONDS);
    let recording = read_identity(root).map_err(|error| Failure::Recording(error.kind()))?;
    if let Some(since) = window.since {
        if since.run.recording != recording {
            return Err(Failure::ForeignRecording);
        }
    }
    let runs = find_runs(root, recording)?;
    let catalog = super::find_window_catalog(root, operation)?;
    let lookup = Lookup {
        catalog: &catalog,
        operation,
    };
    find_windows(root, recording, &runs, &lookup, found, window)
}

/// The catalog a discovery reads, and the operation whose cancellation ends its waits.
struct Lookup<'a> {
    catalog: &'a Catalog,
    operation: &'a Operation,
}

/// The minutes a load continuing from `since` reads, newest first down to the one holding `since`,
/// found by walking back from the newest window of `since`'s run one lookup a minute. None where
/// `since`'s run is not the recording's newest run, or where the walk runs out of windows, reaches
/// a minute whose clock is before the loaded hour of `window` or finds no minute holding `since`
/// within `MINUTES_MAX` minutes. `find` stays the check, since it lists the loaded hour by clock
/// and keeps only what retention holds, which a walk by publication does not see. Removal may take
/// a walked minute that retention let go of while the load reads it, but the listing leaves that
/// minute out, so it disagrees with the walk and the load hands over none of the walk's minutes.
pub(super) fn walk(
    root: &Path,
    since: &crate::store::Newest,
    window: &LoadWindow<'_>,
    operation: &Operation,
) -> Result<Option<Vec<Found>>, Failure> {
    let recording = read_identity(root).map_err(|error| Failure::Recording(error.kind()))?;
    if since.run.recording != recording {
        return Ok(None);
    }
    let runs = find_runs(root, recording)?;
    if runs.last() != Some(&since.run) {
        return Ok(None);
    }
    let catalog = super::find_window_catalog(root, operation)?;
    let lookup = Lookup {
        catalog: &catalog,
        operation,
    };

    let mut walked = Vec::with_capacity(MINUTES_MAX);
    let mut next = find_window_at_or_before(&lookup, &since.run, u64::MAX)?;
    let first_ns = match next.as_ref() {
        Some(newest) if newest.wall_ns.is_none() => {
            let newest_known = catalog_retry(operation, || {
                Ok(catalog.newest_known(&mut ReadWork::default())?)
            })
            .map_err(find_failure)?;
            find_newest_ns(newest, newest_known.as_ref())
        }
        Some(newest) => find_newest_ns(newest, None),
        None => None,
    }
    .map(|newest| find_first_ns(window, newest));
    while walked.len() < MINUTES_MAX {
        let Some(manifest) = next.take() else {
            return Ok(None);
        };
        if let (Some(first_ns), Some(wall)) = (first_ns, manifest.wall_ns) {
            if wall.max < first_ns {
                return Ok(None);
            }
        }
        let previous = find_previous(&lookup, &since.run, &manifest)?;
        let minute = find_found(root, &runs, &manifest, previous.as_ref());
        // The listing keeps the minutes down to the one `find_predecessor` names, so the walk stops
        // where it would.
        let holds_since = find_predecessor(std::slice::from_ref(&minute), since).is_some();
        walked.push(minute);
        if holds_since {
            return Ok(Some(walked));
        }
        next = previous;
    }

    Ok(None)
}

/// Orders `found` newest first by run and keeps what a load continuing from `window.since` reads.
/// The registry holds only the newest runs. The runs it let go of are older, and the clock of each
/// one's first minute places them, since a run's identity is random and a load keeps the seconds
/// it takes last.
fn find_order(found: &mut Vec<Found>, runs: &[RunIdentity], window: &LoadWindow<'_>) {
    let mut started = BTreeMap::new();
    for minute in found.iter() {
        if let Some(wall) = minute.wall_ns_max {
            started
                .entry(minute.run.run.0)
                .and_modify(|first: &mut u64| *first = (*first).min(wall))
                .or_insert(wall);
        }
    }
    found.sort_unstable_by_key(|minute| {
        let order = runs
            .iter()
            .position(|run| *run == minute.run)
            .map_or(0, |index| index + 1);
        let started = started.get(&minute.run.run.0).copied();
        (order, started, minute.run.run.0, minute.publication_end)
    });
    found.reverse();
    if window.unread {
        if let Some(since) = window.since {
            if let Some(predecessor) = find_predecessor(found, since) {
                found.truncate(predecessor + 1);
            }
        }
    }
}

/// The newest saved window of the newest run that saved one.
fn find_windows_newest(
    lookup: &Lookup<'_>,
    runs: &[RunIdentity],
) -> Result<Option<Manifest>, Failure> {
    for run in runs.iter().rev() {
        let newest = find_window_at_or_before(lookup, run, u64::MAX)?;
        if newest.is_some() {
            return Ok(newest);
        }
    }

    Ok(None)
}

/// The clock range comes from the newest saved window, and only the windows of that range are read.
fn find_windows(
    root: &Path,
    recording: Identity,
    runs: &[RunIdentity],
    lookup: &Lookup<'_>,
    found: &mut Vec<Found>,
    window: &LoadWindow<'_>,
) -> Result<CheckedCatalog, Failure> {
    if let Some(since) = window.since {
        if !runs.contains(&since.run) {
            if find_window_at_or_before(lookup, &since.run, u64::MAX)?.is_none() {
                return Err(Failure::ChangedIdentity);
            }
        }
    }
    let newest = find_windows_newest(lookup, runs)?;
    let newest_run_sealed = newest.as_ref().is_some_and(|manifest| {
        runs.last()
            .is_some_and(|run| run.run == manifest.identity.run.run)
    });
    let ends = find_windows_ends(root, lookup)?;
    let newest_ns = match newest.as_ref() {
        Some(newest) => find_newest_ns(newest, ends.as_ref().map(|(_first, last)| last)),
        None => ends.map(|(_first, last)| last.wall_ns),
    };
    let first_ns = newest_ns.map(|newest| find_first_ns(window, newest));
    let catalog = lookup.catalog;
    let mut minutes = catalog_retry(lookup.operation, || {
        catalog.windows_in(first_ns.unwrap_or(0), u64::MAX, &mut ReadWork::default())
    })
    .map_err(find_failure)?;
    let unknown_clock_ticks = catalog_retry(lookup.operation, || {
        Ok(catalog.unknown_count_within_page(&mut ReadWork::default())?)
    })
    .map_err(find_failure)?;
    if unknown_clock_ticks != Some(0) {
        minutes.extend(
            catalog_retry(lookup.operation, || {
                catalog.windows_without_clock(&mut ReadWork::default())
            })
            .map_err(find_failure)?,
        );
    }
    let minutes = find_windows_covered(root, minutes);
    find_windows_range(root, lookup, &minutes, runs, found)?;
    find_order(found, runs, window);

    Ok(CheckedCatalog {
        recording,
        newest_run: runs.last().copied(),
        newest_run_sealed,
        first_ns,
        windows: u32::try_from(minutes.len())
            .map_err(|_| Failure::Commits(io::ErrorKind::InvalidData))?,
        first_known_second: ends.map(|(first, _last)| first / 1_000_000_000),
        last_known_second: ends.map(|(_first, last)| last.wall_ns / 1_000_000_000),
        unknown_clock_ticks,
        // With no clock to start from, the range took in every window the recording holds.
        decoded_is_whole: first_ns.is_none(),
    })
}

/// The minutes that may hold a second to show, and the minute just before each, whose last tick
/// gives its first second the rates. Removal may take any other minute from under this list, and
/// waits a grace past the period for those it leaves, so no read of them meets a removal.
fn find_windows_covered(root: &Path, minutes: Vec<Manifest>) -> Vec<Manifest> {
    let boots = minutes.iter().map(|manifest| manifest.identity.run.boot);
    let retained = Retained::read(root, boots);
    let covered: Vec<&Manifest> = minutes
        .iter()
        .filter(|manifest| retained.holds_any(manifest.identity.run.boot, manifest.continuous_ns))
        .collect();
    let kept: Vec<bool> = minutes
        .iter()
        .map(|manifest| {
            covered.iter().any(|next| {
                next.identity.run == manifest.identity.run
                    && (next.publication_first == manifest.publication_first
                        || next.publication_first == manifest.publication_end)
            })
        })
        .collect();

    minutes
        .into_iter()
        .zip(kept)
        .filter_map(|(manifest, keep)| keep.then_some(manifest))
        .collect()
}

/// The newest clock a load's range reaches back from, the newest window's own, where `newest` is
/// that window and `newest_known` the recording's reading with the newest clock. A window holding a
/// reading of no clock has no bounds, and its newest clock is known only where it holds
/// `newest_known`, since a clock set back can leave another window's readings later than its own
/// and a window with no reading of a clock has none. None has the range take in every window.
fn find_newest_ns(newest: &Manifest, newest_known: Option<&KnownReading>) -> Option<u64> {
    match newest.wall_ns {
        Some(wall) => Some(wall.max),
        None => newest_known
            .filter(|reading| {
                reading.run == newest.identity.run
                    && (newest.publication_first..newest.publication_end)
                        .contains(&reading.publication)
            })
            .map(|reading| reading.wall_ns),
    }
}

/// The oldest clock the retention period still covers, and the recording's reading with the
/// newest clock.
fn find_windows_ends(
    root: &Path,
    lookup: &Lookup<'_>,
) -> Result<Option<(u64, KnownReading)>, Failure> {
    let catalog = lookup.catalog;
    catalog_retry(lookup.operation, || {
        let oldest = catalog.oldest_known(&mut ReadWork::default())?;
        let newest = catalog.newest_known(&mut ReadWork::default())?;
        let (Some(oldest), Some(newest)) = (oldest, newest) else {
            return Ok(None);
        };
        let first_ns = first_retained_ns(root, catalog, &oldest, newest.wall_ns)?;

        Ok(Some((first_ns, newest)))
    })
    .map_err(find_failure)
}

fn find_windows_range(
    root: &Path,
    lookup: &Lookup<'_>,
    minutes: &[Manifest],
    runs: &[RunIdentity],
    found: &mut Vec<Found>,
) -> Result<(), Failure> {
    for manifest in minutes {
        if found.len() == MINUTES_MAX {
            return Err(Failure::Commits(io::ErrorKind::InvalidData));
        }
        let previous = find_previous(lookup, &manifest.identity.run, manifest)?;
        found.push(find_found(root, runs, manifest, previous.as_ref()));
    }

    Ok(())
}

/// The clock of the oldest reading a load in `window` reads, where the newest is at `newest_ns`.
fn find_first_ns(window: &LoadWindow<'_>, newest_ns: u64) -> u64 {
    newest_ns.saturating_sub((window.seconds + LEAD_IN_SECONDS) * 1_000_000_000)
}

/// The window before `manifest` in `run`, its run, where it has one.
fn find_previous(
    lookup: &Lookup<'_>,
    run: &RunIdentity,
    manifest: &Manifest,
) -> Result<Option<Manifest>, Failure> {
    match manifest.publication_first.checked_sub(1) {
        Some(before) => find_window_at_or_before(lookup, run, before),
        None => Ok(None),
    }
}

/// The saved window of `run` holding `publication`, or the newest one before it.
fn find_window_at_or_before(
    lookup: &Lookup<'_>,
    run: &RunIdentity,
    publication: u64,
) -> Result<Option<Manifest>, Failure> {
    catalog_retry(lookup.operation, || {
        Ok(lookup
            .catalog
            .window_at_or_before(run, publication, &mut ReadWork::default())?)
    })
    .map_err(find_failure)
}

/// The minute of `manifest`, whose window before it in its run is `previous`, where it has one.
fn find_found(
    root: &Path,
    runs: &[RunIdentity],
    manifest: &Manifest,
    previous: Option<&Manifest>,
) -> Found {
    let run = match runs.iter().find(|run| run.run == manifest.identity.run.run) {
        Some(run) => *run,
        None => manifest.identity.run,
    };

    Found {
        run,
        marker: persistence::commitment_path(root, manifest),
        wall_ns_max: manifest.wall_ns.map(|wall| wall.max),
        publication_end: manifest.publication_end,
        previous_source: previous.map(|previous| super::BoundaryKey {
            run: previous.identity.run,
            marker: persistence::commitment_path(root, previous),
            publication_end: previous.publication_end,
        }),
    }
}

pub(super) fn revalidate(root: &Path, checked: &CheckedCatalog) -> Result<(), Failure> {
    let recording = read_identity(root).map_err(|error| Failure::Recording(error.kind()))?;
    if recording != checked.recording {
        return Err(Failure::ForeignRecording);
    }
    let runs = find_runs(root, recording)?;
    if runs.last().copied() != checked.newest_run {
        return Err(Failure::ChangedIdentity);
    }

    Ok(())
}

fn find_runs(root: &Path, recording: Identity) -> Result<Vec<RunIdentity>, Failure> {
    let mut buffer: RegistryBuffer = [0; _];
    let registry = Registry::read_into(&root.join("runs"), &mut buffer)
        .map_err(|error| Failure::Registry(error.kind()))?;
    let runs = registry
        .runs()
        .map(|run| run.map(|run| run.identity))
        .collect::<io::Result<Vec<_>>>()
        .map_err(|error| Failure::Registry(error.kind()))?;
    for run in &runs {
        if run.recording != recording {
            return Err(Failure::ForeignRecording);
        }
    }

    Ok(runs)
}

fn find_failure(error: Error) -> Failure {
    let kind = match error {
        Error::Io(error) => error.kind(),
        Error::Bound(_) | Error::Engine(_) | Error::SecondExpired => io::ErrorKind::InvalidData,
    };
    Failure::Commits(kind)
}
