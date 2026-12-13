//! Coverage beside the selected process group. Only the worker touches incident files.
//! The window keeps the latest selection and a fixed-size answer, never decoded rows.
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::Context;
use recording_files::ReadError;
use recording_files::read::incident::{
    INCIDENT_BYTES_MAX, Incident, OPEN_CACHE_BYTES_MAX, SampledCPU, Selection,
};

use super::{APP_LIST_ROUTE, Chosen, KeyKind, Level, LiveDashboard, ReadingName, files_app_key};

#[cfg(test)]
#[path = "live_incident_tests.rs"]
mod tests;

// One decoder, no cross-request cache, the active and latest selections, one
// incoming selection during replacement and a fixed-size completion and view.
const PATH_BYTES_MAX: usize = 1_024;
const _: () = {
    const KEY: usize = crate::live_request::APP_KEY_BYTES_MAX;
    let requests = 3 * (size_of::<Query>() + PATH_BYTES_MAX + 2 * KEY);
    let view = size_of::<IncidentReads>() + size_of::<Job>() + size_of::<Completion>();
    assert!(requests + view <= 32 * 1_024);
    // The Apps chart and its readouts each have a separate open-file cache.
    let payload = INCIDENT_BYTES_MAX + 32 * 1_024 + 2 * OPEN_CACHE_BYTES_MAX;
    assert!(payload <= 849 * 1_024 * 1_024);
};

#[derive(Default)]
pub(in crate::live_dashboard) struct IncidentReads {
    view: Option<gpui::WeakEntity<LiveDashboard>>,
    generation: u64,
    sequence: u64,
    wanted: Option<Arc<Query>>,
    active: Option<Arc<AtomicBool>>,
    result: Option<Result<SampledCPU, ReadError>>,
    failed_at: Option<Instant>,
    retried: bool,
    discarded_pages: u64,
    replaced: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Query {
    recording: PathBuf,
    generation: u64,
    route: &'static str,
    seconds: Range<u64>,
    level: Level,
    pixels: u32,
    newest_wall_ns: Option<u64>,
    open_revision: u64,
    kind: KeyKind,
    app: Vec<u8>,
    executable: Vec<u8>,
    held: Option<ReadingName>,
}

struct Job {
    query: Arc<Query>,
    sequence: u64,
    cancelled: Arc<AtomicBool>,
}

struct Completion {
    sequence: u64,
    pages: u64,
    result: Option<Result<SampledCPU, ReadError>>,
}

impl LiveDashboard {
    pub(in crate::live_dashboard) fn incident_request(&mut self, cx: &mut Context<Self>) {
        let selection = self.incident_selection();
        let mut reads = self.incident.borrow_mut();
        reads.view = Some(cx.weak_entity());
        reads.select(selection);
        let Some(job) = reads.start() else {
            return;
        };

        // Keep the worker slot until the UI consumes its reply. A slow UI cannot
        // accumulate completions and the next decoder starts after this one drops.
        let worker = cx.background_executor().spawn(async move { job.run() });
        let slot = Rc::downgrade(&self.incident);
        cx.spawn(async move |_, cx| {
            let completion = worker.await;
            let Some(slot) = slot.upgrade() else {
                return;
            };
            let view = slot.borrow_mut().finish(&completion);
            if let Some(view) = view {
                view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    fn incident_selection(&self) -> Option<Query> {
        if self.settings.open || self.files_chart_route()? != APP_LIST_ROUTE {
            return None;
        }
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        let filter = chosen.executable?;
        let chart = self.files_chart_shown()?;
        if chart.recording.as_os_str().len() > PATH_BYTES_MAX
            || chart.panels_seconds.is_empty()
            || chart.read_second != chosen.second
            || chart.read_name != chosen.name
        {
            return None;
        }

        // A drag holds a time anchor even if it ends at the newest tick.
        // Inspect one tick only when the user hovers or pins it in that interval.
        let dragged = matches!(self.range, crate::time_range::Range::Between { .. })
            && self.hold.is_some()
            && self.preview.is_none()
            && self.pinned_second().is_none();
        let held = match chosen.second {
            Some(_) if !dragged => Some(chart.shown()?),
            _ => None,
        };
        let (kind, app) = files_app_key(chosen.app?).ok()?;
        Some(Query {
            recording: chart.recording.as_path().to_owned(),
            generation: self.incident.borrow().generation,
            route: chart.route,
            // The readout may inspect a second outside the plotted interval.
            seconds: held.map_or_else(
                || chart.panels_seconds.clone(),
                |name| name.wall_second..name.wall_second.strict_add(1),
            ),
            level: chart.points.level(),
            pixels: chart.read_pixels,
            open_revision: if held.is_some() {
                0
            } else {
                chart.reader.open_revision()
            },
            newest_wall_ns: if held.is_some() || dragged {
                None
            } else {
                chart.newest_wall_ns
            },
            kind,
            app,
            executable: crate::live_process_history::name_bytes(filter).ok()??,
            held,
        })
    }

    #[cfg(feature = "automation")]
    pub(crate) fn incident_report(&self) -> serde_json::Value {
        let reads = self.incident.borrow();
        let pending = reads.wanted.is_some()
            && reads
                .active
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Relaxed));
        serde_json::json!({
            "sequence": reads.sequence,
            "active": reads.active.is_some(),
            "pending": pending,
            "replaced": reads.replaced,
            "discarded_pages": reads.discarded_pages,
            "status": self.incident_status(),
        })
    }

    pub(crate) fn incident_status(&self) -> Option<String> {
        let reads = self.incident.borrow();
        reads.wanted.as_ref()?;
        Some(match reads.result {
            None => "Reading CPU samples…".into(),
            Some(Ok(cpu)) => format!(
                "CPU samples · {} measured · {} unavailable",
                cpu.measured, cpu.unavailable
            ),
            Some(Err(ReadError::Refused)) => {
                "CPU samples unavailable · recording changed or invalid".into()
            }
            Some(Err(ReadError::Unreadable(kind))) => format!("CPU samples unavailable · {kind}"),
        })
    }
}

impl IncidentReads {
    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.strict_add(1);
        self.select(None);
    }

    /// A sealed file can become readable again without waking the open-file watch.
    pub(super) fn retry_failed(&mut self, now: Instant) -> bool {
        let Some(failed) = self.failed_at else {
            return false;
        };
        if now.duration_since(failed) < Duration::from_secs(2) {
            return false;
        }
        self.sequence = self.sequence.strict_add(1);
        self.retried = true;
        self.result = None;
        self.failed_at = None;
        true
    }

    fn select(&mut self, query: Option<Query>) {
        if self.wanted.as_deref() == query.as_ref() {
            return;
        }
        if let Some(stop) = &self.active {
            let pending = stop.swap(true, Ordering::Relaxed);
            if pending && self.wanted.is_some() {
                self.replaced = self.replaced.strict_add(1);
            }
        }
        self.sequence = self.sequence.strict_add(1);
        self.wanted = query.map(Arc::new);
        self.retried = false;
        self.result = None;
        self.failed_at = None;
    }

    fn start(&mut self) -> Option<Job> {
        if self.result.is_some() || self.active.is_some() {
            return None;
        }
        let query = Arc::clone(self.wanted.as_ref()?);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.active = Some(Arc::clone(&cancelled));
        Some(Job {
            query,
            sequence: self.sequence,
            cancelled,
        })
    }

    fn finish(&mut self, completion: &Completion) -> Option<gpui::Entity<LiveDashboard>> {
        assert!(self.active.take().is_some());
        if completion.sequence == self.sequence {
            assert!(completion.result.is_some());
            self.result = completion.result;
            if !self.retried
                && let Some(Err(_)) = self.result
            {
                self.failed_at = Some(Instant::now());
            }
        } else {
            self.discarded_pages = self.discarded_pages.strict_add(completion.pages);
        }
        self.wanted.as_ref()?;
        self.view.as_ref()?.upgrade()
    }
}

impl Drop for IncidentReads {
    fn drop(&mut self) {
        if let Some(cancelled) = &self.active {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

impl Job {
    fn run(self) -> Completion {
        let mut pages = 0;
        let result = self
            .read(&mut pages, |_| self.cancelled.load(Ordering::Relaxed))
            .transpose();
        Completion {
            sequence: self.sequence,
            pages,
            result,
        }
    }

    fn read(
        &self,
        pages: &mut u64,
        mut cancelled: impl FnMut(u64) -> bool,
    ) -> Result<Option<SampledCPU>, ReadError> {
        if cancelled(*pages) {
            return Ok(None);
        }

        let query = &self.query;
        let selection = Selection {
            kind: query.kind,
            app: &query.app,
            executable: &query.executable,
            seconds: query.seconds.clone(),
            held: query.held,
        };
        let mut incident = Incident::open(&query.recording, selection)?;
        for _page in 0..incident.pages_max() {
            if cancelled(*pages) {
                return Ok(None);
            }
            let page = incident.page()?;
            *pages = pages.strict_add(1);
            let Some(next) = page.continuation else {
                return Ok(Some(page.sampled));
            };
            incident = next;
        }
        unreachable!("the page bound covers every row and part")
    }
}
