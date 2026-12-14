//! An explicit search of the interval the person was looking at when they left
//! the charts. A live append must never move a result out from under a click.
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{AppContext, Context, Entity, Focusable, Window};
use recording_files::ReadError;
use recording_files::read::incident::search::{Group, Matches, Member, search};
use recording_files::read::incident::{Incident, LifetimeCPU, SampledCPU, Selection};

use super::{GroupControls, IncidentReads, LiveDashboard, ReadingName, files_app_key};
use crate::native_input::{Field, TextInput};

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
};

pub(super) struct Inspection {
    kept_from: Result<Option<u64>, ReadError>,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    window: Option<Range<u64>>,
    field: Entity<TextInput>,
    _subscription: gpui::Subscription,
    group: Option<Group>,
    text: String,
    matches: Option<Rc<Matches>>,
    first: usize,
    selected: Option<Member>,
    detail: Option<Box<Detail>>,
    error: Option<ReadError>,
}

struct Detail {
    sampled: SampledCPU,
    cpu: LifetimeCPU,
}

enum Request {
    Find(Option<Group>, String),
    Inspect(Member),
}

enum Answer {
    Found(Matches),
    Inspected(Box<Detail>),
}

struct Work {
    path: PathBuf,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    request: Request,
    cancelled: Arc<AtomicBool>,
}

impl LiveDashboard {
    pub(crate) fn inspecting_processes(&self) -> bool {
        self.incident.borrow().inspection.is_some()
    }

    pub(crate) fn leave_processes(&mut self) {
        self.incident.borrow_mut().cancel_inspection();
    }

    pub(in crate::live_dashboard) fn find_processes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chart) = self.files_chart_shown() else {
            return;
        };
        let controls = chart
            .pending
            .as_ref()
            .map_or_else(|| GroupControls::of(self), |pending| pending.controls);
        let mut seconds = chart.panels_seconds.clone();
        let kept_from = Ok(chart.kept_from);
        let mut whole = None;
        let mut held = None;
        if let Some(second) = controls.exact_second(chart) {
            whole = Some(seconds);
            seconds = second..second.strict_add(1);
            held = chart.displayed_reading();
        }
        let group = self.displayed_group().and_then(|filter| {
            let (kind, app) = files_app_key(chart.read_app.as_ref()?).ok()?;
            let executable = crate::live_process_history::name_bytes(filter).ok()??;
            Some(Group {
                kind,
                app,
                executable,
            })
        });
        self.picker = None;
        self.chart_inspector = None;
        self.end_reading_preview(cx);
        // Cancel group coverage, and require a fresh read on return to Apps.
        self.files_chart_hidden();
        let field = cx.new(|cx| TextInput::new(SEARCH, cx));
        let subscription = cx.observe(&field, |page, field, cx| {
            page.process_search_changed(&field, cx);
        });
        window.focus(&field.focus_handle(cx), cx);
        self.incident.borrow_mut().inspection = Some(Box::new(Inspection {
            kept_from,
            seconds,
            held,
            window: whole,
            field,
            _subscription: subscription,
            group,
            text: String::new(),
            matches: None,
            first: 0,
            selected: None,
            detail: None,
            error: None,
        }));
        cx.notify();
    }

    /// The search freezes its window and releases the chart watch. Check the
    /// recording's own clock on a visible tick and before publishing a result.
    pub(in crate::live_dashboard::files_chart) fn inspection_retention_changed(&self) -> bool {
        let mut reads = self.incident.borrow_mut();
        let Some(panel) = &mut reads.inspection else {
            return false;
        };
        let Some(path) = self.files_shown_recording() else {
            return false;
        };
        let cutoff = recording_files::read::kept_from(path);
        if panel.kept_from == cutoff {
            return false;
        }
        panel.kept_from = cutoff;
        panel.clear_results();
        panel.error = cutoff.err();
        reads.stop_inspection_work();
        true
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
            panel.select(panel.first);
        } else {
            return;
        }
        reads.stop_inspection_work();
        cx.notify();
    }

    /// The group reader and this page share one decoder slot, even across a
    /// close and reopen. Only the most recent request waits for the slot.
    pub(super) fn process_request(&mut self, cx: &mut Context<Self>) {
        let mut reads = self.incident.borrow_mut();
        reads.view = Some(cx.weak_entity());
        if reads.active.is_some() {
            return;
        }
        let Some(panel) = &mut reads.inspection else {
            return;
        };
        let Some(request) = panel.request() else {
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
            path: path.into(),
            seconds: panel.seconds.clone(),
            held: panel.held,
            request,
            cancelled: Arc::clone(&cancelled),
        };
        reads.active = Some(cancelled);
        let slot = Rc::downgrade(&self.incident);
        let worker = cx.background_executor().spawn(async move { work.read() });
        cx.spawn(async move |_, cx| {
            let result = worker.await;
            let Some(slot) = slot.upgrade() else { return };
            let view = slot.borrow_mut().finish_inspection(result);
            if let Some(view) = view {
                view.update(cx, |page, cx| {
                    page.inspection_retention_changed();
                    cx.notify();
                });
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
                Ok(Some(Answer::Found(matches))) => panel.matches = Some(Rc::new(matches)),
                Ok(Some(Answer::Inspected(detail))) => panel.detail = Some(detail),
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
        self.clear_results();
    }

    /// A retention change keeps the selected identity for a fresh detail read.
    fn clear_results(&mut self) {
        self.matches = None;
        self.first = 0;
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
    fn read(self) -> Result<Option<Answer>, ReadError> {
        let cancelled = || self.cancelled.load(Ordering::Relaxed);
        if cancelled() {
            return Ok(None);
        }
        let member = match self.request {
            Request::Find(group, text) => {
                let found = search(
                    &self.path,
                    self.seconds,
                    self.held,
                    group.as_ref(),
                    &text,
                    cancelled,
                )?;
                return Ok(found.map(Answer::Found));
            }
            Request::Inspect(member) => member,
        };
        let selection = Selection {
            kind: member.group.kind,
            app: &member.group.app,
            executable: &member.group.executable,
            seconds: self.seconds,
            held: self.held,
        };
        let mut incident =
            Incident::for_process(&self.path, selection, member.boot, &member.identity)?;
        for _page in 0..incident.pages_max() {
            if cancelled() {
                return Ok(None);
            }
            let page = incident.page()?;
            let Some(next) = page.continuation else {
                let cpu = page.lifetime.ok_or(ReadError::Refused)?;
                return Ok(Some(Answer::Inspected(Box::new(Detail {
                    sampled: page.sampled,
                    cpu,
                }))));
            };
            incident = next;
        }
        unreachable!("the page bound covers every row and part")
    }
}
