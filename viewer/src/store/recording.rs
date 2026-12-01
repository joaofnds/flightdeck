//! The store's recording adapter. At launch it reads the sealed minutes of the loaded hour, so a
//! window that opens draws the hour before the ticks the ring still holds, and the Apps of the
//! minutes of the live span.

use std::io;
use std::mem;
use std::ops::Range;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

#[path = "recording_payload.rs"]
mod payload;

#[path = "recording_catalog.rs"]
mod catalog;

#[path = "recording_startup.rs"]
pub(super) mod staged;

#[cfg(test)]
#[path = "recording_owed_tests.rs"]
mod owed_tests;

#[cfg(test)]
#[path = "recording_discovery_tests.rs"]
mod discovery_tests;

use collector::ring::{Identity, RunIdentity};
use persistence::canonical::catalog::Catalog;
use persistence::resources::RefusalCarried;

use super::apps::{Kept, TickApps};
use super::sampled::LoadedRanks;
use super::stretch::{Folded, Folding};
use super::{AppsSecond, AppsStretch, Failure, MachineSecond, Missing, Reading, readings};
use crate::recording::{
    AppMinute, AppParts, AppRow, MachineMinute, Refused, SampleRow, SealedMinute, read_apps,
    read_machine,
};
use crate::session::LOADED_SECONDS;
use crate::session::registered::catalog_retry;

/// Accepted sealed observations, their incomplete-read status and their independent predecessors.
pub(super) struct Outcome {
    pub left_out: Option<Failure>,
    pub terminal: Option<Terminal>,
    pub checked_catalog: Option<CheckedCatalog>,
    /// The catalog of a load that continued the store's seconds, which decoded none of the older
    /// minutes and so checks the catalog only for a store that holds them already.
    pub continued_catalog: Option<CheckedCatalog>,
    pub decoded_catalog: DecodedCatalog,
}

/// Whether the seconds a load hands over continue those the store holds or replace them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Continuity {
    Replace,
    Extend,
}

/// Source discovery checked all catalog windows at or beyond this actual pruning floor.
/// No floor means all discovered windows were decoded, including an empty catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CheckedCatalog {
    pub recording: Identity,
    pub newest_run: Option<RunIdentity>,
    /// Whether `newest_run` has sealed a minute, whose last reading its ring follows on from.
    pub newest_run_sealed: bool,
    pub first_ns: Option<u64>,
    pub windows: u32,
    pub first_known_second: Option<u64>,
    pub last_known_second: Option<u64>,
    pub unknown_clock_ticks: Option<u64>,
    /// Whether decoding every minute `windows` counts reads all the recording holds, which a
    /// registered recording's catalog needs no decoding to answer.
    pub decoded_is_whole: bool,
}

#[derive(Debug, Default)]
pub(super) struct DecodedCatalog {
    pub windows: u32,
    pub first_known_second: Option<u64>,
    pub last_known_second: Option<u64>,
    pub unknown_clock_ticks: u64,
}

impl DecodedCatalog {
    fn observe(&mut self, wall_ns: Option<u64>) {
        if let Some(wall_ns) = wall_ns {
            let second = wall_ns / 1_000_000_000;
            self.first_known_second = Some(
                self.first_known_second
                    .map_or(second, |first| first.min(second)),
            );
            self.last_known_second = Some(
                self.last_known_second
                    .map_or(second, |last| last.max(second)),
            );
        } else {
            self.unknown_clock_ticks += 1;
        }
    }

    fn extend(&mut self, other: &Self) {
        self.windows += other.windows;
        self.unknown_clock_ticks += other.unknown_clock_ticks;
        if let Some(first) = other.first_known_second {
            self.first_known_second =
                Some(self.first_known_second.map_or(first, |own| own.min(first)));
        }
        if let Some(last) = other.last_known_second {
            self.last_known_second = Some(self.last_known_second.map_or(last, |own| own.max(last)));
        }
    }
}

/// The last raw machine tick and process frame, accepted only by the same run's ring.
pub(super) struct Terminal {
    pub run: RunIdentity,
    pub machine: MachineMinute,
    pub process: Option<crate::recording::Before>,
    pub machine_reservation: Option<super::ByteReservation>,
}

impl Terminal {
    /// The terminal of `run` from `machine`, the last tick a decoder kept, where it kept one.
    fn from_minute(
        run: RunIdentity,
        machine: MachineMinute,
        process: Option<crate::recording::Before>,
    ) -> Option<Self> {
        if machine.ticks.is_empty() {
            return None;
        }
        assert_eq!(machine.ticks.len(), 1);

        Some(Self {
            run,
            machine,
            process,
            machine_reservation: None,
        })
    }
}

/// Decodes and consumes the payload prefix, from no second the store holds and in groups, under
/// caller cancellation.
#[cfg(test)]
pub(super) fn load_payload(
    root: &Path,
    budget: &Arc<super::ByteBudget>,
    operation: &crate::cancellation::Operation,
    take: impl FnMut(&RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    load_payload_using(
        root,
        budget,
        operation,
        &persistence::engine::AdmittedTable::from_file_budgeted,
        take,
    )
}

#[cfg(test)]
pub(super) fn load_payload_using(
    root: &Path,
    budget: &Arc<super::ByteBudget>,
    operation: &crate::cancellation::Operation,
    capture: &crate::recording::InputCapture<'_>,
    mut take: impl FnMut(&RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    load_payload_window_using(
        root,
        budget,
        operation,
        capture,
        &LoadWindow::all(None),
        |_, run, second, apps| take(run, second, apps),
    )
}

/// Decodes the minutes sealed after `since`, after the newest minute that holds `since`'s run no
/// further than `since`, which seeds the rates of the minute after it. Where the loaded hour
/// holds no such minute, it decodes the whole hour, and `take` hears that its seconds replace
/// the store's. Either way it decodes neighbouring minutes in groups, since a returning window
/// waits on it.
pub(super) fn load_payload_since(
    root: &Path,
    budget: &Arc<super::ByteBudget>,
    operation: &crate::cancellation::Operation,
    since: Option<&super::Newest>,
    take: impl FnMut(Continuity, &RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    load_payload_window_using(
        root,
        budget,
        operation,
        &persistence::engine::AdmittedTable::from_file_budgeted,
        &LoadWindow::all(since),
        take,
    )
}

/// Retries the loaded hour: decodes its sealed minutes again, one minute at a time, so it needs
/// the memory of one minute, checking that `since` is of this recording.
pub(super) fn load_payload_hour(
    root: &Path,
    budget: &Arc<super::ByteBudget>,
    operation: &crate::cancellation::Operation,
    since: Option<&super::Newest>,
    take: impl FnMut(&RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    load_payload_hour_using(
        root,
        budget,
        operation,
        &persistence::engine::AdmittedTable::from_file_budgeted,
        since,
        take,
    )
}

/// As `load_payload_hour`, reading each file through `capture`.
pub(super) fn load_payload_hour_using(
    root: &Path,
    budget: &Arc<super::ByteBudget>,
    operation: &crate::cancellation::Operation,
    capture: &crate::recording::InputCapture<'_>,
    since: Option<&super::Newest>,
    mut take: impl FnMut(&RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    load_payload_window_using(
        root,
        budget,
        operation,
        capture,
        &LoadWindow::hour(since),
        |_, run, second, apps| take(run, second, apps),
    )
}

fn load_payload_window_using(
    root: &Path,
    budget: &Arc<super::ByteBudget>,
    operation: &crate::cancellation::Operation,
    capture: &crate::recording::InputCapture<'_>,
    window: &LoadWindow<'_>,
    take: impl FnMut(Continuity, &RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    operation.check()?;
    let input = payload::LoadInput {
        root,
        budget,
        operation,
        capture,
    };
    let Some(since) = window.since.filter(|_| window.unread) else {
        return load_payload_found(
            &input,
            window,
            load_payload_listed(root, window, operation),
            take,
        );
    };

    thread::scope(|scope| {
        // Where the listing cannot start on a thread of its own, the load lists the hour first, as
        // a load that continues nothing does.
        let Ok(finder) = spawn_observed(scope, "flightdeck-finder", move || {
            load_payload_listed(root, window, operation)
        }) else {
            return load_payload_found(
                &input,
                window,
                load_payload_listed(root, window, operation),
                take,
            );
        };
        // A walk that fails leaves the load to the listing, which says why the recording cannot be
        // read, and a walk that found only the minute the load continues from leaves it nothing to
        // decode while the listing runs.
        let walked = match catalog::walk(root, since, window, operation) {
            Ok(Some(walked)) if walked.len() > 1 => Some(walked),
            Ok(_) | Err(_) => None,
        };
        let Some(walked) = walked else {
            return load_payload_found(&input, window, join_or_resume(finder), take);
        };

        load_payload_walked(&input, window, finder, walked, take)
    })
}

/// What listing the loaded hour found.
struct Listing {
    /// The minutes it found, newest first.
    found: Vec<Found>,
    /// The catalog it read, or why it could not.
    discovered: Result<CheckedCatalog, Failure>,
}

/// Loads `walked`, the minutes a walk back from the newest found newest first, while `finder`
/// lists the loaded hour, which must find the same minutes before the load hands any second to
/// `take`. Where the listing found other minutes, the work of the load it refused counts as
/// discarded, and the minutes the listing found load instead.
fn load_payload_walked(
    input: &payload::LoadInput<'_>,
    window: &LoadWindow<'_>,
    finder: Observed<'_, Listing>,
    mut walked: Vec<Found>,
    mut take: impl FnMut(Continuity, &RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    walked.reverse();
    let (tentative_scope, tentative) = persistence::work::ingestion::tentative();
    let (predecessor, minutes) = load_payload_minutes(Continuity::Extend, &walked);
    let started = payload::start(input, window.grouping, predecessor, minutes)?;
    drop(tentative_scope);
    let listing = join_or_resume(finder);
    if !load_payload_agrees(window, &listing, &walked) {
        tentative.discard();
        drop(started);
        return load_payload_found(input, window, listing, take);
    }

    tentative.keep();
    let mut admitted = true;
    let outcome = started.finish(input, |run, second, apps| {
        if !load_payload_admitted(&apps) {
            admitted = false;
        }
        take(Continuity::Extend, run, second, apps);
    })?;
    let Ok(checked) = listing.discovered else {
        unreachable!("a listing that agrees with the walk read the catalog");
    };

    load_payload_certified(input, checked, Continuity::Extend, admitted, outcome)
}

/// What listing the loaded hour, as a load in `window` lists it, found.
fn load_payload_listed(
    root: &Path,
    window: &LoadWindow<'_>,
    operation: &crate::cancellation::Operation,
) -> Listing {
    let mut found = Vec::with_capacity(MINUTES_MAX);
    let discovered = catalog::find(root, &mut found, window, operation);

    Listing { found, discovered }
}

/// Whether `listing` read the catalog and found what a walk found as `walked`, oldest first.
fn load_payload_agrees(window: &LoadWindow<'_>, listing: &Listing, walked: &[Found]) -> bool {
    listing.discovered.is_ok()
        && load_continuity(window, &listing.found) == Continuity::Extend
        && listing.found.iter().rev().eq(walked)
}

/// Loads the minutes `listing` found in the loaded hour, or says why it could not list them.
fn load_payload_found(
    input: &payload::LoadInput<'_>,
    window: &LoadWindow<'_>,
    listing: Listing,
    mut take: impl FnMut(Continuity, &RunIdentity, &MachineSecond, TickApps<'_>),
) -> persistence::Result<Outcome> {
    input.operation.check()?;
    let Listing {
        mut found,
        discovered,
    } = listing;
    let checked = match discovered {
        Ok(checked) => checked,
        Err(failure) => {
            return Ok(Outcome {
                left_out: Some(failure),
                terminal: None,
                checked_catalog: None,
                continued_catalog: None,
                decoded_catalog: DecodedCatalog::default(),
            });
        }
    };
    let continuity = load_continuity(window, &found);
    found.reverse();
    let (predecessor, minutes) = load_payload_minutes(continuity, &found);
    let mut admitted = true;
    let outcome = payload::load(
        input,
        window.grouping,
        predecessor,
        minutes,
        |run, second, apps| {
            if !load_payload_admitted(&apps) {
                admitted = false;
            }
            take(continuity, run, second, apps);
        },
    )?;

    load_payload_certified(input, checked, continuity, admitted, outcome)
}

/// `outcome` with the catalog `checked` the load found, where its minutes read well enough and
/// the store `admitted` every second.
fn load_payload_certified(
    input: &payload::LoadInput<'_>,
    checked: CheckedCatalog,
    continuity: Continuity,
    admitted: bool,
    mut outcome: Outcome,
) -> persistence::Result<Outcome> {
    input.operation.check()?;
    // The catalog still says what the recording holds beside a minute that read badly, and a query
    // for one of that minute's seconds goes to the saved minutes, which say why it cannot be read.
    if matches!(outcome.left_out, None | Some(Failure::Refused)) {
        if admitted {
            load_payload_attach_catalog(input.root, checked, continuity, &mut outcome);
        }
    }
    input.operation.check()?;

    Ok(outcome)
}

/// The minute a load seeds its rates from, where it continues the store's seconds, and the
/// minutes it hands over, of `found`, the minutes it found, oldest first.
fn load_payload_minutes(continuity: Continuity, found: &[Found]) -> (Option<&Found>, &[Found]) {
    match continuity {
        Continuity::Extend => {
            let Some((predecessor, newer)) = found.split_first() else {
                unreachable!("a continued load found the minute it continues from");
            };
            (Some(predecessor), newer)
        }
        Continuity::Replace => (None, found),
    }
}

/// Hands `outcome` the catalog `checked`, which the load found, where the recording is still the
/// one it was found in, and the decoded clocks where the load decoded every minute it counts.
fn load_payload_attach_catalog(
    root: &Path,
    mut checked: CheckedCatalog,
    continuity: Continuity,
    outcome: &mut Outcome,
) {
    if let Err(failure) = catalog::revalidate(root, &checked) {
        outcome.left_out = Some(failure);
        return;
    }

    if checked.decoded_is_whole && outcome.decoded_catalog.windows == checked.windows {
        checked.first_known_second = outcome.decoded_catalog.first_known_second;
        checked.last_known_second = outcome.decoded_catalog.last_known_second;
        checked.unknown_clock_ticks = Some(outcome.decoded_catalog.unknown_clock_ticks);
    }
    match continuity {
        Continuity::Replace => outcome.checked_catalog = Some(checked),
        Continuity::Extend => outcome.continued_catalog = Some(checked),
    }
}

/// Whether a load continues from `window.since`, which it does where the minutes it found, newest
/// first, reach back to the newest one holding `since`'s run no further than `since`.
fn load_continuity(window: &LoadWindow<'_>, found: &[Found]) -> Continuity {
    if window.unread {
        if let Some(since) = window.since {
            if find_predecessor(found, since).is_some() {
                return Continuity::Extend;
            }
        }
    }

    Continuity::Replace
}

fn load_payload_admitted(apps: &TickApps<'_>) -> bool {
    match apps {
        TickApps::Missing(Missing::Budget) => false,
        TickApps::Loaded(apps) | TickApps::Awaiting(apps) => {
            if matches!(&apps.missing, Some(Missing::Budget)) {
                return false;
            }

            !matches!(&apps.processes, Err(Missing::Budget))
        }
        TickApps::Missing(_) | TickApps::Refused(_) | TickApps::Folded(_) => true,
    }
}

/// The sealed minutes the store reads at launch at most. The hour and its lead-in span 61
/// minutes, and each stop or recovery of a collector seals a shorter one.
pub(super) const MINUTES_MAX: usize = 128;

struct LoadWindow<'a> {
    since: Option<&'a super::Newest>,
    seconds: u64,
    unread: bool,
    grouping: payload::Grouping,
}

impl<'a> LoadWindow<'a> {
    /// The window of a load of every minute sealed after `since`, or of the whole hour where the
    /// hour holds no minute to continue from, which decodes its minutes in groups.
    fn all(since: Option<&'a super::Newest>) -> Self {
        Self {
            since,
            seconds: LOADED_SECONDS,
            unread: true,
            grouping: payload::Grouping::Grouped,
        }
    }

    /// The window of the retry, which reads the whole hour again one minute at a time, checking
    /// that `since` is of this recording.
    fn hour(since: Option<&'a super::Newest>) -> Self {
        Self {
            since,
            seconds: LOADED_SECONDS,
            unread: false,
            grouping: payload::Grouping::OneMinuteAtATime,
        }
    }
}

/// A sealed minute of the loaded hour, by its run, its marker and the newest wall time of its
/// ticks.
#[derive(Clone, PartialEq)]
struct Found {
    run: RunIdentity,
    marker: PathBuf,
    wall_ns_max: Option<u64>,
    publication_end: u64,
    previous_source: Option<BoundaryKey>,
}

#[derive(Clone, PartialEq)]
struct BoundaryKey {
    run: RunIdentity,
    marker: PathBuf,
    publication_end: u64,
}

/// Hands `take` the run, the place and the Apps of each tick `batches` hold, oldest first.
/// Returns why the batches hold fewer than their minutes sealed, where they do.
fn load_parts_take(
    batches: Vec<Batch<PartsTick>>,
    mut take: impl FnMut(&RunIdentity, &mut PartsTick, TickApps<'_>),
) -> Option<Failure> {
    let mut left_out = None;
    for mut batch in batches {
        for loaded in &mut batch.seconds {
            take(&loaded.run, &mut loaded.second, loaded.apps.tick());
        }
        if let Some(failure) = batch.left_out {
            left_out = Some(failure);
        }
    }

    left_out
}

/// Decodes the minutes `parts` names, whose App parts a launch reads, while this thread runs
/// `beside`. Returns what the loaders decoded and what `beside` returned.
pub(super) fn load_parts<T>(parts: &Parts<'_>, beside: impl FnOnce() -> T) -> (LoadedParts, T) {
    let (batches, beside) = load_batches(
        parts.root,
        parts.found,
        parts.rows_kept,
        parts.loaders_max,
        beside,
    );

    (LoadedParts { batches }, beside)
}

/// What the loaders of a launch decoded of its minutes' App parts.
pub(super) struct LoadedParts {
    batches: Vec<Batch<PartsTick>>,
}

impl LoadedParts {
    /// Whether the budget refused the rows of a second whose rows the loaders kept, which is
    /// the only way a kept second's rows hold no Apps, since a loader keeps no rows of a second
    /// whose Apps are missing.
    pub(super) fn rows_refused(&self) -> bool {
        let mut refused = self
            .batches
            .iter()
            .flat_map(|batch| &batch.seconds)
            .filter_map(|loaded| loaded.second.rows.as_ref())
            .filter_map(|rows| rows.missing.as_ref());
        refused.any(|missing| {
            assert_eq!(*missing, Missing::Budget);
            true
        })
    }

    /// Hands `take` the run, the place and the Apps of each tick the loaders decoded, oldest
    /// first, with what each loader added up of their Apps over each stretch. Returns why they
    /// decoded fewer ticks than the minutes sealed, where they did.
    pub(super) fn take(
        self,
        take: impl FnMut(&RunIdentity, &mut PartsTick, TickApps<'_>),
    ) -> Option<Failure> {
        load_parts_take(self.batches, take)
    }
}

/// The App parts a launch reads: those of the minutes of `found` in the recording at `root`, on
/// at most `loaders_max` loaders, keeping the Apps but for the processes of the seconds
/// `rows_kept` names.
pub(super) struct Parts<'a> {
    root: &'a Path,
    found: &'a [Found],
    loaders_max: usize,
    rows_kept: RowsKept<'a>,
}

/// The Apps second a load of a sealed minute makes of `sample`, the tick after the one whose Apps
/// second is `previous`, under `budget`.
#[cfg(test)]
pub(super) fn sample_second(
    sample: &crate::live_app_response::Sample,
    previous: Option<&AppsSecond>,
    budget: &Arc<super::ByteBudget>,
) -> AppsSecond {
    let mut second = AppsSecond::default();
    let mut names = None;
    payload::load_minute_rows(&Ok(sample), previous, budget, &mut second);
    payload::load_minute_payload(
        &Ok(sample),
        previous,
        budget,
        sample.processes().len(),
        &mut names,
        &mut second,
    );
    second.observation = Some(sample.selected);
    second
}

/// The ticks a sealed minute holds where none was missed.
const TICKS_PER_MINUTE: usize = 60;

/// The seconds one loader decoded from its batch of minutes, oldest first, and why it holds
/// fewer than they sealed, where it does.
struct Batch<S = MachineSecond> {
    seconds: Vec<Loaded<S>>,
    left_out: Option<Failure>,
}

/// A second a loader decoded, with its run, and what it holds of its Apps.
struct Loaded<S = MachineSecond> {
    run: RunIdentity,
    second: S,
    apps: LoadedApps,
}

/// A tick of a minute whose App parts a launch reads, by its publication and its wall clock,
/// which place it, since the launch took its second in already.
pub(super) struct PartsTick {
    pub(super) publication: u64,
    pub(super) wall_ns: u64,
    /// The tick's Apps but for its processes, from its minute's App parts, where the loader
    /// keeps them.
    pub(super) rows: Option<AppsSecond>,
}

impl PartsTick {
    /// What the fold hands over of `reading`, or `None` where the tick has no wall clock, since a
    /// second without one has no place on a chart.
    fn of(reading: &Reading<'_>) -> Option<Self> {
        Some(Self {
            publication: reading.tick.publication,
            wall_ns: reading.tick.wall_ns?,
            rows: None,
        })
    }
}

/// The seconds whose Apps but for their processes a loader keeps from its minutes' App parts,
/// besides adding up their Apps over each stretch.
#[derive(Clone, Copy)]
pub(super) enum RowsKept<'budget> {
    /// None of them.
    Never,
    /// Each second from wall clock `wall_ns` on, whose rows `budget` admits.
    Since {
        wall_ns: u64,
        budget: &'budget Arc<super::ByteBudget>,
    },
}

impl<'budget> RowsKept<'budget> {
    /// What admits the rows of the second at wall clock `wall_ns`, where the loader keeps them.
    fn budget(self, wall_ns: u64) -> Option<&'budget Arc<super::ByteBudget>> {
        match self {
            Self::Never => None,
            Self::Since {
                wall_ns: since_ns,
                budget,
            } => (since_ns <= wall_ns).then_some(budget),
        }
    }
}

/// What a loader holds of a tick's Apps.
enum LoadedApps {
    /// The tick's Apps.
    Second(AppsSecond),
    /// Why the loader holds none of them at the tick. It holds those of a tick it adds up into
    /// its stretch at the oldest second of the stretch it adds up, and says here they are unread.
    Missing(Missing),
    /// What the loader added up of the Apps of the tick's stretch, from the tick and the seconds
    /// of the stretch and run it added up after it.
    Folded(Folded),
}

impl LoadedApps {
    /// What the store takes in of the tick's Apps.
    fn tick(&mut self) -> TickApps<'_> {
        match self {
            Self::Second(apps) => TickApps::Loaded(apps),
            Self::Missing(missing) => TickApps::Missing(missing),
            Self::Folded(folded) => TickApps::Folded(folded),
        }
    }

    /// The tick's Apps, where the loader holds them at the tick.
    #[cfg(test)]
    fn second(&self) -> Option<&AppsSecond> {
        match self {
            Self::Second(apps) => Some(apps),
            Self::Missing(_) | Self::Folded(_) => None,
        }
    }
}

impl From<Result<AppsSecond, Missing>> for LoadedApps {
    fn from(apps: Result<AppsSecond, Missing>) -> Self {
        match apps {
            Ok(apps) => Self::Second(apps),
            Err(missing) => Self::Missing(missing),
        }
    }
}

/// Decodes the minutes of `found`, oldest first, in at most `loaders_max` batches of
/// neighbouring minutes, each batch on a loader of its own, adds up their Apps over each stretch
/// and keeps the Apps but for the processes of the seconds `rows_kept` names. While the loaders
/// decode, this thread runs `beside`. Returns the batches in the order of `found`, and what
/// `beside` returned.
fn load_batches<T>(
    root: &Path,
    found: &[Found],
    rows_kept: RowsKept<'_>,
    loaders_max: usize,
    beside: impl FnOnce() -> T,
) -> (Vec<Batch<PartsTick>>, T) {
    let costs = vec![1; found.len()];
    thread::scope(|scope| {
        let mut loaders = Vec::with_capacity(loaders_max);
        for batch in load_batches_split_among(&costs, loaders_max) {
            let minutes = &found[batch];
            let loader = spawn_observed(scope, "flightdeck-loader", move || {
                load_batch(root, minutes, rows_kept)
            });
            loaders.push(loader);
        }
        let beside = beside();

        let mut batches = Vec::with_capacity(loaders.len());
        for loader in loaders {
            let batch = match loader {
                Ok(handle) => join_or_resume(handle),
                Err(error) => Batch {
                    seconds: Vec::new(),
                    left_out: Some(Failure::Loader(error.kind())),
                },
            };
            batches.push(batch);
        }
        (batches, beside)
    })
}

/// A thread `spawn_observed` started, which hands back its result and its last refused charge.
type Observed<'scope, T> = thread::ScopedJoinHandle<'scope, (T, RefusalCarried)>;

/// Runs `work` on a thread named `name` of `scope`, in the ingestion observation of this thread.
/// The thread hands back with its result the last charge a budget refused on it, which
/// `join_or_resume` takes as this thread's, since the thread works for this one.
fn spawn_observed<'scope, T: Send + 'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    name: &str,
    work: impl FnOnce() -> T + Send + 'scope,
) -> io::Result<Observed<'scope, T>> {
    let observation = persistence::work::ingestion::inherit_current();
    thread::Builder::new()
        .name(String::from(name))
        .spawn_scoped(scope, move || {
            let observation = observation.enter();
            let result = work();
            drop(observation);
            (result, persistence::resources::refusal_carried())
        })
}

/// What the thread of `handle` returned, or its panic, which goes on in this thread, with the
/// last charge a budget refused on it taken as this thread's.
fn join_or_resume<T>(handle: Observed<'_, T>) -> T {
    match handle.join() {
        Ok((result, refused)) => {
            persistence::resources::refusal_adopt(refused);
            result
        }
        Err(panic) => panic::resume_unwind(panic),
    }
}

/// Splits minutes that cost `costs` to decode, oldest first, into at most `loaders_max` batches
/// of neighbouring minutes, each closed once it reaches an even share of the cost, so no batch
/// costs a minute's cost or more past its share.
pub(super) fn load_batches_split_among(costs: &[usize], loaders_max: usize) -> Vec<Range<usize>> {
    assert!(loaders_max > 0);
    let share = costs.iter().sum::<usize>().div_ceil(loaders_max);
    let mut batches = Vec::with_capacity(loaders_max);
    let mut start = 0;
    let mut cost = 0;
    for (index, minute_cost) in costs.iter().enumerate() {
        cost += minute_cost;
        if cost >= share {
            batches.push(start..index + 1);
            start = index + 1;
            cost = 0;
        }
    }
    if start < costs.len() {
        batches.push(start..costs.len());
    }

    assert!(batches.len() <= loaders_max);
    batches
}

/// Decodes `minutes`, oldest first, with their Apps, which it adds up over each stretch, and
/// keeps the Apps but for the processes of the seconds `rows_kept` names.
fn load_batch(root: &Path, minutes: &[Found], rows_kept: RowsKept<'_>) -> Batch<PartsTick> {
    let mut batch = Batch {
        seconds: Vec::with_capacity(minutes.len() * TICKS_PER_MINUTE),
        left_out: None,
    };
    let mut machine = MachineMinute::default();
    let mut apps = AppMinute::default();
    let mut fold = Fold::new();
    for minute in minutes {
        let Ok(missing) = decode(root, &minute.marker, &mut machine, &mut apps) else {
            batch.left_out = Some(Failure::Refused);
            continue;
        };

        let decoded = Decoded {
            run: &minute.run,
            machine: &machine,
            apps: missing.map_or(Ok(&apps), Err),
        };
        load_minute(&decoded, rows_kept, &mut batch.seconds, &mut fold);
    }
    fold.finish(&mut batch.seconds);

    batch
}

/// What a loader adds up of the Apps of the minutes it decodes.
struct Fold {
    stretches: Folding,
    /// The Apps of the second being added up and those of the second added up before it, whose
    /// names it shares.
    current: AppsSecond,
    previous: AppsSecond,
    /// The seconds of the stretch it is adding up, where it added up any.
    part: Option<Part>,
}

/// The seconds of one stretch of one run that a loader adds up.
struct Part {
    /// Where the oldest of them stands among the batch's seconds.
    first_index: usize,
    /// The rankings of the oldest of them.
    rankings: Box<LoadedRanks>,
    run: RunIdentity,
}

impl Fold {
    fn new() -> Self {
        Self {
            stretches: Folding::new(),
            current: AppsSecond::with_room(),
            previous: AppsSecond::with_room(),
            part: None,
        }
    }

    /// Hands the stretch it is adding up to the oldest second of `seconds` it added up into it,
    /// where it added any.
    fn finish(&mut self, seconds: &mut [Loaded<PartsTick>]) {
        if let Some(folded) = self.stretches.finish() {
            self.hand_over(folded, seconds);
        }
    }

    /// Hands `folded`, the stretch it added up, to the oldest second of `seconds` it added up
    /// into it, which holds none of its Apps until then. A load that stops after that second
    /// leaves the store holding the Apps of every second of the stretch it added up.
    fn hand_over(&mut self, folded: AppsStretch, seconds: &mut [Loaded<PartsTick>]) {
        let Some(part) = self.part.take() else {
            unreachable!("a stretch adds up at least one second");
        };
        let apps = &mut seconds[part.first_index].apps;
        assert!(matches!(apps, LoadedApps::Missing(Missing::Unread)));

        *apps = LoadedApps::Folded(Folded {
            apps: folded,
            rankings: part.rankings,
        });
    }
}

/// What a loader decoded of one sealed minute of run `run`.
struct Decoded<'minute> {
    run: &'minute RunIdentity,
    machine: &'minute MachineMinute,
    /// The Apps the minute keeps, or why the loader holds none of them.
    apps: Result<&'minute AppMinute, Missing>,
}

/// Pushes the run, the place and the Apps of each tick of `minute` onto `seconds`, as `fold`
/// adds them up, with the Apps but for the processes of the ticks `rows_kept` names.
fn load_minute(
    minute: &Decoded<'_>,
    rows_kept: RowsKept<'_>,
    seconds: &mut Vec<Loaded<PartsTick>>,
    fold: &mut Fold,
) {
    let mut kept = KeptWalk::default();
    for reading in readings(minute.machine) {
        if let Some(mut second) = PartsTick::of(&reading) {
            let apps = load_minute_fold(minute, rows_kept, &mut second, &mut kept, fold, seconds);
            seconds.push(Loaded {
                run: *minute.run,
                second,
                apps,
            });
        }
    }
}

/// Adds the Apps `minute` keeps of `second` to the stretch `fold` adds up, where it keeps them,
/// and hands the stretch it added up before to the
/// oldest of `seconds` it added up into it, where `second` belongs to another stretch or run.
/// `kept` is where the walk through the minute's Apps stands. Keeps the second's Apps but for its
/// processes in `second`, where `rows_kept` names it. Returns what the loader holds of the second's
/// Apps at the second, which `fold` makes the stretch it hands over at the oldest second it adds
/// up.
fn load_minute_fold(
    minute: &Decoded<'_>,
    rows_kept: RowsKept<'_>,
    second: &mut PartsTick,
    kept: &mut KeptWalk,
    fold: &mut Fold,
    seconds: &mut [Loaded<PartsTick>],
) -> LoadedApps {
    let apps = match &minute.apps {
        Ok(apps) => apps,
        Err(missing) => return LoadedApps::Missing(missing.clone()),
    };
    let Some((sample, rows)) = kept.find(apps, second.publication) else {
        return LoadedApps::Missing(Missing::Refused(String::from(
            "the sealed minute keeps no sample of this second",
        )));
    };
    let kept = Kept {
        run: minute.run,
        sample,
        rows,
        minute: apps,
    };
    fold.current.keep(&kept, Some(&fold.previous));
    if let Some(missing) = &fold.current.missing {
        return LoadedApps::Missing(missing.clone());
    }
    second.rows = rows_kept.budget(second.wall_ns).map(|budget| {
        let mut rows = fold.current.rows_copy(budget);
        // The names go to the store with the rows, so the store's budget holds them, shared with
        // the second kept before where they are the same App's.
        let previous = seconds
            .last()
            .and_then(|loaded| loaded.second.rows.as_ref());
        rows.charge_names(previous, budget);
        rows
    });

    // A stretch the loader hands over holds one run's seconds, whose publications say how far
    // the store holds their Apps.
    if fold
        .part
        .as_ref()
        .is_some_and(|part| part.run != *minute.run)
    {
        fold.finish(seconds);
    }
    if let Some(folded) = fold
        .stretches
        .add(super::stretch_of_wall_ns(second.wall_ns), &fold.current)
    {
        fold.hand_over(folded, seconds);
    }
    mem::swap(&mut fold.current, &mut fold.previous);
    if fold.part.is_none() {
        fold.part = Some(Part {
            first_index: seconds.len(),
            rankings: Box::new(LoadedRanks::of(&fold.previous)),
            run: *minute.run,
        });
    }
    LoadedApps::Missing(Missing::Unread)
}

/// Where a walk through a minute's kept samples and App rows, in publication order, stands.
#[derive(Default)]
struct KeptWalk {
    sample_index: usize,
    row_index: usize,
}

impl KeptWalk {
    /// The sample `minute` keeps of the tick of publication `publication` and its App rows,
    /// where it keeps one. The walk takes publications in increasing order.
    fn find<'minute>(
        &mut self,
        minute: &'minute AppMinute,
        publication: u64,
    ) -> Option<(&'minute SampleRow, &'minute [AppRow])> {
        let samples = &minute.samples[self.sample_index..];
        self.sample_index += samples
            .iter()
            .take_while(|sample| sample.publication < publication)
            .count();
        let sample = minute.samples.get(self.sample_index)?;
        if sample.publication != publication {
            return None;
        }

        let rows = &minute.apps[self.row_index..];
        let start = self.row_index
            + rows
                .iter()
                .take_while(|row| row.publication < publication)
                .count();
        let count = minute.apps[start..]
            .iter()
            .take_while(|row| row.publication == publication)
            .count();
        self.row_index = start + count;
        Some((sample, &minute.apps[start..self.row_index]))
    }
}

/// Verifies the minute the marker at `marker` seals and decodes its machine readings into
/// `machine` and its Apps into `apps`. Returns why `apps` holds none of the minute's Apps, where
/// it holds none.
fn decode(
    root: &Path,
    marker: &Path,
    machine: &mut MachineMinute,
    apps: &mut AppMinute,
) -> Result<Option<Missing>, Refused> {
    let sealed = SealedMinute::open(root, marker)?;
    read_machine(&sealed, machine)?;

    apps.clear();
    let missing = match read_apps(&sealed, apps) {
        Ok(AppParts::Read) => None,
        Ok(AppParts::Missing | AppParts::Version(_)) => Some(Missing::Unread),
        Err(refused) => Some(Missing::Refused(decode_refusal(&refused))),
    };
    Ok(missing)
}

/// Why the store holds none of a sealed minute's Apps, where reading them was `refused`.
fn decode_refusal(refused: &Refused) -> String {
    match refused {
        Refused::Commitment(error) => format!("the sealed minute did not verify: {error}"),
        Refused::Decode(error) => format!("the sealed minute's Apps did not decode: {error}"),
        Refused::Input(error) => format!("the sealed minute's input was refused: {error:?}"),
    }
}

/// The catalog of the recording at `root`. A root no writer finished setting up is a recording not
/// there yet, as one with no identity is, however far its setup got.
pub(super) fn find_window_catalog(
    root: &Path,
    operation: &crate::cancellation::Operation,
) -> Result<Catalog, Failure> {
    let budget = Arc::new(persistence::resources::ByteBudget::new(CATALOG_BYTES_MAX));
    let opened = catalog_retry(operation, || {
        Catalog::open(root, &budget).map_err(persistence::Error::from)
    });
    opened.map_err(|error| match error {
        persistence::Error::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            Failure::Recording(io::ErrorKind::NotFound)
        }
        persistence::Error::Io(error) => Failure::Commits(error.kind()),
        _ => Failure::Commits(io::ErrorKind::InvalidData),
    })
}

/// Finds the sealed minutes of the loaded hour into `found`, newest first, as a load since `since`
/// finds them.
#[cfg(test)]
fn find(root: &Path, found: &mut Vec<Found>, since: Option<&super::Newest>) -> Result<(), Failure> {
    let operation = Arc::new(crate::cancellation::Cancellation::default())
        .operation(0)
        .unwrap();
    catalog::find(root, found, &LoadWindow::all(since), &operation).map(|_| ())
}

/// The index in `found`, newest first, of the newest minute the store holds whole, which seeds
/// the rates of the new minutes before it, where `found` holds one.
fn find_predecessor(found: &[Found], since: &super::Newest) -> Option<usize> {
    assert!(found.len() <= MINUTES_MAX);
    found.iter().position(|minute| {
        if minute.run != since.run {
            return false;
        }
        minute.publication_end.saturating_sub(1) <= since.publication
    })
}

/// The working memory of a load's catalog lookups, each of which reserves its cursor's.
const CATALOG_BYTES_MAX: usize = 1024 * 1024;
