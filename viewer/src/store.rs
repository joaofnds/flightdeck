//! The readings the live window draws, held for the app's life. The store thread writes them
//! into buffers allocated when the store starts, and the main thread reads them through a View
//! that never changes while it holds it.

mod apps;
mod attribution;
mod block;
mod buffers;
mod cohorts;
mod context_cpu;
mod context_response;
mod coverage;
mod key_order;
mod machine_stretch;
mod native;
mod native_acceptance;
mod packing;
mod payload;
mod query;
mod recording;
mod refusals;
mod response;
mod ring;
mod sampled;
mod second;
mod selection;
mod stretch;
mod view_cpu;

#[cfg(test)]
#[path = "store/startup_tests.rs"]
mod startup_tests;

/// A store a test of this crate or of the desktop takes seconds into one at a time.
#[cfg(any(test, feature = "fixtures"))]
pub mod chart_fixture;

#[cfg(test)]
mod activity_tests;

#[cfg(test)]
#[cfg(feature = "read-benchmark")]
mod read_benchmark_tests;

#[cfg(test)]
mod resume_tests;

#[cfg(test)]
mod expiry_tests;

#[cfg(test)]
mod reconciliation_tests;

#[cfg(test)]
mod retention_tests;

#[cfg(test)]
mod stretch_tests;

#[cfg(test)]
mod launch_view_tests;

#[cfg(test)]
mod catch_up_refusal_tests;

#[cfg(test)]
mod refused_turn_tests;

#[cfg(test)]
mod launch_refusal_tests;

#[cfg(test)]
mod refusal_settle_tests;

use std::io;
use std::mem;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use crate::byte_budget::{ByteBudget, ByteReservation};
pub use crate::cpu_history::{
    CpuDetail, CpuHistory, CpuHistoryIdentity, CpuHistoryObservation, CpuHistoryRow,
};
pub use apps::{APPS_PER_SECOND_MAX, AppRow, AppRows, AppsSecond, Missing};
pub use attribution::{
    Attribution, AttributionReading, COHORT_MAX, Completeness, OtherReading, Resident,
    ResidentOther, Totals,
};
use block::Block;
pub(in crate::store) use block::BlockSeconds;
pub use block::{AppAt, AppsCursor, AppsSpan, Processes, Second, Seconds};
pub use buffers::{Buffers, Mailbox, Span, Waker};
pub use cohorts::{Cohorts, Leaders, Readings, WallSeconds};
pub use machine_stretch::{
    Category, FAN_CHANNELS_MAX, Gauge, MachinePlace, MachineStretch, Rate, pressure_level,
};
pub use model::summary::{Extreme, Highest};
pub use native::AppMetadata;
pub use payload::packed::KeptPlain;
pub use payload::{AppDetails, Payload, ProcessAt, ProcessName, ProcessRow};
pub use query::{
    ANSWER_BUDGET_REFUSED, HistoryError, HistoryResult, QueryContext, QueryHandle, QueryKey,
    QueryNeedsLoad, QueryOutcome, QueryReadiness, QueryReply, QueryRequest, QuerySecond,
    QuerySelection, QuerySubmitError, QueryToken, QueryUnavailable, SourceGeneration,
};
pub use response::{ChartPoints, ContextPart, ContextParts, ContextRanks, RankedSeconds, Response};
pub use sampled::{SampledRank, SampledRanking, SampledRanks, SampledSecond};
pub(crate) use second::reading_at;
pub use second::{
    BatterySecond, CompleteMachine, CompleteMachineState, CpuCounter, CpuInterval, CpuPrevious,
    CpuReading, MachineAdmission, MachineCaptureError, MachineSecond, MemoryRate, MemorySecond,
    NetworkRate, PointRate, Reading, StorageRate, Traffic, readings,
};
pub use stretch::AppsStretch;
pub use view_cpu::LogicalCpus;

use apps::TickApps;
use collector::ring::{Identity, RunIdentity};
use native::NativeRead;
use native_acceptance::{make_ring, read_native};
use persistence::retention::Reader;
use refusals::{Attempt, Refusals};
use ring::Ring;
use stretch::Stretches;

use crate::apps::Stamp;
use crate::cancellation::{Cancellation, Operation};
use crate::live::resident_history::{Interval, consecutive};
use crate::live_app_response::Observation;
use crate::session::EARLIER_STRIDE_SECONDS;

#[cfg(test)]
#[path = "store_tests.rs"]
pub(crate) mod tests;

/// The seconds the store holds: the sixteen minutes a live chart draws a second apart, and
/// the two minutes the collector has not sealed yet.
const SECONDS_MAX: usize = 1_080;

/// The seconds the store takes on buffers it already has while a View the main thread holds keeps
/// the span's. Past them each second taken or installed makes a new buffer in an old one's slot,
/// so a View or a query context held longer, as a hold or a Primary is, stops nothing, and the
/// store holds at most this many buffers and the seconds that View or context keeps.
const SECONDS_HELD_MAX: usize = 64;

/// The older seconds of the loaded hour the store holds, one in every stretch of
/// `EARLIER_STRIDE_SECONDS` past the live span: the hour and its lead-in, 3,660 seconds, less the
/// live span's 1,080, is 258 stretches, and the stretch the live span cuts into is one more.
const EARLIER_MAX: usize = 259;

/// The older seconds the store takes on buffers it already has while a View the main thread holds
/// keeps theirs. The live span lets go of `SECONDS_HELD_MAX` seconds in that time, which start at
/// most eight stretches. The pass that ranks the older seconds a launch sampled unread rewrites
/// up to `EARLIER_MAX` of them while the launch's first View holds them all, and each one past
/// these buffers is made new in the slot of the buffer written longest ago, so the count of
/// buffers never grows.
const EARLIER_HELD_MAX: usize = 8;

/// The closed stretches of `EARLIER_STRIDE_SECONDS` the store holds Apps of: the stretches of
/// the older seconds, and the 108 of the live span's 1,080 seconds, so with the open stretch
/// they hold at least the hour and its lead-in, 3,660 seconds.
const STRETCHES_MAX: usize = EARLIER_MAX + SECONDS_MAX / 10;

/// The closed stretches the store takes on buffers it already has while a View the main thread
/// holds keeps theirs. The store takes `SECONDS_HELD_MAX` seconds in that time, which close at most
/// eight stretches where they follow one another.
const STRETCHES_HELD_MAX: usize = EARLIER_HELD_MAX;

const _: () = {
    assert!(EARLIER_STRIDE_SECONDS == 10);
    assert!(SECONDS_MAX.is_multiple_of(10));
    assert!(STRETCHES_MAX * 10 >= 3_660);
};

/// What the app's Store may hold of readings and of the responses the window shows. A held View
/// keeps a span apart from the one the Store goes on filling, and the window's two contexts come on
/// top. A return that loads the hour six minutes at once over the hour it holds reached 546 MB with
/// about 860 processes, and one that runs short of this reads the hour one minute at a time. A
/// Store this refuses what it must read next tells the pages, and reads it again once as many
/// bytes as the refused charge asked for came free. The older tail a page's selection carries is
/// charged to no budget, since it comes from the saved minutes through the page's own session.
pub const BYTES_MAX: usize = 1024 * 1024 * 1024;

/// The Views the store writes: the one in the mailbox, the one the main thread draws, the one
/// it takes in place of that, and one to write.
const VIEWS_MAX: usize = 4;

/// The longest sleep between steps. Native startup decoding can take longer to finish after
/// cancellation, so this is not a shutdown deadline.
const WAIT: Duration = Duration::from_millis(100);

/// The rest between attempts to start on a recording that refused, each of which reads it again.
const STARTUP_RETRY_WAIT: Duration = Duration::from_secs(1);

/// The wait on the ring of a store with nothing to do until the ring publishes, which a
/// publication ends, so a store that follows a ring that publishes steps once a publication. It
/// is the longest a steady store goes before it looks for a new run, not the collector's tick
/// period, so a tick later than this, or a slower tick setting, costs one empty turn and one look
/// at the runs registry, as a quiet ring does.
const STEADY_WAIT: Duration = Duration::from_millis(1_100);

/// How long a store goes without a request before it may wait long, so a page the worker reads
/// about once a second keeps the store's short wait.
const QUIET_BEFORE_STEADY: Duration = Duration::from_secs(2);

/// The pause between a stop's wakes of a steady store's ring.
const STOP_WAKE_INTERVAL: Duration = Duration::from_millis(5);

/// The stop's wakes of the ring, which last longer than a steady wait, so a stop ends however
/// many of them are lost.
const STOP_WAKES_MAX: u32 = 400;

// A store that is not steady looks for a collector started again at least once a second.
const _: () = assert!(WAIT.saturating_mul(ring::FOLLOW_STEPS).as_millis() <= 1_000);
// A steady store looks for one once its ring is quiet for longer than the collector's default
// tick of one second, so a tick a little late is not read as a quiet ring.
const _: () = assert!(STEADY_WAIT.as_millis() > 1_000);
const _: () = assert!(WAIT.as_millis() < STEADY_WAIT.as_millis());
const _: () = assert!(
    STOP_WAKE_INTERVAL
        .saturating_mul(STOP_WAKES_MAX)
        .as_millis()
        > STEADY_WAIT.as_millis()
);

/// The steps of the store thread, which it never reaches, since it steps until the app quits.
const STEPS_MAX: u64 = u64::MAX;

/// What the store held at one step, which never changes while the main thread holds it.
pub struct View {
    /// Higher in each View than in the one before, since the store writes each View's buffer
    /// again.
    pub version: u64,
    /// The seconds of the live span, every second the store holds of the newest 18 minutes,
    /// oldest first.
    pub seconds: Vec<Arc<MachineSecond>>,
    /// Each App's totals at each second of `seconds`, in the same order, in the store's blocks.
    pub apps: AppsSpan,
    /// The older seconds of the loaded hour, before `seconds`, oldest first.
    pub earlier: Vec<Arc<MachineSecond>>,
    /// Each App's readings added up over each stretch of `EARLIER_STRIDE_SECONDS` of the loaded
    /// hour, oldest first, but the stretch of the newest second, which later seconds may add to.
    pub stretches: Vec<Arc<AppsStretch>>,
    /// The hover payloads of `earlier`, in the same order.
    pub sampled: Vec<Arc<SampledSecond>>,
    /// Whether the launch has taken in the App rows of every second of the live span, the rankings
    /// of `sampled` and the Apps of the stretches, all of which its first View holds from the App
    /// parts of the sealed minutes. The processes of the live span's seconds arrive in later
    /// Views. A launch that holds a second of the live span whose minute was sealed without its
    /// App parts says its Apps are loaded only once it has derived them from that minute's
    /// processes, since the window would draw such a second as one whose Apps are unavailable.
    pub apps_loaded: bool,
    /// Why the store could not read the recording at its last step.
    pub failure: Option<Failure>,
    /// Why the store holds less of the loaded hour than the recording sealed when it started.
    pub left_out: Option<Failure>,
    /// The latest validated ring generation is caught up without an unexplained publication gap.
    /// This does not certify sealed-history coverage, retained context or complete App payloads.
    pub ring_complete: bool,
    /// Greatest wall time of a full-detail reading evicted since the last load reset.
    /// This does not certify checked history or complete payloads; older Views may still own it.
    pub full_detail_evicted_through_ns: Option<u64>,
}

impl View {
    /// What the App charts choose their Apps over: each second the View holds one by one and its
    /// closed stretches.
    #[must_use]
    pub fn readings(&self) -> Readings<'_> {
        Readings {
            seconds: &self.seconds,
            apps: &self.apps,
            stretches: &self.stretches,
        }
    }

    /// Exact identities at this wall second, ordered by wall time, run and publication.
    #[must_use]
    pub fn alternatives(&self, second: u64) -> Vec<Observation> {
        let mut observations: Vec<_> = self
            .apps
            .seconds()
            .filter_map(Second::observation)
            .filter(|observation| {
                observation.wall_ns.map(|wall| wall / 1_000_000_000) == Some(second)
            })
            .collect();
        observations.sort_by(selection::compare);
        observations
    }

    /// Finds the publication only when its recording, identity and every stored clock agree.
    #[must_use]
    pub fn observation(&self, observation: &Observation) -> Option<Second<'_>> {
        self.apps
            .seconds()
            .find(|apps| apps.observation().as_ref() == Some(observation))
    }
}

/// Why the store could not read the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The recording's identity could not be read, as before the collector ever ran.
    Recording(io::ErrorKind),
    /// The recording's register of runs could not be read.
    Registry(io::ErrorKind),
    /// The newest run belongs to another recording.
    ForeignRecording,
    /// The newest run's ring belongs to another run than the register names.
    ChangedIdentity,
    /// The newest run's ring maps more memory than the store reads.
    MappingSize,
    /// The ring could not be opened, read or waited on.
    Ring(io::ErrorKind),
    /// The ring's shape asks for buffers the store does not size.
    TickShape,
    /// The shared native workspace reservation could not be admitted.
    Budget,
    /// The recording's sealed minutes could not be listed.
    Commits(io::ErrorKind),
    /// A sealed minute did not show it committed or did not decode, so its seconds are missing.
    Refused,
    /// A thread to decode sealed minutes could not start, so the seconds of its minutes are
    /// missing.
    Loader(io::ErrorKind),
}

/// The store thread, and the main thread's way to its Views. Dropping the store stops its
/// thread.
pub struct Store {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    mailbox: Mailbox<View>,
    queries: query::Queries,
    stop: AtomicBool,
    active: AtomicBool,
    catch_up: AtomicBool,
    catching_up: AtomicBool,
    paused: AtomicBool,
    cancellation: Arc<Cancellation>,
    /// How many turns the startup has taken, which a test reads to see it rest between them.
    #[cfg(test)]
    startup_turns: std::sync::atomic::AtomicU64,
    /// How many times the startup let go of what it took in to start again on the recording.
    #[cfg(test)]
    startup_restarts: std::sync::atomic::AtomicU64,
    /// How many turns the store has taken once started, which a test reads to see it rest.
    #[cfg(test)]
    run_turns: std::sync::atomic::AtomicU64,
}

impl Shared {
    /// The state every Store starts in, active and catching up.
    #[cfg(test)]
    fn starting() -> Self {
        Self::starting_reading(Arc::new(AtomicBool::new(false)))
    }

    /// As `starting`, with queries whose askers read `budget_refused`, the flag of the Store's
    /// refused attempts.
    fn starting_reading(budget_refused: Arc<AtomicBool>) -> Self {
        Self {
            mailbox: Mailbox::new(),
            queries: query::Queries::reading_refusals(budget_refused),
            stop: AtomicBool::new(false),
            active: AtomicBool::new(true),
            catch_up: AtomicBool::new(false),
            catching_up: AtomicBool::new(true),
            paused: AtomicBool::new(false),
            cancellation: Arc::new(Cancellation::default()),
            #[cfg(test)]
            startup_turns: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            startup_restarts: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            run_turns: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Records whether the window shows, and says whether that changed.
    fn set_active(&self, active: bool) -> bool {
        if self.active.swap(active, Ordering::AcqRel) == active {
            return false;
        }

        // A hide asks for the catch-up, so that no View is taken while the window is hidden. A
        // show asks again, since a turn that had read `active` before the hide landed answers
        // the hide's request while hidden, and the show would then wait for the next reading.
        self.catching_up.store(true, Ordering::Release);
        self.catch_up.store(true, Ordering::Release);
        true
    }

    /// Whether a catch-up or a View the store handed over awaits the window's next step.
    fn pending(&self) -> bool {
        if self.catch_up.load(Ordering::Acquire) {
            return true;
        }
        if self.catching_up.load(Ordering::Acquire) {
            return true;
        }

        self.mailbox.pending()
    }

    /// The View the store handed over since the last take, or `None` when it handed over none
    /// or is handing one over now.
    fn take(&self) -> Option<Arc<View>> {
        if self.catch_up.load(Ordering::Acquire) {
            return None;
        }
        if self.catching_up.load(Ordering::Acquire) {
            return None;
        }

        self.mailbox.take()
    }
}

impl Store {
    /// Starts the store thread over the recording at `root`, with the app's budget.
    #[cfg(test)]
    pub(crate) fn start(root: &Path) -> io::Result<Self> {
        Self::start_with_payload(root, BYTES_MAX)
    }

    /// Starts a store of full process and App payloads with an explicit retained-byte budget.
    pub fn start_with_payload(root: &Path, bytes_max: usize) -> io::Result<Self> {
        Self::start_with_budget(root, Arc::new(ByteBudget::new(bytes_max)))
    }

    /// Shares reservations with the caller's loader inputs, decoded work and retained results.
    pub fn start_with_budget(root: &Path, budget: Arc<ByteBudget>) -> io::Result<Self> {
        let root = root.to_owned();
        let (store_end, packing_end) =
            packing::pair(Arc::clone(&budget), payload::packed::APP_ROWS_PACKED_SHARE);
        let mut held = Held::new(root.clone(), budget, store_end);
        let shared = Arc::new(Shared::starting_reading(held.refusals.shown()));
        let operation = Arc::clone(&shared.cancellation)
            .operation(0)
            .map_err(io::Error::other)?;

        let thread_shared = Arc::clone(&shared);
        let observation =
            persistence::work::ingestion::inherit(persistence::work::ingestion::Producer::Store);
        let thread = thread::Builder::new()
            .name(String::from("flightdeck-store"))
            .spawn(move || {
                let packing = match packing_end.start(thread::current()) {
                    Ok(packing) => packing,
                    Err(error) => {
                        thread_shared.queries.close();
                        eprintln!("flightdeck packing thread: {error}");
                        return;
                    }
                };
                let observation = observation.enter();
                // A ring's mapping stays on the thread that maps it.
                let mut ring = make_ring(&root, &held.payload_budget);
                let started =
                    startup_staged(&root, &mut held, &mut ring, &thread_shared, &operation);
                if let Err(error) = started {
                    thread_shared.queries.close();
                    eprintln!("flightdeck store startup: {error}");
                } else {
                    run(&root, &mut held, &mut ring, &thread_shared, &operation);
                    thread_shared.queries.close();
                }
                drop(observation);
                // The store's end of the queues goes with what the store holds, which ends the
                // packing thread's loop.
                drop(ring);
                drop(held);
                if let Err(panic) = packing.join() {
                    std::panic::resume_unwind(panic);
                }
            })?;

        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Pauses between bounded reads while hidden, or wakes the thread to reconcile on show.
    pub fn set_active(&self, active: bool) {
        if !self.shared.set_active(active) {
            return;
        }

        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
        // A steady store waits on its ring, which the unpark does not end. A hide leaves that
        // wait to run, since a wake of the ring would wake its other readers too, so a hidden
        // steady store parks at the end of its wait, within `STEADY_WAIT`, as the turn after the
        // wait parks before it steps. A show ends the wait, since the hide dropped the window's
        // View and the window shows nothing until the store hands over the next.
        if active {
            self.shared.queries.wake_steady_store();
        }
    }

    /// Whether the store is in its steady wait.
    #[cfg(test)]
    pub(crate) fn steady_waiting(&self) -> bool {
        self.shared.queries.steady_waiting()
    }

    /// How many turns the startup has taken.
    #[cfg(test)]
    pub(crate) fn startup_turns(&self) -> u64 {
        self.shared.startup_turns.load(Ordering::Acquire)
    }

    /// How many times the startup let go of what it took in to start again.
    #[cfg(test)]
    pub(crate) fn startup_restarts(&self) -> u64 {
        self.shared.startup_restarts.load(Ordering::Acquire)
    }

    /// How many turns the store has taken once started.
    #[cfg(test)]
    pub(crate) fn run_turns(&self) -> u64 {
        self.shared.run_turns.load(Ordering::Acquire)
    }

    /// Whether the store's byte budget refused what it must read next.
    #[must_use]
    pub fn budget_refused(&self) -> bool {
        self.shared.queries.budget_refused()
    }

    /// Whether the store has finished its in-flight read and parked without polling.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Whether the window currently requests live ingestion.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.shared.active.load(Ordering::Acquire)
    }

    /// Whether catch-up or a published View still awaits the window's next step.
    #[must_use]
    pub fn pending(&self) -> bool {
        if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return false;
        }

        self.shared.pending()
    }

    /// Wakes the main thread through `waker`, in place of any waker before it, each time the
    /// store hands it a View.
    pub fn wake_with(&self, waker: Waker) {
        self.shared.mailbox.wake_with(waker);
    }

    /// The View the store handed over since the last take, or `None` when it handed over none
    /// or is handing one over now.
    #[must_use]
    pub fn take(&self) -> Option<Arc<View>> {
        self.shared.take()
    }

    /// An independent source-free query mailbox.
    #[must_use]
    pub fn query_handle(&self) -> QueryHandle {
        let thread = self
            .thread
            .as_ref()
            .unwrap_or_else(|| unreachable!("only dropping the store takes its thread"));

        self.shared.queries.handle(thread.thread().clone())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Err(error) = self.shared.cancellation.cancel() {
            eprintln!("flightdeck store cancellation: {error}");
        }
        let Some(thread) = self.thread.take() else {
            unreachable!("only dropping the store takes its thread");
        };

        thread.thread().unpark();
        // A steady store waits on its ring, which an unpark does not end, and a wake that lands
        // before the thread sleeps in the kernel is lost, so the stop wakes the ring until the
        // thread has finished, and only while the store is in its steady wait, so a stop of a
        // store that is not wakes no other reader. The ring's other reader, the persister, looks
        // and waits again.
        for _ in 0..STOP_WAKES_MAX {
            self.shared.queries.wake_steady_store();
            if thread.is_finished() {
                break;
            }
            thread::sleep(STOP_WAKE_INTERVAL);
        }
        if let Err(panic) = thread.join() {
            if !thread::panicking() {
                std::panic::resume_unwind(panic);
            }
        }
    }
}

/// What the store thread holds between steps.
struct Held {
    /// The reader of the recording's retention records, which say what the store may hold, a
    /// reader of no recording in a test of the store's own bounds.
    retention: Reader,
    startup: StartupState,
    checked_catalog: Option<recording::CheckedCatalog>,
    source_generation: u64,
    source_status: Option<ring::Status>,
    /// Whether a refresh may go on from the store's newest second rather than read the hour again,
    /// as `resumes_from_newest_leaving_out` says.
    resumes_from_newest: bool,
    ring_complete: bool,
    full_detail_evicted_through_ns: Option<u64>,
    payload_budget: Arc<ByteBudget>,
    sampled: Span<SampledSecond>,
    span: Span<MachineSecond>,
    /// Each App's totals at each second of `span`, in the same order.
    apps: block::BlockSpan,
    earlier: Span<MachineSecond>,
    /// Each App's readings added up over each stretch of the seconds of `earlier` and `span`.
    stretches: Stretches,
    /// The run and publication of the newest second taken in.
    newest: Option<Newest>,
    views: Buffers<View>,
    version: u64,
    failure: Option<Failure>,
    left_out: Option<Failure>,
    /// The attempts the budget refused, which `reset` keeps, since an attempt it refused before a
    /// reset asks for the same bytes after it.
    refusals: Refusals,
    /// Whether the store holds what no View it handed over shows.
    unpublished: bool,
}

#[derive(Clone, Copy)]
struct Newest {
    run: RunIdentity,
    publication: u64,
    segment: u64,
}

impl Newest {
    /// The newest second of a store whose newest second was `newest` once it takes `second` of
    /// run `run` in.
    fn after(newest: Option<&Self>, run: &RunIdentity, second: &MachineSecond) -> Self {
        Self {
            run: *run,
            publication: second.publication,
            segment: segment(newest, run, second),
        }
    }

    /// Whether a store whose newest second is `self` took `second` of run `run` in already.
    fn holds(&self, run: &RunIdentity, second: &MachineSecond) -> bool {
        Published::of(&self.run, self.publication).holds(&Published::of(run, second.publication))
    }
}

/// A second by the run that published it and its publication in that run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Published {
    run: RunIdentity,
    publication: u64,
}

impl Published {
    fn of(run: &RunIdentity, publication: u64) -> Self {
        Self {
            run: *run,
            publication,
        }
    }

    /// Whether a store whose newest second is `self` took `second` in already, as a second of the
    /// same run no newer than it. Every walk through the seconds a store took in asks this, so
    /// it skips the seconds the store skipped.
    fn holds(&self, second: &Self) -> bool {
        if self.run != second.run {
            return false;
        }

        second.publication <= self.publication
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupState {
    Loading,
    Primary,
    Complete,
}

impl Held {
    /// The run and publication of the newest second the store took in.
    fn newest_published(&self) -> Option<Published> {
        self.newest
            .map(|newest| Published::of(&newest.run, newest.publication))
    }
}

impl Held {
    /// A store with no recording behind it, where no retention period applies.
    #[cfg(test)]
    fn without_recording() -> Self {
        Self::without_recording_with_payload(Arc::new(ByteBudget::new(BYTES_MAX)))
    }

    /// As `without_recording`, for a store that holds samples under `budget`.
    #[cfg(test)]
    fn without_recording_with_payload(budget: Arc<ByteBudget>) -> Self {
        Self::keeping_packing_end(PathBuf::new(), budget)
    }

    /// A store with no recording behind it, for samples under `budget`, whose blocks the
    /// packing thread packs on a thread of its own, which wakes the test's thread with each
    /// answer and ends once the store is gone.
    #[cfg(test)]
    fn with_packing_thread(budget: Arc<ByteBudget>) -> Self {
        let (store_end, packing_end) =
            packing::pair(Arc::clone(&budget), payload::packed::APP_ROWS_PACKED_ALWAYS);
        // The thread ends once the store's end is gone, so the test lets go of its handle.
        drop(packing_end.start(thread::current()).unwrap());

        Self::new(PathBuf::new(), budget, store_end)
    }

    /// A store as `new` makes it, which keeps the packing thread's end for the test to run.
    #[cfg(test)]
    fn keeping_packing_end(root: PathBuf, budget: Arc<ByteBudget>) -> Self {
        let (store_end, packing_end) =
            packing::pair(Arc::clone(&budget), payload::packed::APP_ROWS_PACKED_ALWAYS);
        let mut held = Self::new(root, budget, store_end);
        held.apps.keep_packing_end(packing_end);

        held
    }

    /// The store's state over the recording at `root`, holding the store's end of the queues
    /// to the packing thread.
    fn new(root: PathBuf, budget: Arc<ByteBudget>, packing: packing::StoreEnd) -> Self {
        let seconds = Buffers::new(SECONDS_MAX + SECONDS_HELD_MAX, MachineSecond::default);
        let apps = Buffers::new(
            SECONDS_MAX + block::BLOCK_DEPARTED_MAX + SECONDS_HELD_MAX,
            AppsSecond::default,
        );
        let earlier = Buffers::new(EARLIER_MAX + EARLIER_HELD_MAX, MachineSecond::default);
        let views = Buffers::new(VIEWS_MAX, || View {
            version: 0,
            seconds: Vec::with_capacity(SECONDS_MAX),
            apps: AppsSpan::with_capacity(SECONDS_MAX),
            earlier: Vec::with_capacity(EARLIER_MAX),
            stretches: Vec::with_capacity(STRETCHES_MAX),
            sampled: Vec::with_capacity(EARLIER_MAX),
            apps_loaded: false,
            failure: None,
            left_out: None,
            ring_complete: false,
            full_detail_evicted_through_ns: None,
        });
        let apps = block::BlockSpan::new(SECONDS_MAX, apps, packing);

        Self {
            retention: Reader::of(root),
            startup: StartupState::Complete,
            checked_catalog: None,
            source_generation: 0,
            source_status: None,
            resumes_from_newest: false,
            ring_complete: false,
            full_detail_evicted_through_ns: None,
            payload_budget: budget,
            sampled: Span::new(
                EARLIER_MAX,
                Buffers::new(EARLIER_MAX + EARLIER_HELD_MAX, SampledSecond::empty),
            ),
            span: Span::new(SECONDS_MAX, seconds),
            apps,
            earlier: Span::new(EARLIER_MAX, earlier),
            stretches: Stretches::new(STRETCHES_MAX, STRETCHES_HELD_MAX),
            newest: None,
            views,
            version: 0,
            failure: None,
            left_out: None,
            refusals: Refusals::new(Arc::new(AtomicBool::new(false))),
            unpublished: true,
        }
    }

    fn reset(&mut self) {
        self.checked_catalog = None;
        self.source_status = None;
        self.release_views();
        self.span.clear();
        self.span
            .release(|second| *second = MachineSecond::default());
        self.apps.clear();
        self.apps
            .release(|apps| apps.take(TickApps::Missing(&Missing::Unread), None));
        self.earlier.clear();
        self.earlier
            .release(|second| *second = MachineSecond::default());
        self.stretches.clear();
        self.sampled.clear();
        self.sampled
            .release(|sample| *sample = SampledSecond::empty());
        self.newest = None;
        self.resumes_from_newest = false;
        self.ring_complete = false;
        self.full_detail_evicted_through_ns = None;
        self.unpublished = true;
    }

    /// Takes `second` of run `run` in after the newest, with what the store found of its Apps,
    /// `apps`, and keeps the second the live span lets go of where it is the first of its
    /// stretch. A second of the run no newer than the newest taken in is held already. Returns
    /// false and changes nothing where the budget refuses the second's sample, so the caller
    /// takes the second again at its next step.
    fn take(&mut self, run: &RunIdentity, second: &MachineSecond, apps: TickApps<'_>) -> bool {
        if self.holds(run, second) {
            return true;
        }

        self.release_views();

        let leaving = self.span.leaving().cloned();
        let kept = leaving
            .clone()
            .filter(|leaving| starts_stretch(self.earlier.newest(), leaving));
        let Ok(prepared_sample) = self.take_sample(kept.as_ref()) else {
            return false;
        };
        let newest = Newest::after(self.newest.as_ref(), run, second);
        if let Some(kept) = kept {
            let sample = prepared_sample.unwrap_or_else(|| unreachable!("admitted sample"));
            self.sampled.push(|buffer| *buffer = sample);
            self.earlier.push(|buffer| *buffer = kept);
        }
        self.take_current(run, second, apps, newest.segment);
        persistence::work::ingestion::record_publication(
            *run,
            second.publication,
            persistence::work::ingestion::Kind::Accepted,
        );
        if let Some(leaving) = leaving {
            self.full_detail_evicted_through_ns = Some(
                self.full_detail_evicted_through_ns
                    .map_or(leaving.wall_ns, |previous| previous.max(leaving.wall_ns)),
            );
        }
        self.newest = Some(newest);
        self.unpublished = true;
        true
    }

    /// Whether the store took `second` of run `run` in already.
    fn holds(&self, run: &RunIdentity, second: &MachineSecond) -> bool {
        self.newest
            .as_ref()
            .is_some_and(|newest| newest.holds(run, second))
    }

    fn take_sample(&self, kept: Option<&MachineSecond>) -> Result<Option<SampledSecond>, Missing> {
        let Some(kept) = kept else {
            return Ok(None);
        };

        let apps = self
            .apps
            .leaving()
            .unwrap_or_else(|| unreachable!("departing Apps"));
        if apps.missing() == Some(&Missing::Unread) {
            return Ok(Some(SampledSecond::unread(
                kept,
                apps.observation()
                    .unwrap_or_else(|| unreachable!("departing identity")),
            )));
        }
        SampledSecond::admitted(kept, apps, &self.payload_budget).map(Some)
    }

    fn take_current(
        &mut self,
        run: &RunIdentity,
        second: &MachineSecond,
        apps: TickApps<'_>,
        segment: u64,
    ) {
        self.span.push(|buffer| {
            *buffer = second.clone();
            buffer.boot = run.boot.0;
            buffer.run = run.run.0;
            buffer.segment = segment;
        });
        let folded = match &apps {
            TickApps::Folded(folded) => Some(&folded.apps),
            _ => None,
        };
        let previous = self.apps.newest_held().map(Arc::clone);
        let tick = take_observation(run, second);
        let awaiting = matches!(&apps, TickApps::Awaiting(_));
        self.apps.push(second.wall_ns, awaiting, |buffer| {
            buffer.take(apps, previous.as_deref());
            if buffer.observation.is_none() {
                buffer.observation = Some(tick);
            }
            buffer.consecutive = take_consecutive(previous.as_deref(), buffer);
        });
        let Some(newest) = self.apps.newest_held() else {
            unreachable!("the span just took the second in");
        };
        if let Some(observation) = newest.observation {
            assert_eq!(observation.stamp.publication, second.publication);
        }
        self.stretches.take(stretch(second), newest, run, second);
        if let Some(folded) = folded {
            self.stretches.add_folded(folded);
        }
    }

    /// Clears what nothing else holds, each buffer once until it is written again, so a publish
    /// pays only for the buffers let go since the last. The App buffers it frees none of: the
    /// exchange hands what they held to the packing thread.
    fn release_views(&mut self) {
        self.views.release_once(|view| {
            view.seconds.clear();
            view.apps.clear();
            view.earlier.clear();
            view.stretches.clear();
            view.sampled.clear();
        });
        // What a View let go of goes to the packing thread, which frees it.
        self.apps.exchange();
        self.span
            .release_once(|second| *second = MachineSecond::default());
        self.earlier
            .release_once(|second| *second = MachineSecond::default());
        self.stretches.release_once();
        self.sampled
            .release_once(|second| *second = SampledSecond::empty());
    }

    /// Lets go of what the retention period no longer covers, oldest first, so the next View
    /// holds none of it. A View already handed over keeps what it holds until it is replaced.
    /// A reader asked for an older second goes to the recording, which hides the same readings.
    fn expire(&mut self) {
        let boots = self
            .earlier
            .held()
            .chain(self.span.held())
            .map(|second| Identity(second.boot));
        let retained = self.retention.retained(boots);
        let mut removed = self.stretches.expire(&retained);
        for _ in 0..self.earlier.expired_count(&retained, expire_place) {
            self.earlier.remove_oldest();
            self.sampled.remove_oldest();
            removed = true;
        }
        for _ in 0..self.span.expired_count(&retained, expire_place) {
            self.span.remove_oldest();
            self.apps.remove_oldest();
            removed = true;
        }

        self.unpublished |= removed;
    }

    /// Hands the main thread a View of what the store holds, or leaves it to the next step
    /// where the main thread holds every View.
    fn publish(&mut self, mailbox: &Mailbox<View>) {
        self.expire();
        self.release_views();
        let version = self.version + 1;
        let span = &self.span;
        let apps = &self.apps;
        let earlier = &self.earlier;
        // A launch adds the Apps of its minutes to the stretches before its first View, so a store
        // still loading holds stretches of no Apps.
        let loaded = self.startup != StartupState::Loading;
        let stretches = loaded.then_some(&self.stretches);
        let apps_loaded = loaded && !self.publish_awaits_apps();
        let sampled = &self.sampled;
        let failure = self.failure;
        let left_out = self.left_out;
        let ring_complete = self.ring_complete;
        let full_detail_evicted_through_ns = self.full_detail_evicted_through_ns;
        let written = self.views.write(|view| {
            assert!(view.seconds.is_empty());
            assert!(view.apps.is_empty());
            assert!(view.earlier.is_empty());
            assert!(view.stretches.is_empty());
            assert!(view.sampled.is_empty());
            let capacity = (
                view.seconds.capacity(),
                view.apps.block_capacity(),
                view.earlier.capacity(),
                view.stretches.capacity(),
                view.sampled.capacity(),
            );

            view.version = version;
            view.seconds.extend(span.held().map(Arc::clone));
            apps.publish(&mut view.apps);
            view.earlier.extend(earlier.held().map(Arc::clone));
            if let Some(stretches) = stretches {
                view.stretches.extend(stretches.held().map(Arc::clone));
            }
            view.sampled.extend(sampled.held().map(Arc::clone));
            assert_eq!(view.sampled.len(), view.earlier.len());
            view.apps_loaded = apps_loaded;
            view.failure = failure;
            view.left_out = left_out;
            view.ring_complete = ring_complete;
            view.full_detail_evicted_through_ns = full_detail_evicted_through_ns;

            assert_eq!(view.apps.len(), view.seconds.len());
            let held = (
                view.seconds.capacity(),
                view.apps.block_capacity(),
                view.earlier.capacity(),
                view.stretches.capacity(),
                view.sampled.capacity(),
            );
            assert_eq!(held, capacity);
        });
        let Some(view) = written else {
            return;
        };

        mailbox.put(view);
        self.version = version;
        self.unpublished = false;
    }

    /// Whether the launch has yet to derive the Apps of a second of the live span whose minute was
    /// sealed without its App parts. Only a launch past its first View holds one, since the
    /// launch derives every such second's Apps before it completes.
    fn publish_awaits_apps(&self) -> bool {
        if self.startup != StartupState::Primary {
            return false;
        }

        self.apps
            .span()
            .seconds()
            .any(|apps| apps.missing() == Some(&Missing::Unread))
    }
}

/// The tick of `second` of run `run`, as the App rule names a tick it samples.
fn take_observation(run: &RunIdentity, second: &MachineSecond) -> Observation {
    Observation {
        recording: run.recording.0,
        stamp: Stamp {
            boot: run.boot.0,
            run: run.run.0,
            publication: second.publication,
            continuous_ns: second.continuous_ns,
            awake_ns: second.awake_ns,
        },
        run_tick: second.run_tick,
        wall_ns: Some(second.wall_ns),
    }
}

/// Whether the tick of `second` is the one after the tick of `previous`, the second the store
/// took in before it, by the rule the worker's App histories break a chart's line at.
fn take_consecutive(previous: Option<&AppsSecond>, second: &AppsSecond) -> bool {
    let Some(before) = previous.and_then(|previous| previous.observation.as_ref()) else {
        return false;
    };
    let Some(after) = second.observation.as_ref() else {
        unreachable!("the store names the tick of every second it takes in");
    };

    consecutive(&Interval { before, after })
}

/// The segment of `second` of run `run`, taken in after `newest`.
fn segment(newest: Option<&Newest>, run: &RunIdentity, second: &MachineSecond) -> u64 {
    let Some(newest) = newest else {
        return 0;
    };

    if newest.run == *run {
        if second.follows() {
            return newest.segment;
        }
    }
    newest.segment + 1
}

/// Whether `second` starts a stretch of `EARLIER_STRIDE_SECONDS` after the stretch of `newest`.
fn starts_stretch(newest: Option<&MachineSecond>, second: &MachineSecond) -> bool {
    let Some(newest) = newest else {
        return true;
    };

    stretch(newest) != stretch(second)
}

/// The stretch of `EARLIER_STRIDE_SECONDS` that holds `second`. Both divisions floor.
fn stretch(second: &MachineSecond) -> u64 {
    stretch_of_wall_ns(second.wall_ns)
}

/// The stretch of `EARLIER_STRIDE_SECONDS` that holds the wall time `wall_ns`. Both divisions
/// floor.
fn stretch_of_wall_ns(wall_ns: u64) -> u64 {
    stretch_of_wall_second(wall_ns / 1_000_000_000)
}

/// Whether `observation` is the tick of publication `publication` of run `run`. The loader and
/// the store read a tick's clocks from different records, so the run and the publication name it.
fn names_tick(observation: &Observation, run: &RunIdentity, publication: u64) -> bool {
    let stamp = &observation.stamp;
    observation.recording == run.recording.0
        && stamp.boot == run.boot.0
        && stamp.run == run.run.0
        && stamp.publication == publication
}

/// The stretch of `EARLIER_STRIDE_SECONDS` that holds the wall second `wall_second`, which
/// `AppsStretch::stretch` names. The division floors.
#[must_use]
pub fn stretch_of_wall_second(wall_second: u64) -> u64 {
    wall_second / EARLIER_STRIDE_SECONDS
}

/// Where `second` lies on the retention clock, which one with no clock has no place on.
fn expire_place(second: &MachineSecond) -> Option<(Identity, u64)> {
    Some((Identity(second.boot), second.continuous_ns?))
}

/// Adds what a loader handed over at `second` of run `run`, the first second of whose stretch
/// is `start`, to what the store holds: the Apps of the stretch, where the loader handed them over
/// at this second, and the rankings of the second, where the store sampled it before it read its
/// Apps.
fn parts_take_add(
    held: &mut Held,
    start: StretchStart,
    run: &RunIdentity,
    second: &recording::PartsTick,
    apps: &TickApps<'_>,
) {
    let budget = &held.payload_budget;
    match apps {
        TickApps::Folded(folded) => {
            held.stretches
                .add_loaded(&start.first.run, start.first.publication, &folded.apps);
            parts_take_add_ranks(
                &mut held.sampled,
                budget,
                run,
                second.publication,
                &folded.rankings,
            );
        }
        TickApps::Missing(Missing::Unread)
        | TickApps::Refused(_)
        | TickApps::Loaded(_)
        | TickApps::Awaiting(_) => {}
        TickApps::Missing(missing) => {
            let refused = sampled::LoadedRanks::missing((*missing).clone());
            parts_take_add_ranks(&mut held.sampled, budget, run, second.publication, &refused);
        }
    }
}

/// Holds why a pass that added up the Apps of saved minutes added up fewer than they sealed,
/// where it did, and that the store holds what no View shows.
fn parts_left_out(held: &mut Held, left_out: Option<Failure>) {
    if left_out.is_some() {
        held.left_out = left_out;
    }
    held.unpublished = true;
}

/// Keeps `loaded`, the rankings a loader made of the second of publication `publication` of run
/// `run`, or why it made none, where `sampled` holds that second without them.
fn parts_take_add_ranks(
    sampled: &mut Span<SampledSecond>,
    budget: &Arc<ByteBudget>,
    run: &RunIdentity,
    publication: u64,
    loaded: &sampled::LoadedRanks,
) {
    let unread = sampled
        .held()
        .enumerate()
        .find(|(_, sample)| sample.unread_at(run, publication));
    let Some((index, sample)) = unread else {
        return;
    };

    let ranked = sample.with_ranks(loaded, budget);
    sampled.replace_held(index, |buffer| *buffer = ranked);
}

/// Whether a store whose load left `left_out` out may go on from its newest second. A refused
/// minute stays left out until the hour is read again, after a ring overrun or a restart, rather
/// than at every show. Any other failure, which may clear as a budget refusal does, leaves the
/// hour to read.
fn resumes_from_newest_leaving_out(left_out: Option<Failure>) -> bool {
    matches!(left_out, None | Some(Failure::Refused))
}

/// Where a walk through the seconds a launch handed over stands, as the store took them in.
#[derive(Default)]
struct PartsWalk {
    /// The newest second the store took in.
    newest: Option<Published>,
    /// The first second of the stretch the store took that second into.
    start: Option<StretchStart>,
}

/// The first second the store took into a stretch.
#[derive(Clone, Copy)]
struct StretchStart {
    stretch: u64,
    first: Published,
}

impl PartsWalk {
    /// The first second of the stretch the store took the second of `tick` of run `run` into,
    /// or `None` where it held that second already and took it in no second time.
    fn step(&mut self, run: &RunIdentity, tick: &recording::PartsTick) -> Option<StretchStart> {
        let second = Published::of(run, tick.publication);
        if self.newest.is_some_and(|newest| newest.holds(&second)) {
            return None;
        }

        self.newest = Some(second);
        let stretch = stretch_of_wall_ns(tick.wall_ns);
        if let Some(start) = self.start {
            if start.stretch == stretch {
                return Some(start);
            }
        }
        let start = StretchStart {
            stretch,
            first: second,
        };
        self.start = Some(start);
        Some(start)
    }
}

/// Starts `held` and `ring` on `root` as a window's Store starts, for a test that steps the Store
/// itself after.
#[cfg(test)]
fn startup(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    operation: &Operation,
) -> persistence::Result<()> {
    let shared = Shared::starting();

    startup_staged(root, held, ring, &shared, operation)?;
    // A window's Store loads the hour a startup left to its catch-up, which this one never does.
    assert!(!shared.catch_up.load(Ordering::Acquire));
    // The launch handed its Views to a mailbox the test never reads, so the test's first step
    // hands over what the store holds.
    held.unpublished = true;

    Ok(())
}

/// Loads the sealed hour in finite source steps, yielding between them, as every Store starts.
fn startup_staged(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
) -> persistence::Result<()> {
    let mut staged = Staged::new();
    held.startup = StartupState::Loading;
    for _ in 0..STEPS_MAX {
        if startup_staged_next(root, held, ring, shared, operation, &mut staged)? {
            return Ok(());
        }
    }
    unreachable!("startup finishes or the Store is cancelled");
}

/// Where a launch stands between its turns.
struct Staged {
    startup: recording::staged::Startup,
    blocked: Option<StartupCapacity>,
    /// The failure the launch last reported, so it reports each failure once while it lasts.
    reported: Option<Failure>,
    /// No turn has gone through since the start or the last restart.
    untouched: bool,
    /// The recording failed its check once the launch had handed over a View, so the next turn
    /// checks it again before it reads on.
    revalidates: bool,
}

impl Staged {
    fn new() -> Self {
        Self {
            startup: recording::staged::Startup::new(),
            blocked: None,
            reported: None,
            untouched: true,
            revalidates: false,
        }
    }
}

/// Takes the launch's next turn and answers how the turn ended, and says whether the launch has
/// ended, after which no refusal of a launch step stands.
fn startup_staged_next(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
    staged: &mut Staged,
) -> persistence::Result<bool> {
    let ended = startup_staged_next_launch(root, held, ring, shared, operation, staged)?;
    refusals_settle(held, ring, ended);
    refusals_assert(held, ring, shared, ended);
    Ok(ended)
}

/// The work of `startup_staged_next` before it settles the refused attempts.
fn startup_staged_next_launch(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
    staged: &mut Staged,
) -> persistence::Result<bool> {
    use recording::staged::{Failure as StartupFailure, Input};
    operation.check()?;
    let budget = Arc::clone(&held.payload_budget);
    let input = Input {
        root,
        budget: &budget,
        operation,
    };
    #[cfg(test)]
    shared.startup_turns.fetch_add(1, Ordering::AcqRel);

    let restart = match startup_staged_next_turn(&input, held, ring, shared, staged) {
        Ok(true) => return Ok(true),
        Ok(false) => {
            staged.untouched = false;
            false
        }
        // Once a View went out, the window keeps the seconds it shows and hears why, as a
        // started store's window does, where the recording is foreign or gone.
        Err(StartupFailure::Catalog(
            failure @ (Failure::ForeignRecording | Failure::Recording(io::ErrorKind::NotFound)),
        )) if held.startup == StartupState::Primary => {
            startup_staged_shown_refused(held, ring, shared, &mut staged.reported, failure);
            staged.revalidates = true;
            false
        }
        // A recording the collector has not made yet, a run that changed while the store read
        // it, or a register naming another recording's runs: met where no turn went through,
        // the startup waits before it looks again, and otherwise it restarts.
        Err(StartupFailure::Catalog(
            Failure::ChangedIdentity
            | Failure::ForeignRecording
            | Failure::Recording(io::ErrorKind::NotFound),
        )) => {
            if staged.untouched {
                thread::park_timeout(WAIT);
            }
            true
        }
        Err(StartupFailure::Read(refused)) => {
            operation.check()?;
            startup_staged_left_out(held, shared, &refused);
            return Ok(true);
        }
        Err(StartupFailure::Blocked) => {
            startup_staged_next_blocked(held, ring, shared, staged);
            true
        }
        Err(StartupFailure::Catalog(failure)) => {
            startup_staged_refused(held, ring, shared, &mut staged.reported, failure);
            true
        }
        Err(StartupFailure::RuleRefused) => {
            unreachable!("a turn ends the fill where the budget cannot hold the App rule")
        }
    };
    if restart {
        startup_staged_next_restart(root, held, ring, shared, staged);
    }
    Ok(false)
}

/// Takes the launch's turn, or checks the recording again where the turn before found it
/// foreign or gone once a View went out, and answers how it ended.
fn startup_staged_next_turn(
    input: &recording::staged::Input<'_>,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    staged: &mut Staged,
) -> Result<bool, recording::staged::Failure> {
    if mem::replace(&mut staged.revalidates, false) {
        return staged.startup.revalidate(input).map(|()| false);
    }

    startup_staged_turn(
        input,
        held,
        ring,
        shared,
        &mut staged.startup,
        &mut staged.blocked,
    )
}

/// Starts the launch again after a turn that refused it.
/// Ends a launch turn the budget refused outside a launch step, a refusal that may clear while the
/// window stays open: it shows the pages, answers the page's query and rests, and the restart that
/// follows waits for the bytes the refusal asked for. No route reaches it at HEAD, since the
/// launch's check of its minutes charges nothing.
fn startup_staged_next_blocked(
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    staged: &mut Staged,
) {
    let budget = Arc::clone(&held.payload_budget);
    held.refusals.refuse(Attempt::Launch, &budget);
    startup_staged_refused(held, ring, shared, &mut staged.reported, Failure::Budget);
}

fn startup_staged_next_restart(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    staged: &mut Staged,
) {
    // Where no turn went through, a reset undoes nothing, and its freed buffers end the wait.
    if staged.untouched {
        startup_staged_untouched(&staged.startup, held);
        return;
    }

    #[cfg(test)]
    shared.startup_restarts.fetch_add(1, Ordering::AcqRel);
    startup_staged_restart(root, held, ring, shared, staged);
}

/// Ends the startup on a saved minute that reads badly, which costs its own seconds: the load
/// that serves every later catch-up leaves it out and goes on.
fn startup_staged_left_out(held: &mut Held, shared: &Shared, refused: &crate::recording::Refused) {
    eprintln!("flightdeck store startup: {refused:?}");
    held.reset();
    held.startup = StartupState::Complete;
    shared.catch_up.store(true, Ordering::Release);
}

/// Asserts that a startup no turn went through took nothing in, which is what lets it look
/// again without a restart: only a first turn's failure reaches it, and that turn fails before
/// it takes a second or checks a catalog.
fn startup_staged_untouched(startup: &recording::staged::Startup, held: &Held) {
    assert!(startup.took_nothing_in());
    assert!(held.newest.is_none());
    assert!(held.checked_catalog.is_none());
}

/// Lets go of what the startup took in, so it starts again on the recording as it is now.
fn startup_staged_restart(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    staged: &mut Staged,
) {
    // A View the launch handed over before it let go holds what the store no longer holds, so
    // the window waits for the next first View.
    shared.catching_up.store(true, Ordering::Release);
    held.reset();
    held.startup = StartupState::Loading;
    let next = make_ring(root, &held.payload_budget);
    ring_replace(held, ring, next);
    staged.startup = recording::staged::Startup::new();
    // A launch restarted while a launch step stands refused waits for its bytes before it reads.
    staged.blocked = held
        .refusals
        .refused(Attempt::Launch)
        .then(|| startup_capacity(held));
    staged.untouched = true;
}

/// Answers the page's query with why the Store cannot start, and rests before the next attempt,
/// which reads the recording again.
fn startup_staged_refused(
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    reported: &mut Option<Failure>,
    failure: Failure,
) {
    if *reported != Some(failure) {
        eprintln!("flightdeck store startup: {failure:?}");
    }
    *reported = Some(failure);
    held.failure = Some(failure);
    run_queries(held, ring, &shared.queries);
    thread::park_timeout(STARTUP_RETRY_WAIT);
}

/// Hands the window the seconds the launch holds with why it cannot read on, and rests before it
/// checks the recording again.
fn startup_staged_shown_refused(
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    reported: &mut Option<Failure>,
    failure: Failure,
) {
    if *reported != Some(failure) {
        eprintln!("flightdeck store startup: {failure:?}");
    }
    *reported = Some(failure);
    startup_staged_catch_up(held, shared);
    held.failure = Some(failure);
    held.publish(&shared.mailbox);
    run_ready(held, ring, shared, run_answers);
    run_queries(held, ring, &shared.queries);
    thread::park_timeout(STARTUP_RETRY_WAIT);
}

/// What the store's thread does before it parks for a hidden window while it starts, as
/// `run_pause` does once it has started.
fn startup_staged_pause(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    run_queries(held, ring, &shared.queries);
    held.apps.exchange();
}

fn startup_staged_turn(
    input: &recording::staged::Input<'_>,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    startup: &mut recording::staged::Startup,
    blocked: &mut Option<StartupCapacity>,
) -> Result<bool, recording::staged::Failure> {
    use recording::staged::Advance;
    if !shared.active.load(Ordering::Acquire) {
        // A Store paused while it starts answers each query before it parks, as a started Store
        // does when it pauses, or a page that asks before the window shows again waits out its
        // whole bound.
        startup_staged_pause(held, ring, shared);
        shared.paused.store(true, Ordering::Release);
        thread::park();
        shared.paused.store(false, Ordering::Release);
        startup.revalidate(input)?;
        return Ok(false);
    }

    if held.startup == StartupState::Primary {
        startup_staged_after_first_view(input, held, ring, shared, startup)?;
    }
    if let Some(previous) = blocked {
        held.release_views();
        if !startup_capacity(held).improved(previous, &held.refusals, input.budget) {
            startup_staged_follow(held, ring);
            startup_staged_refused_wait(held, ring, shared);
            return Ok(false);
        }
    }
    held.refusals.attempt_now(Attempt::Launch, input.budget);
    let advance = startup.advance(input, held, ring)?;
    // A turn of the launch exchanges with the packing thread, as a step of the store does.
    held.apps.exchange();
    match advance {
        Advance::Progress => {
            *blocked = None;
            held.refusals.clear(Attempt::Launch);
        }
        Advance::Blocked => {
            held.refusals.refuse(Attempt::Launch, input.budget);
            *blocked = Some(startup_capacity(held));
            startup_staged_refused_wait(held, ring, shared);
        }
        Advance::Primary => {
            held.refusals.clear(Attempt::Launch);
            startup_staged_barrier(input, held, ring, shared, startup, blocked)?;
        }
        Advance::Complete => {
            held.refusals.clear(Attempt::Launch);
            return Ok(true);
        }
    }
    Ok(false)
}

/// The launch's turn at the barrier before its first View: it reads what the ring published and
/// hands over its first View once it caught up with the ring.
fn startup_staged_barrier(
    input: &recording::staged::Input<'_>,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    startup: &mut recording::staged::Startup,
    blocked: &mut Option<StartupCapacity>,
) -> Result<(), recording::staged::Failure> {
    use recording::staged::Failure as StartupFailure;
    let native = startup_staged_native(input, held, ring, shared, Publication::Deferred)?;
    if native == NativeRead::Blocked {
        startup_staged_refused_wait(held, ring, shared);
        return Ok(());
    }

    *blocked = None;
    if ring.caught_up().map_err(StartupFailure::Catalog)? {
        if held.failure.is_none() {
            startup.primary(held)?;
            startup_staged_first_view(held, ring, shared);
        }
    }
    if run_turn_wait_refused(held) {
        startup_staged_refused_wait(held, ring, shared);
    } else if held.failure.is_some() {
        thread::park_timeout(WAIT);
    }
    Ok(())
}

/// The wait of a launch turn whose attempt waits for the bytes it asked for. Once the launch
/// handed over a View it takes in the ring's seconds at each turn, so it waits on the ring, which
/// a newer second, a request, a show and a stop end. Before, nothing it waits on wakes it, so it
/// rests until a request, a show or a stop unparks it.
fn startup_staged_refused_wait(held: &Held, ring: &Ring, shared: &Shared) {
    if held.startup != StartupState::Primary || !ring.wakes_on_publication() {
        thread::park_timeout(STEADY_WAIT);
        return;
    }
    // A question waiting in the mailbox, as a page that follows live keeps one, or a stop, leaves
    // the long wait to a wait of `WAIT` on the ring, as a started store's turn does.
    let waited = if shared.stop.load(Ordering::Acquire)
        || !shared
            .queries
            .steady_wait_begins(Instant::now(), Duration::ZERO, ring.waker())
    {
        run_wait(ring, shared, WAIT)
    } else {
        let waited = ring.wait(STEADY_WAIT);
        shared.queries.steady_wait_ends();
        waited
    };
    if let Err(failure) = waited {
        eprintln!("flightdeck store startup wait: {failure:?}");
    }
}

/// What a turn of the launch does before it advances, once the launch handed over its first
/// View: it answers the queries asked of it and takes in the ticks the ring published, each of
/// which goes out at once.
fn startup_staged_after_first_view(
    input: &recording::staged::Input<'_>,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    startup: &mut recording::staged::Startup,
) -> Result<(), recording::staged::Failure> {
    if shared.queries.requested() {
        startup.revalidate(input)?;
        if let Some(awaited) = startup_staged_serve(held, ring, shared) {
            startup.read_ahead(&awaited);
        }
    }
    startup_staged_catch_up(held, shared);
    let publication = if shared.catching_up.load(Ordering::Acquire) {
        Publication::Complete
    } else {
        Publication::Progress
    };
    startup_staged_native(input, held, ring, shared, publication)?;
    if coverage::source_changed(held, ring) {
        return Err(recording::staged::Failure::Catalog(
            Failure::ChangedIdentity,
        ));
    }
    run_ready(held, ring, shared, startup_staged_answers);
    Ok(())
}

/// Answers the query asked, unless the launch reads the processes of the second it asks for
/// first, which this returns while the question waits for the turn after that read.
fn startup_staged_serve(held: &mut Held, ring: &mut Ring, shared: &Shared) -> Option<Observation> {
    let checked = run_queries_checked(held, ring);
    shared
        .queries
        .serve_reading_ahead(held, checked.as_ref(), &held.payload_budget)
}

/// Answers the query asked where the launch reads on, as `startup_staged_serve` does, and leaves
/// the second a waiting question asks for to the next turn's serve, which reads it first.
fn startup_staged_answers(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    startup_staged_serve(held, ring, shared);
}

/// Answers the catch-up a hide or a show asks for once the launch hands over Views. The launch
/// takes in what the ring published at each turn, so the View it hands over next is what a
/// catch-up gives, and `run_ready` ends the catch-up once that View goes out.
fn startup_staged_catch_up(held: &mut Held, shared: &Shared) {
    if !shared.catch_up.swap(false, Ordering::AcqRel) {
        return;
    }

    shared.catching_up.store(true, Ordering::Release);
    drop(shared.mailbox.take());
    held.unpublished = true;
}

/// Hands the main thread the launch's first View, of the machine readings of the hour and the
/// App rows of the live span, and lets the window take it, as a store that caught up does. A
/// View that cannot go out now goes out at a later turn, which ends the catch-up then.
fn startup_staged_first_view(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    assert!(held.startup == StartupState::Primary);
    startup_staged_catch_up(held, shared);
    held.publish(&shared.mailbox);
    run_ready(held, ring, shared, startup_staged_answers);
}

/// Takes in what a launch's loaders made of the saved second of `tick` of run `run` from its
/// minute's App parts: its App rows, where it is a second of the live span, and what the loader
/// added up of its Apps over its stretch. `walk` is where the walk through the seconds stands.
fn parts_take(
    held: &mut Held,
    walk: &mut PartsWalk,
    run: &RunIdentity,
    tick: &mut recording::PartsTick,
    apps: &TickApps<'_>,
) {
    let Some(start) = walk.step(run, tick) else {
        return;
    };
    if let Some(rows) = tick.rows.take() {
        parts_take_rows(held, rows);
    }
    parts_take_add(held, start, run, tick, apps);
}

/// Puts `rows`, a saved second's Apps but for its processes, in place of the second of the live
/// span they are of, which goes on waiting for its processes. The rows of a second the span does
/// not hold, one a clock that went back placed after the span's first, go unused.
fn parts_take_rows(held: &mut Held, mut rows: AppsSecond) {
    assert!(rows.missing.is_none());
    let observation = rows.observation;
    assert!(observation.is_some());
    let Some(index) = held
        .apps
        .span()
        .seconds()
        .position(|apps| apps.observation() == observation)
    else {
        return;
    };

    rows.take_place_of(held.apps.span().second(index));
    held.apps
        .replace_awaiting(index, |apps| mem::swap(apps, &mut rows));
}

fn startup_staged_follow(held: &mut Held, ring: &mut Ring) {
    if held.startup == StartupState::Loading {
        if ring.identity().is_some() {
            let failure = ring_follow(held, ring).err();
            if failure != held.failure {
                held.failure = failure;
                held.unpublished = true;
            }
        }
    }
}

/// Takes in what the ring published, as a step of the store does, handing over a View as
/// `publication` says.
fn startup_staged_native(
    input: &recording::staged::Input<'_>,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    publication: Publication,
) -> Result<NativeRead, recording::staged::Failure> {
    let progress = step(
        held,
        ring,
        Ok(()),
        &shared.mailbox,
        input.operation,
        publication,
    )?;
    if ring.reload_required() {
        return Err(recording::staged::Failure::Catalog(
            Failure::ChangedIdentity,
        ));
    }
    Ok(progress)
}

/// What a launch step the budget refused waits on to change besides the bytes its refused charge
/// asked for: the newest second, since a span that moves on can let go of a minute the launch
/// still had to read. No buffer is among them, since an install never waits for one.
#[derive(PartialEq, Eq)]
struct StartupCapacity {
    newest: Option<Published>,
}

impl StartupCapacity {
    /// Whether a refused launch step may run again: the bytes its refusal asked for came free,
    /// or the newest second changed since `previous`, which bounds those attempts by the seconds
    /// the launch takes in.
    fn improved(&self, previous: &Self, refusals: &Refusals, budget: &ByteBudget) -> bool {
        if !refusals.waits(Attempt::Launch, budget) {
            return true;
        }

        self.newest != previous.newest
    }
}

fn startup_capacity(held: &Held) -> StartupCapacity {
    StartupCapacity {
        newest: held.newest_published(),
    }
}

/// Steps until the store is dropped.
fn run(root: &Path, held: &mut Held, ring: &mut Ring, shared: &Shared, operation: &Operation) {
    let mut waited = Ok(());
    for _ in 0..STEPS_MAX {
        if run_turn(root, held, ring, shared, operation, &mut waited).is_break() {
            return;
        }
    }
    unreachable!("the store thread steps until the store is dropped");
}

/// One turn of the store's thread, after which it stops where the turn breaks. `waited` is how
/// the last wait on the ring ended, which the turn's step reports and the turn replaces. No
/// refusal of a launch step stands once the store has started.
fn run_turn(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
    waited: &mut Result<(), Failure>,
) -> ControlFlow<()> {
    let flow = run_turn_step(root, held, ring, shared, operation, waited);
    refusals_settle(held, ring, true);
    refusals_assert(held, ring, shared, true);
    flow
}

/// The work of `run_turn` before it settles the refused attempts.
fn run_turn_step(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
    waited: &mut Result<(), Failure>,
) -> ControlFlow<()> {
    #[cfg(test)]
    shared.run_turns.fetch_add(1, Ordering::AcqRel);
    if shared.stop.load(Ordering::Acquire) {
        return ControlFlow::Break(());
    }
    if !shared.active.load(Ordering::Acquire) {
        run_pause(held, ring, shared);
        shared.paused.store(true, Ordering::Release);
        thread::park();
        shared.paused.store(false, Ordering::Release);
        return ControlFlow::Continue(());
    }
    held.expire();
    if shared.catch_up.load(Ordering::Acquire) {
        shared.catching_up.store(true, Ordering::Release);
    }
    if shared.catch_up.swap(false, Ordering::AcqRel) {
        match run_catch_up(root, held, ring, shared, operation) {
            Ok(true) => {
                *waited = Ok(());
            }
            Ok(false) => {
                run_turn_behind(held, ring, shared);
                return ControlFlow::Continue(());
            }
            Err(error) => {
                eprintln!("flightdeck store catch-up: {error}");
                return ControlFlow::Break(());
            }
        }
    }
    let publication = if shared.catching_up.load(Ordering::Acquire) {
        Publication::Complete
    } else {
        Publication::Progress
    };
    if let Err(error) = step(held, ring, *waited, &shared.mailbox, operation, publication) {
        eprintln!("flightdeck store publication: {error}");
        return ControlFlow::Break(());
    }
    // After the step, since a query that came with a new reading in the ring would otherwise
    // be told the Store has not caught up, and ask again a poll later.
    run_serve(held, ring, shared);
    if run_retry(held, ring, shared) {
        *waited = Ok(());
        return ControlFlow::Continue(());
    }
    run_ready(held, ring, shared, run_answers);
    *waited = run_turn_wait(held, ring, shared);

    ControlFlow::Continue(())
}

/// What a turn does where its catch-up did not catch up: it asks for the catch-up again, answers
/// the queries and waits. A refused catch-up waits for the bytes it asked for, which nothing wakes
/// the thread for, so it rests as a steady store does until a request, a show or a stop unparks
/// it. A hide during the load parks at the next turn.
fn run_turn_behind(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    shared.catch_up.store(true, Ordering::Release);
    run_answers(held, ring, shared);
    if held.refusals.refused(Attempt::CatchUp) {
        thread::park_timeout(STEADY_WAIT);
    } else {
        thread::park_timeout(WAIT);
    }
}

/// The wait that ends a turn: a sleep of `WAIT` after a failure, the long wait of a steady store
/// that no request has asked of for `QUIET_BEFORE_STEADY`, and otherwise `WAIT` on the ring.
fn run_turn_wait(held: &Held, ring: &mut Ring, shared: &Shared) -> Result<(), Failure> {
    // A store whose next read the budget refused takes nothing in until the bytes it asked for
    // come free, which nothing wakes the thread for, so it rests until a request, a show or a
    // stop unparks it, and looks at the budget at least once in `STEADY_WAIT`.
    if run_turn_wait_refused(held) {
        thread::park_timeout(STEADY_WAIT);
        return Ok(());
    }
    if held.failure.is_some() {
        // A ring that failed may fail again at once, so the thread sleeps instead.
        thread::sleep(WAIT);
        return Ok(());
    }
    let started = Instant::now();
    if !run_turn_wait_steady(held, ring, shared) {
        return run_wait(ring, shared, WAIT);
    }
    // A stop's wakes of the ring last a bounded time, so a turn that ran past them must not
    // begin a wait only a publication ends.
    if shared.stop.load(Ordering::Acquire) {
        return run_wait(ring, shared, WAIT);
    }
    if !shared
        .queries
        .steady_wait_begins(started, QUIET_BEFORE_STEADY, ring.waker())
    {
        return run_wait(ring, shared, WAIT);
    }

    // A submit that finds the wait begun wakes the ring, but one that lands after this and before
    // the thread sleeps in the kernel is lost, since the ring's wait compares its publication word,
    // which a local wake does not change, so that one request waits up to `STEADY_WAIT`.
    let waited = ring.wait(STEADY_WAIT);
    shared.queries.steady_wait_ends();
    // A publication, a request, a show and a stop each end the wait early. One that ran its whole
    // bound most often means the ring went quiet, which is when a collector started again
    // registers its run, though a lost wake or a tick later than the bound runs it too and costs
    // one more look. A failed wait sleeps only `WAIT`, so it is no sign of a quiet ring.
    if waited.is_ok() && started.elapsed() >= STEADY_WAIT {
        ring.look_at_registry_next();
    }
    waited
}

/// Whether the budget refused the store's next read of the ring, or its opening of a new run's
/// ring, and the bytes that read asked for have not come free.
fn run_turn_wait_refused(held: &Held) -> bool {
    let budget = &held.payload_budget;
    if held.refusals.waits(Attempt::LiveAdmission, budget) {
        return true;
    }
    if held.refusals.waits(Attempt::LiveTake, budget) {
        return true;
    }

    held.refusals.waits(Attempt::Follow, budget)
}

/// Whether the store has nothing to do until its ring publishes: it follows a ring whose
/// publication ends its wait, catches nothing up, has handed over a View of all it holds, and
/// waits for no answer of the packing thread. Nothing tells the thread that a View buffer came
/// free, and the packing thread's answer comes by an unpark, which does not end
/// a wait on a ring.
fn run_turn_wait_steady(held: &Held, ring: &Ring, shared: &Shared) -> bool {
    if !ring.wakes_on_publication() {
        return false;
    }
    if shared.catch_up.load(Ordering::Acquire) {
        return false;
    }
    if shared.catching_up.load(Ordering::Acquire) {
        return false;
    }
    if held.unpublished {
        return false;
    }

    !held.apps.waits_on_packing()
}

/// Waits on the ring for at most `bound`, leaving where a consumer can reach it what ends that
/// wait.
fn run_wait(ring: &Ring, shared: &Shared, bound: Duration) -> Result<(), Failure> {
    shared.queries.set_ring_waker(ring.waker());

    ring.wait(bound)
}

/// Answers the queries after a step but one the Store would answer only that it has not checked
/// what it holds, with no coverage and nothing to refuse, which waits while the Store catches up,
/// for the step that ends the catch-up to answer.
fn run_serve(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    let checked = run_queries_checked(held, ring);
    if shared.catching_up.load(Ordering::Acquire) && query::unchecked(held, checked.as_ref()) {
        return;
    }

    shared
        .queries
        .serve(held, checked.as_ref(), &held.payload_budget);
}

/// What the store's thread does before it parks for a hidden window: it answers the queries
/// and exchanges with the packing thread, whose next answer wakes it, so a hidden store goes on
/// until nothing is out or waits.
fn run_pause(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    run_answers(held, ring, shared);
    held.apps.exchange();
}

fn run_answers(held: &mut Held, ring: &mut Ring, shared: &Shared) {
    run_queries(held, ring, &shared.queries);
}

fn run_queries(held: &mut Held, ring: &mut Ring, queries: &query::Queries) {
    let checked = run_queries_checked(held, ring);
    queries.serve(held, checked.as_ref(), &held.payload_budget);
}

/// The coverage the Store answers a query from, or none where it cannot prove what it holds, as
/// when the check of its ring fails, which it then holds as its failure.
fn run_queries_checked(held: &mut Held, ring: &mut Ring) -> Option<query::CheckedCoverage> {
    match coverage::checked(held, ring) {
        Ok(checked) => checked,
        Err(failure) => {
            held.failure = Some(failure);
            held.unpublished = true;
            None
        }
    }
}

fn run_retry(held: &mut Held, ring: &Ring, shared: &Shared) -> bool {
    // A load that lost its run holds no catalog, so the Store could answer no query until it read
    // the hour again. That read starts over, since what it would continue from may be what went.
    if held.left_out == Some(Failure::ChangedIdentity) {
        held.reset();
    } else if !ring.reload_required() {
        if !coverage::source_changed(held, ring) {
            return false;
        }
    }
    held.checked_catalog = None;
    held.resumes_from_newest = false;
    held.ring_complete = false;
    shared.catch_up.store(true, Ordering::Release);
    true
}

/// Ends the catch-up once the ring caught up, and then answers the queries with `answers`.
fn run_ready(
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    answers: fn(&mut Held, &mut Ring, &Shared),
) {
    if !shared.catching_up.load(Ordering::Acquire) {
        return;
    }

    let caught_up = match ring.caught_up() {
        Ok(caught_up) => caught_up,
        Err(failure) => {
            held.failure = Some(failure);
            held.ring_complete = false;
            held.unpublished = true;
            held.publish(&shared.mailbox);
            true
        }
    };
    if !held.unpublished {
        if caught_up {
            shared.catching_up.store(false, Ordering::Release);
        } else {
            if held.failure.is_some() {
                shared.catching_up.store(false, Ordering::Release);
            }
        }
    }
    if !shared.catching_up.load(Ordering::Acquire) {
        ring.finish_resume();
        // Here rather than after the wait on the ring, which publishes nothing when the ring lost
        // readings, so that a query kept for the catch-up hears its end at once.
        answers(held, ring, shared);
    }
}

/// Reuses a covered checkpoint or takes in what the recording sealed since it before publishing
/// its endpoint.
fn refresh(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
) -> persistence::Result<bool> {
    drop(shared.mailbox.take());
    held.unpublished = true;
    let budget = Arc::clone(&held.payload_budget);
    let leaves_out = refresh_leaves_out(held, &budget);
    // A ring that overran holds seconds past readings the store never took, so the hour is read
    // again however the store would otherwise go on.
    if (held.resumes_from_newest || leaves_out) && !ring.reload_required() {
        if let Some(checkpoint) = &held.newest {
            match ring.covers(checkpoint) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(failure) => {
                    held.failure = Some(failure);
                    ring_replace(held, ring, make_ring(root, &budget));
                    return Ok(true);
                }
            }
        }
    }
    if held.left_out == Some(Failure::Budget) {
        if !leaves_out {
            held.refusals.attempt_now(Attempt::LeftOut, &budget);
        }
    }

    let retries = held.left_out.is_none();
    let accepted = refresh_load(root, held, ring, shared, operation, leaves_out)?;
    // A load in groups that ran short of memory left a minute out, which the load one minute at a
    // time reads now, before the window is shown the hole.
    if accepted && retries && held.left_out == Some(Failure::Budget) {
        return refresh_load(root, held, ring, shared, operation, false);
    }

    Ok(accepted)
}

/// Whether the minute a load left out for the budget waits for the bytes its refusal asked for,
/// while which a catch-up goes on from the newest second rather than read the hour again.
fn refresh_leaves_out(held: &Held, budget: &ByteBudget) -> bool {
    if held.left_out != Some(Failure::Budget) {
        return false;
    }

    held.refusals.waits(Attempt::LeftOut, budget)
}

/// Catches up with what the recording sealed, unless the budget refused the catch-up before and
/// the bytes it asked for have not come free. Says whether the store caught up.
fn run_catch_up(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
) -> persistence::Result<bool> {
    let budget = Arc::clone(&held.payload_budget);
    if held.refusals.waits(Attempt::CatchUp, &budget) {
        return Ok(false);
    }
    held.refusals.attempt_now(Attempt::CatchUp, &budget);

    let caught_up = refresh(root, held, ring, shared, operation)?;
    if caught_up {
        held.refusals.clear(Attempt::CatchUp);
    }
    Ok(caught_up)
}

/// Lets go of each refused attempt whose state made it moot, by whatever route that state came:
/// a launch step once the launch `ended`, and the opening of the newest run's ring once the store
/// follows that run.
fn refusals_settle(held: &mut Held, ring: &Ring, ended: bool) {
    if ended {
        held.refusals.clear(Attempt::Launch);
    }
    if ring.follows_newest() {
        held.refusals.clear(Attempt::Follow);
    }
}

/// Asserts at the end of a turn that the pages' flag says what the record holds, and that the
/// record holds no attempt its state made moot: no launch step once the launch `ended`, no
/// catch-up while none is due, and no opening of a ring once the store follows the newest run.
fn refusals_assert(held: &Held, ring: &Ring, shared: &Shared, ended: bool) {
    held.refusals.assert_shown();
    if ended {
        assert!(!held.refusals.refused(Attempt::Launch));
        if held.refusals.refused(Attempt::CatchUp) {
            assert!(shared.catch_up.load(Ordering::Acquire));
        }
    }
    if ring.follows_newest() {
        assert!(!held.refusals.refused(Attempt::Follow));
    }
}

/// Follows the newest run as `Ring::follow` does, unless the budget refused the opening of its ring
/// at the last look and the bytes it asked for have not come free, which fails as that refusal
/// again with no look.
fn ring_follow(held: &mut Held, ring: &mut Ring) -> Result<(), Failure> {
    if !ring.follow_looks() {
        return ring.follow();
    }
    let budget = Arc::clone(&held.payload_budget);
    if held.refusals.waits(Attempt::Follow, &budget) {
        return Err(Failure::Budget);
    }
    held.refusals.attempt_now(Attempt::Follow, &budget);

    let followed = ring.follow();
    if followed == Err(Failure::Budget) {
        held.refusals.refuse(Attempt::Follow, &budget);
    } else {
        held.refusals.clear(Attempt::Follow);
    }
    followed
}

/// Puts `next` in place of the ring the store follows. The candidate of the old ring the budget
/// refused goes with it, so its refusal does too.
fn ring_replace(held: &mut Held, ring: &mut Ring, next: Ring) {
    *ring = next;
    held.refusals.clear(Attempt::LiveAdmission);
    held.refusals.clear(Attempt::LiveTake);
    // The new ring opens the newest run's at its own first look, which is a new attempt.
    held.refusals.clear(Attempt::Follow);
}

/// Takes in what the recording sealed after the newest second the store holds, and follows a new
/// ring from the newest sealed minute. It decodes those minutes in groups, as it does the whole
/// hour where the loaded hour no longer holds the store's newest second, which replaces the
/// store's seconds. A store whose hour left a sealed minute out retries it: it reads every minute
/// of the hour one at a time, which needs the memory of one minute. So does a store whose ring
/// overran while it followed it, which holds seconds past readings it never took.
fn refresh_load(
    root: &Path,
    held: &mut Held,
    ring: &mut Ring,
    shared: &Shared,
    operation: &Operation,
    leaves_out: bool,
) -> persistence::Result<bool> {
    let budget = Arc::clone(&held.payload_budget);
    let since = held.newest;
    let reads_hour = (held.left_out.is_some() && !leaves_out) || ring.reload_required();
    // A load that goes on from the newest second reads no minute left out before, which it then
    // still owes, and a load of the whole hour reads every minute again.
    let reads_on = leaves_out && !reads_hour;
    let mut accepted = true;
    let mut refused = false;
    let mut loaded = false;
    let mut checked_catalog = None;
    let mut next_ring = make_ring(root, &budget);
    let mut take = |continuity, run: &RunIdentity, second: &MachineSecond, apps: TickApps<'_>| {
        if !shared.active.load(Ordering::Acquire) {
            accepted = false;
        }
        if accepted {
            if !loaded {
                if continuity == recording::Continuity::Replace {
                    held.reset();
                }
                loaded = true;
            }
            accepted = held.take(run, second, apps);
            refused = !accepted;
        }
    };
    let outcome = if reads_hour {
        recording::load_payload_hour(
            root,
            &budget,
            operation,
            since.as_ref(),
            |run, second, apps| {
                take(recording::Continuity::Replace, run, second, apps);
            },
        )?
    } else {
        recording::load_payload_since(root, &budget, operation, since.as_ref(), &mut take)?
    };
    if accepted {
        next_ring.accept(outcome.terminal);
        // A continued load decoded none of the minutes the store took in before, which the store
        // holds, as it holds the seconds it follows from a ring past its catalog.
        checked_catalog = outcome.checked_catalog.or(outcome.continued_catalog);
    }
    let left_out = if reads_on {
        outcome.left_out.or(held.left_out)
    } else {
        outcome.left_out
    };
    if held.left_out != left_out {
        held.left_out = left_out;
        held.unpublished = true;
    }
    refresh_load_refusals(held, &budget, accepted, refused, reads_on);
    if accepted {
        coverage::accept_catalog(held, checked_catalog)?;
        held.resumes_from_newest = resumes_from_newest_leaving_out(left_out);
        refresh_load_finish(held, ring, next_ring, loaded);
    }
    Ok(accepted)
}

/// Records what the budget refused of a catch-up's load: its take of a second, `refused`, where
/// it was not `accepted`, and the minute it left out. A load that went on from the newest second,
/// `reads_on`, read no minute left out before, so only a minute it left out itself is refused
/// again.
fn refresh_load_refusals(
    held: &mut Held,
    budget: &ByteBudget,
    accepted: bool,
    refused: bool,
    reads_on: bool,
) {
    if refused {
        held.refusals.refuse(Attempt::CatchUp, budget);
    } else if accepted {
        held.refusals.clear(Attempt::CatchUp);
    }
    if held.left_out == Some(Failure::Budget) {
        if !reads_on {
            held.refusals.refuse(Attempt::LeftOut, budget);
        }
    } else {
        held.refusals.clear(Attempt::LeftOut);
    }
}

fn refresh_load_finish(held: &mut Held, ring: &mut Ring, next: Ring, loaded: bool) {
    if loaded {
        ring_replace(held, ring, next);
    } else {
        if held.left_out.is_some() {
            ring_replace(held, ring, next);
        }
        if let Err(failure) = ring.resume() {
            held.failure = Some(failure);
            held.unpublished = true;
        }
    }
}

#[derive(Clone, Copy)]
enum Publication {
    Complete,
    Progress,
    Deferred,
}

/// Takes in what the ring published since the last step, follows the newest run, and hands
/// over a View where anything changed. `waited` is how the wait before the step went.
/// The return value reports native admission.
fn step(
    held: &mut Held,
    ring: &mut Ring,
    waited: Result<(), Failure>,
    mailbox: &Mailbox<View>,
    operation: &Operation,
    publication: Publication,
) -> persistence::Result<NativeRead> {
    let progress = step_take(held, ring, waited, mailbox, operation, publication)?;
    // The exchange after the publish keeps a new second's way to the screen as short as it was,
    // and runs whether or not the step published.
    held.apps.exchange();
    // After the publish too, and once a step however many ticks it took.
    ring.release_pages();

    Ok(progress)
}

/// The work of `step` before it exchanges with the packing thread: takes in what the ring
/// published and publishes.
fn step_take(
    held: &mut Held,
    ring: &mut Ring,
    waited: Result<(), Failure>,
    mailbox: &Mailbox<View>,
    operation: &Operation,
    publication: Publication,
) -> persistence::Result<NativeRead> {
    operation.check()?;
    let mut failure = waited.err();

    let progress = match step_take_native(held, ring, operation) {
        Ok(progress) => progress,
        Err(read) => {
            failure = Some(read);
            NativeRead::Idle
        }
    };

    if let Err(followed) = ring_follow(held, ring) {
        failure = Some(followed);
    }

    operation.check()?;

    if ring.reload_required() {
        return Ok(progress);
    }

    if failure != held.failure {
        held.failure = failure;
        held.unpublished = true;
    }
    let complete = step_complete(held, ring);
    if held.unpublished {
        if matches!(publication, Publication::Deferred) {
            return Ok(progress);
        }
        if matches!(publication, Publication::Complete) {
            if !complete {
                if held.failure.is_none() {
                    return Ok(progress);
                }
            }
        }
        held.publish(mailbox);
    }
    Ok(progress)
}

/// Reads what the ring published, unless the budget refused the last read and the bytes its
/// refused charge asked for have not come free, which reads as that refusal again with no
/// attempt, since the candidate the ring keeps would ask for those bytes again.
fn step_take_native(
    held: &mut Held,
    ring: &mut Ring,
    operation: &Operation,
) -> Result<NativeRead, Failure> {
    let budget = Arc::clone(&held.payload_budget);
    if held.refusals.waits(Attempt::LiveAdmission, &budget) {
        return Err(Failure::Budget);
    }
    if held.refusals.waits(Attempt::LiveTake, &budget) {
        return Ok(NativeRead::Blocked);
    }

    held.refusals.attempt_now(Attempt::LiveAdmission, &budget);
    let read = read_native(held, ring, operation);
    match read {
        Ok(NativeRead::Blocked) => {
            held.refusals.clear(Attempt::LiveAdmission);
            held.refusals.refuse(Attempt::LiveTake, &budget);
        }
        Err(Failure::Budget) => {
            held.refusals.clear(Attempt::LiveTake);
            held.refusals.refuse(Attempt::LiveAdmission, &budget);
        }
        Ok(_) | Err(_) => {
            held.refusals.clear(Attempt::LiveAdmission);
            held.refusals.clear(Attempt::LiveTake);
        }
    }
    read
}

fn step_complete(held: &mut Held, ring: &mut Ring) -> bool {
    let status = ring.status();
    if held.source_status != status {
        held.source_status = status;
        held.unpublished = true;
    }
    let complete = match ring.caught_up() {
        Ok(complete) => complete,
        Err(failure) => {
            held.failure = Some(failure);
            held.unpublished = true;
            true
        }
    };
    let mut ring_complete = false;
    if complete {
        if held.failure.is_none() {
            ring_complete = held
                .newest
                .as_ref()
                .is_some_and(|newest| ring.complete(&newest.run.recording));
        }
    }
    if held.ring_complete != ring_complete {
        held.ring_complete = ring_complete;
        held.unpublished = true;
    }

    complete
}
