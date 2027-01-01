//! An explicit search of the interval the person was looking at when they left
//! the charts. A live append must never move a result out from under a click.
use std::ops::{Range, RangeInclusive};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui::{AppContext, Context, Entity, Focusable, Window};
use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::read::incident::flow::{self, Flow};
use recording_files::read::incident::search::{MATCHES_BYTES_MAX, Matches, Member, search};
use recording_files::read::incident::{
    INCIDENT_BYTES_MAX, Incident, LifetimeCPU, OPEN_CACHE_BYTES_MAX, Observation, Record,
    SampledCPU, Selection,
};
use recording_files::read::{OwnerProcess, Points, Reader};
use recording_files::second::{
    DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FASTEST_NS, FOOTPRINT_BYTES,
    NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, NetworkBytes, RESIDENT_BYTES, SYSTEM_NS, USER_NS,
};

use super::work::LONG_READ;
use super::{LiveDashboard, PageControls, ReadingName};
use crate::live_projection::{AppKeyed, measure_index};
use crate::live_started::{StartedAsked, Subject, Time};
use crate::native_input::{FIELD_BACKGROUND, Field, TextInput};

#[cfg(feature = "process-history")]
#[path = "live_process_descriptors.rs"]
mod descriptors;
#[path = "live_process_detail.rs"]
mod detail;

const PATH_BYTES_MAX: usize = 1_024;
/// How often one process is read before the page says that it cannot be.
const READS_MAX: usize = 3;
/// A search, one worker request, the field and the last query string. A detail read borrows the
/// same worker slot as search.
const INSPECTION_BYTES_MAX: usize = 2 * MATCHES_BYTES_MAX
    + size_of::<Inspection>()
    + size_of::<Work>()
    + size_of::<Answer>()
    + size_of::<Detail>()
    + PATH_BYTES_MAX
    + 5 * crate::native_text::TEXT_BYTES_MAX;
const _: () = {
    // One decoder without a cache of its own, beside the open-file caches of the charts and of
    // their readouts. One search result can be in flight while the one before is still shown.
    let payload = INCIDENT_BYTES_MAX + 2 * OPEN_CACHE_BYTES_MAX + INSPECTION_BYTES_MAX;
    assert!(payload <= 892 * 1_024 * 1_024);
};

/// The worker of the search, which stops once `stop` is set.
struct Active {
    stop: Arc<AtomicBool>,
    started: Instant,
}

/// The search of the recording's processes, which one worker at a time reads for.
#[derive(Default)]
pub(in crate::live_dashboard) struct ProcessReads {
    view: Option<gpui::WeakEntity<LiveDashboard>>,
    inspection: Option<Box<Inspection>>,
    /// The worker, none while none runs.
    active: Option<Active>,
}

impl Drop for ProcessReads {
    fn drop(&mut self) {
        self.stop_work();
    }
}

const SEARCH: Field = Field {
    id: "process-search",
    accessibility_id: "flightdeck.process-search",
    label: "Find a process by executable name or PID",
    placeholder: "Executable name or PID",
    hint: "Name or PID",
    width: 220.0,
    height: 29.0,
    background: FIELD_BACKGROUND,
};

struct Inspection {
    kept_from: Result<Option<u64>, ReadError>,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    #[cfg(all(test, feature = "automation"))]
    test_flows: Option<Arc<Vec<Flow>>>,
    window: Option<Range<u64>>,
    unsearched: Option<Unsearched>,
    field: Entity<TextInput>,
    _subscription: gpui::Subscription,
    text: String,
    /// The process the search was opened for, shown once the results list it.
    wanted: Option<Wanted>,
    /// The results shown, those of the text before while `text` is searched for.
    listed: Option<Listed>,
    /// Whether Enter was pressed since `text` was typed, which follows the first result it finds.
    entered: bool,
    /// Whether the window's last tick found the search, or the read of the process picked, still
    /// going on after `LONG_READ`.
    long: bool,
    selected: Option<Member>,
    #[cfg(feature = "process-history")]
    reveal: Option<descriptors::Reveal>,
    detail: Option<Box<Detail>>,
    error: Option<ReadError>,
}

/// What the search for `text` found.
struct Listed {
    matches: Rc<Matches>,
    /// The second the recording keeps the processes searched from, none where it keeps them all.
    kept_from: Option<u64>,
    text: String,
    /// How far the list is scrolled, from its top for each search.
    scroll: gpui::ScrollHandle,
}

struct Detail {
    sampled: SampledCPU,
    cpu: LifetimeCPU,
    observed: Observed,
    /// Who started it, none where naming them would tell nothing.
    started: Option<String>,
    /// The oldest second it was read from, on the recording's clock.
    first_stamp: Option<u64>,
    held: Option<HeldSample>,
}

/// What the samples of a process say of it together, over the stretch searched.
#[derive(Default)]
struct Observed {
    /// From the first wall second it was sampled in to the last, none where no tick sampled it.
    seconds: Option<RangeInclusive<u64>>,
    /// Its highest memory footprint, none where no sample read one.
    memory_highest: Option<u64>,
    /// The bytes it read from disk and those it wrote there, none where no sample read a change.
    disk_bytes: [Option<u64>; 2],
    /// The bytes it received from outside this Mac and those it sent there, none where no sample
    /// read them.
    network_bytes: [Option<u64>; 2],
    /// The first wall second whose sample read `network_bytes`.
    network_first: Option<u64>,
    energy: Energy,
    on_fastest: OnFastest,
}

/// The CPU time a process used in the samples that say which kind of core ran it, those of an older
/// Flightdeck saying nothing of it.
#[derive(Default)]
struct OnFastest {
    fastest_ns: u64,
    all_ns: u64,
}

impl OnFastest {
    fn add(&mut self, [fastest, user, system]: [u64; 3]) -> Option<()> {
        self.fastest_ns = self.fastest_ns.checked_add(fastest)?;
        self.all_ns = self.all_ns.checked_add(user)?.checked_add(system)?;
        Some(())
    }

    /// The part of its CPU time the fastest cores ran, none where it used none that says. macOS
    /// counts that part apart from the whole, so it can come out a little over it.
    fn percent(&self) -> Option<f64> {
        let [fastest, all] = [self.fastest_ns, self.all_ns].map(|time| time.to_f64());
        let all = all.filter(|all| *all > 0.0)?;
        Some((fastest? * 100.0 / all).min(100.0))
    }
}

/// The energy a process used over the ticks that read it, which divided by their time is its power.
#[derive(Default)]
struct Energy {
    nanojoules: u64,
    elapsed_ns: u64,
    /// The tick counted last, since an exec inside one gives it two samples.
    tick_ns: Option<u64>,
}

impl Energy {
    fn add(&mut self, change: u64, row: &Observation) -> Option<()> {
        let elapsed = row.elapsed_ns?;
        self.nanojoules = self.nanojoules.checked_add(change)?;
        if self.tick_ns != Some(row.continuous_ns) {
            self.elapsed_ns = self.elapsed_ns.checked_add(elapsed)?;
            self.tick_ns = Some(row.continuous_ns);
        }
        Some(())
    }

    /// None where no tick read a change.
    fn watts(&self) -> Option<f64> {
        let [energy, elapsed] = [self.nanojoules, self.elapsed_ns].map(|count| count.to_f64());
        let elapsed = elapsed.filter(|elapsed| *elapsed > 0.0)?;
        Some(energy? / elapsed)
    }
}

impl Observed {
    /// Refuses changes a recording cannot hold, whose sum passes what a counter counts to.
    fn add(&mut self, row: &Observation) -> Result<(), ReadError> {
        let Record::Sample {
            usage, invalid_cpu, ..
        } = &row.record
        else {
            return Ok(());
        };
        let second = row.place.name().wall_second;
        self.seconds = Some(match &self.seconds {
            Some(seconds) => second.min(*seconds.start())..=second.max(*seconds.end()),
            None => second..=second,
        });
        if let Some(bytes) = usage.memory_bytes(FOOTPRINT_BYTES)
            && let Ok(bytes) = u64::try_from(bytes)
        {
            self.memory_highest = self.memory_highest.max(Some(bytes));
        }

        // A change with no time to it is the first of a run, whose counters started before it.
        let measured = row.elapsed_ns.is_some_and(|elapsed| elapsed > 0);
        let change = |field: usize| {
            let change = usage.values[field];
            let measured = measured && usage.has(field);
            measured.then(|| u64::try_from(change).map_err(|_| ReadError::Refused))
        };
        let disk = [DISK_READ_BYTES, DISK_WRITTEN_BYTES];
        let network = [NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES];
        let totals = self.disk_bytes.iter_mut().zip(disk);
        for (total, field) in totals.chain(self.network_bytes.iter_mut().zip(network)) {
            if let Some(change) = change(field).transpose()? {
                let sum = total.unwrap_or(0).checked_add(change);
                *total = Some(sum.ok_or(ReadError::Refused)?);
            }
        }
        if self.network_bytes != [None; 2] {
            self.network_first = self.network_first.or(Some(second));
        }
        if let Some(change) = change(ENERGY_NJ).transpose()? {
            self.energy.add(change, row).ok_or(ReadError::Refused)?;
        }
        let times = [FASTEST_NS, USER_NS, SYSTEM_NS].map(change);
        if let [Some(fastest), Some(user), Some(system)] = times
            && *invalid_cpu == [false; 2]
        {
            let times = [fastest?, user?, system?];
            self.on_fastest.add(times).ok_or(ReadError::Refused)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct HeldSample {
    resident_bytes: Option<u64>,
    footprint_bytes: Option<u64>,
    network: Option<NetworkBytes>,
    #[cfg(feature = "process-history")]
    descriptors: Option<descriptors::Page>,
    transfer: Option<Transfer>,
    sampled: bool,
}

struct Transfer {
    report: flow::Report,
    page: Arc<ConnectionPage>,
    #[cfg(feature = "automation")]
    disk_written: Option<u64>,
    end_ns: u64,
}

#[derive(Default)]
struct ConnectionPage {
    first: usize,
    revealed: bool,
}

impl HeldSample {
    fn observe(&mut self, row: &Observation, flows: &[Flow]) -> Result<(), ReadError> {
        let Record::Sample { usage, .. } = &row.record else {
            return Ok(());
        };
        // A sweep and an exit can straddle exec in this same lifetime.
        // Neither snapshot can stand for both. Keep the independent CPU card.
        if self.sampled {
            *self = Self {
                sampled: true,
                ..Self::default()
            };
            return Ok(());
        }
        self.sampled = true;
        // Memory is a snapshot even when the first tick gives no counter changes.
        let memory = |field| {
            let bytes = usage.memory_bytes(field)?;
            u64::try_from(bytes).ok()
        };
        self.resident_bytes = memory(RESIDENT_BYTES);
        self.footprint_bytes = memory(FOOTPRINT_BYTES);
        self.network = row.network;
        #[cfg(feature = "automation")]
        let disk_written = row
            .elapsed_ns
            .filter(|&elapsed| elapsed > 0 && usage.has(DISK_WRITTEN_BYTES))
            .and_then(|_| u64::try_from(usage.values[DISK_WRITTEN_BYTES]).ok());
        self.transfer = Some(Transfer {
            report: flow::reconcile(row, flows)?,
            page: Arc::default(),
            #[cfg(feature = "automation")]
            disk_written,
            end_ns: row.continuous_ns,
        });
        Ok(())
    }
}

enum Request {
    Find(String),
    Inspect(Member),
    CheckRetention,
}

enum Answer {
    /// What a search found, and the second the recording keeps the processes searched from, none
    /// where it let go of none of them.
    Found(Matches, Option<u64>),
    Inspected(Box<Detail>),
    Retained,
    Changed(Result<Option<u64>, ReadError>),
}

struct Work {
    path: PathBuf,
    kept_from: Result<Option<u64>, ReadError>,
    /// The oldest second the list or the card shown was read from, on the recording's clock.
    first_stamp: Option<u64>,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    #[cfg(all(test, feature = "automation"))]
    test_flows: Option<std::sync::Weak<Vec<Flow>>>,
    #[cfg(feature = "automation")]
    trial: Option<Arc<crate::descriptor_trial::Trial>>,
    #[cfg(feature = "process-history")]
    reveal: Option<descriptors::Reveal>,
    request: Request,
    cancelled: Arc<AtomicBool>,
}

/// One process of the recording while it ran one program, whatever PID another boot or a later
/// process gave again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) boot: u128,
    pub(crate) unique_id: u64,
    pub(crate) pid: i32,
    pub(crate) executable: Vec<u8>,
}

impl Wanted {
    /// The process `key` names, none where it names no process and where macOS gave the process no
    /// ID to find it by.
    pub(crate) fn of((kind, key): &AppKeyed) -> Option<Self> {
        let process = OwnerProcess::of(*kind, key)?;
        (process.unique_id != 0).then_some(Self {
            boot: process.boot,
            unique_id: process.unique_id,
            pid: process.pid,
            executable: process.executable_name.to_vec(),
        })
    }

    /// The key `page` gives it, among the results of a search too.
    #[cfg(feature = "automation")]
    pub(crate) fn word(&self) -> String {
        format!("{:032x}:{}", self.boot, self.unique_id)
    }

    fn names(&self, member: &Member) -> bool {
        self.boot == member.boot
            && self.unique_id == member.identity.unique_id
            && self.executable == member.group.executable
    }
}

/// The part of the recording a search opened from a page covers.
struct Stretch {
    kept_from: Option<u64>,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    /// The range around a second held.
    window: Option<Range<u64>>,
    unsearched: Option<Unsearched>,
}

/// What of the seconds the page shows a search leaves out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unsearched {
    /// Those before the newest hour, since the range is longer than a search reads.
    Older,
    /// The second held, which the recording let go of.
    Held,
}

fn searchable(seconds: &Range<u64>) -> bool {
    seconds.end - seconds.start <= crate::time_range::LOADED_SECONDS
}

impl LiveDashboard {
    pub(crate) fn inspecting_processes(&self) -> bool {
        self.process_reads.borrow().inspection.is_some()
    }

    /// Whether the process search has read what it shows or says why it cannot, none while the page
    /// shows no search.
    #[cfg(feature = "automation")]
    pub(crate) fn processes_read_ended(&self) -> Option<bool> {
        let reads = self.process_reads.borrow();
        let inspection = reads.inspection.as_ref()?;
        Some(inspection.request().is_none())
    }

    /// The wall seconds the process search reads.
    #[cfg(test)]
    pub(crate) fn processes_searched_test(&self) -> Option<Range<u64>> {
        let reads = self.process_reads.borrow();
        Some(reads.inspection.as_ref()?.seconds.clone())
    }

    /// The list the process search shows, which goes once another takes its place.
    #[cfg(test)]
    pub(crate) fn processes_listed_test(&self) -> Option<std::rc::Weak<Matches>> {
        let reads = self.process_reads.borrow();
        reads
            .inspection
            .as_ref()?
            .listed
            .as_ref()
            .map(|listed| Rc::downgrade(&listed.matches))
    }

    pub(crate) fn leave_processes(&mut self) {
        self.process_reads.borrow_mut().cancel();
    }

    /// Searches what the page already shows, none while it shows no reading. The incident reader
    /// accepts an hour of history or one tick inside a longer range, so of a longer range it
    /// searches the newest hour.
    fn process_stretch(&self) -> Option<Stretch> {
        let chart = self.files_chart_shown()?;
        let controls = chart
            .pending
            .as_ref()
            .map_or_else(|| PageControls::of(self), |pending| pending.controls);
        let range = chart.panels_seconds.clone();
        if range.is_empty() {
            return None;
        }
        if let Some(second) = controls.exact_second(chart) {
            return Some(Stretch {
                kept_from: chart.kept_from,
                seconds: second..second.strict_add(1),
                held: chart.displayed_reading(),
                window: Some(range),
                unsearched: chart.readouts_span().map(|_| Unsearched::Held),
            });
        }

        let range = self.process_stretch_newest(range);
        let (first, unsearched) = if searchable(&range) {
            (range.start, None)
        } else {
            let first = range.end - crate::time_range::LOADED_SECONDS;
            (first, Some(Unsearched::Older))
        };
        Some(Stretch {
            kept_from: chart.kept_from,
            seconds: first..range.end,
            held: None,
            window: None,
            unsearched,
        })
    }

    /// The wall seconds `range` of the charts moved on to the newest second read where they follow
    /// it, since the graphs of a long range stand still until their next point ends, and what
    /// started since would not be found.
    fn process_stretch_newest(&self, range: Range<u64>) -> Range<u64> {
        let newest = self.files_newest_second();
        let newest = newest.filter(|_| self.charts_follow_newest());
        let on = newest.map_or(0, |newest| (newest + 1).saturating_sub(range.end));
        range.start + on..range.end + on
    }

    /// Opens the search of every process, and the card of the one `wanted` once it lists it.
    pub(crate) fn find_every_process(
        &mut self,
        wanted: Option<Wanted>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The PID leads the results whatever else holds its digits.
        let text = wanted.as_ref().map(|wanted| wanted.pid.to_string());
        self.open_search((text.unwrap_or_default(), wanted), window, cx);
    }

    /// Opens the search of every process with `text` in its field.
    pub(crate) fn search_processes(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_search((text.to_owned(), None), window, cx);
    }

    fn open_search(
        &mut self,
        (text, wanted): (String, Option<Wanted>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(stretch) = self.process_stretch() else {
            return;
        };
        self.native.cancel_open();
        self.chart_inspector = None;
        self.end_reading_preview(cx);
        // The page behind needs a fresh read. The window stays visible, so
        // its first frame back can draw while that read runs.
        self.process_reads.borrow_mut().cancel();
        if let Some(chart) = &mut self.files_chart {
            chart.pending = None;
            chart.work = super::work::Queue::default();
            chart.opening_wake = true;
        }
        let field = cx.new(|cx| TextInput::new(SEARCH, cx));
        if !text.is_empty() {
            field.update(cx, |field, cx| field.replace(&text, window, cx));
        }
        let subscription = cx.observe_in(&field, window, |page, field, window, cx| {
            page.process_search_changed(&field, window, cx);
        });
        window.focus(&field.focus_handle(cx), cx);
        self.process_reads.borrow_mut().inspection = Some(Box::new(Inspection {
            kept_from: Ok(stretch.kept_from),
            seconds: stretch.seconds,
            held: stretch.held,
            window: stretch.window,
            unsearched: stretch.unsearched,
            field,
            _subscription: subscription,
            text,
            wanted,
            #[cfg(all(test, feature = "automation"))]
            test_flows: None,
            listed: None,
            entered: false,
            long: false,
            selected: None,
            #[cfg(feature = "process-history")]
            reveal: None,
            detail: None,
            error: None,
        }));
        cx.notify();
    }

    /// The search freezes its window and releases the chart watch. An active
    /// search or detail read already checks retention before returning.
    pub(super) fn check_inspection_retention(&self, cx: &mut Context<Self>) {
        // A tick can run after a new selection but before its first draw.
        // Let that selection use the slot as it also checks the cutoff.
        self.process_read(cx, |panel| {
            panel.request().or(Some(Request::CheckRetention))
        });
    }

    /// Searches for what `field` now holds. Enter presses the first result, once the search has
    /// found it.
    fn process_search_changed(
        &mut self,
        field: &Entity<TextInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let submitted = field.update(cx, |field, _| field.submission.take());
        let mut reads = self.process_reads.borrow_mut();
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        let text = &field.read(cx).text.content;
        if panel.text != *text {
            panel.text.clone_from(text);
            // The results stay until those of the new text take their place.
            panel.wanted = None;
            panel.entered = false;
            panel.deselect();
            panel.long &= !panel.found();
            reads.stop_work();
            cx.notify();
            return;
        }
        panel.entered |= submitted.is_some();
        drop(reads);
        self.process_entered(window, cx);
    }

    /// Follows the first result where Enter was pressed and the search has found the results.
    pub(in crate::live_dashboard) fn process_entered(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut reads = self.process_reads.borrow_mut();
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        if !panel.found() || !std::mem::take(&mut panel.entered) {
            return;
        }
        let listed = panel.listed.as_ref();
        let first = listed.is_some_and(|listed| !listed.matches.members.is_empty());
        drop(reads);
        if first {
            self.process_follow(0, window, cx);
        }
    }

    /// A search keeps the decoder's one slot even across a close and reopen. Only the most recent
    /// request waits for the slot.
    pub(in crate::live_dashboard) fn process_request(&mut self, cx: &mut Context<Self>) {
        self.process_read(cx, Inspection::request);
    }

    fn process_read(
        &self,
        cx: &mut Context<Self>,
        request: impl FnOnce(&Inspection) -> Option<Request>,
    ) {
        let mut reads = self.process_reads.borrow_mut();
        reads.view = Some(cx.weak_entity());
        if reads.active.is_some() {
            return;
        }
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        let Some(request) = request(panel) else {
            return;
        };
        let Some(path) = self.files_shown_recording() else {
            return;
        };
        if path.as_os_str().len() > PATH_BYTES_MAX {
            panel.error = Some(ReadError::Refused);
            return;
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let work = Work {
            #[cfg(feature = "automation")]
            trial: cx
                .try_global::<crate::control::headless::DescriptorAccess>()
                .filter(|access| access.0.recording == path)
                .map(|access| Arc::clone(&access.0)),
            #[cfg(feature = "process-history")]
            reveal: panel.reveal.clone(),
            path: path.into(),
            kept_from: panel.kept_from,
            first_stamp: panel.first_stamp(),
            seconds: panel.seconds.clone(),
            held: panel.held,
            #[cfg(all(test, feature = "automation"))]
            test_flows: panel.test_flows.as_ref().map(Arc::downgrade),
            request,
            cancelled: Arc::clone(&cancelled),
        };
        reads.active = Some(Active {
            stop: cancelled,
            started: cx.background_executor().now(),
        });
        let slot = Rc::downgrade(&self.process_reads);
        let worker = cx.background_executor().spawn(async move { work.run() });
        cx.spawn(async move |_, cx| {
            let result = worker.await;
            let Some(slot) = slot.upgrade() else { return };
            let view = slot.borrow_mut().finish(result);
            if let Some(view) = view {
                view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }
}

impl ProcessReads {
    /// Leaves the search and stops what it reads.
    pub(super) fn cancel(&mut self) {
        if self.inspection.take().is_some() {
            self.stop_work();
        }
    }

    fn stop_work(&self) {
        if let Some(active) = &self.active {
            active.stop.store(true, Ordering::Relaxed);
        }
    }

    /// At a tick of the window at `now`, whether the search or the read of the process picked
    /// became long since the last.
    pub(super) fn long_begins(&mut self, now: Instant) -> bool {
        let (Some(active), Some(panel)) = (&self.active, &mut self.inspection) else {
            return false;
        };
        let awaited = !panel.found() || panel.selected.is_some() && panel.detail.is_none();
        let long = awaited && now.duration_since(active.started) >= LONG_READ;
        long && !std::mem::replace(&mut panel.long, true)
    }

    fn finish(
        &mut self,
        result: Result<Option<Answer>, ReadError>,
    ) -> Option<Entity<LiveDashboard>> {
        let Some(Active { stop, .. }) = self.active.take() else {
            unreachable!("only the active worker can finish");
        };
        if !stop.load(Ordering::Relaxed)
            && let Some(panel) = &mut self.inspection
        {
            match result {
                Ok(Some(Answer::Found(matches, kept_from))) => panel.list(matches, kept_from),
                Ok(Some(Answer::Inspected(detail))) => panel.detail = Some(detail),
                Ok(Some(Answer::Retained)) => return None,
                Ok(Some(Answer::Changed(cutoff))) => {
                    panel.kept_from = cutoff;
                    panel.clear_results();
                    panel.error = cutoff.err();
                }
                Ok(None) => unreachable!("only a cancelled read stops early"),
                Err(error) => {
                    // What another text found never stands for a search that failed.
                    if !panel.found() {
                        panel.clear_results();
                    }
                    panel.error = Some(error);
                }
            }
        }
        self.view.as_ref()?.upgrade()
    }
}

impl Inspection {
    fn reset(&mut self) {
        self.selected = None;
        self.wanted = None;
        self.entered = false;
        self.clear_results();
    }

    /// Whether the results shown are those of the text searched for.
    fn found(&self) -> bool {
        let listed = self.listed.as_ref();
        listed.is_some_and(|listed| listed.text == self.text)
    }

    /// Lists `matches`, of the processes the recording keeps from `kept_from`, or shows the process
    /// the search was opened for.
    fn list(&mut self, matches: Matches, kept_from: Option<u64>) {
        let wanted = self.wanted.take();
        let place = wanted.and_then(|wanted| {
            let mut members = matches.members.iter();
            members.position(|member| wanted.names(member))
        });
        self.listed = Some(Listed {
            matches: Rc::new(matches),
            kept_from,
            text: self.text.clone(),
            scroll: gpui::ScrollHandle::new(),
        });
        self.long = false;
        if let Some(place) = place {
            self.select(place);
        }
    }

    /// A retention change keeps the selected identity for a fresh detail read.
    fn clear_results(&mut self) {
        self.listed = None;
        self.long = false;
        #[cfg(feature = "process-history")]
        {
            self.reveal = None;
        }
        self.detail = None;
        self.error = None;
    }

    /// Opens the card of the result at `index`, beside the results.
    fn select(&mut self, index: usize) {
        let Some(listed) = &self.listed else {
            return;
        };
        let member = listed.matches.members[index].clone();
        self.deselect();
        self.long = false;
        self.selected = Some(member);
    }

    /// Closes the card, which leaves the results as they are.
    fn deselect(&mut self) {
        self.selected = None;
        #[cfg(feature = "process-history")]
        {
            self.reveal = None;
        }
        self.detail = None;
        self.error = None;
    }

    /// The oldest second the list and the card were read from, on the recording's clock.
    fn first_stamp(&self) -> Option<u64> {
        let detail = self.detail.as_ref().and_then(|detail| detail.first_stamp);
        let listed = self.listed.as_ref();
        let list = listed.and_then(|listed| listed.matches.first_stamp);
        detail.into_iter().chain(list).min()
    }

    fn request(&self) -> Option<Request> {
        if self.window.is_some() && self.held.is_none() {
            return None;
        }
        if self.error.is_some() {
            return None;
        }
        if !self.found() {
            return Some(Request::Find(self.text.clone()));
        }
        let selected = self.selected.as_ref().filter(|_| self.detail.is_none())?;
        Some(Request::Inspect(selected.clone()))
    }
}

impl Work {
    fn run(self) -> Result<Option<Answer>, ReadError> {
        let answer = self.read();
        if self.cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        // A changed cutoff invalidates the list and the detail together.
        // Never publish the answer of a read that crossed that change.
        let cutoff = recording_files::read::kept_from(&self.path);
        let first_stamp = match &answer {
            Ok(Some(Answer::Found(matches, _))) => matches.first_stamp,
            // The list the card was picked from stays beside it.
            Ok(Some(Answer::Inspected(detail))) => detail
                .first_stamp
                .map(|first| self.first_stamp.map_or(first, |list| list.min(first))),
            Ok(Some(Answer::Retained)) => self.first_stamp,
            Ok(Some(Answer::Changed(_)) | None) | Err(_) => None,
        };
        if cutoff == self.kept_from || self.expires_nothing(cutoff, first_stamp) {
            answer
        } else {
            Ok(Some(Answer::Changed(cutoff)))
        }
    }

    /// Whether the cutoff moved to `cutoff` only as the recording aged, past seconds older than
    /// `first_stamp`, so it takes none of those the answer was read from.
    fn expires_nothing(
        &self,
        cutoff: Result<Option<u64>, ReadError>,
        first_stamp: Option<u64>,
    ) -> bool {
        let (Ok(Some(before)), Ok(Some(after))) = (self.kept_from, cutoff) else {
            return false;
        };
        first_stamp.is_some_and(|first| before < after && after <= first)
    }

    fn read(&self) -> Result<Option<Answer>, ReadError> {
        let cancelled = || self.cancelled.load(Ordering::Relaxed);
        if cancelled() {
            return Ok(None);
        }
        let member = match &self.request {
            Request::CheckRetention => return Ok(Some(Answer::Retained)),
            Request::Find(text) => {
                let found = search(
                    &self.path,
                    self.seconds.clone(),
                    self.held,
                    None,
                    text,
                    cancelled,
                )?;
                let Some(found) = found else {
                    return Ok(None);
                };
                let kept_from = self.seconds_kept_from()?;
                return Ok(Some(Answer::Found(found, kept_from)));
            }
            Request::Inspect(member) => member,
        };
        // Current recordings carry process totals only. Never manufacture a
        // connection from a descriptor snapshot or a matching disk write.
        #[cfg(all(test, feature = "automation"))]
        let grant = self.test_flows.as_ref().and_then(std::sync::Weak::upgrade);
        #[cfg(all(test, feature = "automation"))]
        let flows = grant.as_ref().map_or(&[][..], |flows| flows.as_slice());
        #[cfg(not(all(test, feature = "automation")))]
        let flows = &[];
        // A minute sealed under the pages takes their file away, so they start over.
        for _read in 1..READS_MAX {
            let read = self.inspect(member, flows);
            if !matches!(read, Err(ReadError::Refused)) {
                return read;
            }
        }
        self.inspect(member, flows)
    }

    /// The second the recording keeps the seconds searched from, where it let go of the first of
    /// them: none where it let go of none.
    fn seconds_kept_from(&self) -> Result<Option<u64>, ReadError> {
        let mut points = Points::new(&[]);
        Reader::new().read_seconds(&self.path, self.seconds.clone(), &mut points)?;
        Ok(points.let_go_until(&self.seconds))
    }

    fn inspect(&self, member: &Member, flows: &[Flow]) -> Result<Option<Answer>, ReadError> {
        let selection = Selection {
            kind: member.group.kind,
            app: &member.group.app,
            executable: &member.group.executable,
            seconds: self.seconds.clone(),
            held: self.held,
        };
        let mut incident =
            Incident::for_process(&self.path, selection, member.boot, &member.identity)?;
        #[cfg(feature = "process-history")]
        let history = self.held.and_then(|_| incident.descriptor_history());
        let mut held = self.held.map(|_| HeldSample::default());
        let mut observed = Observed::default();
        #[cfg(feature = "process-history")]
        let mut observation = None;
        for _page in 0..incident.pages_max() {
            if self.cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let page = incident.page()?;
            for row in &page.rows {
                observed.add(row)?;
            }
            if let Some(sample) = &mut held {
                for row in &page.rows {
                    sample.observe(row, flows)?;
                    #[cfg(feature = "process-history")]
                    if matches!(row.record, Record::Sample { .. }) {
                        observation = Some((row.place, row.identity, row.continuous_ns));
                    }
                }
            }
            let Some(next) = page.continuation else {
                let cpu = page.lifetime.ok_or(ReadError::Refused)?;
                #[cfg(feature = "process-history")]
                if !cpu.conflict
                    && let Some(sample) = &mut held
                    && sample.transfer.is_some()
                    && let Some((place, identity, time)) = observation
                    && let Some(history) = &history
                {
                    sample.descriptors = descriptors::Page::read(
                        history,
                        #[cfg(feature = "automation")]
                        self.trial.as_deref(),
                        place,
                        identity,
                        time,
                        self.reveal.as_ref(),
                    );
                }
                return Ok(Some(Answer::Inspected(Box::new(Detail {
                    sampled: page.sampled,
                    cpu,
                    started: self.inspect_started(member, &observed)?,
                    observed,
                    first_stamp: page.first_stamp,
                    held,
                }))));
            };
            incident = next;
        }
        unreachable!("the page bound covers every row and part")
    }

    /// Who started `member`, `observed` over the stretch searched. Its PID may name another
    /// process before it started and after it exited, so only the seconds it was seen in say.
    fn inspect_started(
        &self,
        member: &Member,
        observed: &Observed,
    ) -> Result<Option<String>, ReadError> {
        let time = match (self.held, &observed.seconds) {
            (Some(name), _) => Time::Second(name.wall_second, Some(name)),
            (None, Some(seconds)) => Time::Range(*seconds.start()..*seconds.end() + 1),
            (None, None) => Time::Range(self.seconds.clone()),
        };
        let asked = StartedAsked {
            subject: Subject::Process {
                pid: member.identity.pid,
                executable: member.group.executable.clone(),
            },
            measure: measure_index("cpu_ns"),
            time,
        };
        let started = asked.read(&mut Reader::new(), &self.path)?;
        Ok(started.names(&asked.subject))
    }
}
