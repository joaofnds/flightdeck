//! At most one page being decoded and one request to read again. The current
//! controls are the pending request, so repeated wakes never queue snapshots.
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use gpui::{BackgroundExecutor, Context};

use super::{
    APP_LIST_ROUTE, AppKey, Chosen, DrawnCharts, FilesChart, FilesError, FilesWatch, Laid, Level,
    LiveDashboard, Page, Panel, Presence, ProgramsAsked, Reader, ReadingName, Signal,
    incident::GroupControls,
};
use crate::live_graphs::Graphs;
use crate::live_projection::{AppKeyed, TableListed};
use crate::live_sensors::SensorsListed;

/// A failed read rests this many times as long as it took, up to a minute, so an error that lasts
/// keeps the worker busy about a fiftieth of the time, however often the files change. A read
/// that fails at once, as before the recorder makes the files, still repeats at every tick.
const FAILED_REST_FACTOR: u32 = 50;
const FAILED_REST_MAX: Duration = Duration::from_secs(60);
/// How long a read goes on before the page says so. Most end sooner, and a word that shows for a
/// moment flickers.
const LONG_READ: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Queue {
    active: Option<Active>,
    failed: Option<Failed>,
    refresh: bool,
    owner: Arc<()>,
    waiting: Option<gpui::Task<()>>,
}

struct Active {
    selection: Arc<Selection>,
    started: Instant,
    /// Whether the window's last tick found it going on for `LONG_READ`.
    long: bool,
}

/// The selection the last read failed for, which is not read again before `rests_until`.
struct Failed {
    selection: Arc<Selection>,
    rests_until: Instant,
}

impl Queue {
    /// Includes the interval before a preview lends the worker its reader.
    pub(super) fn pending(&self) -> bool {
        self.waiting.is_some()
    }

    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn long(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.long)
    }

    /// At a tick of the window at `now`, whether the read that goes on became long since the last.
    pub(super) fn long_begins(&mut self, now: Instant) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        let long = now.duration_since(active.started) >= LONG_READ;
        !std::mem::replace(&mut active.long, long) && long
    }

    fn rests(&self, selection: &Selection, now: Instant) -> bool {
        self.failed
            .as_ref()
            .is_some_and(|failed| *failed.selection == *selection && now < failed.rests_until)
    }
}

impl Failed {
    fn new(selection: &Arc<Selection>, started: Instant, now: Instant) -> Self {
        let rest = now
            .duration_since(started)
            .saturating_mul(FAILED_REST_FACTOR)
            .min(FAILED_REST_MAX);
        Self {
            selection: Arc::clone(selection),
            rests_until: now + rest,
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Selection {
    pub(super) reach_limit: u64,
    pub(super) route: &'static str,
    graphs: Arc<Graphs>,
    placed: BTreeSet<String>,
    pub(super) inspected: Option<String>,
    pub(super) laid: Laid,
    app: Option<AppKey>,
    executable: Option<String>,
    second: Option<u64>,
    pub(super) name: Option<ReadingName>,
    controls: Option<GroupControls>,
    pub(super) programs: Option<ProgramsAsked>,
    pub(super) table: TableListed,
    pub(super) sensors: SensorsListed,
    /// The App a board's graphs draw apart from every other.
    pub(super) singled: Option<AppKeyed>,
}

/// Keep the published revisions available while the worker owns the reader.
#[derive(Default)]
pub(super) struct Cache {
    reader: Option<Box<Reader>>,
    // A superseded worker can return its reader without publishing its page.
    seconds_route: Option<&'static str>,
    owner: Option<Weak<()>>,
    files: u64,
    open: u64,
}

impl Cache {
    fn lend(&mut self) -> Self {
        self.files = self.files_revision();
        self.open = self.open_revision();
        Self {
            reader: self.reader.take(),
            seconds_route: self.seconds_route.take(),
            ..Self::default()
        }
    }

    pub(super) fn files_revision(&self) -> u64 {
        self.reader
            .as_deref()
            .map_or(self.files, Reader::files_revision)
    }

    pub(super) fn open_revision(&self) -> u64 {
        self.reader
            .as_deref()
            .map_or(self.open, Reader::open_revision)
    }

    pub(super) fn discard_open_parts(&mut self) {
        if let Some(reader) = &mut self.reader {
            reader.discard_saved_minutes();
            reader.discard_open_parts();
        }
    }

    pub(super) fn select_range(&mut self, route: &'static str, level: Level) {
        let next = (level == Level::Second).then_some(route);
        let previous = std::mem::replace(&mut self.seconds_route, next);
        if previous == next {
            return;
        }

        let Some(reader) = &mut self.reader else {
            return;
        };

        match (previous, next) {
            (Some("overview"), Some(APP_LIST_ROUTE)) => reader.save_sealed_minutes(),
            (Some(APP_LIST_ROUTE), Some("overview")) => reader.restore_sealed_minutes(),
            _ => reader.discard_saved_minutes(),
        }
    }

    #[cfg(test)]
    pub(super) fn files_read(&self) -> u64 {
        self.reader.as_deref().map_or(0, Reader::files_read)
    }

    pub(super) fn get(&mut self) -> &mut Reader {
        let reader = self.reader.get_or_insert_with(|| Box::new(Reader::new()));
        if let Some(owner) = self.owner.take() {
            reader.cancel_with(owner);
        }
        reader
    }
}

pub(super) struct Job {
    serial: Arc<Mutex<()>>,
    owner: Weak<()>,
    selection: Arc<Selection>,
    now: SystemTime,
    page: Box<Page>,
    signal: Option<Signal>,
    pixels: u32,
    shown: Option<DrawnCharts>,
    /// Whether the page's charts stay as they are, so only the readouts are read.
    rests: bool,
}

pub(super) struct Finished {
    page: Box<Page>,
    /// The charts read, none where the page keeps those it shows.
    panels: Option<Vec<Panel>>,
    directories_changed: bool,
    watched: Result<(), FilesError>,
    read: Result<bool, FilesError>,
}

#[cfg(feature = "automation")]
static READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl LiveDashboard {
    /// The group worker returns before the chart checks its coverage.
    /// A frame in between still shows the previous selection.
    pub(crate) fn files_pending(&self) -> bool {
        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.work.pending())
            || self.incident_loading()
            || self.native.opening()
    }

    #[cfg(feature = "automation")]
    pub(crate) fn files_work_report(&self) -> serde_json::Value {
        serde_json::json!({
            "pending": self.files_pending(),
            "worker_reads": READS.load(std::sync::atomic::Ordering::Relaxed),
            "watch_joins": super::watch::joins(),
            "published": self.files_chart_shown().map(|chart|chart.route),
        })
    }

    /// Whether the charts are of the range the page shows, rather than of the one before it while
    /// the files are read. A read that failed counts too, since no chart follows it.
    #[cfg(feature = "automation")]
    pub(crate) fn files_range_read(&self) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.laid == Some(self.page_laid()))
    }

    fn page_laid(&self) -> Laid {
        self.held_window()
            .map_or(Laid::Newest(self.laid_range()), Laid::Held)
    }

    fn page_selection(&self, route: &'static str) -> Selection {
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        Selection {
            reach_limit: self
                .files_chart
                .as_ref()
                .map_or(super::history_limit(super::HISTORY_DAYS), |chart| {
                    chart.window.reach_limit
                }),
            route,
            graphs: Arc::clone(&self.board.dashboard.graphs),
            placed: self.board_placed(),
            inspected: self.inspected_chart().map(str::to_owned),
            laid: self.page_laid(),
            app: chosen.app.cloned(),
            executable: chosen.executable.map(str::to_owned),
            second: chosen.second,
            name: chosen.name,
            controls: Some(GroupControls::of(self)),
            programs: self.programs_asked(),
            table: self.table_listed(),
            sensors: self.sensors_listed(),
            singled: self.board_singled().cloned(),
        }
    }

    /// A clock change can put a retained reading before the usual wall window.
    /// Read just that second before moving the hold. A later request retires this one.
    pub(crate) fn files_jump(
        &mut self,
        range: super::Range,
        second: u64,
        cx: &mut Context<Self>,
    ) -> Result<impl Future<Output = Result<(), String>> + use<>, String> {
        assert!(!self.files_pending());
        let route = self.files_page_route().ok_or("no recording to navigate")?;
        let selection = self.page_selection(route);
        let chart = self
            .files_chart
            .as_mut()
            .ok_or("no recording to navigate")?;
        chart.work.owner = Arc::default();
        let owner = Arc::downgrade(&chart.work.owner);
        let recording = chart.recording.clone();
        let serial = Arc::clone(&chart.window.serial);
        let executor = cx.background_executor().clone();
        let cancellation = owner.clone();
        let worker = cx.background_executor().spawn(async move {
            assert!(!executor.is_main_thread());
            let Ok(_guard) = serial.lock() else {
                unreachable!("the preceding read finished");
            };
            let mut reader = Reader::new();
            reader.cancel_with(cancellation);
            let mut points = super::Points::new(&[]);
            reader.read_seconds(&recording, second..second + 1, &mut points)?;
            Ok(points.count() > 0)
        });

        // The picker owns this future. Dismissing it cancels the update too.
        let view = cx.weak_entity();
        let mut application = cx.to_async();
        Ok(async move {
            let result = worker.await;
            let view = view.upgrade().ok_or("window closed")?;
            view.update(&mut application, |page, cx| {
                if owner.upgrade().is_none()
                    || page.files_pending()
                    || page.files_page_route() != Some(route)
                    || page.page_selection(route) != selection
                {
                    return Err("the page changed".into());
                }

                if !result.map_err(|error| FilesError::Read(error).to_string())? {
                    return Err("second outside the retained range".into());
                }

                page.navigate_range_apply(range, second, cx);
                Ok(())
            })
        })
    }

    /// Replacing the waiting task cancels the previous preview's timer. A file
    /// wake replaces it with a worker immediately, as does leaving the plot.
    pub(super) fn check_after_preview(&mut self, route: &'static str, cx: &mut Context<Self>) {
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        assert!(!chart.work.active());
        let timer = cx.background_executor().timer(Duration::from_millis(32));
        chart.work.waiting = Some(cx.spawn(async move |view, cx| {
            timer.await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| {
                    if !page.settings.open && page.files_chart_route() == Some(route) {
                        page.schedule_page(route, false, cx);
                    } else if let Some(chart) = &mut page.files_chart {
                        chart.work.waiting = None;
                        chart.opening_wake = true;
                    }
                });
            }
        }));
    }

    pub(super) fn schedule_page(
        &mut self,
        route: &'static str,
        refresh: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(chart) = &mut self.files_chart else {
            return false;
        };
        if chart.work.active() {
            chart.work.refresh |= refresh;
            return true;
        }
        let selection = Arc::new(self.page_selection(route));
        let started = cx.background_executor().now();
        let Some(chart) = &mut self.files_chart else {
            return false;
        };
        if chart.work.rests(&selection, started) {
            return false;
        }

        let job = Job::take(chart, Arc::clone(&selection));
        chart.work.active = Some(Active {
            selection: Arc::clone(&selection),
            started,
            long: false,
        });
        let owner = Arc::downgrade(&chart.work.owner);
        let executor = cx.background_executor().clone();
        let worker = cx.background_executor().spawn(async move {
            owner.upgrade()?;
            let finished = job.run(executor);
            owner.upgrade().map(|_| finished)
        });
        chart.work.waiting = Some(cx.spawn(async move |view, cx| {
            let Some(finished) = worker.await else { return };
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| page.page_ready(&selection, finished, cx));
            }
        }));
        true
    }

    fn page_ready(
        &mut self,
        selection: &Arc<Selection>,
        mut finished: Finished,
        cx: &mut Context<Self>,
    ) {
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        // A recording change or closing the window retires the entire queue.
        let Some(active) = chart
            .work
            .active
            .take_if(|active| Arc::ptr_eq(&active.selection, selection))
        else {
            return;
        };
        let again = std::mem::take(&mut chart.work).refresh
            || chart.opening_wake
            || (finished.read.is_ok() && finished.page.owners.awaited);
        if finished.read.is_err() {
            let now = cx.background_executor().now();
            chart.work.failed = Some(Failed::new(selection, active.started, now));
        }
        let visible = !matches!(self.presence, Presence::Hidden | Presence::Hiding)
            && !self.settings.open
            && !self.inspecting_processes();
        let visible_route = self.files_page_route().filter(|_| visible);
        let current = visible_route.is_some_and(|route| {
            let wanted = self.page_selection(route);
            wanted == **selection
                || (self.preview_read_pending(route) && finished.retarget(selection, wanted))
        });
        let preview = finished.page.range_readout;
        if current {
            let first = finished.page.panels_seconds.start;
            let changed = self.publish_page(selection.route, finished);
            if let Some(preview) = &self.preview
                && preview.origin == crate::live_hover::Origin::Pointer
                && preview.target.second < first
                && self.hold.is_none()
                && matches!(selection.laid, Laid::Newest(_))
                && preview.target.reading == crate::live_hover::TargetReading::SecondAlone
            {
                self.set_reading_target(
                    preview.source.clone(),
                    super::Target::of_second(first),
                    preview.origin,
                    cx,
                );
            }
            self.incident_request(cx);
            if changed {
                cx.notify();
            } else {
                #[cfg(feature = "automation")]
                self.measure_files_frame_drawn();
            }
        } else if let Some(chart) = &mut self.files_chart {
            finished.discard(chart, visible_route);
        }
        if let Some(route) = visible_route {
            if again || !current {
                self.schedule_page(route, false, cx);
            } else if preview {
                self.check_after_preview(route, cx);
            }
        }
    }

    pub(crate) fn files_loading(&self) -> bool {
        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.work.active())
    }

    /// Refresh a restored window before making it visible. No watch, clock
    /// tick or navigation request waits on a file read.
    pub(crate) fn prepare_show(&mut self, cx: &gpui::App) {
        if self.settings.open
            || self.inspecting_processes()
            || self.files_loading()
            || self.files_chart_read_since_hidden()
        {
            return;
        }
        if let Some(preview) = self.preview.take() {
            self.hover_ended(&preview);
        }
        if let Some(route) = self.files_page_route() {
            self.files_chart_read_page(cx, route);
        }
    }

    /// macOS can request presentation before it reports a show. Only this
    /// first frame waits for the worker so it cannot flash an expired hold.
    pub(super) fn files_chart_read_page(&mut self, cx: &gpui::App, route: &'static str) -> bool {
        let selection = Arc::new(self.page_selection(route));
        let Some(chart) = &mut self.files_chart else {
            return false;
        };
        let job = Job::take(chart, selection);
        let executor = cx.background_executor().clone();
        let worker = cx
            .background_executor()
            .spawn(async move { job.run(executor) });
        self.publish_page(route, cx.foreground_executor().block_on(worker))
    }
}

/// The room of `points` for the next read, none while another page draws them.
fn work_spare(points: Arc<super::Points>) -> Option<Box<super::Points>> {
    Arc::into_inner(points).map(|points| Box::new(points.emptied()))
}

pub(super) fn open_job(
    previous: &FilesChart,
    chart: &mut FilesChart,
    route: &'static str,
    range: super::Range,
) -> Job {
    let mut job = Job::take(
        chart,
        Arc::new(Selection {
            reach_limit: chart.window.reach_limit,
            route,
            graphs: Arc::clone(&previous.graphs),
            placed: previous.placed.clone(),
            inspected: None,
            laid: Laid::Newest(range),
            app: None,
            executable: None,
            second: None,
            name: None,
            controls: None,
            programs: None,
            table: TableListed::default(),
            sensors: SensorsListed::None,
            singled: None,
        }),
    );
    job.owner = Arc::downgrade(&previous.work.owner);
    job.serial = Arc::clone(&previous.window.serial);
    job
}

impl Job {
    fn take(chart: &mut FilesChart, selection: Arc<Selection>) -> Self {
        let now = (chart.window.clock)();
        let rests = chart.board_rests(&selection, now);
        chart.opening_wake = false;
        // A different App can fill the viewport with executables before the first plot.
        // Its predecessor's visible charts say nothing about the new layout.
        if selection.route == APP_LIST_ROUTE
            && chart.app != selection.app
            && matches!(selection.laid, Laid::Held(_))
            && chart.window.drawn_of(APP_LIST_ROUTE).is_some()
        {
            chart.window.shown = None;
        }
        let mut next = Page::new(chart.recording.clone());
        next.reader = chart.reader.lend();
        next.seconds_reader = chart.seconds_reader.lend();
        next.owners_reader = chart.owners_reader.lend();
        next.watch = chart.watch.take();
        if selection.route == chart.route {
            next.spare = chart.spare.take();
            next.cores.reader = chart.cores.reader.lend();
            next.cores.cpus = chart.cores.cpus;
        }
        next.route = selection.route;
        next.graphs = Arc::clone(&selection.graphs);
        next.placed.clone_from(&selection.placed);
        next.too_fine = chart.too_fine;
        next.board_newest.clone_from(&chart.board_newest);
        next.inspected.clone_from(&selection.inspected);
        next.panels_seconds.clone_from(&chart.panels_seconds);
        next.newest_wall_ns = chart.newest_wall_ns;
        next.app_colors.clone_from(&chart.app_colors);
        next.owners.clone_from(&chart.owners);
        next.board_single_out(selection.singled.as_ref());
        next.board.programs.clone_from(&chart.board.programs);
        next.programs_asked.clone_from(&selection.programs);
        #[cfg(feature = "automation")]
        {
            next.laid = Some(selection.laid);
        }
        next.table_listed.clone_from(&selection.table);
        next.sensors_listed = selection.sensors;
        if rests {
            chart.board_rest_begin(&mut next);
        }
        Self {
            serial: Arc::clone(&chart.window.serial),
            owner: Arc::downgrade(&chart.work.owner),
            shown: chart.window.charts_for(selection.route).cloned(),
            selection,
            now,
            rests,
            page: Box::new(next),
            signal: chart.window.signal.clone(),
            pixels: chart.window.plot_pixels,
        }
    }

    pub(super) fn run(self, executor: BackgroundExecutor) -> Finished {
        // The offline reader runs both GPUI queues on one OS thread.
        assert!(!executor.is_main_thread());
        #[cfg(feature = "automation")]
        READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // A cancelled worker can still be finishing a file. Only a worker
        // ever takes this lock, before allocating the next set of decoders.
        let Ok(_guard) = self.serial.lock() else {
            unreachable!("the preceding read finished");
        };
        let mut chart = FilesChart::with_page(*self.page);
        chart.reader.owner = Some(self.owner.clone());
        chart.seconds_reader.owner = Some(self.owner.clone());
        chart.owners_reader.owner = Some(self.owner.clone());
        chart.cores.reader.owner = Some(self.owner);
        chart.window.signal = self.signal;
        chart.window.reach_limit = self.selection.reach_limit;
        chart.window.plot_pixels = self.pixels;
        chart.window.shown = self.shown;
        let watched = chart.watch_keep();
        if let Some(watch) = &mut chart.watch {
            watch.join_on = Some(executor);
        }
        let directories_changed = chart
            .watch
            .as_mut()
            .is_some_and(FilesWatch::take_directories_changed);
        let chosen = Chosen {
            app: self.selection.app.as_ref(),
            executable: self.selection.executable.as_deref(),
            second: self.selection.second,
            name: self.selection.name,
        };
        let rested = if self.rests && !directories_changed {
            chart.board_rest_read(self.now, &chosen)
        } else {
            Ok(false)
        };
        let kept = rested == Ok(true);
        let read = if rested == Ok(false) {
            chart.read(self.selection.route, self.selection.laid, self.now, &chosen)
        } else {
            rested
        };
        let panels = chart.panels.into_iter().map(Rc::unwrap_or_clone);
        Finished {
            read,
            watched,
            directories_changed,
            panels: (!kept).then(|| panels.collect()),
            page: Box::new(chart.page),
        }
    }
}

impl Finished {
    /// A preview can move while a refresh reads the plot. Keep the new
    /// plot if only the cursor moved, then check the new second at rest.
    fn retarget(&mut self, selection: &Selection, mut wanted: Selection) -> bool {
        let second = wanted.second;
        let name = wanted.name;
        wanted.second = selection.second;
        wanted.name = selection.name;
        if wanted != *selection
            || self.read.is_err()
            || self.watched.is_err()
            || !self.page.watch_follows()
        {
            return false;
        }
        let chosen = Chosen {
            app: wanted.app.as_ref(),
            executable: wanted.executable.as_deref(),
            second,
            name,
        };
        self.page.select_in_range(wanted.route, &chosen, true)
    }

    fn discard(self, chart: &mut FilesChart, visible_route: Option<&str>) {
        // A scroll can supersede the read that borrowed the spare.
        // Return its room without publishing the obsolete selection.
        if visible_route == Some("overview")
            && self.page.route == "overview"
            && self.read.is_ok()
            && self.page.shares_points(chart)
        {
            chart.spare = work_spare(self.page.points);
        }

        chart.reader = self.page.reader;
        chart.seconds_reader = self.page.seconds_reader;
        chart.owners_reader = self.page.owners_reader;
        chart.cores.reader = self.page.cores.reader;
        chart.watch = self.page.watch;
        chart.opening_wake = true;
    }

    pub(super) fn opened(self, chart: &mut FilesChart) -> Result<(), String> {
        let (_, watched, read) = self.publish(chart);
        read.map_err(|error| format!("Recording unchanged: {error}"))?;
        chart.error = watched.err();
        Ok(())
    }

    pub(super) fn publish(
        self,
        chart: &mut FilesChart,
    ) -> (bool, Result<(), FilesError>, Result<bool, FilesError>) {
        let panels = self
            .panels
            .map(|panels| panels.into_iter().map(Rc::new).collect::<Vec<_>>())
            .filter(|panels| chart.panels != *panels);
        let changed = panels.is_some()
            || chart.summary != self.page.summary
            || chart.temperatures() != self.page.temperatures()
            || chart.rankings != self.page.rankings
            || chart.board != self.page.board
            || chart.board_newest != self.page.board_newest
            // A complete picker can contain just the previewed App.
            || (self.page.route == APP_LIST_ROUTE && chart.range_readout != self.page.range_readout)
            || chart.app_list != self.page.app_list
            || chart.executables != self.page.executables
            || chart
                .cores
                .heatmap
                .as_ref()
                .map(|map| map.selected_identity())
                != self
                    .page
                    .cores
                    .heatmap
                    .as_ref()
                    .map(|map| map.selected_identity())
            || chart.cores.activity.as_ref().map(|bars| &bars.observation)
                != self
                    .page
                    .cores
                    .activity
                    .as_ref()
                    .map(|bars| &bars.observation);
        if let Some(panels) = panels {
            chart.panels = panels;
        }
        let previous = std::mem::replace(&mut chart.page, *self.page);
        if self.read.is_ok() && previous.shares_points(chart) {
            chart.spare = work_spare(previous.points);
        }
        (
            self.directories_changed,
            self.watched,
            self.read.map(|_| changed),
        )
    }
}
