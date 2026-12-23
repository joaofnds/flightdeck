//! An explicit search of the interval the person was looking at when they left
//! the charts. A live append must never move a result out from under a click.
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AppContext, Context, Entity, Focusable, Window};
use recording_files::ReadError;
use recording_files::read::incident::flow::{self, Flow};
use recording_files::read::incident::search::{Group, Matches, Member, search};
use recording_files::read::incident::{
    Incident, LifetimeCPU, Observation, Record, SampledCPU, Selection,
};
use recording_files::second::{DISK_WRITTEN_BYTES, FOOTPRINT_BYTES, NetworkBytes, RESIDENT_BYTES};

use super::{GroupControls, IncidentReads, LiveDashboard, ReadingName, files_app_key};
use crate::native_input::{FIELD_BACKGROUND, Field, TextInput};

#[cfg(feature = "automation")]
#[path = "live_process_descriptors.rs"]
mod descriptors;
#[path = "live_process_detail.rs"]
mod detail;

// A retained group filter, one worker request, the field and the last
// query string. A detail read borrows the same worker slot as search.
pub(super) const INSPECTION_BYTES_MAX: usize =
    recording_files::read::incident::search::MATCHES_BYTES_MAX
        + size_of::<Inspection>()
        + size_of::<Work>()
        + size_of::<Answer>()
        + size_of::<Detail>()
        + 4 * crate::live_request::APP_KEY_BYTES_MAX
        + super::PATH_BYTES_MAX
        + 4 * crate::native_text::TEXT_BYTES_MAX;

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

pub(super) struct Inspection {
    kept_from: Result<Option<u64>, ReadError>,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    #[cfg(all(test, feature = "automation"))]
    test_flows: Option<Arc<Vec<Flow>>>,
    window: Option<Range<u64>>,
    /// Whether the range shown is longer than a search reads, so it covers the newest hour alone.
    newest_alone: bool,
    field: Entity<TextInput>,
    _subscription: gpui::Subscription,
    group: Option<Group>,
    text: String,
    /// The process the search was opened for, shown once the results list it.
    wanted: Option<Wanted>,
    matches: Option<Rc<Matches>>,
    selected: Option<Member>,
    #[cfg(feature = "automation")]
    reveal: Option<descriptors::Reveal>,
    detail: Option<Box<Detail>>,
    error: Option<ReadError>,
}

struct Detail {
    sampled: SampledCPU,
    cpu: LifetimeCPU,
    held: Option<HeldSample>,
}

#[derive(Default)]
struct HeldSample {
    resident_bytes: Option<u64>,
    footprint_bytes: Option<u64>,
    network: Option<NetworkBytes>,
    #[cfg(feature = "automation")]
    descriptors: Option<descriptors::Page>,
    transfer: Option<Transfer>,
    sampled: bool,
}

struct Transfer {
    report: flow::Report,
    page: Arc<ConnectionPage>,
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
        let bytes = |field| {
            if usage.has(field) {
                u64::try_from(usage.values[field]).ok()
            } else {
                None
            }
        };
        // Memory is a snapshot even when the first tick gives no counter changes.
        self.resident_bytes = bytes(RESIDENT_BYTES);
        self.footprint_bytes = bytes(FOOTPRINT_BYTES);
        self.network = row.network;
        let disk_written = row
            .elapsed_ns
            .filter(|&elapsed| elapsed > 0)
            .and_then(|_| bytes(DISK_WRITTEN_BYTES));
        self.transfer = Some(Transfer {
            report: flow::reconcile(row, flows)?,
            page: Arc::default(),
            disk_written,
            end_ns: row.continuous_ns,
        });
        Ok(())
    }
}

enum Request {
    Find(Option<Group>, String),
    Inspect(Member),
    CheckRetention,
}

enum Answer {
    Found(Matches),
    Inspected(Box<Detail>),
    Retained,
    Changed(Result<Option<u64>, ReadError>),
}

struct Work {
    path: PathBuf,
    kept_from: Result<Option<u64>, ReadError>,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    #[cfg(all(test, feature = "automation"))]
    test_flows: Option<std::sync::Weak<Vec<Flow>>>,
    #[cfg(feature = "automation")]
    trial: Option<Arc<crate::descriptor_trial::Trial>>,
    #[cfg(feature = "automation")]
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
    newest_alone: bool,
}

fn searchable(seconds: &Range<u64>) -> bool {
    seconds.end - seconds.start <= crate::time_range::LOADED_SECONDS
}

impl LiveDashboard {
    pub(crate) fn inspecting_processes(&self) -> bool {
        self.incident.borrow().inspection.is_some()
    }

    pub(crate) fn leave_processes(&mut self) {
        self.incident.borrow_mut().cancel_inspection();
    }

    /// Searches what the page already shows, none while it shows no reading. The incident reader
    /// accepts an hour of history or one tick inside a longer range, so a dashboard of a longer
    /// range searches its newest hour. Apps offers no search there.
    fn process_stretch(&self) -> Option<Stretch> {
        let chart = self.files_chart_shown()?;
        let controls = chart
            .pending
            .as_ref()
            .map_or_else(|| GroupControls::of(self), |pending| pending.controls);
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
                newest_alone: false,
            });
        }

        let newest_alone = !searchable(&range);
        if newest_alone && !self.board_shown() {
            return None;
        }
        let first = if newest_alone {
            range.end - crate::time_range::LOADED_SECONDS
        } else {
            range.start
        };
        Some(Stretch {
            kept_from: chart.kept_from,
            seconds: first..range.end,
            held: None,
            window: None,
            newest_alone,
        })
    }

    /// Opens the search from Apps, within the process group picked there.
    pub(crate) fn find_processes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.files_chart_shown().and_then(|chart| {
            let filter = self.displayed_group()?;
            let (kind, app) = files_app_key(chart.read_app.as_ref()?).ok()?;
            let executable = crate::live_process_history::name_bytes(filter).ok()??;
            Some(Group {
                kind,
                app,
                executable,
            })
        });
        self.find_processes_of(group, None, window, cx);
    }

    /// Opens the search of every process, and the card of the one `wanted` once it lists it.
    pub(crate) fn find_every_process(
        &mut self,
        wanted: Option<Wanted>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.find_processes_of(None, wanted, window, cx);
    }

    fn find_processes_of(
        &mut self,
        group: Option<Group>,
        wanted: Option<Wanted>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(stretch) = self.process_stretch() else {
            return;
        };
        self.native.cancel_open();
        self.picker = None;
        self.chart_inspector = None;
        self.end_reading_preview(cx);
        // The page behind needs a fresh read. The window stays visible, so
        // its first frame back can draw while that read runs.
        self.incident.borrow_mut().invalidate();
        if let Some(chart) = &mut self.files_chart {
            chart.pending = None;
            chart.work = super::super::work::Queue::default();
            chart.opening_wake = true;
        }
        let field = cx.new(|cx| TextInput::new(SEARCH, cx));
        if let Some(wanted) = &wanted {
            // The PID leads the results whatever else holds its digits.
            field.update(cx, |field, cx| {
                field.replace(&wanted.pid.to_string(), window, cx);
            });
        }
        let subscription = cx.observe(&field, |page, field, cx| {
            page.process_search_changed(&field, cx);
        });
        window.focus(&field.focus_handle(cx), cx);
        self.incident.borrow_mut().inspection = Some(Box::new(Inspection {
            kept_from: Ok(stretch.kept_from),
            seconds: stretch.seconds,
            held: stretch.held,
            window: stretch.window,
            newest_alone: stretch.newest_alone,
            field,
            _subscription: subscription,
            group,
            text: wanted
                .as_ref()
                .map_or_else(String::new, |wanted| wanted.pid.to_string()),
            wanted,
            #[cfg(all(test, feature = "automation"))]
            test_flows: None,
            matches: None,
            selected: None,
            #[cfg(feature = "automation")]
            reveal: None,
            detail: None,
            error: None,
        }));
        cx.notify();
    }

    /// The search freezes its window and releases the chart watch. An active
    /// search or detail read already checks retention before returning.
    pub(in crate::live_dashboard::files_chart) fn check_inspection_retention(
        &self,
        cx: &mut Context<Self>,
    ) {
        // A tick can run after a new selection but before its first draw.
        // Let that selection use the slot as it also checks the cutoff.
        self.process_read(cx, |panel| {
            panel.request().or(Some(Request::CheckRetention))
        });
    }

    fn process_search_changed(&mut self, field: &Entity<TextInput>, cx: &mut Context<Self>) {
        let mut reads = self.incident.borrow_mut();
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        let submitted = field
            .update(cx, |field, _| field.submission.take())
            .is_some();
        let text = &field.read(cx).text.content;
        if panel.text != *text {
            panel.text.clone_from(text);
            panel.reset();
        } else if submitted
            && panel
                .matches
                .as_ref()
                .is_some_and(|list| !list.members.is_empty())
        {
            panel.select(0);
        } else {
            return;
        }
        reads.stop_inspection_work();
        cx.notify();
    }

    /// The group reader and this page share one decoder slot, even across a
    /// close and reopen. Only the most recent request waits for the slot.
    pub(super) fn process_request(&mut self, cx: &mut Context<Self>) {
        self.process_read(cx, Inspection::request);
    }

    fn process_read(
        &self,
        cx: &mut Context<Self>,
        request: impl FnOnce(&Inspection) -> Option<Request>,
    ) {
        let mut reads = self.incident.borrow_mut();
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
        if path.as_os_str().len() > super::PATH_BYTES_MAX {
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
            #[cfg(feature = "automation")]
            reveal: panel.reveal,
            path: path.into(),
            kept_from: panel.kept_from,
            seconds: panel.seconds.clone(),
            held: panel.held,
            #[cfg(all(test, feature = "automation"))]
            test_flows: panel.test_flows.as_ref().map(Arc::downgrade),
            request,
            cancelled: Arc::clone(&cancelled),
        };
        reads.active = Some(cancelled);
        let slot = Rc::downgrade(&self.incident);
        let worker = cx.background_executor().spawn(async move { work.run() });
        cx.spawn(async move |_, cx| {
            let result = worker.await;
            let Some(slot) = slot.upgrade() else { return };
            let view = slot.borrow_mut().finish_inspection(result);
            if let Some(view) = view {
                view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }
}

impl IncidentReads {
    pub(super) fn cancel_inspection(&mut self) {
        if self.inspection.take().is_some() {
            self.stop_inspection_work();
        }
    }

    fn stop_inspection_work(&self) {
        if let Some(stop) = &self.active {
            stop.store(true, Ordering::Relaxed);
        }
    }

    fn finish_inspection(
        &mut self,
        result: Result<Option<Answer>, ReadError>,
    ) -> Option<Entity<LiveDashboard>> {
        let Some(stop) = self.active.take() else {
            unreachable!("only the active worker can finish");
        };
        if !stop.load(Ordering::Relaxed)
            && let Some(panel) = &mut self.inspection
        {
            match result {
                Ok(Some(Answer::Found(matches))) => panel.found(matches),
                Ok(Some(Answer::Inspected(detail))) => panel.detail = Some(detail),
                Ok(Some(Answer::Retained)) => return None,
                Ok(Some(Answer::Changed(cutoff))) => {
                    panel.kept_from = cutoff;
                    panel.clear_results();
                    panel.error = cutoff.err();
                }
                Ok(None) => unreachable!("only a cancelled read stops early"),
                Err(error) => panel.error = Some(error),
            }
        }
        self.view.as_ref()?.upgrade()
    }
}

impl Inspection {
    fn reset(&mut self) {
        self.selected = None;
        self.wanted = None;
        self.clear_results();
    }

    /// Lists `matches`, or shows the process the search was opened for.
    fn found(&mut self, matches: Matches) {
        let wanted = self.wanted.take();
        let place = wanted.and_then(|wanted| {
            let mut members = matches.members.iter();
            members.position(|member| wanted.names(member))
        });
        self.matches = Some(Rc::new(matches));
        if let Some(place) = place {
            self.select(place);
        }
    }

    /// A retention change keeps the selected identity for a fresh detail read.
    fn clear_results(&mut self) {
        self.matches = None;
        #[cfg(feature = "automation")]
        {
            self.reveal = None;
        }
        self.detail = None;
        self.error = None;
    }

    fn select(&mut self, index: usize) {
        // A fresh detail may already include an exit or retention change
        // since this list was read. Never present the two generations together.
        let Some(list) = self.matches.take() else {
            return;
        };
        self.selected = Some(list.members[index].clone());
        #[cfg(feature = "automation")]
        {
            self.reveal = None;
        }
        self.detail = None;
        self.error = None;
    }

    fn request(&self) -> Option<Request> {
        if self.window.is_some() && self.held.is_none() {
            return None;
        }
        if self.error.is_some() || self.detail.is_some() {
            return None;
        }
        if let Some(selected) = &self.selected {
            return Some(Request::Inspect(selected.clone()));
        }
        self.matches
            .is_none()
            .then(|| Request::Find(self.group.clone(), self.text.clone()))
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
        if cutoff != self.kept_from {
            return Ok(Some(Answer::Changed(cutoff)));
        }
        answer
    }

    fn read(&self) -> Result<Option<Answer>, ReadError> {
        let cancelled = || self.cancelled.load(Ordering::Relaxed);
        if cancelled() {
            return Ok(None);
        }
        let member = match &self.request {
            Request::CheckRetention => return Ok(Some(Answer::Retained)),
            Request::Find(group, text) => {
                let found = search(
                    &self.path,
                    self.seconds.clone(),
                    self.held,
                    group.as_ref(),
                    text,
                    cancelled,
                )?;
                return Ok(found.map(Answer::Found));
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
        self.inspect(member, flows)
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
        let mut held = self.held.map(|_| HeldSample::default());
        #[cfg(feature = "automation")]
        let mut observation = None;
        for _page in 0..incident.pages_max() {
            if self.cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let page = incident.page()?;
            if let Some(sample) = &mut held {
                for row in &page.rows {
                    sample.observe(row, flows)?;
                    #[cfg(feature = "automation")]
                    if matches!(row.record, Record::Sample { .. }) {
                        observation = Some((row.place, row.identity, row.continuous_ns));
                    }
                }
            }
            let Some(next) = page.continuation else {
                let cpu = page.lifetime.ok_or(ReadError::Refused)?;
                #[cfg(feature = "automation")]
                if !cpu.conflict
                    && let Some(sample) = &mut held
                    && sample.transfer.is_some()
                    && let Some((place, identity, time)) = observation
                    && let Some(trial) = &self.trial
                {
                    sample.descriptors = Some(descriptors::Page::read(
                        trial,
                        place,
                        identity,
                        time,
                        self.reveal,
                    ));
                }
                return Ok(Some(Answer::Inspected(Box::new(Detail {
                    sampled: page.sampled,
                    cpu,
                    held,
                }))));
            };
            incident = next;
        }
        unreachable!("the page bound covers every row and part")
    }
}
