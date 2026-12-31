//! At most one page being decoded and one request to read again. The current
//! controls are the pending request, so repeated wakes never queue snapshots.
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::pin::pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, Weak};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime};

use gpui::{BackgroundExecutor, Context, Priority};

use super::board_processes::LET_GO;
use super::{
    Chosen, ChosenBy, Depth, FilesChart, FilesError, FilesWatch, Laid, LastRead, Level,
    LiveDashboard, Page, Panel, Presence, ProgramsAsked, ReadingName, Signal,
};
use crate::charts::condense::Condense;
use crate::live_graphs::Graphs;
use crate::live_projection::{AppKeyed, TableListed};
use crate::live_sensors::SensorsListed;

#[path = "live_files_ahead.rs"]
mod ahead;
pub(super) use ahead::Ahead;

/// A failed read rests this many times as long as it took, up to a minute, so an error that lasts
/// keeps the worker busy about a fiftieth of the time, however often the files change. A read
/// that fails at once, as before the recorder makes the files, still repeats at every tick.
const FAILED_REST_FACTOR: u32 = 50;
const FAILED_REST_MAX: Duration = Duration::from_secs(60);
/// How long a read goes on before the page says so. Most end sooner, and a word that shows for a
/// moment flickers.
pub(crate) const LONG_READ: Duration = Duration::from_millis(500);
/// How long the page the user leaves stays while the one asked for is read. Every range up to an
/// hour takes less, and a longer wait reads as a click that did nothing.
const ASKED_WAIT_MAX: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct Queue {
    active: Option<Active>,
    failed: Option<Failed>,
    refresh: bool,
    owner: Arc<()>,
    /// Ends the read of every process, and it alone, once the user asks for another.
    list_owner: Arc<()>,
    waiting: Option<gpui::Task<()>>,
}

struct Active {
    selection: Arc<Selection>,
    started: Instant,
    worker: Worker,
    /// Whether the window's last tick found it going on for `LONG_READ`.
    long: bool,
}

/// The read that goes on, which gives nothing once the page let go of it. The page takes what it
/// gives once it is there, or waits for it.
type Worker = Rc<RefCell<gpui::Task<Option<Finished>>>>;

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

    #[cfg(test)]
    pub(super) fn list_owner(&self) -> &Arc<()> {
        &self.list_owner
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
    pub(super) graphs: Arc<Graphs>,
    pub(super) placed: BTreeSet<String>,
    pub(super) inspected: Option<String>,
    pub(super) laid: Laid,
    pub(super) range_picked: Option<u64>,
    pub(super) second: Option<u64>,
    pub(super) name: Option<ReadingName>,
    by: ChosenBy,
    pub(super) programs: Option<ProgramsAsked>,
    pub(super) table: TableListed,
    pub(super) sensors: SensorsListed,
    /// The App a board's graphs draw apart from every other.
    pub(super) singled: Option<AppKeyed>,
    pub(super) condense: Condense,
    /// The second the user picked, over which the pointer can show another, none where they picked
    /// none.
    pub(super) picked: Option<u64>,
    /// Whether a glance at the charts is enough.
    pub(super) glance: bool,
}

impl Selection {
    /// Whether a page that reads this still reads what the user `asked`, whatever second the
    /// pointer has it show.
    fn serves(&self, asked: &Self) -> bool {
        let held = self.by == ChosenBy::Pointer
            || (self.second == asked.second && self.name == asked.name);
        held && self.picked == asked.picked
            && self.laid == asked.laid
            && self.graphs == asked.graphs
            && self.placed == asked.placed
            && self.inspected == asked.inspected
            && self.programs == asked.programs
            && self.table == asked.table
            && self.sensors == asked.sensors
            && self.singled == asked.singled
            && self.condense == asked.condense
    }
}

pub(super) struct Job {
    serial: Arc<Mutex<()>>,
    owner: Weak<()>,
    list_owner: Weak<()>,
    selection: Arc<Selection>,
    now: SystemTime,
    page: Box<Page>,
    signal: Option<Signal>,
    plot_points: u32,
    shown: Option<BTreeSet<String>>,
    live: Option<PathBuf>,
    starting: bool,
    /// Whether the page's charts stay as they are, so only the readouts are read.
    rests: bool,
    /// The charts that stay where no page took them yet, as of a page read ahead.
    panels_untaken: Option<Vec<Panel>>,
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
    #[cfg(feature = "automation")]
    pub(crate) fn files_pending(&self) -> bool {
        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.work.pending())
            || self.native.opening()
    }

    #[cfg(feature = "automation")]
    pub(crate) fn files_work_report(&self) -> serde_json::Value {
        serde_json::json!({
            "pending": self.files_pending(),
            "worker_reads": READS.load(std::sync::atomic::Ordering::Relaxed),
            "watch_joins": super::watch::joins(),
            "published": self.files_chart_shown().map(|_| &self.request.route),
        })
    }

    /// Whether the charts are of the range the page shows, rather than of the one before it while
    /// the files are read. A read that failed counts too, since no chart follows it.
    #[cfg(any(test, feature = "automation"))]
    pub(crate) fn files_range_read(&self) -> bool {
        self.files_chart_shown()
            .is_some_and(|chart| chart.laid == Some(self.page_laid()))
    }

    pub(super) fn page_laid(&self) -> Laid {
        self.held_window()
            .map_or(Laid::Newest(self.range), Laid::Held)
    }

    fn page_selection(&self) -> Selection {
        let chosen = Chosen::of(&self.request, self.preview.as_ref(), self.hold.as_ref());
        self.page_selection_of(&chosen)
    }

    /// What the user asked the page to show, which the pointer changes nothing of.
    fn page_asked(&self) -> Selection {
        let chosen = Chosen::of(&self.request, None, self.hold.as_ref());
        self.page_selection_of(&chosen)
    }

    fn page_selection_of(&self, chosen: &Chosen) -> Selection {
        Selection {
            graphs: Arc::clone(self.board_graphs()),
            placed: self.board_placed(),
            inspected: self.inspected_chart().map(str::to_owned),
            laid: self.page_laid(),
            range_picked: self.range_picked,
            second: chosen.second,
            name: chosen.name,
            by: chosen.by,
            programs: self.programs_asked(),
            table: self.table_listed(),
            sensors: self.sensors_listed(),
            singled: self.board_singled().cloned(),
            condense: self.board.condense,
            picked: self.pinned_second(),
            glance: self.glances(),
        }
    }

    /// Replacing the waiting task cancels the previous preview's timer. A file
    /// wake replaces it with a worker immediately, as does leaving the plot.
    pub(super) fn check_after_preview(&mut self, cx: &mut Context<Self>) {
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        assert!(!chart.work.active());
        let timer = cx.background_executor().timer(Duration::from_millis(32));
        chart.work.waiting = Some(cx.spawn(async move |view, cx| {
            timer.await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| {
                    if !page.settings.open && page.files_chart_draws() {
                        page.schedule_page(false, cx);
                    } else if let Some(chart) = &mut page.files_chart {
                        chart.work.waiting = None;
                        chart.opening_wake = true;
                    }
                });
            }
        }));
    }

    pub(super) fn schedule_page(&mut self, refresh: bool, cx: &mut Context<Self>) -> bool {
        let Some(chart) = &mut self.files_chart else {
            return false;
        };
        if chart.work.active() {
            chart.work.refresh |= refresh;
            self.schedule_page_list_let_go();
            return true;
        }
        let selection = Arc::new(self.page_selection());
        let now = cx.background_executor().now();
        let Some(chart) = &mut self.files_chart else {
            return false;
        };
        if chart.work.rests(&selection, now) {
            return false;
        }
        // The pointer came to the tab of this page before the press, so its read goes on or ended.
        if let Some(ahead) = chart.ahead.take_if(|ahead| ahead.answers(&selection)) {
            chart.work = ahead.queue(cx);
            return true;
        }
        self.schedule_page_begin(selection, cx);
        true
    }

    /// Ends the list of every process the read under way takes where the user asked for something
    /// else since, which would wait seconds for the list of a day.
    fn schedule_page_list_let_go(&mut self) {
        let asked = self.page_asked();
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        let active = chart.work.active.as_ref();
        if active.is_some_and(|active| !active.selection.serves(&asked)) {
            chart.work.list_owner = Arc::default();
        }
    }

    /// Ends the list of every process the read under way takes, which nobody waits for.
    pub(crate) fn files_list_let_go(&mut self) {
        if let Some(chart) = &mut self.files_chart {
            chart.work.list_owner = Arc::default();
        }
    }

    /// Begins the read for `selection`, which the page takes once it ends.
    fn schedule_page_begin(&mut self, selection: Arc<Selection>, cx: &mut Context<Self>) {
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        assert!(!chart.work.active());
        chart.window.starting = crate::live_launch::collector_starts(cx);
        let started = cx.background_executor().now();
        let job = Job::take(chart, Arc::clone(&selection));
        let worker = job.begin(cx);
        chart.work.waiting = Some(page_wait(&selection, &worker, cx));
        chart.work.active = Some(Active {
            selection,
            started,
            worker,
            long: false,
        });
    }

    /// Has the frame about to be drawn show everything the user asked for since the last one, since
    /// a page that shows a part of it a moment before the rest flashes. The frame waits where the
    /// page still lacks some of it, and no later frame waits for the same, so a long read holds up
    /// one frame alone, and so do several presses made before it.
    ///
    /// A strip held by the pointer waits for nothing, so that it keeps up with the pointer.
    pub(super) fn files_asked_ready(&mut self, cx: &mut Context<Self>) {
        if self.strip_stretch().is_some() {
            return;
        }
        let asked = self.page_asked();
        let Some(chart) = &mut self.files_chart else {
            return;
        };
        // Before the first read a window shows the surfaces of its page at once.
        if chart.last_read == LastRead::Pending || chart.asked.as_ref() == Some(&asked) {
            return;
        }
        chart.asked = Some(asked);
        if !self.files_answer_shown() {
            self.files_asked_wait(cx);
        }
    }

    /// Waits up to `ASKED_WAIT_MAX` for what the user just asked the page to show. Any longer read
    /// goes on while the page draws without its readings.
    fn files_asked_wait(&mut self, cx: &mut Context<Self>) {
        let deadline = cx.background_executor().now() + ASKED_WAIT_MAX;
        // A read that was going on for what the page showed before has to end first, and one more
        // follows for the graphs that rank owners themselves, and one for a first list of every
        // process. Where the rows of the range before stay until the list comes, no frame waits.
        for _ in 0..4 {
            if !self.schedule_page(false, cx) {
                return;
            }
            let asked = self.page_selection();
            let Some(chart) = &mut self.files_chart else {
                return;
            };
            let Some(active) = &chart.work.active else {
                return;
            };
            let (selection, worker) = (Arc::clone(&active.selection), Rc::clone(&active.worker));
            let answers = *selection == asked;
            let left = deadline.saturating_duration_since(cx.background_executor().now());
            let read = cx
                .foreground_executor()
                .block_with_timeout(left, poll_fn(|cx| worker_poll(&worker, cx)));
            match read {
                Ok(Some(finished)) => self.page_ready(&selection, finished, cx),
                Ok(None) => unreachable!("the page still owns the read"),
                Err(_) => {
                    // A read wakes only the last that waited for it.
                    chart.work.waiting = Some(page_wait(&selection, &worker, cx));
                    return;
                }
            }
            let chart = self.files_chart.as_ref();
            if answers && !chart.is_some_and(|chart| chart.awaits_shown()) {
                return;
            }
        }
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
            || (finished.read.is_ok() && finished.page.awaits_more());
        let now = cx.background_executor().now();
        let failed = finished.failed();
        chart.work.failed = failed.then(|| Failed::new(selection, active.started, now));
        let visible = !matches!(self.presence, Presence::Hidden | Presence::Hiding)
            && !self.settings.open
            && !self.inspecting_processes();
        let mut wanted = self.page_selection();
        // The charts of a pointer that came to rest or went on meanwhile are still those asked for,
        // and the frame that draws them has those of one at rest read in full.
        wanted.glance = selection.glance;
        let current = visible
            && !finished.let_go()
            && (wanted == **selection
                || (self.preview_awaiting_reply() && finished.retarget(selection, wanted)));
        let preview = finished.page.range_readout;
        let uncovered = visible
            && self
                .files_chart
                .as_mut()
                .is_some_and(|chart| std::mem::take(&mut chart.covered));
        if current {
            let first = finished.page.reach_seconds.start;
            let changed = self.publish_page(finished);
            if let Some(preview) = &self.preview
                && preview.target.second < first
                && self.hold.is_none()
                && matches!(selection.laid, Laid::Newest(_))
                && preview.target.reading == crate::live_hover::TargetReading::SecondAlone
            {
                let source = preview.source.clone();
                self.set_reading_target(source, super::Target::of_second(first), cx);
            }
            if changed || uncovered {
                cx.notify();
            } else {
                #[cfg(feature = "automation")]
                self.measure_files_frame_drawn();
            }
        } else if let Some(chart) = &mut self.files_chart {
            finished.discard(chart);
        }
        self.strip_follow(cx);
        if visible && !self.files_loading() {
            if again || !current || self.layout_unread() {
                self.schedule_page(false, cx);
            } else if preview {
                self.check_after_preview(cx);
            }
        }
    }

    /// Whether the last frame drew charts the last read did not read. A frame can draw other charts
    /// while a read goes on, as the first of a dashboard moved to does, and that read can change
    /// nothing on the page, so no later frame would ask for them.
    fn layout_unread(&self) -> bool {
        let chart = self.files_chart.as_ref();
        chart.is_some_and(|chart| chart.error.is_none() && !chart.read_for_layout())
    }

    /// Whether a read goes on that the user has not waited for yet.
    pub(crate) fn files_work_brief(&self) -> bool {
        let chart = self.files_chart.as_ref();
        chart.is_some_and(|chart| chart.work.active() && !chart.work.long())
    }

    pub(crate) fn files_loading(&self) -> bool {
        self.files_chart
            .as_ref()
            .is_some_and(|chart| chart.work.active())
    }

    /// Refresh a restored window before making it visible. No watch, clock
    /// tick or navigation request waits on a file read.
    pub(crate) fn prepare_show(&mut self, cx: &mut Context<Self>) {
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
        self.files_chart_read_page(cx);
    }

    /// Reads the files for the first frame of a window shown again, which waits for them as it does
    /// for what the user asks. macOS can ask for that frame before it reports the show, so the page
    /// takes the readings whatever it knows of its window. Whether it took any.
    pub(super) fn files_chart_read_page(&mut self, cx: &mut Context<Self>) -> bool {
        // An earlier frame waited for the read that goes on.
        if self.files_loading() {
            return false;
        }
        let selection = Arc::new(self.page_selection());
        self.schedule_page_begin(Arc::clone(&selection), cx);
        let Some(chart) = &mut self.files_chart else {
            return false;
        };
        let Some(active) = &chart.work.active else {
            unreachable!("a read just began");
        };
        let worker = Rc::clone(&active.worker);
        let read = cx
            .foreground_executor()
            .block_with_timeout(ASKED_WAIT_MAX, poll_fn(|cx| worker_poll(&worker, cx)));
        match read {
            Ok(Some(finished)) => {
                chart.work = Queue::default();
                let more = finished.read.is_ok() && finished.page.awaits_more();
                let changed = self.publish_page(finished);
                if more {
                    self.schedule_page(false, cx);
                }
                changed
            }
            Ok(None) => unreachable!("the page still owns the read"),
            Err(_) => {
                // A read wakes only the last that waited for it.
                chart.work.waiting = Some(page_wait(&selection, &worker, cx));
                false
            }
        }
    }
}

/// Hands what `worker` reads for `selection` to the page once it is there.
fn page_wait(
    selection: &Arc<Selection>,
    worker: &Worker,
    cx: &Context<LiveDashboard>,
) -> gpui::Task<()> {
    let (selection, worker) = (Arc::clone(selection), Rc::clone(worker));
    cx.spawn(async move |view, cx| {
        let Some(finished) = poll_fn(|cx| worker_poll(&worker, cx)).await else {
            return;
        };
        if let Some(view) = view.upgrade() {
            view.update(cx, |page, cx| page.page_ready(&selection, finished, cx));
        }
    })
}

fn worker_poll(worker: &Worker, cx: &mut std::task::Context<'_>) -> Poll<Option<Finished>> {
    pin!(&mut *worker.borrow_mut()).poll(cx)
}

/// The room of `points` for the next read, none while another page draws them.
fn work_spare(points: Arc<super::Points>) -> Option<Box<super::Points>> {
    Arc::into_inner(points).map(|points| Box::new(points.emptied()))
}

pub(super) fn open_job(previous: &FilesChart, chart: &mut FilesChart, range: super::Range) -> Job {
    let mut job = Job::take(
        chart,
        Arc::new(Selection {
            graphs: Arc::clone(&previous.graphs),
            placed: previous.placed.clone(),
            inspected: None,
            laid: Laid::Newest(range),
            range_picked: None,
            second: None,
            name: None,
            by: ChosenBy::Hold,
            programs: None,
            table: TableListed::default(),
            sensors: SensorsListed::None,
            singled: None,
            condense: previous.condense,
            picked: None,
            glance: false,
        }),
    );
    job.owner = Arc::downgrade(&previous.work.owner);
    job.list_owner = Arc::downgrade(&previous.work.list_owner);
    job.serial = Arc::clone(&previous.window.serial);
    job
}

impl Job {
    fn take(chart: &mut FilesChart, selection: Arc<Selection>) -> Self {
        let now = (chart.window.clock)();
        let rests = chart.board_rests(&selection, now);
        // Charts that rest are the next page's too, and rank their owners under the pointer.
        if !rests && let Ok(now) = super::since_epoch(now) {
            chart.board_owners_let_go(&selection, now.as_secs());
        }
        chart.opening_wake = false;
        let mut next = chart.page.following();
        let drawn = chart.page.levels_drawn();
        next.readers = chart.page.readers.lend(now, &drawn);
        next.watch = chart.watch.take();
        next.spare = chart.spare.take();
        next.graphs = Arc::clone(&selection.graphs);
        next.placed.clone_from(&selection.placed);
        // A graph of the one now singled out draws a line the held charts lack.
        if selection.singled.as_ref() != chart.app_colors.board_singled() {
            next.held = None;
        }
        next.inspected.clone_from(&selection.inspected);
        next.board_single_out(selection.singled.as_ref());
        next.programs_asked.clone_from(&selection.programs);
        next.laid = Some(selection.laid);
        next.range_picked = selection.range_picked;
        next.table_listed.clone_from(&selection.table);
        next.sensors_listed = selection.sensors;
        next.condense = selection.condense;
        if rests {
            chart.board_rest_begin(&mut next);
        } else if selection.glance {
            next.depth = Depth::Dragged;
            if chart.glance_follows(&selection) {
                chart.glance_begin(&mut next);
            }
        }
        Self {
            serial: Arc::clone(&chart.window.serial),
            owner: Arc::downgrade(&chart.work.owner),
            list_owner: Arc::downgrade(&chart.work.list_owner),
            shown: chart.window.shown.clone(),
            live: chart.window.live.clone(),
            starting: chart.window.starting,
            selection,
            now,
            rests,
            panels_untaken: None,
            page: Box::new(next),
            signal: chart.window.signal.clone(),
            plot_points: chart.window.plot_points,
        }
    }

    /// Runs it off the main thread, and gives nothing once its owner is gone.
    fn begin(self, cx: &Context<LiveDashboard>) -> Worker {
        let owner = self.owner.clone();
        let executor = cx.background_executor().clone();
        // The user waits for it, whatever else keeps the Mac busy.
        let worker = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                owner.upgrade()?;
                let finished = self.run(executor);
                owner.upgrade().map(|_| finished)
            });
        Rc::new(RefCell::new(worker))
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
        chart.readers.owned_by(self.owner);
        chart.window.list_owner = Some(self.list_owner);
        chart.window.signal = self.signal;
        chart.window.plot_points = self.plot_points;
        chart.window.shown = self.shown;
        chart.window.live = self.live;
        chart.window.starting = self.starting;
        let watched = chart.watch_keep();
        if let Some(watch) = &mut chart.watch {
            watch.join_on = Some(executor);
        }
        let directories_changed = chart
            .watch
            .as_mut()
            .is_some_and(FilesWatch::take_directories_changed);
        let chosen = Chosen {
            second: self.selection.second,
            name: self.selection.name,
            by: self.selection.by,
        };
        // The recorder makes and seals a file each minute, whose seconds the charts already drew,
        // so charts that move on find what changed at their next point. A hold's have none, and
        // are read again at once where they read seconds, which costs little.
        let held = matches!(self.selection.laid, Laid::Held(_));
        let replaced = directories_changed && held && chart.points.level() == Level::Second;
        let rested = if self.rests && !replaced {
            chart.board_rest_read(self.now, &chosen)
        } else {
            Ok(false)
        };
        let kept = rested == Ok(true);
        let read = if rested == Ok(false) {
            chart.read(self.selection.laid, self.now, &chosen)
        } else {
            rested
        };
        chart.apps_used_add();
        let panels = if kept {
            self.panels_untaken
        } else {
            Some(chart.panels.into_iter().map(Rc::unwrap_or_clone).collect())
        };
        Finished {
            read,
            watched,
            directories_changed,
            panels,
            page: Box::new(chart.page),
        }
    }
}

impl super::Page {
    /// Whether the page has nothing to draw yet for a part it left to a read that follows it.
    fn awaits_shown(&self) -> bool {
        self.owners.awaited || self.board.processes.awaits_first()
    }

    /// Whether it left something to a read that follows it.
    fn awaits_more(&self) -> bool {
        self.owners.awaited || self.board.processes.awaits() || self.opened.awaits_next()
    }
}

impl Finished {
    /// Whether nobody waited for it any more, so it ended before it brought anything.
    fn let_go(&self) -> bool {
        matches!(self.read, Err(LET_GO))
    }

    fn failed(&self) -> bool {
        self.read.is_err() && !self.let_go()
    }

    /// A preview can move while a refresh reads the plot. Keep the new
    /// plot if only the cursor moved, then check the new second at rest.
    fn retarget(&mut self, selection: &Selection, mut wanted: Selection) -> bool {
        let second = wanted.second;
        let name = wanted.name;
        let by = wanted.by;
        wanted.second = selection.second;
        wanted.name = selection.name;
        wanted.by = selection.by;
        if wanted != *selection
            || self.read.is_err()
            || self.watched.is_err()
            || !self.page.watch_follows()
        {
            return false;
        }
        self.page.select_in_range(&Chosen { second, name, by })
    }

    fn discard(self, chart: &mut FilesChart) {
        chart.readers = self.page.readers;
        // The next read is of something else, which comes before any list.
        chart.board.processes.await_none();
        chart.opened.await_none();
        // A page read ahead has no watch, and the one shown before it kept its own.
        if self.page.watch.is_some() {
            chart.watch = self.page.watch;
        }
        // The watch reports a changed directory once, and a failed read may have missed files, so
        // the next read takes the whole range. A pointer that moved on needs none of it again.
        let missed = self.directories_changed || self.watched.is_err() || self.read.is_err();
        chart.opening_wake |= missed;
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
            || chart.board != self.page.board
            || chart.board_newest != self.page.board_newest
            || chart.board_apart != self.page.board_apart
            || chart.held != self.page.held;
        if let Some(panels) = panels {
            chart.panels = panels;
        }
        let mut previous = std::mem::replace(&mut chart.page, *self.page);
        if chart.watch.is_none() {
            // A page read ahead has none, and the one shown before it kept its own.
            chart.watch = previous.watch.take();
        }
        // Charts that rest keep their points, and with them the room for the next read.
        let rested = Arc::ptr_eq(&previous.points, &chart.points);
        if self.read.is_ok() && !rested && previous.shares_points(chart) {
            chart.spare = work_spare(previous.points);
        }
        (
            self.directories_changed,
            self.watched,
            self.read.map(|_| changed),
        )
    }
}

#[cfg(test)]
#[path = "live_files_work_tests.rs"]
mod tests;
