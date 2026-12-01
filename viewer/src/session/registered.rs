//! A registered recording's windows, found through its catalog. A session lists the windows of one
//! span of the clock and loads another when a read reaches past it, so what it holds and what it
//! reads to open follow that span and never how much the recording has saved.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use persistence::canonical::ReadWork;
use persistence::canonical::catalog::{Catalog, KnownReading};
use persistence::resources::ByteBudget;
use persistence::retention::Retained;
use persistence::{Error, Manifest, Result};

use super::earlier::{LEAD_IN_SECONDS, LOADED_SECONDS};
use super::{ContextRange, NS, Reader, Session, TimeBounds};
use crate::cancellation::Operation;

/// The seconds a span holds either side of what a read needs, so a walk along the clock loads a
/// span once in this many seconds and not at every step.
pub(crate) const SPAN_MARGIN_SECONDS: u64 = 900;
/// The passes a read waits through for a publication to finish, each `RETRY_WAIT` apart. A
/// publication's links take a few writes, and one still going after this is reported.
const RETRY_PASSES_MAX: u32 = 2000;
const RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(5);

const _: () = assert!(SPAN_MARGIN_SECONDS + LOADED_SECONDS + LEAD_IN_SECONDS <= 65_535);

/// The oldest wall clock the retention period still covers, of a recording whose oldest listed
/// reading is `oldest` and whose newest lies at `newest_ns`. An expired reading stays listed until
/// physical removal reaches it, so this lies past `oldest` by how far that reading has expired. A
/// wall clock stepped since then moves this and no reading, since each reading answers for itself
/// when a read asks for it.
pub(crate) fn first_retained_ns(
    root: &Path,
    catalog: &Catalog,
    oldest: &KnownReading,
    newest_ns: u64,
) -> io::Result<u64> {
    let window = match catalog.window_at_or_before(
        &oldest.run,
        oldest.publication,
        &mut ReadWork::default(),
    ) {
        Ok(window) => window,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Err(error),
        // Damage in the oldest window stops no reader of a newer one, and a read of it says so.
        Err(_) => None,
    };
    let expired_by_ns = window
        .and_then(|manifest| manifest.continuous_ns)
        .map_or(0, |bounds| {
            Retained::read(root, [oldest.run.boot]).expired_by_ns(oldest.run.boot, bounds.min)
        });

    Ok(oldest.wall_ns.saturating_add(expired_by_ns).min(newest_ns))
}

/// How a session of a registered recording reaches its windows.
pub(super) struct Registered {
    catalog: Catalog,
    /// The clock range whose windows the session lists, none until a recording has a reading.
    span: Option<Span>,
}

#[derive(Clone, Copy)]
struct Span {
    /// What the read that loaded it asked for.
    needed: ContextRange,
    /// That and a margin either side.
    loaded: ContextRange,
}

/// The recording's oldest and newest seconds with a known clock.
#[derive(Clone, Copy)]
pub(super) struct Ends {
    pub(super) first: u64,
    pub(super) last: u64,
}

impl Registered {
    /// The catalog of `root`.
    pub(super) fn open(
        root: &Path,
        budget: &Arc<ByteBudget>,
        operation: &Operation,
    ) -> Result<Self> {
        let catalog = catalog_retry(operation, || {
            Catalog::open(root, budget).map_err(Error::from)
        })?;

        Ok(Self {
            catalog,
            span: None,
        })
    }

    /// The oldest second the retention period still covers and the newest second the recording
    /// holds.
    pub(super) fn ends(&self, root: &Path, operation: &Operation) -> Result<Option<Ends>> {
        let mut work = ReadWork::default();
        let oldest = catalog_retry(operation, || {
            self.catalog.oldest_known(&mut work).map_err(Error::from)
        })?;
        let newest = catalog_retry(operation, || {
            self.catalog.newest_known(&mut work).map_err(Error::from)
        })?;
        let (Some(oldest), Some(newest)) = (oldest, newest) else {
            return Ok(None);
        };

        let first_ns = catalog_retry(operation, || {
            first_retained_ns(root, &self.catalog, &oldest, newest.wall_ns).map_err(Error::from)
        })?;

        Ok(Some(Ends {
            first: first_ns / NS,
            last: newest.wall_ns / NS,
        }))
    }

    /// How many readings have no known clock, none where more of them lie past one page, so a
    /// partial count is never taken for the whole.
    pub(super) fn unknown_clock_ticks(&self, operation: &Operation) -> Result<Option<u64>> {
        let mut work = ReadWork::default();
        catalog_retry(operation, || {
            self.catalog
                .unknown_count_within_page(&mut work)
                .map_err(Error::from)
        })
    }

    /// Lists the windows of the readings `span` holds: those of `needed`, and those of the margin
    /// either side of it. A reading takes its rates only from one a second before it, so the
    /// margin around what a read needs holds every window those rates come from. Only the windows
    /// of `needed` are what a read asks for, so a margin whose lookup does not read is reported and
    /// left out rather than failing the read. A read that goes on to reach that margin lists it
    /// again and finds out then, but a rate looks up no window: the first needed reading whose
    /// reading before it lies in the left-out margin has no rate, as after a missed tick.
    fn windows(
        &self,
        needed: ContextRange,
        span: ContextRange,
        operation: &Operation,
    ) -> Result<SpanWindows> {
        let mut work = ReadWork::default();
        let windows = catalog_retry(operation, || {
            self.catalog
                .windows_in(needed.first_ns, needed.end_ns, &mut work)
        })?;
        let older = catalog_retry(operation, || {
            self.catalog
                .windows_in(span.first_ns, needed.first_ns, &mut work)
        });
        let older = windows_beside(older, operation)?;
        let newer = catalog_retry(operation, || {
            self.catalog
                .windows_in(needed.end_ns, span.end_ns, &mut work)
        });
        let newer = windows_beside(newer, operation)?;

        Ok(SpanWindows {
            older: older.map(|beside| windows_margin(&windows, beside)),
            newer: newer.map(|beside| windows_margin(&windows, beside)),
            needed: windows,
        })
    }
}

/// The windows of a span, those a read needs apart from those of each margin beside them, which
/// is none where it was left out.
struct SpanWindows {
    needed: Vec<Manifest>,
    older: Option<Vec<Manifest>>,
    newer: Option<Vec<Manifest>>,
}

/// One window of a span about to be installed, with what the session knows of it.
struct SpanWindow {
    manifest: Manifest,
    verified: AtomicBool,
    wall: Option<TimeBounds>,
}

/// What a lookup or a read beside a read's own found, or none where what it reached does not
/// read. A canceled read and a machine that refuses the work say nothing about what is saved, so
/// they stay errors.
fn windows_beside<T>(found: Result<T>, operation: &Operation) -> Result<Option<T>> {
    operation.check()?;
    match found {
        Err(Error::Io(error))
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::NotFound
            ) =>
        {
            collector::diagnostics::error(format_args!(
                "saved window beside the read span left out: {error}"
            ));
            Ok(None)
        }
        result => result.map(Some),
    }
}

/// The windows of `beside` that `needed` does not hold.
fn windows_margin(needed: &[Manifest], beside: Vec<Manifest>) -> Vec<Manifest> {
    beside
        .into_iter()
        .filter(|manifest| !needed.contains(manifest))
        .collect()
}

/// Orders `windows` by run and then publication, each window once, since one window can hold
/// readings either side of what a read needs.
fn windows_sorted<T>(windows: &mut Vec<T>, manifest: impl Fn(&T) -> &Manifest) {
    windows.sort_by_key(|window| {
        let manifest = manifest(window);
        (manifest.identity.run.run.0, manifest.publication_first)
    });
    windows.dedup_by(|later, earlier| manifest(later) == manifest(earlier));
}

/// The clock range a context ending at `last_second` may read, its older tail included.
fn span_needed(last_second: u64) -> Result<ContextRange> {
    let end_ns = last_second
        .checked_add(1)
        .and_then(|end| end.checked_mul(NS))
        .ok_or(Error::Bound("span end"))?;

    Ok(ContextRange {
        first_ns: last_second.saturating_sub(LOADED_SECONDS + LEAD_IN_SECONDS) * NS,
        end_ns,
    })
}

/// The clock range loaded for a context ending at `last_second`.
fn span_loaded(last_second: u64) -> Result<ContextRange> {
    let needed = span_needed(last_second)?;

    Ok(ContextRange {
        first_ns: needed.first_ns.saturating_sub(SPAN_MARGIN_SECONDS * NS),
        end_ns: needed
            .end_ns
            .checked_add(SPAN_MARGIN_SECONDS * NS)
            .ok_or(Error::Bound("span end"))?,
    })
}

/// Runs `read` until no publication stands in its way, since a reader that meets one has learned
/// nothing about what the recording holds, and stops as soon as `operation` is canceled.
pub(crate) fn catalog_retry<T>(
    operation: &Operation,
    mut read: impl FnMut() -> Result<T>,
) -> Result<T> {
    for _pass in 0..RETRY_PASSES_MAX {
        operation.check()?;
        match read() {
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(RETRY_WAIT);
            }
            result => return result,
        }
    }

    Err(io::Error::from(io::ErrorKind::WouldBlock).into())
}

impl Session {
    /// Loads the windows a context ending at `last_second` reads, where the session lists another
    /// span. A list that changes takes with it everything that names a window by its place.
    pub(crate) fn load_span(&mut self, last_second: u64) -> Result<()> {
        let needed = span_needed(last_second)?;
        if self
            .registered
            .span
            .is_some_and(|span| span_covers(span.loaded, needed))
        {
            return Ok(());
        }

        let span = span_loaded(last_second)?;
        let windows = self.registered.windows(needed, span, &self.operation)?;
        self.load_span_install(needed, span, windows)
    }

    /// Whether the session lists the windows a context ending at `last_second` reads.
    pub(crate) fn span_holds(&self, last_second: u64) -> Result<bool> {
        let needed = span_needed(last_second)?;

        Ok(self
            .registered
            .span
            .is_some_and(|span| span_covers(span.loaded, needed)))
    }

    /// Refuses a read of `range` that reaches past the windows the session lists, since finding no
    /// readings there would say the recording has none.
    pub(super) fn span_check(&self, range: ContextRange) -> Result<()> {
        match self.registered.span {
            Some(span) if !span_covers(span.loaded, range) => {
                Err(Error::Bound("read past the session's span"))
            }
            _ => Ok(()),
        }
    }

    /// Installs the windows of `span`, each margin's left out of it where its windows' bounds do
    /// not read, as where its lookup does not. Everything that can fail is read before any of the
    /// session's state changes, so a failed load leaves the list, its bounds and the span as they
    /// were.
    fn load_span_install(
        &mut self,
        needed: ContextRange,
        span: ContextRange,
        windows: SpanWindows,
    ) -> Result<()> {
        let mut verified_before = self.verified_windows().0;
        verified_before.extend_from_slice(&self.earlier_verified.0);
        let mut loaded = span;

        let mut listed = self.load_span_install_bounds(windows.needed, &verified_before)?;
        let older = windows
            .older
            .map(|older| self.load_span_install_bounds(older, &verified_before));
        match windows_beside(older.transpose(), &self.operation)?.flatten() {
            Some(older) => listed.extend(older),
            None => loaded.first_ns = needed.first_ns,
        }
        let newer = windows
            .newer
            .map(|newer| self.load_span_install_bounds(newer, &verified_before));
        match windows_beside(newer.transpose(), &self.operation)?.flatten() {
            Some(newer) => listed.extend(newer),
            None => loaded.end_ns = needed.end_ns,
        }
        windows_sorted(&mut listed, |window| &window.manifest);

        let mut windows = Vec::with_capacity(listed.len());
        let mut verified = Vec::with_capacity(listed.len());
        let mut wall_bounds = Vec::with_capacity(listed.len());
        for window in listed {
            windows.push(window.manifest);
            verified.push(window.verified);
            wall_bounds.push(window.wall);
        }

        let selected = self
            .selected
            .take()
            .map(|selected| (self.windows[selected.window].clone(), selected));
        self.verified = verified;
        self.windows = windows;
        self.wall_bounds = wall_bounds;
        self.selected = selected.and_then(|(manifest, mut observation)| {
            let place = self.windows.iter().position(|listed| *listed == manifest)?;
            observation.window = place;
            Some(observation)
        });
        self.forget_page_caches();
        self.forget_earlier_tail();
        self.registered.span = Some(Span { needed, loaded });

        Ok(())
    }

    /// Each window of `windows` with whether `verified_before` holds it unchanged and its
    /// wall-clock bounds, which a window holding a reading of no clock takes from its ticks. The
    /// recording's ends and its count of readings with no clock come from the catalog, so a
    /// window read here adds to neither.
    fn load_span_install_bounds(
        &self,
        windows: Vec<Manifest>,
        verified_before: &[Manifest],
    ) -> Result<Vec<SpanWindow>> {
        let verified = verified_flags(&windows, verified_before);
        let reader = Reader {
            windows: &windows,
            verified: &verified,
            ..self.reader()
        };
        let mut wall_bounds = Vec::with_capacity(windows.len());
        for (window, manifest) in windows.iter().enumerate() {
            wall_bounds.push(match manifest.wall_ns {
                Some(bounds) => Some(bounds),
                None => load_span_install_bounds_ticks(&reader, window)?,
            });
        }

        Ok(windows
            .into_iter()
            .zip(verified)
            .zip(wall_bounds)
            .map(|((manifest, verified), wall)| SpanWindow {
                manifest,
                verified,
                wall,
            })
            .collect())
    }

    /// Whether the windows the session's span holds on disk are those it lists.
    pub(crate) fn lists_every_window_of_its_span(&self) -> Result<bool> {
        let Some(span) = self.registered.span else {
            return Ok(self.registered.ends(&self.root, &self.operation)?.is_none());
        };
        let found = self
            .registered
            .windows(span.needed, span.loaded, &self.operation)?;
        let mut windows = found.needed;
        windows.extend(found.older.into_iter().flatten());
        windows.extend(found.newer.into_iter().flatten());
        windows_sorted(&mut windows, |manifest| manifest);

        Ok(windows == self.windows)
    }
}

fn span_covers(span: ContextRange, needed: ContextRange) -> bool {
    span.first_ns <= needed.first_ns && needed.end_ns <= span.end_ns
}

/// The wall-clock bounds of the ticks of a window whose manifest holds none.
fn load_span_install_bounds_ticks(
    reader: &Reader<'_>,
    window: usize,
) -> Result<Option<TimeBounds>> {
    let mut bounds: Option<TimeBounds> = None;
    for tick in &reader.minute_ticks(window)? {
        if let Some(wall) = tick.wall_ns {
            bounds = Some(match bounds {
                Some(bounds) => TimeBounds {
                    min: bounds.min.min(wall),
                    max: bounds.max.max(wall),
                },
                None => TimeBounds {
                    min: wall,
                    max: wall,
                },
            });
        }
    }

    Ok(bounds)
}

/// Marks the windows of `windows` that `verified` holds unchanged.
pub(super) fn verified_flags(windows: &[Manifest], verified: &[Manifest]) -> Vec<AtomicBool> {
    windows
        .iter()
        .map(|manifest| AtomicBool::new(verified.contains(manifest)))
        .collect()
}
