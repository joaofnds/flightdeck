//! Coverage beside the selected process group. Only the worker touches incident files.
//! The window keeps the latest selection and a bounded answer, never decoded rows.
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

use super::{
    APP_LIST_ROUTE, Chosen, FilesChart, KeyKind, Level, LiveDashboard, ReadingName, Target,
    files_app_key,
};

#[path = "live_process_inspection.rs"]
mod inspection;
pub(crate) use inspection::Wanted;

#[cfg(test)]
#[path = "live_incident_tests.rs"]
mod tests;

// One decoder, no cross-request cache, the active and latest selections, one
// incoming selection during replacement and the group completion and view.
const PATH_BYTES_MAX: usize = 1_024;
const _: () = {
    const KEY: usize = crate::live_request::APP_KEY_BYTES_MAX;
    let requests = 3 * (size_of::<Query>() + PATH_BYTES_MAX + 2 * KEY);
    let view = size_of::<IncidentReads>() + size_of::<Job>() + size_of::<Completion>();
    assert!(requests + view <= 32 * 1_024);
    // The Apps chart and its readouts each have a separate open-file cache.
    // A search result is either in flight or shown. Changing the search
    // releases the previous list before starting a replacement.
    let payload = INCIDENT_BYTES_MAX
        + 32 * 1_024
        + 2 * OPEN_CACHE_BYTES_MAX
        + inspection::INSPECTION_BYTES_MAX;
    assert!(payload <= 851 * 1_024 * 1_024);
};

#[derive(Default)]
pub(in crate::live_dashboard) struct IncidentReads {
    view: Option<gpui::WeakEntity<LiveDashboard>>,
    inspection: Option<Box<inspection::Inspection>>,
    generation: u64,
    sequence: u64,
    wanted: Option<Arc<Query>>,
    active: Option<Arc<AtomicBool>>,
    result: Option<Result<SampledCPU, ReadError>>,
    failed_at: Option<Instant>,
    retried: bool,
    check: bool,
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

/// The range and hold the window had when it published the group. A user's
/// next choice can change these before its sample coverage is ready.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GroupControls {
    range: super::Range,
    pin: Option<u64>,
    paused: bool,
    dragged: bool,
}

impl GroupControls {
    // A drag holds a time anchor. Only a pin or hover narrows coverage
    // and process membership to one reading within the interval.
    fn exact_second(self, chart: &FilesChart) -> Option<u64> {
        chart.read_second.filter(|_| !self.dragged)
    }

    pub(super) fn of(page: &LiveDashboard) -> Self {
        let pin = page.pinned_second();
        Self {
            range: page.laid_range(),
            pin,
            dragged: matches!(page.range, super::Range::Between { .. })
                && page.hold.is_some()
                && page.preview.is_none()
                && pin.is_none(),
            paused: page.request.second.is_some(),
        }
    }
}

/// The requested selection, and what the user can still inspect while it loads.
pub(super) struct Pending {
    second: Option<u64>,
    name: Option<ReadingName>,
    executable: Option<String>,
    displayed: Option<Target>,
    shown: Option<ReadingName>,
    samples: Option<SampledCPU>,
    controls: GroupControls,
}

impl Pending {
    pub(super) fn matches(&self, chosen: &Chosen<'_>) -> bool {
        self.second == chosen.second
            && self.name == chosen.name
            && self.executable.as_deref() == chosen.executable
    }
}

/// Move the old projection out of the reader for the duration of a read.
/// Never duplicate decoders or accumulate results over a series of previews.
pub(super) struct GroupFrame {
    shown: Option<ReadingName>,
    controls: GroupControls,
    samples: Option<SampledCPU>,
    second: Option<u64>,
    name: Option<ReadingName>,
    executable: Option<String>,
    newest_wall_ns: Option<u64>,
    retention_seconds: Option<u64>,
    points: Arc<super::Points>,
    panels: Vec<Rc<super::Panel>>,
    seconds: Range<u64>,
    apps: Option<super::AppList>,
    executables: Vec<super::Executable>,
    drawn: Option<super::Drawn>,
}

impl FilesChart {
    /// Keep the exact displayed frame while the chart worker prepares the next one.
    pub(super) fn begin_page_update(
        &mut self,
        route: &str,
        chosen: &Chosen<'_>,
        controls: GroupControls,
        reads: &IncidentReads,
    ) {
        let Some(previous) = self.controls else {
            return;
        };
        let retarget = (self.read_second, self.read_name) != (chosen.second, chosen.name);
        let group = route == APP_LIST_ROUTE
            && chosen.executable.is_some()
            && self.read_app.as_ref() == chosen.app;
        if self.route != route
            || self.pending.is_some()
            || self.last_read != super::LastRead::Succeeded
            || (!retarget && (!group || (previous == controls && self.read_for_selection(chosen))))
        {
            return;
        }
        self.pending = Some(Pending {
            second: chosen.second,
            name: chosen.name,
            executable: chosen.executable.map(str::to_owned),
            displayed: self.read_second.map(|second| {
                self.read_name
                    .map_or_else(|| Target::of_second(second), Target::of_name)
            }),
            shown: self.shown(),
            samples: reads.result.and_then(Result::ok),
            controls: previous,
        });
    }

    pub(super) fn group_before_read(
        &mut self,
        route: &str,
        chosen: &Chosen<'_>,
        controls: GroupControls,
        reads: &IncidentReads,
    ) -> Option<GroupFrame> {
        let previous = self.controls.replace(controls);
        // The next read reuses the second decoder even while the old frame
        // is on screen. Preserve its resolved identity, including a real gap.
        let shown = self.displayed_reading();
        let pending = self.pending.take();
        if route != APP_LIST_ROUTE
            || self.route != route
            || !self.read_since_hidden
            || self.last_read != super::LastRead::Succeeded
            || chosen.executable.is_none()
            || self.read_app.as_ref() != chosen.app
        {
            return None;
        }

        let (controls, samples) = match pending {
            Some(pending) => (pending.controls, pending.samples),
            None if reads.wanted.is_none() => (previous?, None),
            None if reads.check => return None,
            None => (previous?, Some(reads.result?.ok()?)),
        };
        Some(GroupFrame {
            shown,
            controls,
            samples,
            second: self.read_second,
            name: self.read_name,
            executable: self.read_executable.take(),
            newest_wall_ns: self.newest_wall_ns,
            retention_seconds: self.retention_seconds,
            points: std::mem::replace(&mut self.points, Arc::new(super::Points::new(&[]))),
            panels: self.panels.clone(),
            seconds: self.panels_seconds.clone(),
            apps: self.app_list.take(),
            executables: std::mem::take(&mut self.executables),
            drawn: self.drawn.take(),
        })
    }

    fn displayed_reading(&self) -> Option<ReadingName> {
        self.pending
            .as_ref()
            .map_or_else(|| self.shown(), |pending| pending.shown)
    }

    fn keep_group(&mut self, prior: GroupFrame) {
        let displayed = prior.second.map(|second| {
            prior
                .name
                .map_or_else(|| Target::of_second(second), Target::of_name)
        });
        self.pending = Some(Pending {
            second: self.read_second,
            name: self.read_name,
            executable: self.read_executable.take(),
            displayed,
            shown: prior.shown,
            samples: prior.samples,
            controls: prior.controls,
        });

        self.read_second = prior.second;
        self.read_name = prior.name;
        self.read_executable = prior.executable;
        self.newest_wall_ns = prior.newest_wall_ns;
        self.retention_seconds = prior.retention_seconds;
        self.points = prior.points;
        self.panels = prior.panels;
        self.panels_seconds = prior.seconds;
        self.app_list = prior.apps;
        self.executables = prior.executables;
        self.drawn = prior.drawn;
    }
}

impl LiveDashboard {
    /// A worker can see an append before the watch fires. Recheck the selection
    /// against a fresh chart read on completion before publishing the two together.
    pub(super) fn incident_needs_check(&self) -> bool {
        self.incident.borrow().check
    }

    pub(super) fn incident_wait(&mut self, prior: Option<GroupFrame>) -> bool {
        let selection = self.incident_selection();
        let mut reads = self.incident.borrow_mut();
        reads.select(selection);
        reads.check = false;
        if reads.wanted.is_none() || matches!(reads.result, Some(Ok(_))) {
            return false;
        }

        let Some(prior) = prior else {
            return false;
        };
        let Some(chart) = self.files_chart.as_mut() else {
            unreachable!("a selected group has a chart");
        };
        chart.keep_group(prior);
        true
    }

    pub(crate) fn incident_loading(&self) -> bool {
        let reads = self.incident.borrow();
        reads.wanted.is_some() && (reads.result.is_none() || reads.check)
    }

    pub(crate) fn incident_failure(&self) -> Option<String> {
        self.incident
            .borrow()
            .result?
            .err()
            .map(|error| super::FilesError::Read(error).to_string())
    }

    fn pending_group(&self) -> Option<&Pending> {
        self.files_chart_shown()?.pending.as_ref()
    }

    pub(crate) fn group_updating(&self) -> bool {
        self.pending_group().is_some()
    }

    pub(crate) fn displayed_target(&self) -> Option<&Target> {
        if let Some(pending) = self.pending_group() {
            return pending.displayed.as_ref();
        }

        self.shown_preview().map(|preview| &preview.target)
    }

    pub(crate) fn displayed_group(&self) -> Option<&String> {
        if let Some(chart) = self.files_chart_shown()
            && chart.pending.is_some()
        {
            return chart.read_executable.as_ref();
        }
        self.request.executable.as_ref()
    }

    pub(crate) fn displayed_pin(&self) -> Option<u64> {
        self.pending_group()
            .map_or_else(|| self.pinned_second(), |frame| frame.controls.pin)
    }

    pub(crate) fn displayed_pause(&self) -> bool {
        self.pending_group().map_or_else(
            || self.request.second.is_some(),
            |frame| frame.controls.paused,
        )
    }

    pub(crate) fn displayed_range(&self) -> super::Range {
        self.pending_group()
            .map_or_else(|| self.laid_range(), |frame| frame.controls.range)
    }

    pub(crate) fn pending_window(&self) -> Option<super::TimeWindow> {
        let chart = self.files_chart_shown()?;
        let controls = chart.pending.as_ref()?.controls;
        // A live preview keeps the axis at the newest reading. The last
        // span can end later, which would move the pointer to another
        // second and start another preview while this one loads.
        if !controls.paused {
            return Some(controls.range.window(&self.files_anchor()?));
        }
        let seconds = &chart.panels_seconds;
        Some(super::TimeWindow {
            first: seconds.start,
            span: seconds.end - seconds.start,
        })
    }

    pub(in crate::live_dashboard) fn incident_request(&mut self, cx: &mut Context<Self>) {
        if self.inspecting_processes() {
            self.process_request(cx);
            return;
        }
        if self.files_loading() {
            return;
        }
        if !self.group_updating() {
            let selection = self.incident_selection();
            self.incident.borrow_mut().select(selection);
        }
        let mut reads = self.incident.borrow_mut();
        reads.view = Some(cx.weak_entity());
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

        let controls = GroupControls::of(self);
        let held = match controls.exact_second(chart) {
            Some(_) => Some(chart.shown()?),
            None => None,
        };
        // Incident pages cover an hour at most. A hold on a longer
        // overview still asks for just the selected tick.
        if held.is_none()
            && chart.panels_seconds.end - chart.panels_seconds.start
                > crate::time_range::LOADED_SECONDS
        {
            return None;
        }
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
            // Appends leave a held tick alone. Replacing a part changes the
            // directory and invalidates the query through its generation.
            open_revision: if held.is_some() {
                0
            } else {
                chart.reader.open_revision()
            },
            newest_wall_ns: if held.is_some() || controls.dragged {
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
        if let Some(pending) = &self.files_chart_shown()?.pending {
            pending.executable.as_ref()?;
            let failed = self.incident_failure().is_some();
            let state = if failed {
                "Update failed"
            } else {
                "Updating…"
            };
            return Some(match pending.samples {
                Some(samples) => format!(
                    "CPU samples · {} measured · {} unavailable · {state}",
                    samples.measured, samples.unavailable
                ),
                None if failed => "CPU samples · Update failed".into(),
                None => "Updating CPU samples…".into(),
            });
        }

        let reads = self.incident.borrow();
        reads.wanted.as_ref()?;
        if self.files_loading() {
            return Some("Reading CPU samples…".into());
        }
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
        self.cancel_inspection();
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

    pub(super) fn clear_selection(&mut self) {
        self.select(None);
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
        self.check = false;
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
            self.check = true;
            if !self.retried
                && let Some(Err(_)) = self.result
            {
                self.failed_at = Some(Instant::now());
            }
        } else {
            self.discarded_pages = self.discarded_pages.strict_add(completion.pages);
        }
        if self.inspection.is_none() {
            self.wanted.as_ref()?;
        }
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
