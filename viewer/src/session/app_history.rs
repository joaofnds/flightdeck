use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[cfg(test)]
use crate::live_app_history::Target;

use super::{ContextRange, NS, OBSERVATIONS_MAX, Session, WINDOWS_MAX};
use crate::live_app_history::{Selection, TracePoint};
use crate::live_app_response::{KeyKind, Observation, Selected};
use crate::live_apps::{Frame, committed::Endpoint};
use collector::ring::{Identity, PROGRAM_PATH_BYTES_MAX, RunIdentity};
use persistence::retention::Retained;
use persistence::schema::{APP_PARTS, Table};
use persistence::{Error, Result};
use serde_json::Value;

mod attribution;
pub(crate) use attribution::AttributionReplay;
mod process_groups;
pub(crate) use process_groups::Replay as ProcessGroupsReplay;
mod resident;
mod sealed;
mod sealed_attribution;
pub(super) use sealed_attribution::KeptHeaders;
mod sealed_parts;
pub(crate) use sealed_parts::{KeptAttribution, KeptResident, PartsRead};
mod sealed_ranks;

pub(super) struct Cache {
    recording: [u64; 2],
    kind: KeyKind,
    key: Vec<u8>,
    executable: Option<Vec<u8>>,
    range: ContextRange,
    points: Vec<TracePoint>,
    pins: Vec<usize>,
}

#[derive(Default)]
struct Restore {
    readings: BTreeMap<Key, Reading>,
    sources: BTreeMap<(usize, Source), SourceQuery>,
    source_bytes: usize,
    plotted: usize,
}

impl Restore {
    /// Counts one more plotted observation, of which a history plots `OBSERVATIONS_MAX` at most.
    fn plot(&mut self) -> Result<()> {
        if self.plotted == OBSERVATIONS_MAX {
            return Err(Error::Bound("committed App history observations"));
        }

        self.plotted += 1;
        Ok(())
    }
}

struct Projection<'target> {
    target: &'target dyn Selection,
    points: &'target mut Vec<TracePoint>,
    previous: Option<Box<Frame>>,
    reading: Option<Reading>,
}

struct SourceQuery {
    sql: String,
    files: Vec<SourceFile>,
}

struct SourceFile {
    kind: SourceFileKind,
    alias: String,
}

#[derive(Clone, PartialEq)]
pub(crate) enum SourceFileKind {
    Parquet(PathBuf, persistence::engine::FileCRC),
    EventParts(persistence::engine::EventSourcePin),
}

impl SourceQuery {
    fn refresh(&self, session: &Session, window: usize) -> Result<()> {
        assert!(self.files.len() <= 2);
        for file in &self.files {
            if !file.kind.matches_query(session, window, &file.alias)? {
                return Err(Error::Bound("changed committed App history source"));
            }
        }

        Ok(())
    }

    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.sql.capacity()
            + self.files.capacity() * size_of::<SourceFile>()
            + self
                .files
                .iter()
                .map(|file| file.alias.capacity() + file.kind.bytes())
                .sum::<usize>()
    }
}

impl SourceFileKind {
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Parquet(path, _) => path.capacity(),
            // The shared pin keeps its own charge in the Session event ledger.
            Self::EventParts(_) => 0,
        }
    }

    fn matches(&self, session: &Session, window: usize, expected_alias: &str) -> Result<bool> {
        if let Self::EventParts(expected) = self {
            // Materialized facts outlive a Session and its ledger-specific SQL aliases.
            // Their immutable source pin still has to match every committed file.
            let _observation = session.source_scope(window, Some("events"));
            return expected.validate();
        }
        self.matches_query(session, window, expected_alias)
    }

    fn matches_query(
        &self,
        session: &Session,
        window: usize,
        expected_alias: &str,
    ) -> Result<bool> {
        let table = match self {
            Self::Parquet(path, _) => path.file_stem().and_then(|name| name.to_str()),
            Self::EventParts(_) => Some("events"),
        };
        let _observation = session.source_scope(window, table);
        let alias = match self {
            Self::Parquet(path, crc) => session.connection.parquet_source(path, *crc)?,
            Self::EventParts(expected) => {
                if !expected.validate()? {
                    return Ok(false);
                }
                let (alias, current) = session.connection.event_source_pinned(
                    &session.root,
                    &session.windows[window],
                    &session.event_query_budget,
                )?;
                if current != *expected {
                    return Ok(false);
                }
                alias
            }
        };
        Ok(alias == expected_alias)
    }
}

/// The tick rows of each sealed window the App histories read. A sealed window's rows never
/// change and each second's history reads the same windows again, so the Session keeps them.
pub(super) struct Ticks {
    windows: BTreeMap<usize, Vec<Reading>>,
}

impl Ticks {
    pub(super) fn new() -> Self {
        Self {
            windows: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    recording: [u64; 2],
    boot: [u64; 2],
    run: [u64; 2],
    publication: u64,
}

#[derive(Clone, Copy)]
struct Reading {
    window: usize,
    observation: Observation,
    refused: u32,
    gone: u32,
    events_first: u64,
    events_end: u64,
    plotted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    Ticks,
    Apps,
}

const TICKS_PER_WINDOW_MAX: usize = crate::live_apps::committed::ENDPOINTS_MAX;
const READINGS_MAX: usize = OBSERVATIONS_MAX * 2;
const SOURCES_MAX: usize = READINGS_MAX * 2;
const SOURCE_BYTES_MAX: usize = 16 * 1024 * 1024;
const TICKS_WINDOWS_MAX: usize = 64;
const CACHE_BYTES_MAX: usize = size_of::<Cache>()
    + 2 * PROGRAM_PATH_BYTES_MAX
    + OBSERVATIONS_MAX * size_of::<TracePoint>()
    + READINGS_MAX * size_of::<usize>();

const _: () = {
    assert!(CACHE_BYTES_MAX < 2 * 1024 * 1024);
    assert!(2 * CACHE_BYTES_MAX < 4 * 1024 * 1024);
    assert!(READINGS_MAX <= WINDOWS_MAX);
    assert!(TICKS_PER_WINDOW_MAX <= OBSERVATIONS_MAX);
    assert!(TICKS_WINDOWS_MAX * TICKS_PER_WINDOW_MAX * size_of::<Reading>() < 1024 * 1024);
};

impl Session {
    fn app_history_target_cache(
        &self,
        target: &dyn Selection,
    ) -> &std::cell::RefCell<Option<Cache>> {
        if target.executable().is_some() {
            &self.app_process_history_cache
        } else {
            &self.app_history_cache
        }
    }

    pub(crate) fn with_app_history(
        &self,
        selected: &Selected,
        target: &dyn Selection,
        consume: impl FnOnce(&[TracePoint]) -> Result<Value>,
    ) -> Result<Value> {
        let result = self.operation.attach(&self.connection).and_then(|()| {
            self.operation.run(|| {
                let range = self.app_history_range(selected)?;
                if target.app().bytes.len() > PROGRAM_PATH_BYTES_MAX {
                    return Err(Error::Bound("committed App history key"));
                }

                if collector::recording::read_identity(&self.root)?.0
                    != selected.observation().recording
                {
                    return Err(Error::Bound("committed App history recording"));
                }

                let mut cache = self.app_history_target_cache(target).borrow_mut();
                let hit = cache
                    .as_ref()
                    .is_some_and(|cache| cache.covers(&range, selected.observation(), target));
                if !hit {
                    *cache = None;
                    let restored =
                        self.app_history_restore(&range, selected.observation(), target)?;
                    #[cfg(test)]
                    if let Some(checkpoint) = self.before_app_history_install.borrow_mut().take() {
                        checkpoint();
                    }
                    self.app_history_validate(&restored, selected.observation())?;
                    self.operation.check()?;
                    *cache = Some(restored);
                }

                let cache = cache
                    .as_ref()
                    .ok_or(Error::Bound("committed App history cache"))?;
                self.app_history_validate(cache, selected.observation())?;
                let first = cache.points.partition_point(|point| {
                    point
                        .observation
                        .wall_ns
                        .is_some_and(|wall| wall < range.first_ns)
                });
                let end = cache.points.partition_point(|point| {
                    point
                        .observation
                        .wall_ns
                        .is_some_and(|wall| wall < range.end_ns)
                });
                consume(&cache.points[first..end])
            })
        });
        if result.is_err() {
            *self.app_history_target_cache(target).borrow_mut() = None;
        }

        result
    }

    fn app_history_range(&self, selected: &Selected) -> Result<ContextRange> {
        let first_ns = selected.first_second() * NS;
        let end_ns = selected
            .context_last_second()
            .checked_add(1)
            .and_then(|value| value.checked_mul(NS))
            .ok_or(Error::Bound("committed App history end"))?;
        let end_known = self
            .last
            .map(|second| {
                second
                    .checked_add(1)
                    .and_then(|value| value.checked_mul(NS))
                    .ok_or(Error::Bound("committed App history extent"))
            })
            .transpose()?;

        Ok(ContextRange {
            first_ns,
            end_ns: end_known
                .map_or(end_ns, |known| known.min(end_ns))
                .max(first_ns),
        })
    }

    fn app_history_restore(
        &self,
        range: &ContextRange,
        selected: &Observation,
        target: &dyn Selection,
    ) -> Result<Cache> {
        let mut restore = Restore::default();
        let mut points = Vec::new();
        let kept = self.app_history_kept(range, target, &mut restore, &mut points)?;
        self.app_history_gather(range, &kept, &mut restore)?;
        self.app_history_predecessors(&mut restore)?;
        points.reserve_exact(restore.plotted - points.len());
        self.app_history_points(&mut restore, target, &mut points)?;
        points.sort_by_key(|point| (point.observation.wall_ns, Key::new(&point.observation)));
        let pins: BTreeSet<_> = restore
            .sources
            .keys()
            .map(|(window, _source)| *window)
            .chain(kept)
            .collect();
        if pins.len() > READINGS_MAX {
            return Err(Error::Bound("committed App history pins"));
        }

        let cache = Cache {
            recording: selected.recording,
            kind: target.app().kind,
            key: target.app().bytes.to_vec(),
            executable: target.executable().map(<[u8]>::to_vec),
            range: *range,
            points,
            pins: pins.into_iter().collect(),
        };
        if cache.bytes() > CACHE_BYTES_MAX {
            return Err(Error::Bound("committed App history cache bytes"));
        }

        assert!(cache.points.len() <= OBSERVATIONS_MAX);
        assert!(cache.pins.len() <= READINGS_MAX);

        Ok(cache)
    }

    /// Gives `output` the points of `target` that the windows of `range` keep in their Apps'
    /// parts, each counted as plotted, and returns the windows that keep them, which need no
    /// replay.
    fn app_history_kept(
        &self,
        range: &ContextRange,
        target: &dyn Selection,
        restore: &mut Restore,
        output: &mut Vec<TracePoint>,
    ) -> Result<BTreeSet<usize>> {
        let mut windows = BTreeSet::new();
        self.visit_sealed_parts_by_window(
            *range,
            target.app().kind,
            target.app().bytes,
            |window, part| {
                restore.plot()?;
                output.push(TracePoint::from_part(part, target));
                windows.insert(window);
                Ok(())
            },
        )?;

        assert_eq!(output.len(), restore.plotted);
        Ok(windows)
    }

    /// Whether the App histories that read the parts sealed minutes keep, the Overview's and
    /// the resident history, read every reading of the range of `selected` from those parts, so
    /// reading them replays no minute. A window sealed without parts answers before any parts
    /// are read, since this check runs before the first readings show.
    pub(crate) fn app_histories_replay_nothing(&self, selected: &Selected) -> Result<bool> {
        self.operation.attach(&self.connection)?;
        self.operation.check()?;
        let range = self.app_history_range(selected)?;
        let mut restore = Restore::default();
        let listed: BTreeSet<usize> = self
            .windows
            .iter()
            .enumerate()
            .filter(|(_, manifest)| manifest.tables.iter().any(|table| table.name == APP_PARTS))
            .map(|(window, _)| window)
            .collect();
        if self.app_history_replays_any(&range, &listed, &mut restore)? {
            return Ok(false);
        }

        let mut kept_windows = Vec::new();
        let kept = self.every_app_kept(&range, &mut restore, &mut kept_windows)?;
        Ok(!self.app_history_replays_any(&range, &kept, &mut restore)?)
    }

    /// Whether the replay of the App histories of `range` plots a reading of any window, where
    /// it reads the parts of the windows `kept` instead. A window whose wall clock bounds are
    /// unknown overlaps every range, so its readings answer for it, as they do in the replay.
    fn app_history_replays_any(
        &self,
        range: &ContextRange,
        kept: &BTreeSet<usize>,
        restore: &mut Restore,
    ) -> Result<bool> {
        assert!(self.windows.len() <= WINDOWS_MAX);
        let retained = self.reader().retained();
        for (window, manifest) in self.windows.iter().enumerate() {
            self.operation.check()?;
            if app_history_replays(window, manifest, range, kept, &retained) {
                let mut readings = Vec::with_capacity(TICKS_PER_WINDOW_MAX);
                self.app_history_ticks(
                    restore,
                    window,
                    TICKS_PER_WINDOW_MAX,
                    &mut readings,
                    |reading| app_history_shows(*range, &retained, &reading.observation),
                )?;
                if !readings.is_empty() {
                    return Ok(true);
                }
            }
        }

        Ok(false)
    }

    fn app_history_gather(
        &self,
        range: &ContextRange,
        kept: &BTreeSet<usize>,
        restore: &mut Restore,
    ) -> Result<()> {
        self.saved_history_context_preparations.set(
            self.saved_history_context_preparations
                .get()
                .saturating_add(1),
        );
        assert!(self.windows.len() <= WINDOWS_MAX);
        let retained = self.reader().retained();
        for (window, manifest) in self.windows.iter().enumerate() {
            self.operation.check()?;
            if !app_history_replays(window, manifest, range, kept, &retained) {
                continue;
            }
            let mut readings = Vec::with_capacity(TICKS_PER_WINDOW_MAX);
            self.app_history_ticks(
                restore,
                window,
                TICKS_PER_WINDOW_MAX,
                &mut readings,
                |reading| app_history_shows(*range, &retained, &reading.observation),
            )?;
            for mut reading in readings {
                if self.app_history_window(&reading.observation)? != Some(window) {
                    return Err(Error::Bound("committed App history window association"));
                }

                restore.plot()?;
                reading.plotted = true;
                app_history_insert(restore, &reading)?;
            }
        }

        Ok(())
    }

    fn app_history_predecessors(&self, restore: &mut Restore) -> Result<()> {
        let selected: Vec<_> = restore.readings.values().copied().collect();
        assert!(selected.len() <= OBSERVATIONS_MAX);
        for reading in &selected {
            self.operation.check()?;
            let Some(publication) = reading.observation.stamp.publication.checked_sub(1) else {
                continue;
            };
            let mut previous = reading.observation;
            previous.stamp.publication = publication;
            if restore.readings.contains_key(&Key::new(&previous)) {
                continue;
            }
            let Some(window) = self.app_history_window(&previous)? else {
                continue;
            };
            let mut readings = Vec::with_capacity(1);
            self.app_history_ticks(restore, window, 1, &mut readings, |reading| {
                reading.observation.stamp.publication == publication
            })?;
            if let Some(reading) = readings.first() {
                app_history_insert(restore, reading)?;
            }
        }

        Ok(())
    }

    fn app_history_window(&self, observation: &Observation) -> Result<Option<usize>> {
        let mut found = None;
        for (window, manifest) in self.windows.iter().enumerate() {
            self.operation.check()?;
            if manifest.identity.run.recording.0 != observation.recording {
                continue;
            }
            if manifest.identity.run.boot.0 != observation.stamp.boot {
                continue;
            }
            if manifest.identity.run.run.0 != observation.stamp.run {
                continue;
            }
            if (manifest.publication_first..manifest.publication_end)
                .contains(&observation.stamp.publication)
            {
                if found.replace(window).is_some() {
                    return Err(Error::Bound("duplicate committed App history commitment"));
                }
            }
        }

        Ok(found)
    }

    fn app_history_ticks(
        &self,
        restore: &mut Restore,
        window: usize,
        maximum: usize,
        output: &mut Vec<Reading>,
        keep: impl Fn(&Reading) -> bool,
    ) -> Result<()> {
        assert!(maximum <= TICKS_PER_WINDOW_MAX);
        assert!(output.is_empty());
        self.app_history_ticks_cache(restore, window)?;
        let ticks = self.app_history_ticks.borrow();
        let readings = ticks
            .windows
            .get(&window)
            .ok_or(Error::Bound("committed App history ticks"))?;
        for reading in readings {
            self.operation.check()?;
            if keep(reading) {
                if output.len() == maximum {
                    return Err(Error::Bound("committed App history tick rows"));
                }
                output.push(*reading);
            }
        }

        Ok(())
    }

    fn app_history_ticks_cache(&self, restore: &mut Restore, window: usize) -> Result<()> {
        let _observation = self.source_scope(window, Some("ticks"));
        // Registering the source pins its file and checks the window is still committed.
        let source = self.app_history_source(restore, window, Source::Ticks)?;
        if self
            .app_history_ticks
            .borrow()
            .windows
            .contains_key(&window)
        {
            return Ok(());
        }

        #[cfg(test)]
        self.tick_queries.set(self.tick_queries.get() + 1);
        let readings = app_history_readings(
            &self.connection,
            &self.operation,
            source,
            window,
            &self.windows[window].identity.run,
        )?;

        let mut ticks = self.app_history_ticks.borrow_mut();
        if ticks.windows.len() == TICKS_WINDOWS_MAX {
            ticks.windows.clear();
        }
        ticks.windows.insert(window, readings);
        Ok(())
    }

    fn app_history_source<'restore>(
        &self,
        restore: &'restore mut Restore,
        window: usize,
        kind: Source,
    ) -> Result<&'restore str> {
        let _observation = self.source_scope(window, None);
        let key = (window, kind);
        if !restore.sources.contains_key(&key) {
            if restore.sources.len() == SOURCES_MAX {
                return Err(Error::Bound("committed App history sources"));
            }

            let source = self.app_history_source_capture(window, kind)?;

            restore.source_bytes = restore
                .source_bytes
                .checked_add(source.bytes())
                .ok_or(Error::Bound("committed App history source bytes"))?;
            if restore.source_bytes > SOURCE_BYTES_MAX {
                return Err(Error::Bound("committed App history source bytes"));
            }

            restore.sources.insert(key, source);
        }

        let source = restore
            .sources
            .get(&key)
            .ok_or(Error::Bound("committed App history source output"))?;

        // A long history can retain SQL after the engine's bounded scan cache evicts its aliases.
        source.refresh(self, window)?;

        Ok(&source.sql)
    }

    fn app_history_source_capture(&self, window: usize, kind: Source) -> Result<SourceQuery> {
        let sql = match kind {
            Source::Ticks => self.source(window, "ticks")?,
            Source::Apps => {
                let processes = self.source(window, "processes")?;
                let events = self.source(window, "events")?;

                crate::live_apps::committed::Sources {
                    processes: &processes,
                    events: &events,
                }
                .query()
            }
        };

        let tables: &[Table] = match kind {
            Source::Ticks => &[Table::Ticks],
            Source::Apps => &[Table::Processes, Table::Events],
        };

        let mut files = Vec::with_capacity(tables.len());
        for table in tables {
            let name = table.name();
            let _observation = self.source_scope(window, Some(name));
            if matches!(table, Table::Events) {
                let (alias, pin) = self.connection.event_source_pinned(
                    &self.root,
                    &self.windows[window],
                    &self.event_query_budget,
                )?;
                files.push(SourceFile {
                    kind: SourceFileKind::EventParts(pin),
                    alias,
                });
                continue;
            }
            let path = self
                .root
                .join(&self.windows[window].data_directory)
                .join(format!("{name}.parquet"));
            let crc = self.windows[window].table_crc(*table);
            let alias = self.connection.parquet_source(&path, crc)?;

            files.push(SourceFile {
                kind: SourceFileKind::Parquet(path, crc),
                alias,
            });
        }

        Ok(SourceQuery { sql, files })
    }

    fn app_history_points(
        &self,
        restore: &mut Restore,
        target: &dyn Selection,
        output: &mut Vec<TracePoint>,
    ) -> Result<()> {
        let readings: Vec<_> = restore.readings.values().copied().collect();
        assert!(readings.len() <= READINGS_MAX);
        let mut projection = Projection {
            target,
            points: output,
            previous: None,
            reading: None,
        };
        let mut index = 0;
        for _batch in 0..READINGS_MAX {
            self.operation.check()?;
            if index == readings.len() {
                return Ok(());
            }

            let count = readings[index..]
                .iter()
                .take_while(|reading| reading.window == readings[index].window)
                .count();
            let end = index + count;
            assert!(index < end);
            self.app_history_batch(restore, &readings[index..end], &mut projection)?;
            index = end;
        }
        assert_eq!(index, readings.len());

        Ok(())
    }

    fn app_history_batch(
        &self,
        restore: &mut Restore,
        readings: &[Reading],
        projection: &mut Projection<'_>,
    ) -> Result<()> {
        if readings.len() > TICKS_PER_WINDOW_MAX {
            return Err(Error::Bound("committed App history window endpoints"));
        }

        let first = readings
            .first()
            .ok_or(Error::Bound("committed App history empty batch"))?;
        let _observation = self.source_scope(first.window, None);
        let endpoints: Vec<_> = readings.iter().map(Reading::endpoint).collect();
        let source = self.app_history_source(restore, first.window, Source::Apps)?;
        let mut index = 0;
        Frame::committed_many(
            &endpoints,
            &self.connection,
            source,
            &self.operation,
            |frame| {
                let reading = readings
                    .get(index)
                    .ok_or(Error::Bound("committed App history batch association"))?;
                app_history_capture(projection, reading, frame)?;
                index += 1;
                Ok(())
            },
        )?;
        assert_eq!(index, readings.len());

        Ok(())
    }

    fn app_history_validate(&self, cache: &Cache, selected: &Observation) -> Result<()> {
        self.operation.check()?;
        for window in &cache.pins {
            self.validate_commitment(*window)?;
        }
        if self.app_history_window(selected)?.is_some() {
            let point = cache
                .points
                .iter()
                .find(|point| Key::new(&point.observation) == Key::new(selected))
                .ok_or(Error::Bound(
                    "committed App history selected point unavailable",
                ))?;
            if point.observation != *selected {
                return Err(Error::Bound("committed App history selected identity"));
            }
        }

        self.operation.check()
    }
}

impl Cache {
    fn covers(&self, range: &ContextRange, selected: &Observation, target: &dyn Selection) -> bool {
        if self.recording != selected.recording {
            return false;
        }

        if self.kind != target.app().kind {
            return false;
        }

        if self.key != target.app().bytes {
            return false;
        }

        if self.executable.as_deref() != target.executable() {
            return false;
        }

        if self.range.first_ns > range.first_ns {
            return false;
        }

        self.range.end_ns >= range.end_ns
    }

    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.key.capacity()
            + self.executable.as_ref().map_or(0, Vec::capacity)
            + self.points.capacity() * size_of::<TracePoint>()
            + self.pins.capacity() * size_of::<usize>()
    }
}

impl Key {
    fn new(observation: &Observation) -> Self {
        Self {
            recording: observation.recording,
            boot: observation.stamp.boot,
            run: observation.stamp.run,
            publication: observation.stamp.publication,
        }
    }
}

impl Reading {
    fn endpoint(&self) -> Endpoint {
        Endpoint {
            identity: RunIdentity {
                recording: Identity(self.observation.recording),
                boot: Identity(self.observation.stamp.boot),
                run: Identity(self.observation.stamp.run),
            },
            stamp: self.observation.stamp,
            run_tick: self.observation.run_tick,
            wall_ns: self.observation.wall_ns,
            usage_refused: self.refused,
            usage_gone: self.gone,
            events_first: self.events_first,
            events_end: self.events_end,
        }
    }
}

/// Whether the replay of the App histories of `range` reads `window`, the window of
/// `manifest`, where it reads the parts of the windows `kept` instead.
fn app_history_replays(
    window: usize,
    manifest: &persistence::Manifest,
    range: &ContextRange,
    kept: &BTreeSet<usize>,
    retained: &Retained,
) -> bool {
    if kept.contains(&window) {
        return false;
    }
    if !super::window_may_hold_retained(manifest, retained) {
        return false;
    }

    window_overlaps(manifest, range)
}

/// Whether a replay of `range` plots `observation`. A reading before it that this leaves out
/// still comes in as a predecessor, for its rates, and is never plotted.
fn app_history_shows(range: ContextRange, retained: &Retained, observation: &Observation) -> bool {
    let boot = Identity(observation.stamp.boot);

    sealed::observed_in(range, observation) && retained.holds(boot, observation.stamp.continuous_ns)
}

/// Whether the window of `manifest` may hold a second of `range`, as one whose wall clock
/// bounds are unknown may.
fn window_overlaps(manifest: &persistence::Manifest, range: &ContextRange) -> bool {
    if let Some(bounds) = manifest.wall_ns {
        if bounds.max < range.first_ns {
            return false;
        }
        if bounds.min >= range.end_ns {
            return false;
        }
    }

    true
}

fn app_history_insert(restore: &mut Restore, reading: &Reading) -> Result<()> {
    if restore.readings.len() == READINGS_MAX {
        return Err(Error::Bound("committed App history readings"));
    }

    if restore
        .readings
        .insert(Key::new(&reading.observation), *reading)
        .is_some()
    {
        return Err(Error::Bound("duplicate committed App history tick"));
    }

    Ok(())
}

fn app_history_capture(
    projection: &mut Projection<'_>,
    reading: &Reading,
    current: Box<Frame>,
) -> Result<()> {
    assert_eq!(
        current.stamp().publication,
        reading.observation.stamp.publication
    );
    if reading.plotted {
        let previous = sample_predecessor(
            projection.reading.as_ref(),
            projection.previous.as_deref(),
            &current,
        );
        projection
            .points
            .push(TracePoint::capture(&current, previous, projection.target)?);
    }
    projection.previous = Some(current);
    projection.reading = Some(*reading);

    Ok(())
}

/// The frame the sample of `current` takes its rates from: the frame of the reading just before
/// it, where the App rule takes them from that reading.
fn sample_predecessor<'frame>(
    previous: Option<&Reading>,
    previous_frame: Option<&'frame Frame>,
    current: &Frame,
) -> Option<&'frame Frame> {
    let previous = previous?;
    if current
        .observation()
        .can_use_predecessor(&previous.observation)
    {
        return previous_frame;
    }

    None
}

/// The readings of a sealed window's ticks, which the relation `source` holds, in publication
/// order.
fn app_history_readings(
    connection: &persistence::engine::Engine,
    operation: &crate::cancellation::Operation,
    source: &str,
    window: usize,
    run: &RunIdentity,
) -> Result<Vec<Reading>> {
    let limit = TICKS_PER_WINDOW_MAX + 1;
    let frame = connection.query(&format!(
        "SELECT publication, run_tick, wall_ns, continuous_ns, awake_ns, processes_refused, \
        processes_gone, events_first, events_end FROM {source} \
        ORDER BY publication LIMIT {limit}"
    ))?;
    if frame.height() > TICKS_PER_WINDOW_MAX {
        return Err(Error::Bound("committed App history tick rows"));
    }

    let mut readings = Vec::with_capacity(frame.height());
    for index in 0..frame.height() {
        operation.check()?;
        let row = persistence::engine::Row::new(&frame, index)?;
        readings.push(app_history_reading(&row, window, run)?);
    }

    Ok(readings)
}

fn app_history_reading(
    row: &persistence::engine::Row<'_>,
    window: usize,
    run: &RunIdentity,
) -> Result<Reading> {
    Ok(Reading {
        window,
        observation: Observation {
            recording: run.recording.0,
            stamp: crate::apps::Stamp {
                boot: run.boot.0,
                run: run.run.0,
                publication: row
                    .get::<Option<u64>>(0)?
                    .ok_or(Error::Bound("committed App history publication"))?,
                continuous_ns: row.get(3)?,
                awake_ns: row.get(4)?,
            },
            run_tick: row
                .get::<Option<u64>>(1)?
                .ok_or(Error::Bound("committed App history run tick"))?,
            wall_ns: row.get(2)?,
        },
        refused: row
            .get::<Option<u32>>(5)?
            .ok_or(Error::Bound("committed App history refused count"))?,
        gone: row
            .get::<Option<u32>>(6)?
            .ok_or(Error::Bound("committed App history gone count"))?,
        events_first: row
            .get::<Option<u64>>(7)?
            .ok_or(Error::Bound("committed App history event range"))?,
        events_end: row
            .get::<Option<u64>>(8)?
            .ok_or(Error::Bound("committed App history event range"))?,
        plotted: false,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sealed_history_tests;

#[cfg(test)]
mod source_cache_tests {
    use super::*;
    use crate::live::identity_fixture::Fixture;

    #[test]
    fn rebinds_retained_app_sql_after_unrelated_sources_evict_its_native_relations() {
        // Goal: a long history can reuse normalized SQL after the bounded engine cache turns.
        // Method: evict a real App source pair, then reuse its Restore entry without normalizing.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(1001);
        fixture.publish_with_system_rows(1002);
        fixture.seal();
        let session = Session::open(&fixture.root).unwrap();
        let mut restore = Restore::default();
        let original = session
            .app_history_source(&mut restore, 0, Source::Apps)
            .unwrap()
            .to_owned();
        let sql = format!("SELECT * FROM {original} ORDER BY publication,pid");
        let expected = session.connection.query(&sql).unwrap();
        let reads = session.source_reads.get();
        let path = fixture
            .root
            .join(&session.windows[0].data_directory)
            .join("processes.parquet");
        for index in 0..persistence::engine::PARQUET_SOURCES_MAX {
            let copied = fixture.root.join(format!("query-source-{index}.parquet"));
            std::fs::copy(&path, &copied).unwrap();
            session
                .connection
                .parquet_source(&copied, persistence::engine::FileCRC::unsealed())
                .unwrap();
        }
        assert!(session.connection.query(&sql).is_err());

        let rebound = session
            .app_history_source(&mut restore, 0, Source::Apps)
            .unwrap();
        let restored = session
            .connection
            .query(&format!("SELECT * FROM {rebound} ORDER BY publication,pid"))
            .unwrap();

        assert_eq!(rebound, original);
        assert_eq!(session.source_reads.get(), reads);
        assert_eq!(restored, expected);
    }
}
