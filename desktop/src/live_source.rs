#[cfg(test)]
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(feature = "automation")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::live_source_mode::SourceMode;
use serde_json::Value;
use viewer::live_app_response::KeyKind;
use viewer::{Cancellation, LiveSession, Selection};

#[path = "live_store_reader.rs"]
mod store_reader;
pub use store_reader::ownership::{Part, PartsWindow, RanksWindow};
pub use store_reader::presentation::Presentation;

/// Starts a live window's Store over `root`, and the handle a `Worker` reads it through.
pub fn store_start(
    root: &Path,
) -> std::io::Result<(viewer::store::Store, viewer::store::QueryHandle)> {
    let store = viewer::store::Store::start_with_budget(
        root,
        Arc::new(viewer::store::ByteBudget::new(viewer::store::BYTES_MAX)),
    )?;
    let handle = store.query_handle();

    Ok((store, handle))
}

/// What a page reads where the live Store's byte budget refused what it must read next, or a
/// question the page asked, so the page shows no newer readings until the bytes come free.
pub(crate) const BUDGET_REFUSED: &str = "Too many readings to show live";

pub struct Worker {
    root: PathBuf,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    mode: SourceMode,
    /// The Store of a worker no window shares one with, so the reader goes on while it lives.
    store: Option<viewer::store::Store>,
    /// The handle of the Store the reader reads, through which the page learns whether the
    /// Store's budget refused what it must read next, or none for a recording the user opened.
    store_handle: Option<viewer::store::QueryHandle>,
}

/// Whether a selection carries the readings older than its full-detail context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Earlier {
    Load,
    Skip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub route: String,
    pub second: Option<u64>,
    pub identity: Option<Value>,
    pub app: Option<AppKey>,
    pub apps_offset: u32,
    pub members_offset: u32,
    pub cpu_offset: u32,
    pub load_resident_history: bool,
    pub load_app_attribution_history: bool,
    pub load_process_history: bool,
    /// Whether the selection carries the older tail the charts need to span the loaded hour,
    /// which a hover's preview of one observation does without.
    pub earlier: Earlier,
    pub executable: Option<String>,
}

/// A read of the observation a reading names at its second alone, on a page, which keeps the
/// context the last request read.
pub struct ExactInspection {
    second: u64,
    identity: Value,
    page: Request,
}

impl ExactInspection {
    /// The read of the observation `identity` names at `second` on `page`'s page, or none where
    /// no reading names one there, which leaves that second to a read of the page.
    pub fn of(second: u64, identity: Option<&Value>, page: &Request) -> Option<Self> {
        let identity = identity?.clone();

        Some(Self {
            second,
            identity,
            page: page.clone(),
        })
    }
}

/// What draws the page's chart by App: the worker's reading, or the Store's View the window
/// draws it from, which leaves the reading no App history of that chart to build. A page that
/// draws no chart by App, as Network, names the View while it shows the charts it drew from one.
/// A reading says which one it was built for, so the window reads a reading with no App history
/// as one that left the chart to the View only where it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppChartSource {
    Reading,
    View,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppKey {
    pub kind: String,
    pub bytes_hex: String,
}

/// The lowercase hexadecimal text of an App key's bytes.
pub fn app_key_bytes_hex(bytes: &[u8]) -> String {
    let mut bytes_hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        for nibble in [byte >> 4, byte & 0x0f] {
            bytes_hex.push(char::from(b"0123456789abcdef"[usize::from(nibble)]));
        }
    }

    bytes_hex
}

pub fn app_key_from_json(app: &Value) -> Result<AppKey, String> {
    let kind = app["key"]["kind"]
        .as_str()
        .ok_or("App key kind unavailable")?;
    if !matches!(kind, "bundle" | "executable") {
        return Err("Invalid App key kind".into());
    }

    let bytes_hex = app["key"]["bytes_hex"]
        .as_str()
        .ok_or("App key bytes unavailable")?;
    if bytes_hex.len() > APP_KEY_BYTES_MAX * 2 {
        return Err("App key exceeds the captured path bound".into());
    }

    if !bytes_hex.len().is_multiple_of(2) {
        return Err("App key has an incomplete byte".into());
    }

    if !bytes_hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("App key has invalid hexadecimal bytes".into());
    }

    Ok(AppKey {
        kind: kind.into(),
        bytes_hex: bytes_hex.to_ascii_lowercase(),
    })
}

pub struct Snapshot {
    pub generation: u64,
    pub catalog: Value,
    pub selection: Presentation<Selection>,
    pub apps: Option<Presentation<Value>>,
    pub detail: Option<Presentation<Value>>,
    pub history: Option<Presentation<Value>>,
    pub cpu_detail: Option<Presentation<crate::live_cpu::CPUActivity>>,
    pub cpu_history: Option<Arc<Presentation<crate::live_cpu_history::CPUHistory>>>,
    pub resident_history: Option<Arc<Presentation<crate::live_resident_history::ResidentHistory>>>,
    pub app_attribution_history:
        Option<Arc<Presentation<crate::live_app_attribution_history::AppAttributionHistory>>>,
    pub overview_app_histories:
        Option<Arc<crate::live_overview_app_histories::OverviewAppHistories>>,
    pub process_history: Option<Arc<Presentation<crate::live_process_history::ProcessHistory>>>,
    pub rankings: Option<Arc<Presentation<crate::live_rankings::Rankings>>>,
    /// The top Apps of each observation of the selected window the viewer has ranked, so a
    /// hover shows its observation's at once.
    pub app_ranks: Option<Arc<RanksWindow>>,
    /// The selected App's part of each observation of the selected window the viewer has kept,
    /// so a hover on the Apps page shows its observation's App at once.
    pub app_parts: Option<Arc<PartsWindow>>,
    /// The page's App histories, or the older tail its charts draw, are still being read, and
    /// a later snapshot carries them.
    pub histories_pending: bool,
    /// Whether the reading holds the points of its charts, which are most of it.
    pub points_keeping: PointsKeeping,
    /// What the window said draws the page's chart by App as the reading read its App
    /// histories. A reading that read none, a hover's or one whose histories are pending, says
    /// the reading, since it left nothing to the View that it would otherwise have read.
    pub app_chart_source: AppChartSource,
    pub read_ms: f64,
}

impl Snapshot {
    /// The page's readings before the worker's first reading, which hold none.
    pub(crate) fn unread() -> Self {
        Self {
            generation: 0,
            catalog: serde_json::Value::Null,
            selection: Presentation::Legacy(viewer::Selection::default()),
            apps: None,
            detail: None,
            history: None,
            cpu_detail: None,
            cpu_history: None,
            resident_history: None,
            app_attribution_history: None,
            overview_app_histories: None,
            process_history: None,
            rankings: None,
            app_ranks: None,
            app_parts: None,
            histories_pending: false,
            points_keeping: PointsKeeping::Kept,
            app_chart_source: AppChartSource::Reading,
            read_ms: 0.0,
        }
    }

    /// Whether a later reading brings part of what the page draws, its App histories, the older
    /// tail of its charts or their points.
    pub fn awaits_reading(&self) -> bool {
        self.histories_pending || self.points_keeping == PointsKeeping::Dropped
    }

    /// Takes the points of the charts out of the reading as the user leaves its page, and leaves
    /// the selected second's own reading and the window its charts end in. The charts the page
    /// drew from the points go on drawing them, and the page's next reading brings them again.
    pub fn drop_points(&mut self) {
        self.remove_points();
        self.points_keeping = PointsKeeping::Dropped;
    }

    /// Takes the points of the charts out of a reading that keeps them, since the store's View
    /// draws every point of them from now on. A reading that dropped its points still awaits
    /// the reading that brings them, so it stays as it is.
    pub fn leave_points_to_view(&mut self) {
        match self.points_keeping {
            PointsKeeping::Kept | PointsKeeping::TailLeftToView => {
                self.remove_points();
                self.points_keeping = PointsKeeping::LeftToView;
            }
            PointsKeeping::Dropped | PointsKeeping::LeftToView => {}
        }
    }

    /// Whether the reading left the older seconds its charts draw to the store's View, which
    /// then names each of them, so the reading answers for none of them.
    pub fn older_seconds_left_to_view(&self) -> bool {
        match self.points_keeping {
            PointsKeeping::TailLeftToView | PointsKeeping::LeftToView => true,
            PointsKeeping::Kept | PointsKeeping::Dropped => false,
        }
    }

    /// Whether the reading holds the points of its charts' newest seconds, so its page draws
    /// them from the reading again.
    pub fn keeps_recent_points(&self) -> bool {
        match self.points_keeping {
            PointsKeeping::Kept | PointsKeeping::TailLeftToView => true,
            PointsKeeping::Dropped | PointsKeeping::LeftToView => false,
        }
    }

    fn remove_points(&mut self) {
        self.selection.edit(|selection| {
            drop(selection.take_trends());
            drop(selection.take_earlier_trends());
        });
    }
}

/// Whether a reading holds the points of its charts, and where they went when it does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointsKeeping {
    /// Kept in the reading, as every reading arrives.
    Kept,
    /// Kept for the newest seconds, the charts' full detail, while the older tail was left to
    /// the store's View, which draws every chart of the page. The reader leaves it so where the
    /// page shared that the View draws its charts as the reading was built.
    TailLeftToView,
    /// Dropped as the user left the reading's page, whose next reading brings them again.
    Dropped,
    /// Left to the store's View, which draws every point of the page's charts while the page
    /// follows the newest second.
    LeftToView,
}

pub enum Update {
    Ready(Box<Snapshot>),
    Failed { generation: u64, message: String },
}

impl Update {
    /// The generation of the command this answers.
    pub fn generation(&self) -> u64 {
        match self {
            Self::Ready(snapshot) => snapshot.generation,
            Self::Failed { generation, .. } => *generation,
        }
    }
}

struct Shared {
    #[cfg(test)]
    measurement_staged: AtomicBool,
    #[cfg(test)]
    measurement_taken: AtomicBool,
    #[cfg(test)]
    measurement_gate: Mutex<Option<measurement::Gate>>,
    #[cfg(test)]
    measurement_wake: Condvar,
    #[cfg(feature = "automation")]
    requests: AtomicU64,
    mailbox: Mutex<Mailbox>,
    /// Wakes the worker from its pause when a request or a stop arrives.
    wake: Condvar,
    stopped: AtomicBool,
    cancellation: Arc<Cancellation>,
    /// Whether the window draws its page's chart by App from the Store's View, which it says
    /// before each request and at each tick, so the step that reads the page next takes what the
    /// window draws then. A request alone would carry it only while that request stands.
    app_chart_from_view: AtomicBool,
    /// Whether the reader has a keyed question out for a page that shows a reading, so the
    /// reading of the Store's next second is on its way and the page takes that second's View
    /// with it. The worker says it once a step, after the step's work.
    reading_on_its_way: AtomicBool,
    /// Wakes the page each time the worker leaves it an update, so the page takes it as it lands
    /// rather than at its next tick, and when the worker drops a keyed answer as a repeat, so the
    /// page takes the View that came with it. It goes with the worker when a window hands it
    /// over, and the next window's page puts its own in place.
    page_waker: Mutex<Option<PageWaker>>,
}

/// What the worker calls, on its own thread, each time it wakes the page.
type PageWaker = Box<dyn Fn() + Send + Sync>;

impl Shared {
    /// Has each wake of the page go through `waker`, in place of any earlier.
    fn wake_page_with(&self, waker: PageWaker) {
        match self.page_waker.lock() {
            Ok(mut page_waker) => *page_waker = Some(waker),
            Err(error) => eprintln!("flightdeck GPUI reader page waker: {error}"),
        }
    }

    /// Wakes the page, so it takes at once what the worker or the store left it.
    fn wake_page(&self) {
        match self.page_waker.lock() {
            Ok(page_waker) => {
                if let Some(page_waker) = page_waker.as_ref() {
                    page_waker();
                }
            }
            Err(error) => eprintln!("flightdeck GPUI reader page waker: {error}"),
        }
    }

    fn app_chart_source(&self) -> AppChartSource {
        if self.app_chart_from_view.load(Ordering::Acquire) {
            AppChartSource::View
        } else {
            AppChartSource::Reading
        }
    }
}

struct Mailbox {
    #[cfg(test)]
    frozen_payloads: BTreeMap<&'static str, Value>,
    #[cfg(test)]
    taken_payloads: BTreeMap<&'static str, Value>,
    #[cfg(test)]
    output_complete: bool,
    /// The last request the window sent, which a test reads after the worker took it.
    #[cfg(test)]
    sent: Option<Request>,
    /// What the window had said draws the page's chart by App when it sent `sent`.
    #[cfg(test)]
    sent_app_chart_source: Option<AppChartSource>,
    generation: u64,
    request: Option<Command>,
    output: Option<Update>,
    /// The window reading through the worker closed, so the worker drops its page and reads
    /// nothing until the next window asks for one.
    rest: bool,
    /// The worker reads no page, so a request has nothing of its own to cancel.
    resting: bool,
    pause_end: PauseEnd,
}

/// What ends the worker's pause other than a request, a rest and a stop: its time running out,
/// or an answer from the Store.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PauseEnd {
    Time,
    StoreAnswer,
}

struct Command {
    generation: u64,
    epoch: u64,
    request: Request,
    context: Context,
}

/// Whether a read of a chosen second builds the 900 seconds around it, which the page's charts
/// draw, or keeps the context the page read last, as a hover's read of that second alone does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Context {
    Select,
    Keep,
}

struct Reader {
    session: Option<LiveSession>,
    store: Option<store_reader::StoreReader>,
    last_catalog: Option<Value>,
    last_generation: u64,
    /// The route of the last published snapshot, so a newly opened page is told apart.
    last_route: String,
    /// What the last published snapshot left pending, which the worker reads with no pause.
    pending: Option<Pending>,
    /// The end of the context whose listing of the saved minutes a step left until it was over.
    deferred_listing_last_second: Option<u64>,
    /// Since when nothing reads what the session cached for a page the saved minutes answered:
    /// since the Store answered a page's own read or the reader rested, whichever came first.
    /// The session lets go of it `PAGE_CACHES_KEEP_INTERVAL` later, which clears this. None
    /// while the saved minutes answer the page. A later answer of the Store or a later rest
    /// notes a new instant, so a page the Store goes on answering lets go once an interval, and
    /// finds nothing to let go of after the first.
    page_caches_unread_since: Option<Instant>,
    /// Since when nothing reads the older tail: since the reader's rest, until a reading that
    /// reads the tail. A hover, a reading that left the tail to the View and a read that skips
    /// it read none of it, so each leaves this as it found it. The session lets go of the tail
    /// `EARLIER_TAIL_KEEP_INTERVAL` later, once no reading of a page is on its way, which clears
    /// this. It keys on the rest and not on the Store's answer, since a page the Store goes on
    /// answering reads the tail every reading, and letting go of it then would read it again cold
    /// once an interval.
    earlier_tail_unread_since: Option<Instant>,
    retry_after: Instant,
}

/// A published snapshot that left its App histories, or the older tail its charts draw, to a
/// later step.
#[derive(Clone, Copy)]
struct Pending {
    generation: u64,
    histories: Histories,
}

/// Whether a step reads the page's App histories or leaves them to the next step, and how far it
/// ranks the Apps of the selected window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Histories {
    /// Reads them, and ranks every observation of the window.
    Read,
    /// Reads them with a newly opened page's first readings, which the session found replay no
    /// saved minute. Ranks only what the window keeps, as `Defer` does, since ranking the rest
    /// replays the minutes that keep no ranks, and leaves the rest to a `Read` step after it.
    Early,
    /// Leaves them to the next step, and ranks only what the window keeps.
    Defer,
}

const POLL_INTERVAL: Duration = Duration::from_millis(250);
/// How long a resting reader waits where nothing it keeps waits to be let go of. A request, a rest
/// or a stop ends such a rest, and so does a reply of the Store on the reader's handle where the
/// reader read a page before its rest, since that page's first reading stays awaited. The bound
/// only keeps the wait finite.
const REST_PAUSE_MAX: Duration = Duration::from_hours(1);
const RETRY_INTERVAL: Duration = Duration::from_secs(1);
/// How long the session keeps what it cached for a page the saved minutes answered once
/// nothing reads it, because the Store took that page over or its reader rested: the seconds a
/// selection's charts hold in full detail. A page that follows the live Mac shares no second
/// with a context that ended this long ago, so letting go then slows only a return to that
/// earlier stretch of the recording, which reads it again as its first read did. Replaying a
/// context's App histories from saved minutes can take seconds, so a return within the interval
/// reads what the session kept.
const PAGE_CACHES_KEEP_INTERVAL: Duration = Duration::from_secs(viewer::CHARTED_SECONDS);
/// How long the session keeps a page's older tail once nothing reads it. A return within the
/// interval draws the tail the session kept. A later return reads the tail again as the first
/// read did, and a rest that long has sealed as many minutes for it to read in any case. The
/// interval is the page caches' own, so a return finds both kept or both let go.
const EARLIER_TAIL_KEEP_INTERVAL: Duration = PAGE_CACHES_KEEP_INTERVAL;
const WORKER_STEPS_MAX: u64 = 7 * 24 * 60 * 60 * 4;
// Bounds the renewed runs of steps, including those a new window starts.
const WORKER_LEASES_MAX: u64 = 1 << 20;
const ALTERNATIVES_MAX: usize = 4096;
/// The most Apps a page of Apps lists, every App one second of the Store holds.
pub(crate) const PAGE_APPS_MAX: usize = viewer::store::APPS_PER_SECOND_MAX;
// Match the recording format's maximum captured program path length.
pub(crate) const APP_KEY_BYTES_MAX: usize = 4095;
const _: () = {
    assert!(WORKER_STEPS_MAX > 0);
    assert!(WORKER_LEASES_MAX > 0);
    assert!(APP_KEY_BYTES_MAX > 0);
    assert!(ALTERNATIVES_MAX <= 4096);
    assert!(POLL_INTERVAL.as_millis() < REST_PAUSE_MAX.as_millis());
    assert!(PAGE_CACHES_KEEP_INTERVAL.as_millis() <= REST_PAUSE_MAX.as_millis());
    assert!(EARLIER_TAIL_KEEP_INTERVAL.as_millis() <= REST_PAUSE_MAX.as_millis());
};

impl Worker {
    #[cfg(feature = "automation")]
    pub(crate) fn requests_submitted(&self) -> u64 {
        self.shared.requests.load(Ordering::Relaxed)
    }

    /// How many commands the window has sent the reader, the generation of the last one.
    #[cfg(test)]
    pub(crate) fn commands_sent(&self) -> u64 {
        self.mailbox().unwrap().generation
    }

    /// The second the window's last command asked the reader for.
    #[cfg(test)]
    pub(crate) fn sent_second(&self) -> Option<u64> {
        self.sent_request()?.second
    }

    /// The request of the window's last command.
    #[cfg(test)]
    pub(crate) fn sent_request(&self) -> Option<Request> {
        self.mailbox().unwrap().sent.clone()
    }

    /// A live reader with no thread of its own, whose mailbox keeps each command the window
    /// sends, so a test reads what the window left its reader to read.
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn live_unstarted() -> Self {
        Self {
            store: None,
            root: PathBuf::new(),
            shared: Arc::new(Shared::new()),
            thread: None,
            mode: SourceMode::Live,
            store_handle: None,
        }
    }

    /// Whether a reader with no thread of its own would read a page at its next step: the
    /// window sent it a command and has not told it to rest since, which drops the command.
    #[cfg(all(test, debug_assertions))]
    pub(crate) fn reads_a_page(&self) -> Result<bool, String> {
        Ok(self.mailbox()?.request.is_some())
    }

    /// Starts a live reader over a Store of its own, for a caller with no window to share one.
    pub fn start(root: PathBuf) -> std::io::Result<Self> {
        let (store, handle) = store_start(&root)?;
        let mut worker = Self::start_from_store(root, handle)?;
        worker.store = Some(store);

        Ok(worker)
    }

    pub fn start_recorded(root: PathBuf) -> std::io::Result<Self> {
        Self::start_reader(root, None, WORKER_STEPS_MAX)
    }

    /// Starts the source-free live client over the canonical Store's independent query handle.
    pub fn start_from_store(
        root: PathBuf,
        handle: viewer::store::QueryHandle,
    ) -> std::io::Result<Self> {
        Self::start_reader(root, Some(handle), WORKER_STEPS_MAX)
    }

    pub fn mode(&self) -> SourceMode {
        self.mode
    }

    /// Whether the reader still answers requests.
    pub fn running(&self) -> bool {
        if self.shared.stopped.load(Ordering::Acquire) {
            return false;
        }

        self.thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
    }

    #[cfg(test)]
    pub fn thread_id(&self) -> Option<thread::ThreadId> {
        self.thread.as_ref().map(|thread| thread.thread().id())
    }

    /// Starts a reader of the live Mac through `store`, or of a recording the user opened where
    /// there is none.
    fn start_reader(
        root: PathBuf,
        store: Option<viewer::store::QueryHandle>,
        steps_max: u64,
    ) -> std::io::Result<Self> {
        assert!(steps_max > 0);
        let mode = if store.is_some() {
            SourceMode::Live
        } else {
            SourceMode::Recorded
        };
        let shared = Arc::new(Shared::new());
        if let Some(handle) = &store {
            worker_answer_wakes(&shared, handle);
        }
        let store_handle = store.clone();
        let control = Arc::clone(&shared);
        let worker_root = root.clone();
        let observation =
            persistence::work::ingestion::inherit(persistence::work::ingestion::Producer::Worker);
        let thread = thread::Builder::new()
            .name("flightdeck-live".to_owned())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let observation = observation.enter();
                worker_run(&worker_root, &control, store, steps_max);
                drop(observation);
            })?;

        Ok(Self {
            root,
            shared,
            thread: Some(thread),
            mode,
            store: None,
            store_handle,
        })
    }

    /// Whether the budget of the Store this worker reads refused what the Store must read next,
    /// so the Store shows no newer readings until the bytes it asked for come free.
    pub(crate) fn budget_refused(&self) -> bool {
        self.store_handle
            .as_ref()
            .is_some_and(viewer::store::QueryHandle::budget_refused)
    }

    /// Whether this worker holds a Store of its own.
    #[cfg(test)]
    pub(crate) fn runs_its_own_store(&self) -> bool {
        self.store.is_some()
    }

    /// The recording this worker reads.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub fn request(&mut self, request: Request) -> Result<u64, String> {
        self.submit(request, Context::Select)
    }

    /// Has each update the reader leaves for the window, and each keyed answer it drops as a
    /// repeat, wake the page through `waker`, so the page takes what landed as it lands.
    pub(crate) fn wake_page_with(&self, waker: PageWaker) {
        self.shared.wake_page_with(waker);
    }

    /// Whether the reading of the Store's next second is on its way to the page, so the page
    /// takes that second's View when the reading lands. A reader that stopped sends none.
    pub(crate) fn reading_on_its_way(&self) -> bool {
        if !self.running() {
            return false;
        }

        self.shared.reading_on_its_way.load(Ordering::Acquire)
    }

    /// Tells the reader what draws the page's chart by App, `source`, so a reading of a page
    /// whose chart the Store's View draws builds no App history of it. The reader takes it at its
    /// next step, under the request it follows, with no new request and no context read again.
    pub(crate) fn set_app_chart_source(&self, source: AppChartSource) {
        self.shared
            .app_chart_from_view
            .store(source == AppChartSource::View, Ordering::Release);
    }

    /// What `read` reads of the reading the reader left for the window and the window has not
    /// taken.
    #[cfg(test)]
    pub(crate) fn output_read<T>(&self, read: impl FnOnce(&Snapshot) -> T) -> Option<T> {
        let mailbox = self.mailbox().unwrap();
        let Some(Update::Ready(snapshot)) = &mailbox.output else {
            return None;
        };
        Some(read(snapshot))
    }

    /// What the window had said draws the page's chart by App when it sent its last command.
    #[cfg(test)]
    pub(crate) fn sent_app_chart_source(&self) -> Option<AppChartSource> {
        self.mailbox().unwrap().sent_app_chart_source
    }

    pub(crate) fn restore(&mut self, request: Request) -> Result<u64, String> {
        assert!(request.second.is_some());
        self.submit(request, Context::Select)
    }

    /// Reads the observation `exact_inspection` names at its second alone, keeping the context
    /// the last request read, so a hover shows its second without rebuilding the 900 seconds
    /// around it. The snapshot carries the second's readings and none of the histories over a
    /// context or the older tail its page loads, since those read over the kept context would mix
    /// it with the inspected second.
    pub fn inspect(&mut self, exact_inspection: ExactInspection) -> Result<u64, String> {
        let request = Request {
            second: Some(exact_inspection.second),
            identity: Some(exact_inspection.identity),
            load_resident_history: false,
            load_app_attribution_history: false,
            load_process_history: false,
            earlier: Earlier::Skip,
            ..exact_inspection.page
        };

        self.submit(request, Context::Keep)
    }

    fn submit(&mut self, request: Request, context: Context) -> Result<u64, String> {
        request_validate(&request)?;
        if self.shared.stopped.load(Ordering::Acquire) {
            return Err("Live reader has stopped".to_owned());
        }
        let mut mailbox = self.mailbox()?;
        let generation = mailbox
            .generation
            .checked_add(1)
            .ok_or_else(|| "Live request generation exhausted".to_owned())?;
        if !mailbox.resting {
            self.shared
                .cancellation
                .cancel()
                .map_err(|error| error.to_string())?;
        }
        mailbox.generation = generation;
        mailbox.output = None;
        #[cfg(test)]
        {
            mailbox.sent = Some(request.clone());
            mailbox.sent_app_chart_source = Some(self.shared.app_chart_source());
        }
        mailbox.request = Some(Command {
            generation,
            epoch: self.shared.cancellation.epoch(),
            request,
            context,
        });
        #[cfg(feature = "automation")]
        self.shared.requests.fetch_add(1, Ordering::Relaxed);
        self.shared.wake.notify_one();

        Ok(generation)
    }

    /// Whether the reader still owes the reply to the command of `generation`, which it does
    /// while that command is the window's last, since a later one cancels it, and the reader runs.
    pub(crate) fn owes(&self, generation: u64) -> bool {
        if self.shared.stopped.load(Ordering::Acquire) {
            return false;
        }

        // A mailbox that cannot be locked publishes no reply, and `take` reports why.
        self.mailbox()
            .is_ok_and(|mailbox| mailbox.generation == generation)
    }

    pub fn take(&mut self) -> Result<Option<Update>, String> {
        let mut mailbox = self.mailbox()?;
        let output = mailbox.output.take();
        #[cfg(test)]
        if output.is_some() {
            mailbox.taken_payloads = std::mem::take(&mut mailbox.frozen_payloads);
        }
        #[cfg(test)]
        self.shared.measurement_taken.store(
            output.is_some() && mailbox.output_complete,
            Ordering::Release,
        );
        if output.is_none() {
            if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
                return Err("Live reader has exited".to_owned());
            }
        }

        Ok(output)
    }

    pub fn stop(&mut self) {
        self.signal_stop();
        if let Some(worker) = self.thread.take() {
            // Cancellation interrupts queries; never let a blocked filesystem stall the UI exit.
            for _attempt in 0..80 {
                if worker.is_finished() {
                    if worker.join().is_err() {
                        eprintln!("flightdeck GPUI reader panicked");
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
            eprintln!("flightdeck GPUI reader did not stop within two seconds");
        }
    }

    /// Hands the reader to the next window without ingesting while no page reads it.
    /// The session stays where it is until a request arrives, and this handle refuses requests.
    pub fn hand_over(&mut self) -> Result<Option<Worker>, String> {
        // A recording the user opened in the window is read-only, and the window opened again
        // follows the live recording.
        if self.mode != SourceMode::Live {
            return Ok(None);
        }
        if self.shared.stopped.load(Ordering::Acquire) {
            return Err("Live reader has stopped".to_owned());
        }
        {
            let mut mailbox = self.mailbox()?;
            // A read the closed window asked for publishes under an older generation, which the
            // mailbox refuses.
            let generation = mailbox
                .generation
                .checked_add(1)
                .ok_or_else(|| "Live request generation exhausted".to_owned())?;
            self.shared
                .cancellation
                .cancel()
                .map_err(|error| error.to_string())?;
            mailbox.generation = generation;
            mailbox.request = None;
            mailbox.output = None;
            mailbox.rest = true;
            self.shared.wake.notify_one();
        }

        let refusing = Shared::new();
        refusing.stopped.store(true, Ordering::Release);
        Ok(Some(Worker {
            root: self.root.clone(),
            shared: std::mem::replace(&mut self.shared, Arc::new(refusing)),
            thread: self.thread.take(),
            mode: self.mode,
            store: self.store.take(),
            store_handle: self.store_handle.clone(),
        }))
    }

    fn mailbox(&self) -> Result<std::sync::MutexGuard<'_, Mailbox>, String> {
        self.shared
            .mailbox
            .lock()
            .map_err(|error| error.to_string())
    }

    pub fn retire(mut self) -> Option<JoinHandle<()>> {
        self.signal_stop();
        self.thread.take()
    }

    fn signal_stop(&self) {
        self.shared.stopped.store(true, Ordering::Release);
        if let Err(error) = self.shared.cancellation.cancel() {
            eprintln!("flightdeck GPUI reader cancellation: {error}");
        }
        // The pause holds this lock from its check of `stopped` to its wait, so a stop that
        // takes it after the store either lands before that check or wakes that wait.
        match self.shared.mailbox.lock() {
            Ok(mailbox) => {
                self.shared.wake.notify_one();
                drop(mailbox);
            }
            Err(error) => {
                eprintln!("flightdeck GPUI reader mailbox: {error}");
                self.shared.wake.notify_one();
            }
        }
    }
}

impl Shared {
    fn new() -> Self {
        Self {
            #[cfg(test)]
            measurement_staged: AtomicBool::new(false),
            #[cfg(test)]
            measurement_taken: AtomicBool::new(false),
            #[cfg(test)]
            measurement_gate: Mutex::new(None),
            #[cfg(test)]
            measurement_wake: Condvar::new(),
            #[cfg(feature = "automation")]
            requests: AtomicU64::new(0),
            mailbox: Mutex::new(Mailbox {
                #[cfg(test)]
                frozen_payloads: BTreeMap::new(),
                #[cfg(test)]
                taken_payloads: BTreeMap::new(),
                #[cfg(test)]
                output_complete: false,
                #[cfg(test)]
                sent: None,
                #[cfg(test)]
                sent_app_chart_source: None,
                generation: 0,
                request: None,
                output: None,
                rest: false,
                resting: true,
                pause_end: PauseEnd::Time,
            }),
            wake: Condvar::new(),
            stopped: AtomicBool::new(false),
            cancellation: Arc::new(Cancellation::default()),
            app_chart_from_view: AtomicBool::new(false),
            reading_on_its_way: AtomicBool::new(false),
            page_waker: Mutex::new(None),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn worker_run(
    root: &std::path::Path,
    shared: &Shared,
    store: Option<viewer::store::QueryHandle>,
    steps_max: u64,
) {
    let mut command = None;
    let mut reader = Reader {
        session: None,
        store: store.map(store_reader::StoreReader::new),
        last_catalog: None,
        last_generation: 0,
        last_route: String::new(),
        pending: None,
        deferred_listing_last_second: None,
        page_caches_unread_since: None,
        earlier_tail_unread_since: None,
        retry_after: Instant::now(),
    };
    for _lease in 0..WORKER_LEASES_MAX {
        let lease = worker_lease(root, shared, &mut reader, &mut command, steps_max);
        if lease == Lease::Ended {
            shared.stopped.store(true, Ordering::Release);
            return;
        }
    }
    panic!("Live reader exhausted its lease bound");
}

/// How a run of the worker's steps ended.
#[derive(Debug, PartialEq, Eq)]
enum Lease {
    /// A bounded run of steps finished, or a window took the resting reader.
    Renewed,
    Ended,
}

/// Steps the worker at most `steps_max` times, renewing without dropping its reader or page.
fn worker_lease(
    root: &std::path::Path,
    shared: &Shared,
    reader: &mut Reader,
    command: &mut Option<Command>,
    steps_max: u64,
) -> Lease {
    for _step in 0..steps_max {
        if shared.stopped.load(Ordering::Acquire) {
            return Lease::Ended;
        }
        match worker_receive(shared, reader, command) {
            Received::Continued => {}
            Received::Taken => return Lease::Renewed,
            Received::Broken => return Lease::Ended,
        }
        let pause = worker_step(root, shared, reader, command, Instant::now());

        let on_its_way = worker_lease_reading_on_its_way(reader, command.as_ref());
        shared
            .reading_on_its_way
            .store(on_its_way, Ordering::Release);

        let answer = reader
            .store
            .as_ref()
            .and_then(store_reader::StoreReader::answer_awaited);
        // The page leaves a View to the reading on its way, so the answer that brings it must
        // end the pause.
        if on_its_way {
            assert!(answer.is_some());
        }
        worker_pause_for(shared, pause, answer);
    }
    Lease::Renewed
}

/// Whether the reading of the Store's next second is on its way to the page of `command`, which
/// the worker says once a step, after the step's work.
fn worker_lease_reading_on_its_way(reader: &Reader, command: Option<&Command>) -> bool {
    let Some(command) = command else {
        return false;
    };
    let Some(store) = &reader.store else {
        return false;
    };

    store.reading_on_its_way(command)
}

/// What the worker found in its mailbox at the top of a step.
#[derive(Debug, PartialEq, Eq)]
enum Received {
    /// The worker goes on with the page it reads, or with resting.
    Continued,
    /// A request reached the resting reader, so a window took it.
    Taken,
    /// The mailbox failed, so the worker stops.
    Broken,
}

fn worker_receive(shared: &Shared, reader: &mut Reader, command: &mut Option<Command>) -> Received {
    match shared.mailbox.lock() {
        Ok(mut mailbox) => {
            if mailbox.rest {
                mailbox.rest = false;
                // A resting reader reads nothing until a window asks for a page again. A window
                // shown again on a held second draws the snapshot it kept, so a hold is no
                // reason to keep what the session cached for longer.
                let now = Instant::now();
                reader_page_caches_unread(reader, now);
                reader_earlier_tail_unread(reader, now);
                *command = None;
                reader_rest(reader);
            }
            let Some(next) = mailbox.request.take() else {
                mailbox.resting = command.is_none();
                return Received::Continued;
            };
            mailbox.resting = false;
            let resting = command.is_none();
            *command = Some(next);
            reader.retry_after = Instant::now();
            if resting {
                Received::Taken
            } else {
                Received::Continued
            }
        }
        Err(error) => {
            eprintln!("flightdeck GPUI reader mailbox: {error}");
            shared.stopped.store(true, Ordering::Release);
            Received::Broken
        }
    }
}

/// Reads the page the worker reads, if any, and returns how long the worker waits before its
/// next step. A listing of the saved minutes the step left comes after what it published. So
/// does letting go of what the session cached for a page nothing has read for long enough, and
/// of an older tail nothing has read for long enough. Both count to `now`, the instant of the
/// step. A resting reader waits until the next of the two is due.
fn worker_step(
    root: &std::path::Path,
    shared: &Shared,
    reader: &mut Reader,
    command: &mut Option<Command>,
    now: Instant,
) -> Duration {
    let mut read_pause = None;
    if let Some(command) = command.as_mut() {
        read_pause = Some(worker_step_read(root, shared, reader, command));
    }
    worker_step_list(reader);
    worker_step_forget(reader, now);
    worker_step_forget_earlier_tail(reader, command.as_ref(), now);

    if let Some(pause) = read_pause {
        pause
    } else {
        worker_step_rest_pause(reader, now)
    }
}

/// How long a resting reader waits at `now`: until the first of its page caches and its older
/// tail is due to be let go of, or `REST_PAUSE_MAX` where neither waits.
fn worker_step_rest_pause(reader: &Reader, now: Instant) -> Duration {
    let page_caches_due = reader_page_caches_due(reader);
    let earlier_tail_due = reader_earlier_tail_due(reader);

    [page_caches_due, earlier_tail_due]
        .into_iter()
        .flatten()
        .min()
        .map_or(REST_PAUSE_MAX, |due| due.saturating_duration_since(now))
}

fn worker_step_read(
    root: &std::path::Path,
    shared: &Shared,
    reader: &mut Reader,
    command: &mut Command,
) -> Duration {
    #[cfg(test)]
    if reader_pending(reader, command.generation) {
        measurement::checkpoint(shared, command.generation, measurement::Stage::Pending);
    }
    let told = shared.reading_on_its_way.load(Ordering::Acquire);
    let asked = worker_step_read_keyed_question(reader);
    if let Some(output) = reader_read(reader, root, command, shared) {
        #[cfg(test)]
        shared.measurement_staged.store(
            reader_published(reader, command.generation),
            Ordering::Release,
        );
        #[cfg(test)]
        measurement::finished(shared, command.generation);
        worker_publish(shared, command.generation, output);
    } else if told {
        // The page left the store's View to the reading of the keyed question it was told
        // of. Where the step ended that question with no reading, the page takes the View
        // now rather than at its next tick.
        if worker_step_read_keyed_question(reader) != asked {
            shared.wake_page();
        }
    }
    worker_pause(reader, command)
}

/// The token of the keyed question the reader has out to the Store, if any.
fn worker_step_read_keyed_question(reader: &Reader) -> Option<viewer::store::QueryToken> {
    reader.store.as_ref()?.keyed_question()
}

/// Lists the saved minutes a step left until it was over, where its context has moved far enough
/// since the session last listed them, as a read of the page's history.
fn worker_step_list(reader: &mut Reader) {
    let Some(last) = reader.deferred_listing_last_second.take() else {
        return;
    };
    let Some(session) = &mut reader.session else {
        return;
    };
    let scope =
        persistence::work::ingestion::purpose(persistence::work::ingestion::Purpose::History);

    match session.list_saved_for(last) {
        Ok(()) => {}
        Err(persistence::Error::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
        Err(error) => eprintln!("flightdeck saved minutes unlisted: {error}"),
    }
    drop(scope);
}

/// Lets go of what the session cached for a page the saved minutes answered, once nothing has
/// read it for `PAGE_CACHES_KEEP_INTERVAL` at `now`. Left to stay, it would last as long as the
/// app runs. It comes after what the step published, so freeing it holds up no reading.
fn worker_step_forget(reader: &mut Reader, now: Instant) {
    let Some(due) = reader_page_caches_due(reader) else {
        return;
    };
    if now < due {
        return;
    }

    reader.page_caches_unread_since = None;
    if let Some(session) = &mut reader.session {
        session.forget_page_caches();
    }
}

/// Lets go of the older tail once nothing has read it for `EARLIER_TAIL_KEEP_INTERVAL` at
/// `now`. Left to stay, it would last as long as the app runs, in a shown window whose page the
/// store's View draws and in a closed one alike. A return within the interval draws the tail the
/// session kept, and a later one reads it again as the first read did. A request taken within
/// the interval is such a return, so the tail stays while the reader has yet to publish all the
/// reading `command` asks for, however long the Store takes to answer it.
fn worker_step_forget_earlier_tail(reader: &mut Reader, command: Option<&Command>, now: Instant) {
    let Some(due) = reader_earlier_tail_due(reader) else {
        return;
    };
    if now < due {
        return;
    }
    if command.is_some_and(|command| !reader_published(reader, command.generation)) {
        return;
    }

    reader.earlier_tail_unread_since = None;
    if let Some(session) = &mut reader.session {
        session.forget_earlier_tail();
    }
}

/// When the session lets go of what it cached for a page, `PAGE_CACHES_KEEP_INTERVAL` after
/// nothing read it, or None while something reads it.
fn reader_page_caches_due(reader: &Reader) -> Option<Instant> {
    reader
        .page_caches_unread_since
        .map(|since| since + PAGE_CACHES_KEEP_INTERVAL)
}

/// When the session lets go of the older tail, `EARLIER_TAIL_KEEP_INTERVAL` after nothing read
/// it, or None while something reads it.
fn reader_earlier_tail_due(reader: &Reader) -> Option<Instant> {
    reader
        .earlier_tail_unread_since
        .map(|since| since + EARLIER_TAIL_KEEP_INTERVAL)
}

/// Notes that nothing reads what the session cached for a page from `now` on, unless that was
/// noted already.
fn reader_page_caches_unread(reader: &mut Reader, now: Instant) {
    if reader.page_caches_unread_since.is_none() {
        reader.page_caches_unread_since = Some(now);
    }
}

/// Notes that nothing reads the older tail from `now` on, unless that was noted already: a
/// window hidden or shown again rests its reader again with no read of the tail between.
fn reader_earlier_tail_unread(reader: &mut Reader, now: Instant) {
    if reader.earlier_tail_unread_since.is_none() {
        reader.earlier_tail_unread_since = Some(now);
    }
}

/// How long the worker waits before its next step. A page whose readings were just published
/// with its App histories or its older tail pending has them read with no pause, since it shows
/// them as being read. A page the Store published goes on with no pause only where
/// `StoreReader::reads_on` says its next step can, and otherwise at the worker's pace.
fn worker_pause(reader: &Reader, command: &Command) -> Duration {
    if reader.last_generation == command.generation {
        if reader_pending(reader, command.generation) {
            if reader.store.as_ref().is_some_and(|store| !store.reads_on()) {
                return POLL_INTERVAL;
            }
            return Duration::ZERO;
        }
    }
    POLL_INTERVAL
}

/// Pauses the worker for `pause`, or until a request, a rest or a stop arrives or the Store gives
/// the `answer` a page waits for, so a page that shows nothing yet, and a followed page whose Store
/// holds something new, is read with no pause. With no answer awaited, what the Store says waits
/// for the next step.
fn worker_pause_for(shared: &Shared, pause: Duration, answer: Option<&viewer::store::QueryHandle>) {
    match shared.mailbox.lock() {
        Ok(mut mailbox) => {
            if mailbox.request.is_some() {
                return;
            }
            if mailbox.rest {
                return;
            }
            if shared.stopped.load(Ordering::Acquire) {
                return;
            }
            // An answer that lands after this read finds the flag set, since it takes this lock.
            if answer.is_some_and(viewer::store::QueryHandle::answered) {
                return;
            }
            mailbox.pause_end = if answer.is_some() {
                PauseEnd::StoreAnswer
            } else {
                PauseEnd::Time
            };
            if let Err(error) = shared.wake.wait_timeout(mailbox, pause) {
                eprintln!("flightdeck GPUI reader pause: {error}");
                shared.stopped.store(true, Ordering::Release);
            }
        }
        Err(error) => {
            eprintln!("flightdeck GPUI reader mailbox: {error}");
            shared.stopped.store(true, Ordering::Release);
        }
    }
}

/// Has each answer of the Store end a pause that waits for it. The Store outlives a worker it
/// served, so it keeps no hold on that worker's mailbox.
fn worker_answer_wakes(shared: &Arc<Shared>, handle: &viewer::store::QueryHandle) {
    let shared = Arc::downgrade(shared);
    handle.on_reply(move || {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        match shared.mailbox.lock() {
            Ok(mailbox) => {
                if mailbox.pause_end == PauseEnd::StoreAnswer {
                    shared.wake.notify_all();
                }
            }
            Err(error) => eprintln!("flightdeck GPUI reader mailbox: {error}"),
        }
    });
}

/// Leaves `output` for the window where it answers the window's last command, and then wakes the
/// page, with the mailbox let go, so the page takes it as it lands.
fn worker_publish(shared: &Shared, generation: u64, output: Update) {
    match shared.mailbox.lock() {
        Ok(mut mailbox) => {
            // Publishing and accepting requests use one lock, so supersession is atomic.
            if generation != mailbox.generation {
                return;
            }
            #[cfg(test)]
            {
                mailbox.output_complete = shared.measurement_staged.load(Ordering::Acquire);
                mailbox.frozen_payloads = measurement::take_payloads();
            }
            mailbox.output = Some(output);
        }
        Err(error) => {
            eprintln!("flightdeck GPUI reader publication: {error}");
            shared.stopped.store(true, Ordering::Release);
            return;
        }
    }
    shared.wake_page();
}

/// Drops the page the closed window read, so the next window's page reads as newly opened and
/// shows its readings before its App histories.
fn reader_rest(reader: &mut Reader) {
    reader.last_route.clear();
    if let Some(store) = &mut reader.store {
        store.rest();
    }
}

fn reader_read(
    reader: &mut Reader,
    root: &std::path::Path,
    command: &mut Command,
    shared: &Shared,
) -> Option<Update> {
    if reader.store.is_some() {
        return store_reader::read(reader, root, command, shared);
    }
    if Instant::now() < reader.retry_after {
        return None;
    }
    #[cfg(test)]
    measurement::clear_payloads();
    match reader_snapshot(reader, root, command, shared) {
        Ok(Some(snapshot)) => Some(Update::Ready(snapshot)),
        Ok(None) => None,
        Err(message) => Some(reader_failed(reader, command, message)),
    }
}

fn reader_failed(reader: &mut Reader, command: &Command, message: String) -> Update {
    reader.retry_after = Instant::now() + RETRY_INTERVAL;
    reader.last_generation = 0;
    Update::Failed {
        generation: command.generation,
        message,
    }
}

/// Whether the page shows no reading of the recording, as Self-monitoring does, whose figures are
/// the app's own, so a hold neither moves it nor waits for the second it names.
fn route_shows_no_reading(route: &str) -> bool {
    route == "self"
}

/// Whether `route` draws no chart, so its selection needs the selected second's summary and none
/// of the points the charts of the other pages draw.
fn route_draws_no_chart(route: &str) -> bool {
    route == "computer"
}

/// Whether a reading of the page `request` asks for, built while the page shared that `source`
/// draws its chart by App, leaves its older tail to the Store's View: where the View draws the
/// page's machine charts, it draws every chart the tail would draw.
pub(crate) fn earlier_left_to_view(request: &Request, source: AppChartSource) -> bool {
    if source == AppChartSource::Reading {
        return false;
    }
    if reader_earlier_skips(request) {
        return false;
    }

    store_view_draws_machine(&request.route)
}

/// Whether the page `route` draws its machine charts and readouts from the store's View, and its
/// top Apps where it shows any, while it follows the live Mac's newest second, so its reader
/// rests. The pages `store_panels_machine` names do. Every gate that lets a page draw from the
/// View, rest its reader on it and resume from it asks this, so a page joins them by being named
/// there. Resting the reader and resuming also ask `store_view_draws_whole_page`,
/// since the CPU page reads its logical CPUs where the View could not build them.
pub(crate) fn store_view_draws_machine(route: &str) -> bool {
    store_panels_machine(route).is_some()
}

/// The page whose machine charts the charts drawn for the page `route` are, which is `route`
/// where it draws machine charts from the store's View, and none elsewhere. This is the one list
/// of the pages drawn from the View.
pub(crate) fn store_panels_machine(route: &str) -> Option<&'static str> {
    match route {
        "overview" => Some("overview"),
        "memory" => Some("memory"),
        "network" => Some("network"),
        "storage" => Some("storage"),
        "gpu" => Some("gpu"),
        "cpu" => Some("cpu"),
        "energy" => Some("energy"),
        "battery" => Some("battery"),
        _ => None,
    }
}

/// Whether the read goes without the older tail of a page's selection, which only a chart reads.
fn reader_earlier_skips(request: &Request) -> bool {
    request.earlier == Earlier::Skip
        || request.route == "apps"
        || route_draws_no_chart(&request.route)
        || route_shows_no_reading(&request.route)
}

fn reader_snapshot(
    reader: &mut Reader,
    root: &std::path::Path,
    command: &mut Command,
    shared: &Shared,
) -> Result<Option<Box<Snapshot>>, String> {
    // The saved minutes answer this page with what the session cached for it, so that stays.
    reader.page_caches_unread_since = None;
    let started = Instant::now();
    let published = reader_published(reader, command.generation);
    if reader_snapshot_finished(reader, command, published) {
        return Ok(None);
    }
    if command.request.route == "computer" {
        return reader_computer(reader, root, command, shared, published);
    }
    let Plan {
        mut histories,
        early,
        tail_at_once,
    } = reader_snapshot_plan(reader, &command.request.route);
    let arrivals = reader_snapshot_arrivals(command);
    let listing = reader_snapshot_listing(reader, command.generation);
    let session = reader_snapshot_session(&mut reader.session, root, command, shared, arrivals)?;
    let catalog = session.catalog();
    if published {
        if reader.last_catalog.as_ref() == Some(&catalog) {
            return Ok(None);
        }
    }
    let mut selection = Selection::from_json(reader_selection(
        session,
        &command.request,
        command.context,
        listing,
    )?);
    let tail_pending = reader_earlier(
        session,
        &mut reader.earlier_tail_unread_since,
        &command.request,
        tail_at_once,
        &mut selection,
    );
    let mut snapshot = reader_snapshot_new(command.generation, catalog, selection);
    if early {
        histories = reader_snapshot_histories(session, &snapshot);
    }
    reader_payload(
        session,
        &mut command.request,
        command.context,
        histories,
        &mut snapshot,
    )?;
    if histories == Histories::Defer {
        snapshot.histories_pending = true;
    }
    if tail_pending {
        snapshot.histories_pending = true;
    }
    snapshot.read_ms = started.elapsed().as_secs_f64() * 1000.0;
    reader_snapshot_record(reader, command, &snapshot, histories);

    Ok(Some(snapshot))
}

/// Whether a published page is answered for good. A reader with no Store, which reads a recording
/// the user opened, reads it again only for the next command, while a live page the Store left to
/// the saved minutes reads them again as the recording saves more.
fn reader_snapshot_finished(reader: &Reader, command: &Command, published: bool) -> bool {
    if !published {
        return false;
    }

    if reader.store.is_none() {
        return true;
    }

    if command.request.route == "computer" {
        return false;
    }

    reader_snapshot_is_pinned(&command.request)
}

/// What a step of the page reads, and what it leaves to a later step.
struct Plan {
    histories: Histories,
    /// Whether the step asks the session if the App histories it leaves would replay a saved
    /// minute, and reads them with its first readings where they would not.
    early: bool,
    /// Whether the step takes only an older tail its session reads at once.
    tail_at_once: bool,
}

/// What this step of the page `route` reads. A newly opened page publishes its readings first,
/// since replaying its App histories from saved minutes, or reading more of an older tail than
/// one batch of saved minutes, can take seconds. A page whose App histories read the parts its
/// saved minutes keep reads them with its first readings where they replay no saved minute, and
/// the others read them next, whatever request of the page comes next. An older tail it has to
/// read comes after them, since its charts draw the tail only over a range longer than their
/// full detail.
fn reader_snapshot_plan(reader: &Reader, route: &str) -> Plan {
    let opened = reader.last_route != route;
    let histories_due = reader
        .pending
        .is_some_and(|pending| pending.histories == Histories::Defer);
    let mut histories = Histories::Read;
    let mut early = false;
    if opened {
        if reader_route_has_histories(route) {
            histories = Histories::Defer;
            early = reader_route_reads_kept_histories(route);
        }
    }

    Plan {
        histories,
        early,
        tail_at_once: opened || histories_due,
    }
}

/// What a step planned to read the App histories early reads: them, where they replay no saved
/// minute, or else nothing of them, as a step that defers them. A failed check defers them, so
/// the next step reads them and shows the failure.
fn reader_snapshot_histories(session: &LiveSession, snapshot: &Snapshot) -> Histories {
    // A missing second has no payload, which the next step reads as a deferring step does.
    if snapshot.selection["selected"].is_null() {
        return Histories::Defer;
    }

    match session.app_histories_replay_nothing() {
        Ok(true) => Histories::Early,
        Ok(false) => Histories::Defer,
        Err(persistence::Error::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted => {
            Histories::Defer
        }
        Err(error) => {
            eprintln!("App histories' saved minutes unchecked: {error}");
            Histories::Defer
        }
    }
}

/// What a reader's session does before a read to learn what arrived since the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrivals {
    /// It lists the saved minutes, since the Store alone takes in the live Mac's readings.
    List,
    /// It reads from what it already knows, as a step that keeps its endpoint does.
    Leave,
}

/// How a step of a page selects its chosen second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listing {
    /// The page's first step lists the minutes saved since the session last did, so a new
    /// selection's context reaches them.
    Fresh,
    /// A later step reads from the minutes the first one listed, so the context keeps the end
    /// the page first showed while the recording saves a newer minute.
    Kept,
}

/// A later step keeps only a listing the saved minutes made for its page. A page the Store
/// published listed nothing, so its step on the saved minutes lists them again.
fn reader_snapshot_listing(reader: &Reader, generation: u64) -> Listing {
    if !reader_pending(reader, generation) {
        return Listing::Fresh;
    }
    let store_published = reader
        .store
        .as_ref()
        .is_some_and(|store| store.published(generation));
    if store_published {
        return Listing::Fresh;
    }

    Listing::Kept
}

fn reader_snapshot_arrivals(command: &Command) -> Arrivals {
    if command.request.second.is_none() {
        Arrivals::List
    } else {
        Arrivals::Leave
    }
}

/// The reader's session, opened on the first read and begun for the command's epoch.
fn reader_snapshot_session<'session>(
    slot: &'session mut Option<LiveSession>,
    root: &std::path::Path,
    command: &Command,
    shared: &Shared,
    arrivals: Arrivals,
) -> Result<&'session mut LiveSession, String> {
    let session = if let Some(session) = slot {
        session
    } else {
        slot.insert(
            LiveSession::open_with(root, Arc::clone(&shared.cancellation), command.epoch)
                .map_err(|error| error.to_string())?,
        )
    };
    session
        .begin(command.epoch)
        .map_err(|error| error.to_string())?;
    #[cfg(test)]
    measurement::checkpoint(shared, command.generation, measurement::Stage::Reading);
    match arrivals {
        Arrivals::List => {
            session.list_saved().map_err(|error| {
                #[cfg(test)]
                measurement::interrupted(shared, command.generation, &error);
                error.to_string()
            })?;
        }
        Arrivals::Leave => {}
    }

    Ok(session)
}

/// Whether the request asks for a chosen second of a page other than `self`, which a published
/// generation already answers.
fn reader_snapshot_is_pinned(request: &Request) -> bool {
    request.second.is_some() && !route_shows_no_reading(&request.route)
}

/// Remembers what the reader published, so the next command can tell whether anything changed.
fn reader_snapshot_record(
    reader: &mut Reader,
    command: &Command,
    snapshot: &Snapshot,
    histories: Histories,
) {
    // A snapshot that leaves its App histories to the next step shows them as being read.
    if histories == Histories::Defer {
        assert!(snapshot.histories_pending);
    }
    reader.last_catalog = Some(snapshot.catalog.clone());
    reader.last_generation = command.generation;
    reader.last_route.clone_from(&command.request.route);
    // A step that read the histories early leaves the window's other ranks to a `Read` step.
    let ranks_pending = histories == Histories::Early;
    reader.pending = (snapshot.histories_pending || ranks_pending).then_some(Pending {
        generation: command.generation,
        histories,
    });
}

/// Whether the reader has published everything `generation` asks for.
fn reader_published(reader: &Reader, generation: u64) -> bool {
    if reader.last_generation != generation {
        return false;
    }
    !reader_pending(reader, generation)
}

/// Whether the last published snapshot of `generation` left part of its page to a later step.
fn reader_pending(reader: &Reader, generation: u64) -> bool {
    reader
        .pending
        .is_some_and(|pending| pending.generation == generation)
}

/// Whether the route's pages show the selected second's top Apps, which every page of one App
/// measure does.
pub(crate) fn route_ranks_apps(route: &str) -> bool {
    matches!(route, "overview" | "memory")
        || crate::live_app_attribution_history::Metric::from_route(route).is_some()
}

/// Whether the route's App histories read the parts its saved minutes keep and replay only the
/// minutes that keep none. The App history of each page of one App measure replays every
/// saved minute of its range, so it never reads with a page's first readings.
fn reader_route_reads_kept_histories(route: &str) -> bool {
    matches!(route, "overview" | "memory")
}

/// Whether the route's payload replays App histories from saved minutes, which every page of
/// one App measure does.
fn reader_route_has_histories(route: &str) -> bool {
    matches!(route, "overview" | "apps" | "memory")
        || crate::live_app_attribution_history::Metric::from_route(route).is_some()
}

/// A snapshot of the catalog and selection, before the route's payload is read.
fn reader_snapshot_new(generation: u64, catalog: Value, selection: Selection) -> Box<Snapshot> {
    reader_snapshot_owned(generation, catalog, Presentation::Legacy(selection))
}

fn reader_snapshot_owned(
    generation: u64,
    catalog: Value,
    selection: Presentation<Selection>,
) -> Box<Snapshot> {
    Box::new(Snapshot {
        generation,
        catalog,
        selection,
        apps: None,
        detail: None,
        history: None,
        cpu_detail: None,
        cpu_history: None,
        resident_history: None,
        app_attribution_history: None,
        overview_app_histories: None,
        histories_pending: false,
        points_keeping: PointsKeeping::Kept,
        app_chart_source: AppChartSource::Reading,
        process_history: None,
        rankings: None,
        app_ranks: None,
        app_parts: None,
        read_ms: 0.0,
    })
}

/// The Computer page's reading: the newest observation, whose summary carries the machine's
/// facts as the collector read them. A step reads it again only once the recording changed, so
/// a page opened before the collector's first tick shows the facts once that tick arrives.
fn reader_computer(
    reader: &mut Reader,
    root: &std::path::Path,
    command: &Command,
    shared: &Shared,
    published: bool,
) -> Result<Option<Box<Snapshot>>, String> {
    let arrivals = reader_snapshot_arrivals(command);
    let session = reader_snapshot_session(&mut reader.session, root, command, shared, arrivals)?;
    let catalog = session.catalog();
    if published {
        if reader.last_catalog.as_ref() == Some(&catalog) {
            return Ok(None);
        }
    }

    let selection = match command.request.second {
        Some(second) if reader.store.is_some() => {
            reader_computer_held(session, &command.request, second)?
        }
        _ => reader_summary_only(reader_latest(session)?),
    };
    let snapshot =
        reader_snapshot_new(command.generation, catalog, Selection::from_json(selection));
    reader_snapshot_record(reader, command, &snapshot, Histories::Read);
    Ok(Some(snapshot))
}

/// The selected second's summary of `selection`, as the Store gives a page that draws no chart,
/// without the chart's points or the line of them the summary sits on.
fn reader_summary_only(mut selection: Value) -> Value {
    let mut summary = selection["summary"].take();
    if let Some(fields) = summary.as_object_mut() {
        drop(fields.remove("segment"));
    }

    serde_json::json!({"second": selection["second"].take(),
        "selected": selection["selected"].take(), "summary": summary})
}

/// What the Computer page shows of a hold the Store leaves to the saved minutes: the held second,
/// as on every page of the live route, or the newest reading where that second holds none.
fn reader_computer_held(
    session: &mut LiveSession,
    request: &Request,
    second: u64,
) -> Result<Value, String> {
    let held = reader_selection_second(session, request, second, Listing::Fresh)?;
    if held["selected"].is_null() {
        return reader_latest(session);
    }

    Ok(held)
}

fn reader_selection(
    session: &mut LiveSession,
    request: &Request,
    context: Context,
    listing: Listing,
) -> Result<Value, String> {
    if matches!(request.route.as_str(), "computer" | "self") {
        return Ok(Value::Null);
    }
    if context == Context::Keep {
        return reader_selection_kept(session, request);
    }
    match request.second {
        Some(second) => reader_selection_second(session, request, second, listing),
        None => reader_latest(session),
    }
}

/// Selects `second`, at the observation the request names where it names one.
fn reader_selection_second(
    session: &mut LiveSession,
    request: &Request,
    second: u64,
    listing: Listing,
) -> Result<Value, String> {
    let selection = match listing {
        Listing::Fresh => session.select(second, 0),
        Listing::Kept => session.select_listed(second, 0),
    }
    .map_err(|error| error.to_string())?;
    let Some(identity) = &request.identity else {
        return Ok(selection);
    };
    let index = selection_alternative(&selection, identity)?;
    let exact = session
        .select_listed(second, index)
        .map_err(|error| error.to_string())?;
    identity_validate(&exact["selected"], identity)?;

    Ok(exact)
}

/// Selects the observation a hover names at its second, without the context around it.
fn reader_selection_kept(session: &mut LiveSession, request: &Request) -> Result<Value, String> {
    let second = request
        .second
        .ok_or("A kept context reads a chosen second")?;
    let identity = request
        .identity
        .as_ref()
        .ok_or("A kept context reads a named observation")?;

    let selection = session
        .inspect(second, identity)
        .map_err(|error| error.to_string())?;
    identity_validate(&selection["selected"], identity)?;

    Ok(selection)
}

/// Adds the saved readings older than the selection's full-detail context, which the charts of
/// a longer range draw, and returns whether the page still waits for them. A step with
/// `tail_at_once` takes only a tail its session keeps or reads in one batch of saved minutes,
/// and leaves a longer read to a later step. A failed read leaves the charts at their full-detail
/// context and says why beside it. A reading that reads the tail clears
/// `earlier_tail_unread_since` before it reads, so a read that fails or leaves the tail to a later
/// step counts as a read. Otherwise only letting go of the tail clears it.
fn reader_earlier(
    session: &mut LiveSession,
    earlier_tail_unread_since: &mut Option<Instant>,
    request: &Request,
    tail_at_once: bool,
    selection: &mut Selection,
) -> bool {
    if reader_earlier_skips(request) {
        return false;
    }
    let Some(last) = crate::live_projection::context_last_second(selection) else {
        return false;
    };
    let Some(mut fields) = selection.fields_mut() else {
        return false;
    };

    *earlier_tail_unread_since = None;
    let tail = if tail_at_once {
        session.earlier_context_at_once(last)
    } else {
        session.earlier_context(last).map(Some)
    };
    match tail {
        Ok(Some(tail)) => fields.insert_earlier_tail(tail),
        Ok(None) => return true,
        Err(error) => {
            fields.insert("earlier_error".into(), error.to_string().into());
        }
    }

    false
}

fn reader_latest(session: &mut LiveSession) -> Result<Value, String> {
    let catalog = session.catalog();
    if let Some(second) = catalog["last_second"].as_u64() {
        let first = session
            .select(second, 0)
            .map_err(|error| error.to_string())?;
        let alternatives = first["alternatives"]
            .as_array()
            .ok_or("Saved observation alternatives unavailable")?;
        if alternatives.len() > ALTERNATIVES_MAX {
            return Err("Saved observation alternatives exceed 4096".into());
        }

        if alternatives.len() <= 1 {
            return Ok(first);
        }

        return session
            .select(second, alternatives.len() - 1)
            .map_err(|error| error.to_string());
    }

    if let Some(error) = catalog["history_error"].as_str() {
        return Err(format!("Saved recording history unavailable: {error}"));
    }

    Ok(
        serde_json::json!({"second":null, "context_last_second":null, "selected":null,
        "alternatives":[], "summary":null, "trends":[], "context_seconds":900}),
    )
}

/// Reads the payload of the page. The page's App histories visit the selected App's saved parts
/// of the window several times, so the payload that reads them decodes each window once.
fn reader_payload(
    session: &mut LiveSession,
    request: &mut Request,
    context: Context,
    histories: Histories,
    snapshot: &mut Snapshot,
) -> Result<(), String> {
    if histories == Histories::Read {
        if let Some(key) = &request.app {
            let kind = app_key_kind(&key.kind)?;
            let bytes = app_key_bytes(&key.bytes_hex)?;
            return session.with_parts_read(kind, &bytes, |session| {
                reader_payload_read(session, request, context, histories, snapshot)
            });
        }
    }

    reader_payload_read(session, request, context, histories, snapshot)
}

fn reader_payload_read(
    session: &mut LiveSession,
    request: &mut Request,
    context: Context,
    histories: Histories,
    snapshot: &mut Snapshot,
) -> Result<(), String> {
    // A missing second has no raw payload, and must never borrow a sibling observation.
    if snapshot.selection["selected"].is_null() {
        return Ok(());
    }
    if request.route == "apps" {
        reader_apps(session, request, context, histories, snapshot)?;
    }
    let ranked = route_ranks_apps(&request.route);
    if ranked {
        snapshot.rankings = Some(Arc::new(Presentation::Legacy(
            crate::live_rankings::from_selected(
                session.selected_ranks().map_err(|error| error.to_string()),
            ),
        )));
    }
    if request.route == "cpu" {
        let detail = session.cpu_detail().map_err(|error| error.to_string())?;
        #[cfg(test)]
        measurement::payload("cpu_detail", &detail);
        snapshot.cpu_detail = Some(Presentation::Legacy(crate::live_cpu::CPUActivity::decode(
            detail,
            &snapshot.selection["selected"],
        )?));
        if context != Context::Keep {
            reader_cpu_history(session, request, snapshot)?;
        }
    }
    // Keeping App parts replays the saved minutes of each window that keeps none, so it follows
    // the histories the page shows, and a hover's own read keeps none.
    if histories != Histories::Defer {
        reader_payload_histories(session, request, snapshot);
        if request.route == "apps" {
            if request.load_process_history {
                reader_app_parts(session, request, snapshot)?;
            }
        }
    }
    // Ranking the window replays the saved minutes that keep no ranks, so it comes with the
    // page's App histories, which a hover's own read leaves out. A newly opened page brings the
    // ranks its window keeps, in memory or in its sealed minutes, with its first readings, so a
    // hover during its history read shows the top Apps they hold at once.
    if ranked {
        if request.load_app_attribution_history {
            if histories == Histories::Read {
                reader_app_ranks(session.rank_window());
            } else {
                reader_app_ranks(session.rank_window_kept());
            }
            snapshot.app_ranks = Some(Arc::new(RanksWindow::Legacy(session.app_ranks())));
        }
    }

    Ok(())
}

/// Reports a failed ranking of the selected window's observations, which a hover shows at once.
/// A window ranked in part still serves the observations it holds, and the next read goes on
/// from them.
fn reader_app_ranks(ranking: persistence::Result<()>) {
    match ranking {
        Ok(()) => {}
        Err(persistence::Error::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
        Err(error) => eprintln!("App ranks of the selected window unavailable: {error}"),
    }
}

/// Keeps the selected App's part of each observation of the selected window, so a hover on
/// the Apps page shows any of their App details at once. A window kept in part still serves
/// the observations it holds, and the next read goes on from them.
fn reader_app_parts(
    session: &mut LiveSession,
    request: &Request,
    snapshot: &mut Snapshot,
) -> Result<(), String> {
    let Some(key) = &request.app else {
        return Ok(());
    };

    let kind = app_key_kind(&key.kind)?;
    let bytes = app_key_bytes(&key.bytes_hex)?;
    match session.part_window(kind, &bytes) {
        Ok(()) => {}
        Err(persistence::Error::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted => {}
        Err(error) => eprintln!("App parts of the selected window unavailable: {error}"),
    }
    snapshot.app_parts = Some(Arc::new(PartsWindow::Legacy(session.app_parts())));

    Ok(())
}

fn reader_payload_histories(session: &LiveSession, request: &Request, snapshot: &mut Snapshot) {
    if request.load_app_attribution_history {
        if request.route == "overview" {
            reader_overview_app_histories(session, snapshot);
        } else {
            if let Some(metric) =
                crate::live_app_attribution_history::Metric::from_route(&request.route)
            {
                snapshot.app_attribution_history = Some(reader_app_attribution_history(
                    session,
                    &snapshot.selection,
                    metric,
                ));
            }
        }
    }
    if matches!(request.route.as_str(), "memory" | "overview") {
        if request.load_resident_history {
            reader_resident_history(session, snapshot);
        }
    }
}

fn reader_app_attribution_history(
    session: &LiveSession,
    selection: &viewer::Selection,
    metric: crate::live_app_attribution_history::Metric,
) -> Arc<Presentation<crate::live_app_attribution_history::AppAttributionHistory>> {
    reader_app_attribution_result(
        session.app_attribution_history(metric.source()),
        selection,
        metric,
    )
}

fn reader_app_attribution_result(
    result: persistence::Result<Value>,
    selection: &viewer::Selection,
    metric: crate::live_app_attribution_history::Metric,
) -> Arc<Presentation<crate::live_app_attribution_history::AppAttributionHistory>> {
    use crate::live_app_attribution_history::AppAttributionHistory;
    Arc::new(Presentation::Legacy(match result {
        Ok(payload) => {
            #[cfg(test)]
            measurement::payload(metric.panel_id(), &payload);
            AppAttributionHistory::prepare(metric, &payload, selection)
        }
        Err(error) => {
            AppAttributionHistory::Unavailable(crate::bounded::bounded(&error.to_string(), 512))
        }
    }))
}

fn reader_overview_app_histories(session: &LiveSession, snapshot: &mut Snapshot) {
    reader_overview_app_histories_result(session.app_attribution_histories(), snapshot);
}

fn reader_overview_app_histories_result(
    result: persistence::Result<Box<viewer::AppAttributionHistories>>,
    snapshot: &mut Snapshot,
) {
    use crate::live_app_attribution_history::{AppAttributionHistory, Metric};
    use crate::live_overview_app_histories::OverviewAppHistories;
    let histories = match result {
        Ok(histories) => histories,
        Err(error) => {
            let unavailable = Arc::new(Presentation::Legacy(AppAttributionHistory::Unavailable(
                crate::bounded::bounded(&error.to_string(), 512),
            )));
            snapshot.overview_app_histories = Some(Arc::new(OverviewAppHistories {
                cpu: Arc::clone(&unavailable),
                power: Arc::clone(&unavailable),
                disk: unavailable,
            }));
            return;
        }
    };

    snapshot.overview_app_histories = Some(Arc::new(OverviewAppHistories {
        cpu: reader_app_attribution_result(histories.cpu, &snapshot.selection, Metric::Cpu),
        power: reader_app_attribution_result(histories.power, &snapshot.selection, Metric::Power),
        disk: reader_app_attribution_result(histories.disk, &snapshot.selection, Metric::Disk),
    }));
}

fn reader_resident_history(session: &LiveSession, snapshot: &mut Snapshot) {
    let history = match session.app_resident_history() {
        Ok(payload) => {
            #[cfg(test)]
            measurement::payload("resident_history", &payload);
            crate::live_resident_history::ResidentHistory::prepare(&payload, &snapshot.selection)
        }
        Err(error) => crate::live_resident_history::ResidentHistory::Unavailable(
            crate::bounded::bounded(&error.to_string(), 512),
        ),
    };
    snapshot.resident_history = Some(Arc::new(Presentation::Legacy(history)));
}

fn reader_cpu_history(
    session: &mut LiveSession,
    request: &mut Request,
    snapshot: &mut Snapshot,
) -> Result<(), String> {
    let total = snapshot
        .cpu_detail
        .as_ref()
        .ok_or("Missing selected CPU detail")?
        .cpus
        .len();
    let offset = usize::try_from(request.cpu_offset).map_err(|error| error.to_string())?;
    if offset >= total {
        request.cpu_offset = 0;
    }
    let payload = session
        .cpu_history(request.cpu_offset)
        .map_err(|error| error.to_string())?;
    #[cfg(test)]
    measurement::payload("cpu_history", &payload);
    snapshot.cpu_history = Some(Arc::new(Presentation::Legacy(
        crate::live_cpu_history::CPUHistory::decode(payload, &snapshot.selection)?,
    )));

    Ok(())
}

fn reader_apps(
    session: &LiveSession,
    request: &mut Request,
    context: Context,
    histories: Histories,
    snapshot: &mut Snapshot,
) -> Result<(), String> {
    // The Apps page ranks no App, so it never reads its histories early, and reads its App's
    // history and process history only in a step that reads them all.
    assert!(matches!(histories, Histories::Read | Histories::Defer));
    let apps = reader_apps_page(session, request.apps_offset)?;
    identity_validate(&apps["selected"], &snapshot.selection["selected"])?;
    reader_apps_remember(request, &apps)?;
    if let Some(key) = &request.app {
        let kind = app_key_kind(&key.kind)?;
        let bytes = app_key_bytes(&key.bytes_hex)?;
        let detail = clamped_page(request.members_offset, |offset| {
            session
                .app_detail(kind, &bytes, offset)
                .map_err(|error| error.to_string())
        })?;
        if !detail.is_null() {
            identity_validate(&detail["selected"], &snapshot.selection["selected"])?;
        }
        if context != Context::Keep {
            if histories == Histories::Read {
                let history = session
                    .app_history(kind, &bytes)
                    .map_err(|error| error.to_string())?;
                identity_validate(&history["selected"], &snapshot.selection["selected"])?;
                snapshot.history = Some(Presentation::Legacy(history));
            }
        }
        snapshot.detail = Some(Presentation::Legacy(detail));
    }
    if request.load_process_history {
        if histories == Histories::Read {
            reader_process_history(session, request, snapshot);
        }
    }
    snapshot.apps = Some(Presentation::Legacy(apps));

    Ok(())
}

fn reader_process_history(session: &LiveSession, request: &Request, snapshot: &mut Snapshot) {
    use crate::live_process_history::ProcessHistory;
    let read = || -> Result<ProcessHistory, String> {
        let Some(filter) = request.executable.as_deref() else {
            let key = request.app.as_ref().ok_or("Selected App unavailable")?;
            let kind = app_key_kind(&key.kind)?;
            let bytes = app_key_bytes(&key.bytes_hex)?;
            let payload = session
                .app_process_groups_history(kind, &bytes)
                .map_err(|error| error.to_string())?;

            return Ok(ProcessHistory::prepare_all(
                payload,
                request,
                &snapshot.selection,
            ));
        };
        let name = crate::live_process_history::name_bytes(filter)?;
        let Some(name) = name else {
            return Err(ProcessHistory::filter_reason(Some(filter))
                .unwrap_or("Named process history unavailable")
                .into());
        };

        let key = request.app.as_ref().ok_or("Selected App unavailable")?;
        let kind = app_key_kind(&key.kind)?;
        let bytes = app_key_bytes(&key.bytes_hex)?;
        let payload = session
            .app_process_history(kind, &bytes, &name)
            .map_err(|error| error.to_string())?;
        Ok(ProcessHistory::prepare(
            payload,
            request,
            &snapshot.selection,
        ))
    };
    let history = match read() {
        Ok(history) => history,
        Err(error) => ProcessHistory::Unavailable(crate::bounded::bounded(&error, 512)),
    };
    snapshot.process_history = Some(Arc::new(Presentation::Legacy(history)));
}

fn reader_apps_remember(request: &mut Request, apps: &Value) -> Result<(), String> {
    // Choosing the default once keeps its captured key stable through reordering and exit.
    if request.app.is_none() {
        request.app = app_first_key(apps)?;
    }
    Ok(())
}

fn reader_apps_page(session: &LiveSession, offset: u32) -> Result<Value, String> {
    clamped_page(offset, |offset| {
        session.apps_page(offset).map_err(|error| error.to_string())
    })
}

/// The page `read` gives at `requested`, or its first page where `requested` lies past the
/// end. A null page, the detail of an App absent from its second, has no end.
pub(crate) fn clamped_page(
    requested: u32,
    read: impl Fn(u32) -> Result<Value, String>,
) -> Result<Value, String> {
    let first = read(0)?;
    if first.is_null() {
        return Ok(first);
    }

    let offset = page_offset(u64::from(requested), &first["page"]["total"])?;
    if offset == 0 {
        return Ok(first);
    }
    read(u32::try_from(offset).map_err(|error| error.to_string())?)
}

pub(crate) fn clamped_presentation_page(
    requested: u32,
    read: impl Fn(u32) -> Result<Presentation<Value>, String>,
) -> Result<Presentation<Value>, String> {
    let first = read(0)?;
    if first.is_null() {
        return Ok(first);
    }
    let offset = page_offset(u64::from(requested), &first["page"]["total"])?;
    if offset == 0 {
        return Ok(first);
    }
    drop(first);

    read(u32::try_from(offset).map_err(|error| error.to_string())?)
}

fn page_offset(requested: u64, total: &Value) -> Result<u64, String> {
    let total = total.as_u64().ok_or("Missing page total")?;
    if requested < total {
        Ok(requested)
    } else {
        Ok(0)
    }
}

fn selection_alternative(selection: &Value, identity: &Value) -> Result<usize, String> {
    let target = identity_signature(identity)?;
    let alternatives = selection["alternatives"]
        .as_array()
        .ok_or_else(|| "Selection alternatives are missing".to_owned())?;
    if alternatives.len() > ALTERNATIVES_MAX {
        return Err("Selection alternatives exceed the bound".to_owned());
    }
    for (index, candidate) in alternatives.iter().enumerate() {
        if identity_signature(candidate)? == target {
            return Ok(index);
        }
    }

    Err("The selected observation is no longer available".to_owned())
}

pub(crate) fn identity_validate(observed: &Value, selected: &Value) -> Result<(), String> {
    if identity_signature(observed)? != identity_signature(selected)? {
        return Err("Live payload does not match the selected observation".to_owned());
    }

    Ok(())
}

pub(crate) fn identity_signature(value: &Value) -> Result<(String, String, u64), String> {
    let publication = identity_publication(value)?;
    let (run, boot) = identity_run_boot(value)?;

    Ok((run, boot, publication))
}

/// The run and boot `value` names, which an identity of a reading of the files names too, though
/// it names no publication.
pub(crate) fn identity_run_boot(value: &Value) -> Result<(String, String), String> {
    let stamp = match value.get("stamp") {
        Some(stamp) => stamp,
        None => value,
    };

    Ok((
        identity_text(&stamp["run"])?,
        identity_text(&stamp["boot"])?,
    ))
}

pub(crate) fn identity_publication(value: &Value) -> Result<u64, String> {
    let stamp = match value.get("stamp") {
        Some(stamp) => stamp,
        None => value,
    };

    match &stamp["publication"] {
        Value::String(text) => text.parse::<u64>().map_err(|error| error.to_string()),
        value => value
            .as_u64()
            .ok_or_else(|| "Missing observation publication".to_owned()),
    }
}

fn identity_text(value: &Value) -> Result<String, String> {
    if let Some(text) = value.as_str() {
        if text.len() == 32 {
            if text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Ok(text.to_ascii_lowercase());
            }
        }
        return Err("Invalid observation identity".to_owned());
    }
    let parts = value
        .as_array()
        .ok_or_else(|| "Missing observation identity".to_owned())?;
    if parts.len() != 2 {
        return Err("Invalid observation identity words".to_owned());
    }
    let first = identity_word(&parts[0])?;
    let second = identity_word(&parts[1])?;

    Ok(format!("{first:016x}{second:016x}"))
}

fn identity_word(value: &Value) -> Result<u64, String> {
    match value {
        Value::String(text) => text.parse::<u64>().map_err(|error| error.to_string()),
        value => value
            .as_u64()
            .ok_or_else(|| "Invalid observation identity word".to_owned()),
    }
}

fn app_first_key(apps: &Value) -> Result<Option<AppKey>, String> {
    let apps = apps["apps"]
        .as_array()
        .ok_or_else(|| "Missing live App rows".to_owned())?;
    if apps.len() > PAGE_APPS_MAX {
        return Err("Live App page exceeds the row bound".to_owned());
    }
    let Some(app) = apps.first() else {
        return Ok(None);
    };
    let kind = app["key"]["kind"]
        .as_str()
        .ok_or_else(|| "Missing App key kind".to_owned())?;
    let bytes = app["key"]["bytes_hex"]
        .as_str()
        .ok_or_else(|| "Missing App key bytes".to_owned())?;

    Ok(Some(AppKey {
        kind: kind.to_owned(),
        bytes_hex: bytes.to_owned(),
    }))
}

pub(crate) fn app_key_kind(kind: &str) -> Result<KeyKind, String> {
    match kind {
        "bundle" => Ok(KeyKind::Bundle),
        "executable" => Ok(KeyKind::Executable),
        _ => Err("Invalid live App key kind".to_owned()),
    }
}

pub(crate) fn app_key_bytes(text: &str) -> Result<Vec<u8>, String> {
    if text.len() > APP_KEY_BYTES_MAX * 2 {
        return Err("Live App key exceeds the byte bound".to_owned());
    }
    if !text.len().is_multiple_of(2) {
        return Err("Live App key has an incomplete hexadecimal byte".to_owned());
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().as_chunks::<2>().0 {
        let high = char::from(pair[0]).to_digit(16);
        let low = char::from(pair[1]).to_digit(16);
        match (high, low) {
            (Some(high), Some(low)) => {
                bytes.push(u8::try_from(high * 16 + low).map_err(|error| error.to_string())?);
            }
            _ => return Err("Live App key contains a non-hexadecimal byte".to_owned()),
        }
    }

    Ok(bytes)
}

fn request_validate(request: &Request) -> Result<(), String> {
    if let Some(filter) = &request.executable {
        drop(crate::live_process_history::name_bytes(filter)?);
    }
    if !request.cpu_offset.is_multiple_of(32) {
        return Err("Logical CPU history offset must be a page of 32".into());
    }

    if request.cpu_offset >= 1024 {
        return Err("Logical CPU history offset exceeds the CPU domain".into());
    }

    if !matches!(
        request.route.as_str(),
        "overview"
            | "cpu"
            | "apps"
            | "memory"
            | "gpu"
            | "energy"
            | "network"
            | "storage"
            | "battery"
            | "computer"
            | "self"
    ) {
        return Err("Unknown live route".to_owned());
    }
    if let Some(identity) = &request.identity {
        identity_signature(identity)?;
        if identity.to_string().len() > 4096 {
            return Err("Live observation identity exceeds the byte bound".to_owned());
        }
    }
    if let Some(key) = &request.app {
        app_key_kind(&key.kind)?;
        app_key_bytes(&key.bytes_hex)?;
    }

    Ok(())
}

#[cfg(test)]
#[path = "live_app_key_tests.rs"]
pub(crate) mod app_key_tests;

#[cfg(test)]
#[path = "live_source_measurement.rs"]
pub(crate) mod measurement;

#[cfg(test)]
#[path = "live_source_tests.rs"]
pub(crate) mod tests;
