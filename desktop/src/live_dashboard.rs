use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::charts::TEXT;
use crate::data::Panel;
use crate::hardware_motion::{HardwareState, reduce_motion};
use crate::live_hover::Origin;
use crate::live_routes::ROUTES;
use crate::live_source::{BUDGET_REFUSED, PointsKeeping, Request, Snapshot, Update, Worker};
use gpui::{
    Context, ListAlignment, ListOffset, ListState, Render, Window, div, list, prelude::*, px, rgb,
};

/// The sidebar's groups, in the approved prototype's order.
pub const NAVIGATION: [&[&str]; 3] = [
    &["overview", "cpu"],
    &[
        "apps", "gpu", "memory", "energy", "storage", "network", "battery",
    ],
    &["computer", "self"],
];

/// Tells the dashboard whether macOS presents its window, which its next tick acts on.
pub(crate) fn observe_visibility(
    dashboard: &gpui::Entity<LiveDashboard>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    dashboard.update(cx, |dashboard, cx| {
        store_view::set_store_active(dashboard.runs_store(window.is_visible()), cx);
        // macOS reports only changes, so a window it hides from the start would read its page
        // until it first showed and hid again.
        if !window.is_visible() {
            if dashboard.presence == Presence::Showing {
                dashboard.presence = Presence::Hidden;
            } else {
                dashboard.presence = Presence::Opening;
            }
        }

        cx.observe_window_visibility(window, |dashboard, visibility, _, cx| {
            dashboard.observe_visibility_callback(visibility.is_visible(), cx);
        })
        .detach();
    });
}

impl LiveDashboard {
    /// Shows the window as the app's own show, which a click on the menu bar icon makes: puts
    /// the app in the Dock, begins the show's measurement epoch, brings the window forward and
    /// makes the app active.
    #[cfg_attr(
        not(feature = "automation"),
        expect(
            clippy::unused_self,
            reason = "the automation build begins the show's measurement epoch"
        )
    )]
    pub(crate) fn window_show(&mut self, window: &mut Window, cx: &mut gpui::App) {
        cx.set_activation_policy(gpui::ActivationPolicy::Regular);
        #[cfg(feature = "automation")]
        self.resume_begin_show();
        window.activate_window();
        cx.activate(true);
    }

    /// Takes macOS's report that the window was shown, where `visible`, or hidden, which the
    /// page's next tick acts on. A shown window draws a frame, and a hidden one asks for none,
    /// since macOS presents none.
    pub(crate) fn observe_visibility_callback(&mut self, visible: bool, cx: &mut Context<Self>) {
        #[cfg(feature = "automation")]
        if visible {
            self.resume_begin_reported_show();
        } else {
            self.resume_reported_hide();
        }
        store_view::set_store_active(self.runs_store(visible), cx);
        if !visible {
            self.store_view_hide();
            #[cfg(debug_assertions)]
            self.files_chart_hidden();
        }
        self.presence = self.presence.reported(visible);

        if visible {
            cx.notify();
        }
    }
}

/// A picker on the Apps page whose choices show below it. One shows at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    App,
    ProcessGroup,
}

/// What a reading reads on a page whose first reading the worker is still reading.
pub(crate) const LOADING: &str = "Loading";

/// The open picker after its control is pressed: the picker's choices, or none if they
/// showed already.
pub fn toggle(open: Option<Picker>, pressed: Picker) -> Option<Picker> {
    if open == Some(pressed) {
        None
    } else {
        Some(pressed)
    }
}

/// Spreads `view` across `panel` where it is drawn against the clock.
fn zoom_panel(panel: &mut Rc<Panel>, view: crate::chart_axes::TimeWindow) {
    let Some(window) = panel.window else {
        return;
    };

    if window != view {
        crate::time_range::zoom(Rc::make_mut(panel), view);
    }
}

pub struct LiveDashboard {
    #[cfg(feature = "automation")]
    pub(crate) resume_metrics: crate::live_resume_metrics::ResumeMetrics,
    pub worker: Worker,
    pub request: Request,
    pub snapshot: Option<Box<Snapshot>>,
    pending_snapshot: Option<Box<Snapshot>>,
    /// The store's newest View the window took, which a hidden window lets go of.
    store_view: Option<std::sync::Arc<viewer::store::View>>,
    store_panels: store_view::StorePanels,
    /// In a test build given `--files`, the charts of each of `FILES_ROUTES` drawn from the
    /// recording's files.
    #[cfg(debug_assertions)]
    files_chart: Option<files_chart::FilesChart>,
    /// Room to choose the Apps the charts by App drawn from `store_view` draw on lines of their
    /// own.
    leaders: viewer::store::Leaders,
    /// The last reading of each page the user left while it followed the newest second, shown
    /// again at once when the page is opened while the worker reads a fresh one. At most one for
    /// each route.
    visited: std::collections::BTreeMap<String, Box<crate::live_acceptance::Presentation>>,
    pub panels: Vec<Rc<Panel>>,
    pub generation: u64,
    /// The worker has not yet answered the last request, so the app polls it quickly.
    pub(crate) reply_pending: bool,
    presence: Presence,
    store_pending: bool,
    mailbox_watch: store_view::MailboxWatch,
    pub error: Option<String>,
    pub rows: Vec<Row>,
    pub expanded: Option<(String, usize)>,
    pub executables: Vec<crate::live_executables::Executable>,
    pub inventory: Vec<(String, String)>,
    pub hidden: Vec<String>,
    pub(crate) sections: crate::live_sections::Sections,
    pub hardware_state: Rc<crate::hardware_motion::HardwareState>,
    /// Settings overlays the resource page without changing its query route.
    pub settings: crate::live_settings::Settings,
    pub started: Instant,
    pub seconds: Option<u32>,
    pub updates: u32,
    pub renders: u64,
    pub(crate) plots: crate::live_plot::Plots,
    pub reveal_hardware: bool,
    pub chart_hover: Option<ChartHover>,
    /// Where the pointer stands over a plot, in window coordinates, which anchors the chart
    /// tooltip beside it. None while no plot is under the pointer.
    pub(crate) chart_pointer: Option<gpui::Point<gpui::Pixels>>,
    pub(crate) pointer: crate::live_hover::controller::PointerPlace,
    pub(crate) chart_inspector: Option<crate::live_chart_view::inspector::ChartInspector>,
    pub preview: Option<crate::live_hover::Preview>,
    /// When the shown live reading arrived. A preview holds the live view, so while one is
    /// shown the source status is judged at this moment instead of now.
    received_at: SystemTime,
    pub(crate) preview_submissions: u64,
    pub(crate) hover_timings: crate::live_hover::timings::HoverTimings,
    pub(crate) row_heights:
        Rc<std::cell::RefCell<std::collections::BTreeMap<String, gpui::Pixels>>>,
    /// The key and room of each row the page shows as a placeholder while a request replaces its
    /// readings, empty otherwise.
    pub(crate) placeholders: Vec<(String, gpui::Pixels)>,
    pub(crate) header_height: Rc<std::cell::Cell<gpui::Pixels>>,
    pub(crate) viewport_size: gpui::Size<gpui::Pixels>,
    /// The Apps page's picker whose choices are open, if any.
    pub picker: Option<Picker>,
    /// The order the App picker lists its Apps in and the search that narrows them.
    pub(crate) app_list: crate::live_app_views::AppList,
    pub(crate) app_table_scroll: gpui::ScrollHandle,
    pub cpu_inspection: Option<crate::live_cpu_history::CPUInspection>,
    pub cpu_history_focus: Option<gpui::FocusHandle>,
    pub(crate) root_focus: Option<gpui::FocusHandle>,
    pub native: crate::native_workflows::NativeControls,
    pub(crate) inspection_focus: Option<gpui::FocusHandle>,
    pub(crate) list: ListState,
    pub(crate) wheel_hold: Rc<crate::live_wheel::WheelHold>,
    last_status: String,
    rendered_source: Option<crate::live_source_mode::SourceMode>,
    /// The reports of the collector this app started, as of the last tick that changed them.
    pub(crate) self_reports: Rc<crate::self_reports::SelfReports>,
    /// The second of the ten-second report the Self charts inspect, or none for the newest.
    pub(crate) self_inspected: Option<u64>,
    /// The stretch of time the charts show.
    pub(crate) range: crate::time_range::Range,
    /// The selection a drag across a chart is making.
    pub(crate) drag: Option<Drag>,
    /// Whether the selected second is pinned, which the end of a hover then shows again.
    pub(crate) pinning: Pinning,
    /// The second of the live Mac the page holds over the readings and the charts it showed
    /// when it was held, while it holds one. It stays private to the page, which lets go of it
    /// only together with the store's View the hold keeps parked.
    hold: Option<hold::Hold>,
}

pub(crate) struct WindowState {
    request: Request,
    snapshot: Option<Box<Snapshot>>,
    /// The charts the page drew from a reading whose points were dropped, which the window
    /// opened again draws until the page's next reading.
    panels: Vec<Rc<Panel>>,
    range: crate::time_range::Range,
    pinning: Pinning,
    hidden: Vec<String>,
    /// The second the page held, and the store's View its charts were drawn from, which the
    /// window opened again shows as the closed one did.
    hold: Option<hold::Hold>,
    store_view: Option<std::sync::Arc<viewer::store::View>>,
    /// The charts the page drew from the store's View, which the window opened again shows for
    /// a reading that left its chart by App to the View.
    store_panels: store_view::StorePanels,
    /// In a test build given `--files`, what the files drew the pages with, which the window
    /// opened again draws them with before its first request.
    #[cfg(debug_assertions)]
    files: Option<files_chart::FilesChart>,
}

impl WindowState {
    pub(crate) fn reader_stopped(&mut self) {
        if self.request.second.is_some() {
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.histories_pending = false;
            }
        }
    }
}

/// Whether macOS presents the window, and whether its reader has caught up with that, since the
/// reader rests while the window is hidden and reads no page nobody sees, and while the page
/// draws Overview from the store's View, which brings each second it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    /// Not yet shown, and the reader reads the page until it answers. macOS reports a new window
    /// hidden until it puts it on the screen, so a window still hidden by then is one it hides.
    Opening,
    /// Shown, and the reader reads the page.
    Shown,
    /// Hidden, and the reader still reads the page until the next tick rests it.
    Hiding,
    /// Hidden, and the reader rests.
    Hidden,
    /// Shown again, and the reader rests until the next tick asks it for the page.
    Showing,
    /// Shown, and the reader rests while the page draws Overview from the store's View, until
    /// a reply to the page's next request arrives.
    Rested,
}

impl Presence {
    /// Whether macOS presents the window.
    fn visible(self) -> bool {
        matches!(self, Presence::Shown | Presence::Showing | Presence::Rested)
    }

    /// The presence once macOS reports whether it presents the window.
    fn reported(self, visible: bool) -> Self {
        if visible {
            match self {
                Presence::Opening | Presence::Hiding => Presence::Shown,
                Presence::Hidden => Presence::Showing,
                Presence::Shown | Presence::Showing | Presence::Rested => self,
            }
        } else {
            match self {
                Presence::Shown | Presence::Rested => Presence::Hiding,
                Presence::Showing => Presence::Hidden,
                Presence::Opening | Presence::Hiding | Presence::Hidden => self,
            }
        }
    }
}

/// A drag across one chart: the seconds under the pointer when it went down and where it is now,
/// and where in the window it went down.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Drag {
    pub(crate) chart: String,
    pub(crate) from: u64,
    pub(crate) to: u64,
    pub(crate) pressed_at: gpui::Point<gpui::Pixels>,
}

/// Whether a click or Return holds the selected second, which every chart then marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pinning {
    /// The selected second is the live or paused one.
    Unpinned,
    /// A click on a chart, or Return on a second a key stepped to, pinned the selected second,
    /// which every chart marks and the end of a hover shows again.
    Pinned,
}

pub struct ChartHover {
    pub second: u64,
}

pub enum Row {
    Summary,
    SelfPart(crate::live_diagnostics::SelfPart),
    OverviewStatus,
    /// A component's temperature chart beside the card of its reading at the selected time.
    Temperature {
        /// The component, which names the row.
        area: &'static str,
        /// The summary key of the sensor the collector records for the component.
        sensor_key: &'static str,
        /// The card's label for the reading.
        label: &'static str,
        panel: Option<Rc<Panel>>,
    },
    /// The Battery page's charging timeline beside its details card.
    BatteryState(Option<Rc<Panel>>),
    OverviewRankings(Vec<usize>),
    OverviewAppHistories(Vec<usize>),
    /// The Overview's utilization panel beside the load, power and heat chart.
    OverviewAnalysis(Option<Rc<Panel>>),
    MemoryAttribution(Option<Rc<Panel>>),
    /// The Memory page's captured quantities, folded under the All memory quantities details.
    MemoryQuantities,
    AppAttribution(
        crate::live_app_attribution_history::Metric,
        Option<Rc<Panel>>,
    ),
    AppSelector,
    /// The Apps page's process group control above the process histories.
    ProcessGroupBar,
    /// The Apps page's note on process grouping and coverage, under the group table.
    ProcessGroupingAbout,
    /// The App picker's search field over the headings of its table of Apps.
    AppColumns,
    /// The headings of the table of the process groups inside the App.
    ExecutableColumns,
    CPUTop(Option<Rc<Panel>>),
    CPUActivity,
    CPUHistory,
    /// The CPU page's system context: how long this Mac has run since it booted, and the
    /// system's open file entries.
    SystemContext(Option<Rc<Panel>>),
    Charts {
        panels: Vec<Rc<Panel>>,
        columns: usize,
    },
    /// Charts folded under a details panel, which draws one bordered panel around them.
    ContextCharts {
        panels: Vec<Rc<Panel>>,
        columns: usize,
    },
    /// The Energy page's fan speed beside the thermal state, then the fans' readings at the
    /// selected time.
    EnergyCooling {
        fans: Option<Rc<Panel>>,
        thermal: Option<Rc<Panel>>,
    },
    Heading(String),
    Disclosure(crate::live_sections::Section),
    Hardware,
    App(usize),
    Executable(usize),
    Inventory,
    Spacer(gpui::Pixels),
    /// The room a row took, under the row's own key, kept while a request replaces the
    /// readings it showed so the page does not move before the reply arrives.
    Placeholder(String, gpui::Pixels),
}

impl LiveDashboard {
    #[cfg(feature = "automation")]
    pub(crate) fn resume_store_version(&self) -> Option<u64> {
        self.followed_store_view().map(|view| view.version)
    }

    pub fn new(worker: Worker, route: String, seconds: Option<u32>) -> Self {
        let mut dashboard = Self::new_idle(worker, Self::new_request(route), seconds);
        dashboard.submit();
        dashboard
    }

    fn new_idle(worker: Worker, request: Request, seconds: Option<u32>) -> Self {
        let mut dashboard = Self::new_idle_unbuilt(worker, request, seconds);
        if dashboard.request.route == "computer" {
            dashboard.inventory = crate::live_inventory::rows(None);
        }
        dashboard.rebuild();
        dashboard
    }

    /// The page of `request` before it has built anything to draw.
    fn new_idle_unbuilt(worker: Worker, request: Request, seconds: Option<u32>) -> Self {
        Self {
            #[cfg(feature = "automation")]
            resume_metrics: crate::live_resume_metrics::ResumeMetrics::default(),
            worker,
            request,
            snapshot: None,
            pending_snapshot: None,
            visited: std::collections::BTreeMap::new(),
            panels: Vec::with_capacity(8),
            generation: 0,
            reply_pending: false,
            presence: Presence::Shown,
            store_pending: false,
            mailbox_watch: store_view::MailboxWatch::EveryTick,
            store_view: None,
            store_panels: store_view::StorePanels::default(),
            #[cfg(debug_assertions)]
            files_chart: None,
            leaders: viewer::store::Leaders::new(),
            error: None,
            rows: Vec::with_capacity(4096),
            expanded: None,
            executables: Vec::with_capacity(512),
            inventory: Vec::with_capacity(16),
            hidden: Vec::with_capacity(64),
            sections: crate::live_sections::Sections::default(),
            hardware_state: Rc::new(HardwareState::new(reduce_motion)),
            settings: crate::live_settings::Settings::default(),
            started: Instant::now(),
            seconds,
            updates: 0,
            renders: 0,
            plots: crate::live_plot::Plots::new(),
            reveal_hardware: false,
            chart_hover: None,
            chart_pointer: None,
            pointer: crate::live_hover::controller::PointerPlace::InsideWindow,
            chart_inspector: None,
            preview: None,
            received_at: SystemTime::now(),
            preview_submissions: 0,
            hover_timings: crate::live_hover::timings::HoverTimings::new(),
            row_heights: Rc::new(std::cell::RefCell::new(std::collections::BTreeMap::new())),
            placeholders: Vec::new(),
            header_height: Rc::new(std::cell::Cell::new(px(0.0))),
            viewport_size: gpui::size(px(0.0), px(0.0)),
            picker: None,
            app_list: crate::live_app_views::AppList::default(),
            app_table_scroll: gpui::ScrollHandle::new(),
            cpu_inspection: None,
            cpu_history_focus: None,
            root_focus: None,
            native: crate::native_workflows::NativeControls::default(),
            inspection_focus: None,
            list: ListState::new(0, ListAlignment::Top, px(100.0)),
            wheel_hold: Rc::default(),
            last_status: String::new(),
            rendered_source: None,
            self_reports: Rc::default(),
            self_inspected: None,
            range: crate::time_range::Range::default(),
            drag: None,
            pinning: Pinning::Unpinned,
            hold: None,
        }
    }

    pub(crate) fn window_state(&mut self) -> WindowState {
        #[cfg(debug_assertions)]
        self.files_live_again();
        // A window that follows the store's View draws every point of its charts from the View
        // once it opens again, as a page whose reader rested does, so it keeps none of them. A
        // held second keeps the View it was held over, so its window keeps none either.
        if self.followed_store_view().is_some() {
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.leave_points_to_view();
            }
        }
        let hold = self.hold.take();
        // A held second keeps the View its charts were drawn from, and a window that follows
        // the live Mac takes the store's newest View once it opens again.
        let store_view = hold.as_ref().and_then(|_| self.store_view.take());
        // Whether the window keeps the charts drawn from the View depends on the reading.
        let store_panels = self.store_view_window_state();
        let snapshot = self.snapshot.take();
        let panels = if snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.keeps_recent_points())
        {
            std::mem::take(&mut self.panels)
        } else {
            Vec::new()
        };

        WindowState {
            request: self.request.clone(),
            snapshot,
            panels,
            range: self.range,
            pinning: self.pinning,
            hidden: self.hidden.clone(),
            hold,
            store_view,
            store_panels,
            #[cfg(debug_assertions)]
            files: self.files_window_state(),
        }
    }

    pub(crate) fn restore(worker: Worker, state: WindowState, cx: &Context<Self>) -> Self {
        let mut dashboard = Self::new_idle(worker, state.request, None);
        #[cfg(debug_assertions)]
        dashboard.files_restore(state.files);
        dashboard.range = state.range;
        dashboard.pinning = state.pinning;
        dashboard.hidden = state.hidden;
        // The page draws its charts from the held View as it takes the readings it held over.
        dashboard.hold = state.hold;
        dashboard.store_view = state.store_view;
        dashboard.store_panels = state.store_panels;
        if let Some(snapshot) = state.snapshot {
            dashboard.generation = snapshot.generation;
            if snapshot.keeps_recent_points() {
                dashboard.accept(snapshot);
            } else {
                dashboard.restore_drawn(snapshot, state.panels);
            }
        }
        if !dashboard.pinned_reading_complete() {
            if dashboard.can_resume_from_store(cx) {
                dashboard.presence = Presence::Showing;
            } else {
                dashboard.request_restoration();
            }
        }

        dashboard
    }

    /// Shows `snapshot`, whose points were dropped, over `panels`, the charts the closed window
    /// drew from it.
    fn restore_drawn(&mut self, snapshot: Box<Snapshot>, panels: Vec<Rc<Panel>>) {
        match crate::live_acceptance::Presentation::prepare(&self.request, snapshot) {
            Ok(mut presentation) => {
                presentation.panels = panels;
                self.accept_presentation(presentation);
            }
            Err(error) => {
                self.clear_presentation();
                self.error = Some(error);
            }
        }
    }

    fn pinned_reading_complete(&self) -> bool {
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        if snapshot.histories_pending {
            return false;
        }
        // A held second's reading is its own, whatever second the page's readings show.
        if let Some(hold) = &self.hold {
            return hold.reading.complete;
        }
        let Some(second) = self.request.second else {
            return false;
        };
        if snapshot.selection["second"].as_u64() != Some(second) {
            return false;
        }
        if let Some(identity) = &self.request.identity {
            return crate::live_source::identity_validate(
                identity,
                &snapshot.selection["selected"],
            )
            .is_ok();
        }

        true
    }

    fn uses_live_store(&self) -> bool {
        if !crate::live_source::store_view_draws_machine(&self.request.route) {
            return false;
        }

        self.follows_live_mac()
    }

    /// Whether the window follows the live Mac's newest second, on whichever page it shows.
    fn follows_live_mac(&self) -> bool {
        if !self.reads_live_mac() {
            return false;
        }

        self.request.second.is_none()
    }

    /// Where the readings of the page shown come from: the recording the files draw it from, in a
    /// test build given `--files`, and otherwise the recording the worker reads.
    pub(crate) fn source(&self) -> crate::live_source_mode::SourceMode {
        match self.files_source() {
            Some(source) if self.files_draw_request() => source,
            _ => self.worker.mode(),
        }
    }

    /// Whether the page reads the live Mac, whose Store goes on while a second is held, since the
    /// pages of a held second read it.
    fn reads_live_mac(&self) -> bool {
        self.worker.mode() == crate::live_source_mode::SourceMode::Live
    }

    /// Whether the Store takes in the live Mac's readings for the window, which it does while
    /// macOS shows the window, where `visible`, unless the files bring each second its page shows.
    fn runs_store(&self, visible: bool) -> bool {
        visible && self.reads_live_mac() && !self.files_draw_request()
    }

    fn can_resume_from_store(&self, cx: &Context<Self>) -> bool {
        if !self.uses_live_store() {
            return false;
        }
        if !store_view::store_installed(cx) {
            return false;
        }

        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.awaits_reading())
    }

    fn new_request(route: String) -> Request {
        Request {
            route,
            second: None,
            identity: None,
            app: None,
            apps_offset: 0,
            members_offset: 0,
            cpu_offset: 0,
            load_resident_history: true,
            load_app_attribution_history: true,
            load_process_history: true,
            earlier: crate::live_source::Earlier::Load,
            executable: None,
        }
    }

    /// Has the app's store wake the page through `waker` each time it leaves a View, and from
    /// then on looks for the store's View only after a wake, so the timer's ticks ask the store
    /// for nothing. The page looks at its next tick all the same, since the store may have left
    /// a View before this. Where the app runs no store, the page goes on looking at every tick.
    pub(crate) fn wake_with(&mut self, waker: viewer::store::Waker, cx: &gpui::App) {
        if store_view::wake_store_with(waker, cx) {
            self.mailbox_watch = store_view::MailboxWatch::FromWake { woken: true };
        }
    }

    /// Marks that the store left a View, which the next tick takes.
    fn mark_woken(&mut self) {
        let store_view::MailboxWatch::FromWake { woken } = &mut self.mailbox_watch else {
            unreachable!("only a page waiting for wakes is woken");
        };
        *woken = true;
    }

    /// What the store's wake does: it marks the View the store left, and ticks to take it where
    /// no reading of its second is on its way. Where one is, the worker's wake takes the View with
    /// that reading, so the page draws the second once.
    pub(crate) fn wake_from_store(&mut self, cx: &mut Context<Self>) {
        self.mark_woken();
        if self.worker.reading_on_its_way() {
            return;
        }

        self.tick(cx);
    }

    /// What the worker's wake does: its tick takes the update the worker left and any View the
    /// store left, whichever of the two wakes the run loop ran first. It marks the View only
    /// where the store left one, so the timer's ticks after it go on asking the store for nothing.
    pub(crate) fn wake_from_worker(&mut self, cx: &mut Context<Self>) {
        if store_view::store_pending(cx) {
            self.mailbox_watch = self.mailbox_watch.after_wake();
        }
        self.tick(cx);
    }

    pub fn tick(&mut self, cx: &mut Context<Self>) {
        if self.settings.refresh_notice(cx) {
            cx.notify();
        }
        if self
            .hardware_state
            .poll_animation(self.settings.animate_fans)
        {
            cx.notify();
        }
        self.native_tick(cx);
        let update = self.worker.take();
        let ahead = self.tick_view_ahead(&update, cx);
        match update {
            Ok(Some(update)) => {
                if self.take_update(update) {
                    cx.notify();
                }
            }
            Ok(None) => {}
            Err(error) => {
                if let Some(preview) = &mut self.preview {
                    preview.failure = Some(error);
                    preview.complete = true;
                    self.hover_timed();
                } else {
                    self.reply_pending = false;
                    self.clear_presentation();
                    self.error = Some(error);
                }
                cx.notify();
            }
        }
        self.tick_presence(cx);
        // A hover's read would wake the resting reader of a hidden window.
        if self.presence == Presence::Hidden {
            // The View is taken ahead only on a page shown, which no tick hides.
            assert!(!ahead);
            self.store_pending = false;
        } else {
            self.preview_tick(cx);
            self.hold_tick();
            if ahead {
                // The reading drew the page from the View taken ahead of it, which this look
                // would have taken, since no tick holds a second.
                assert!(self.hold.is_none());
            } else {
                self.tick_store_view(cx);
            }
            self.tick_rest();
            self.tick_store_pending(cx);
        }
        #[cfg(debug_assertions)]
        self.files_chart_tick(cx);
        self.share_app_chart_source();
        let status = self.status();
        if self.last_status != status {
            self.last_status = status;
            cx.notify();
        }
        self.tick_deadline(cx);
    }

    /// Tells the worker what draws the page's chart by App now, so its next reading builds the
    /// App history of that chart only where the page draws it from the reading. Each tick says
    /// it, and so does each request before it goes out, so the reading a request asks for is
    /// built under what the page draws as it asks. A page can change what draws it between
    /// those, as a kept page opened again does, and the next tick then says it.
    fn share_app_chart_source(&self) {
        self.worker.set_app_chart_source(self.app_chart_source());
    }

    /// Takes the store's newest View, but none while a second is held, which keeps the View its
    /// charts were drawn from, and none before a wake on a page waiting for one.
    fn tick_store_view(&mut self, cx: &mut Context<Self>) {
        if self.hold.is_some() {
            return;
        }

        let Some(view) = self.tick_store_view_take(cx) else {
            return;
        };
        if self.take_view(view) {
            cx.notify();
        }
    }

    /// Takes the View the store left in its mailbox, but none before a wake on a page waiting
    /// for one. The page then waits for the store's next wake.
    fn tick_store_view_take(
        &mut self,
        cx: &Context<Self>,
    ) -> Option<std::sync::Arc<viewer::store::View>> {
        if !self.mailbox_watch.looks() {
            return None;
        }

        let view = store_view::take_store_view(cx)?;
        self.mailbox_watch = self.mailbox_watch.after_view();
        Some(view)
    }

    /// Takes the store's newest View ahead of `update`, the worker's reading of the page, in a
    /// tick that would take both, so the page draws the reading's charts once, from that View,
    /// rather than from the View it held and then again from the new one. It takes one only
    /// where nothing the tick does before `tick_store_view` depends on which View the page
    /// holds, so the page ends the tick as it would taking the View after the reading, but for
    /// a View it cannot draw, which then leaves the reading's charts whole rather than with the
    /// charts of the View before spliced in. A reading the page refuses draws nothing, and
    /// neither does the View, taken before it or after. Answers whether it took one.
    fn tick_view_ahead(
        &mut self,
        update: &Result<Option<Update>, String>,
        cx: &Context<Self>,
    ) -> bool {
        let Ok(Some(Update::Ready(snapshot))) = update else {
            return false;
        };
        if snapshot.generation != self.generation {
            return false;
        }
        // A hover takes the page's reading itself.
        if self.preview.is_some() {
            return false;
        }
        // A window that hides or shows again in this tick lets go of its View or takes one
        // itself.
        if !matches!(self.presence, Presence::Shown | Presence::Rested) {
            return false;
        }
        // A page that does not follow the newest second, a held one among them, lets go of its
        // View in this tick or keeps the one its charts were drawn from.
        if !self.follows_live_mac() {
            return false;
        }
        // Looking only where the store left a View keeps the tick to its one look in the
        // mailbox.
        if !store_view::store_pending(cx) {
            return false;
        }

        let Some(view) = self.tick_store_view_take(cx) else {
            return false;
        };
        self.store_view_place(view);
        true
    }

    fn tick_store_pending(&mut self, cx: &Context<Self>) {
        self.store_pending = false;
        if !crate::live_source::store_view_draws_machine(&self.request.route) {
            return;
        }

        if self.source() != crate::live_source_mode::SourceMode::Live {
            return;
        }

        if self.request.second.is_some() {
            return;
        }

        self.store_pending = store_view::store_pending(cx);
    }

    fn tick_deadline(&mut self, cx: &mut Context<Self>) {
        if let Some(seconds) = self.seconds {
            if self.started.elapsed() >= Duration::from_secs(u64::from(seconds)) {
                self.seconds = None;
                // A release build draws no chart from the files.
                #[cfg(debug_assertions)]
                let files_chart = self.files_chart_report();
                #[cfg(not(debug_assertions))]
                let files_chart = serde_json::Value::Null;
                let report = serde_json::json!({"mode":"live", "route":self.request.route,
                    "elapsed_seconds":self.started.elapsed().as_secs_f64(),
                    "updates":self.updates,"renders":self.renders,
                    "store_view_builds":self.store_panels.builds(),
                    "hardware_animation":self.hardware_state.animation_statistics(),
                    "plot_renders":self.plots.renders(),"plots_held":self.plots.held(),
                    "curve_builds":self.plots.curve_builds(),
                    "read_ms":self.snapshot.as_ref().map(|snapshot| snapshot.read_ms),
                    "scalar_points":self.tick_deadline_scalar_points(),
                    "cpu_history":self.snapshot.as_ref()
                        .and_then(|snapshot| snapshot.cpu_history.as_ref())
                        .map(|history| serde_json::json!({"rows":history.cpus().len(),
                            "total":history.total(),"observations":history.observation_count()})),
                    "selected":self.snapshot.as_ref().map(|s| &s.selection["selected"]),
                    "hovers":self.hover_timings.report(),
                    "files_chart":files_chart,"error":self.error});
                println!("{report}");
                cx.quit();
            }
        }
    }

    /// How many points a second apart the page's machine charts draw: the reading's, or the
    /// store's View's where the reading left its points to the View.
    fn tick_deadline_scalar_points(&self) -> Option<usize> {
        if self.points_left_to_view() {
            return self
                .followed_store_view()
                .map(|view| store_view::tick_deadline_scalar_points_charted(&view.seconds));
        }

        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.selection.trends())
            .map(viewer::Trends::len)
    }

    /// Rests the reader of a window macOS hides, or asks for the page of a window it shows again.
    fn tick_presence(&mut self, cx: &mut Context<Self>) {
        let visible = self.presence.visible();
        if !self.follows_live_mac() && self.hold.is_none() {
            self.store_view_drop();
        }
        store_view::set_store_active(self.runs_store(visible), cx);
        if self.presence == Presence::Opening {
            if !self.reply_pending {
                self.presence = Presence::Hiding;
            }
        }
        match self.presence {
            Presence::Hiding => {
                self.end_reading_preview(cx);
                self.tick_hidden();
                self.presence = Presence::Hidden;
            }
            Presence::Showing => {
                self.presence = Presence::Shown;
                self.tick_shown(cx);
            }
            Presence::Opening | Presence::Shown | Presence::Hidden | Presence::Rested => {}
        }
    }

    /// Rests the reader of a window macOS hides, as a closed window's reader rests. A reader of
    /// a recording opened read-only reads nothing once its page is read, so it is left alone.
    /// The live reader leaves its session unchanged until the window asks for a page again.
    /// A window macOS hid from the start hides here, with no report of a hide, so the charts
    /// the files drew take the hide here as well.
    fn tick_hidden(&mut self) {
        self.store_view_hide();
        #[cfg(debug_assertions)]
        self.files_chart_hidden();

        match self.worker.hand_over() {
            Ok(Some(resting)) => {
                self.worker = resting;
                self.reply_pending = false;
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
    }

    /// Rests the reader while the page draws its machine charts and readings from the store's
    /// View, which brings each second the page shows.
    fn tick_rest(&mut self) {
        // Each rest cancels what the resting reader does, and a hidden window's reader rests.
        if self.presence != Presence::Shown {
            return;
        }
        // Resting would drop the read the page waits on, its first readings among them.
        if self.reply_pending {
            return;
        }
        // A hover may wait on a read of a second the View does not hold.
        if self.preview.is_some() {
            return;
        }
        // Resting would drop the read of a held second whose top Apps the View lacks.
        if self.hold_read_pending() {
            return;
        }
        // The App histories the page's first readings left pending come in the reader's next
        // read, which a resting reader drops.
        if let Some(snapshot) = &self.snapshot {
            if snapshot.histories_pending {
                return;
            }
        }
        if self.followed_store_view().is_none() {
            return;
        }
        // The CPU page's reader reads its logical CPUs where the View could not build them.
        if !self.store_view_draws_whole_page() {
            return;
        }

        match self.worker.hand_over() {
            Ok(Some(resting)) => {
                self.worker = resting;
                self.presence = Presence::Rested;
                // The charts were drawn from the points once, and the View draws every point
                // of them from now on, so the points would only take memory.
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.leave_points_to_view();
                }
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
    }

    /// Whether the page rested its reader while it draws from the store's View.
    pub(crate) fn reader_rested(&self) -> bool {
        self.presence == Presence::Rested
    }

    /// Whether the page's reading left the points of its charts to the store's View, which
    /// then names each reading the charts draw.
    pub(crate) fn points_left_to_view(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.points_keeping == PointsKeeping::LeftToView)
    }

    /// Whether the page's reading left the older seconds its charts draw to the store's View,
    /// with or without its newest points, so the View names each older second the charts draw.
    pub(crate) fn older_seconds_left_to_view(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.older_seconds_left_to_view())
    }

    /// Draws the page shown again from the store's newest View, released while the window hid,
    /// and rests the reader while the View brings each second the page shows. Otherwise asks the
    /// rested reader for the page again, which it reads as newly opened, readings first.
    fn tick_shown(&mut self, cx: &mut Context<Self>) {
        self.tick_store_view(cx);
        self.tick_rest();
        if self.presence == Presence::Rested {
            return;
        }
        if self.reply_pending {
            return;
        }

        if self.pinned_reading_complete() {
            return;
        }

        if self.can_resume_from_store(cx) {
            if store_view::store_pending(cx) {
                self.presence = Presence::Showing;
                return;
            }
        }

        if self.worker.mode() == crate::live_source_mode::SourceMode::Live {
            self.request_restoration();
        }
    }

    fn request_restoration(&mut self) {
        if self.request.second.is_none() {
            self.request_reading();
            return;
        }

        self.share_app_chart_source();
        match self.worker.restore(self.page_request()) {
            Ok(generation) => {
                self.generation = generation;
                self.reply_pending = true;
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// Takes the worker's answer to the page or to a hover, and answers whether the page changed.
    pub(crate) fn take_update(&mut self, update: Update) -> bool {
        if self.hold_answered(&update) {
            self.hold_receive(update);
            return true;
        }
        if self.preview.is_some() {
            return self.preview_receive(update);
        }

        self.receive(update)
    }

    pub(crate) fn receive(&mut self, update: Update) -> bool {
        // The worker numbers its commands from 1, so the page's generation of 0, which says it
        // has no request out, matches no reply.
        match update {
            Update::Ready(snapshot) => {
                assert!(snapshot.generation > 0);
                if snapshot.generation != self.generation {
                    return false;
                }

                self.reply_pending = false;
                self.accept(snapshot);
                self.hold_resolve();
            }
            Update::Failed {
                generation,
                message,
            } => {
                assert!(generation > 0);
                if generation != self.generation {
                    return false;
                }

                self.reply_pending = false;
                self.clear_presentation();
                self.error = Some(message);
            }
        }
        if self.presence == Presence::Rested {
            self.presence = Presence::Shown;
        }

        true
    }

    pub(crate) fn accept(&mut self, snapshot: Box<Snapshot>) {
        match crate::live_acceptance::Presentation::prepare(&self.request, snapshot) {
            Ok(presentation) => self.accept_presentation(presentation),
            Err(error) => {
                self.clear_presentation();
                self.error = Some(error);
            }
        }
    }

    pub(crate) fn accept_presentation(
        &mut self,
        presentation: Box<crate::live_acceptance::Presentation>,
    ) {
        if presentation.selection_changed(self.context_snapshot()) {
            self.expanded = None;
            self.native.alternative_page = 0;
            self.cpu_inspection = None;
        }

        self.request = presentation.request;
        self.panels = presentation.panels;
        self.executables = presentation.executables;
        self.snapshot = Some(presentation.snapshot);
        if self.request.route == "computer" {
            let summary = self
                .snapshot
                .as_ref()
                .map(|snapshot| &snapshot.selection["summary"]);
            self.inventory = crate::live_inventory::rows(summary);
        }
        self.error = None;
        self.draw_store_view();
        self.zoom_panels();
        self.refresh_chart_inspector();
        self.received_at = SystemTime::now();
        self.pending_snapshot = None;
        self.updates += 1;
        self.placeholders.clear();

        self.rebuild();
        if self.reveal_hardware {
            if let Some(index) = self
                .rows
                .iter()
                .position(|row| matches!(row, Row::Hardware))
            {
                self.list.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: px(0.0),
                });
            }
            self.reveal_hardware = false;
        }
    }

    pub fn submit(&mut self) {
        self.native.alternative_page = 0;
        // A held second keeps the page as it was drawn at the click, its charts with it, until
        // the reply to the page's read replaces it.
        if self.hold.is_some() && self.snapshot.is_some() {
            self.submit_request();
            return;
        }
        // A page whose readings are shown keeps its rows' room until the reply replaces them.
        let placeholders = if self.snapshot.is_some() {
            self.placeholder_rows()
        } else {
            Vec::new()
        };
        self.clear_readings();
        self.placeholders = placeholders;
        self.submit_request();
        self.install_loading_panels();
        self.rebuild();
    }

    /// Gives a page with no readings to show the charts its readings will fill, empty, so each
    /// row takes its final size before the first reading arrives and that reading moves nothing.
    fn install_loading_panels(&mut self) {
        assert!(self.snapshot.is_none());
        if !self.placeholders.is_empty() {
            return;
        }

        match crate::live_projection::empty_panels(&self.request.route) {
            Ok(panels) => self.panels = panels,
            Err(error) => self.error = Some(error),
        }
    }

    /// Asks for the request in place of whatever the page asked before, so no reply to an
    /// earlier request is taken if this one cannot be sent.
    fn submit_request(&mut self) {
        self.error = None;
        self.generation = 0;
        self.request_reading();
    }

    /// Whether the worker still reads the second the page selected, whose reply the page waits
    /// on with the readings it shows. A read of any other second would cancel it.
    pub(crate) fn selection_reading(&self) -> bool {
        if self.hold_read_pending() {
            return true;
        }
        if !self.reply_pending {
            return false;
        }

        self.request.second.is_some()
    }

    /// Whether the page has no reading to show yet and the worker is still reading it, which
    /// takes a few milliseconds and is not a failure. A page the files gave a second shows it,
    /// whether or not the worker answered: its readouts, or on the Apps page its list of Apps.
    pub(crate) fn is_opening(&self) -> bool {
        let opening = self.reply_pending && self.error.is_none();

        opening
            && self.snapshot.is_none()
            && self.files_summary().is_none()
            && self.files_app_list().is_none()
            && !matches!(self.request.route.as_str(), "self" | "computer")
    }

    /// Whether the worker still owes an answer to the last request, the page's, a hover's or the
    /// held second's, or the App histories the page's first readings left pending, which it reads
    /// at once.
    pub(crate) fn awaiting_reply(&self) -> bool {
        if self.reply_pending {
            return true;
        }

        // A window hidden or shown again rests its reader or asks for its page at the next
        // tick, which the quick poll brings within a frame rather than at the quarter-second
        // tick.
        if matches!(self.presence, Presence::Hiding | Presence::Showing) {
            return true;
        }

        // A hidden window's reader rests, so the App histories, the hover or the held second its
        // page waits on come only once the window shows again.
        if self.presence == Presence::Hidden {
            return false;
        }
        if self.store_pending {
            return true;
        }

        if let Some(snapshot) = &self.snapshot {
            if snapshot.histories_pending {
                return true;
            }
        }
        if self.hold_read_pending() {
            return true;
        }

        self.preview_awaiting_reply()
    }

    pub(crate) fn context_snapshot(&self) -> Option<&Snapshot> {
        self.snapshot
            .as_deref()
            .or(self.pending_snapshot.as_deref())
    }

    fn clear_presentation(&mut self) {
        self.placeholders.clear();
        self.clear_readings();
        self.rebuild();
    }

    fn clear_readings(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            self.pending_snapshot = Some(snapshot);
        }
        self.panels.clear();
        self.executables.clear();
        self.expanded = None;
        self.chart_hover = None;
        self.chart_inspector = None;
        self.preview = None;
        self.cpu_inspection = None;
    }

    pub fn navigate(&mut self, route: &str, cx: &mut Context<Self>) {
        if self.settings.open {
            self.settings.open = false;
            if self.request.route == route {
                cx.notify();
                return;
            }
        }

        self.switch_route(route);
        cx.notify();
    }

    /// Keeps the reading of the page being left while it follows the newest second, so a page
    /// opened again shows it at once.
    fn keep_page(&mut self) {
        if self.request.second.is_some() || self.preview.is_some() {
            return;
        }
        let Some(mut snapshot) = self.snapshot.take() else {
            return;
        };
        self.store_view_keep(&mut snapshot);
        // An App's parts keep the whole context they borrow from, and the Store holds two at most.
        // The page's next reading brings them again.
        snapshot.app_parts = None;
        let presentation = Box::new(crate::live_acceptance::Presentation {
            request: self.request.clone(),
            snapshot,
            panels: std::mem::take(&mut self.panels),
            executables: std::mem::take(&mut self.executables),
        });
        self.visited
            .insert(self.request.route.clone(), presentation);
        assert!(self.visited.len() <= ROUTES.len());
    }

    /// Lets go of what the page holds of the recording the app leaves: the user's choices on
    /// it, a hold, and every page kept, since each names readings the opened recording lacks.
    /// Settings, where open, reads the period the opened recording holds.
    pub(crate) fn accept_recording_reset(&mut self) {
        if self.settings.open {
            self.open_settings_retention();
        }

        self.expanded = None;
        self.request.executable = None;
        self.executables.clear();
        self.hidden.clear();
        self.chart_hover = None;
        self.preview = None;
        self.hold_drop();
        // The new recording's page follows its newest second, so nothing stays pinned.
        self.pinning = Pinning::Unpinned;
        self.picker = None;
        self.cpu_inspection = None;
        self.native.alternative_page = 0;
        self.visited.clear();
    }

    pub(crate) fn switch_route(&mut self, route: &str) {
        self.settings.open = false;
        if self.request.route != route {
            self.sections.reset();
            self.switch_route_store_view();
            // The points of the page's charts are most of its reading, and the charts it keeps
            // already draw them. The page's next reading brings them again, so a reading that
            // left them to the View waits for that reading too once its page is left.
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.drop_points();
            }
        }
        self.keep_page();
        self.chart_hover = None;
        self.chart_inspector = None;
        self.preview = None;
        self.request.route = route.into();
        self.request.members_offset = 0;
        self.request.cpu_offset = 0;
        self.snapshot = None;
        self.pending_snapshot = None;
        self.expanded = None;
        self.panels.clear();
        self.rows.clear();
        self.reset_section_rows();
        if route == "computer" {
            self.inventory = crate::live_inventory::rows(None);
        }
        self.rebuild();
        self.submit();
        self.switch_route_hold();
        // A page kept while the page followed the newest second ends where it was left, so the
        // page of a selected or held second is read again.
        let kept = if self.request.second.is_none() {
            self.visited.remove(route)
        } else {
            None
        };
        if let Some(mut kept) = kept {
            kept.request = self.request.clone();
            self.accept_presentation(kept);
        } else {
            // The store kept its View current while another page showed, and a held second
            // keeps the View drawn at the click, so an Overview with no page of its own kept
            // draws that View at once.
            if self.draw_store_view() {
                self.zoom_panels();
                self.rebuild();
            }
        }
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        let (second, identity) = self.pause_target();
        // Pause holds the newest second without pinning it, and the latest reading lets go of
        // a pin. On the live Mac it holds the second as a click does, over the charts as they
        // were drawn.
        self.pinning = Pinning::Unpinned;
        if let Some(second) = second {
            if let Some(last) = self.live_window_last() {
                let target = crate::live_hover::Target::of_shown(second, identity);
                self.hold_target(target, last, cx);
                return;
            }
        }
        self.request.second = second;
        self.request.identity = identity;
        self.request.apps_offset = 0;
        self.request.members_offset = 0;
        self.request.cpu_offset = 0;
        self.select(cx);
    }

    /// The second and the reading Pause asks for: none where the page holds a second, so it
    /// follows the newest again, and otherwise the second its reading shows.
    pub(crate) fn pause_target(&self) -> (Option<u64>, Option<serde_json::Value>) {
        if self.request.second.is_some() {
            return (None, None);
        }
        // The page shows the files' newest second, which no reading of the worker names.
        #[cfg(debug_assertions)]
        if self.files_draw_request() {
            return (self.files_newest_second(), None);
        }
        // The page shows the View's newest second, which the worker may not have read yet.
        if let Some(second) = self.store_view_last_second() {
            let identity = self
                .store_view_target(second)
                .and_then(|target| target.identity().cloned());
            return (Some(second), identity);
        }
        let Some(snapshot) = self.context_snapshot() else {
            return (None, self.request.identity.clone());
        };

        let identity = &snapshot.selection["selected"];
        let identity = if identity.is_null() {
            None
        } else {
            Some(identity.clone())
        };
        (snapshot.selection["second"].as_u64(), identity)
    }

    pub fn inspect(&mut self, second: u64, cx: &mut Context<Self>) {
        let target = self.inspection_target(second);
        self.inspect_target(&target, cx);
    }

    /// Whether the page's reading names `second` itself: it keeps the points of its newest
    /// seconds, and they reach `second`.
    fn reading_holds_second(&self, second: u64) -> bool {
        self.context_snapshot().is_some_and(|snapshot| {
            snapshot.keeps_recent_points()
                && crate::live_projection::holds_second(&snapshot.selection, second)
        })
    }

    /// The reading of `second` the page's readings name, or the second alone where they name
    /// none of it. Where the readings left the older seconds to the store's View and hold no
    /// point of `second`, the View names it, as it names a hover's.
    fn inspection_target(&self, second: u64) -> crate::live_hover::Target {
        if self.older_seconds_left_to_view() && !self.reading_holds_second(second) {
            let second = self.store_view_point_second(second).unwrap_or(second);
            return self
                .store_view_target(second)
                .unwrap_or(crate::live_hover::Target::of_second(second));
        }

        let second = self.context_snapshot().map_or(second, |snapshot| {
            crate::live_projection::inspection_second(&snapshot.selection, second)
        });
        let identity = self.context_snapshot().and_then(|snapshot| {
            crate::live_projection::inspection_identity(&snapshot.selection, second)
        });

        crate::live_hover::Target::of_shown(second, identity)
    }

    /// Selects the reading of `target`, from the first row of each of the page's tables.
    fn inspect_target(&mut self, target: &crate::live_hover::Target, cx: &mut Context<Self>) {
        self.inspect_target_request(target);
        self.select(cx);
    }

    /// Makes `target` the request's reading, from the first row of each of the page's tables.
    fn inspect_target_request(&mut self, target: &crate::live_hover::Target) {
        self.request.second = Some(target.second);
        self.request.identity = target.identity().cloned();
        self.request.apps_offset = 0;
        self.request.members_offset = 0;
        self.request.cpu_offset = 0;
    }

    /// Selects `second` and holds every page to it, so the end of a hover shows its readings
    /// again until the latest reading or the range's reset lets it go.
    pub(crate) fn pin_second(&mut self, second: u64, cx: &mut Context<Self>) {
        let target = self.inspection_target(second);
        self.pin_target(target, cx);
    }

    /// Selects the reading of `target` and holds every page to it, as `pin_second` does. On the
    /// live Mac the page holds it over the readings and the charts it shows, which keep the
    /// window they were drawn in, and asks the reader for no window around it. A saved
    /// recording's page selects it, which lays the window around it.
    pub(crate) fn pin_target(&mut self, target: crate::live_hover::Target, cx: &mut Context<Self>) {
        self.pinning = Pinning::Pinned;
        if let Some(last) = self.live_window_last() {
            self.hold_target(target, last, cx);
            return;
        }
        self.inspect_target(&target, cx);
    }

    /// The pinned second, while one is pinned.
    pub(crate) fn pinned_second(&self) -> Option<u64> {
        if self.pinning == Pinning::Unpinned {
            return None;
        }

        assert!(self.request.second.is_some());
        self.request.second
    }

    /// Asks for the request's second and keeps the page's readings shown until the reply, which
    /// takes the reader hundreds of milliseconds. Where those readings hold the second, the page
    /// shows it from them at once, as an arrow step does. A page with nothing shown asks as any
    /// other request does.
    pub(crate) fn select(&mut self, cx: &mut Context<Self>) {
        self.hold_let_go();
        if self.snapshot.is_none() {
            self.submit();
            // A page with no readings yet draws what it kept of the View it let go of until the
            // store's next View, as a page switch draws it.
            self.draw_store_view();
            cx.notify();
            return;
        }

        self.native.alternative_page = 0;
        self.submit_request();
        if let Some(replaced) = self.preview.take() {
            self.hover_ended(&replaced);
        }
        if !self.show_held_selection(cx) {
            self.rebuild();
            cx.notify();
        }
    }

    /// Shows the selected second from the readings the page holds, as an arrow step does, where
    /// they hold it and do not already show it, and answers whether it shows it.
    pub(crate) fn show_held_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(second) = self.request.second else {
            return false;
        };
        let Some(held) = self.held_target(second) else {
            return false;
        };
        // A request can name another reading of the stretch than the one a chart draws, as a held
        // maximum does, and the readings the page holds then show that one.
        let target = match &self.request.identity {
            Some(identity) => crate::live_hover::Target::of_identity(second, identity.clone()),
            None => held,
        };
        if let Some(snapshot) = &self.snapshot {
            if target.matches(&snapshot.selection["selected"]) {
                return false;
            }
        }

        let source = crate::live_chart_view::SELECTION_SOURCE.into();
        self.set_reading_target(source, target, Origin::Keyboard, cx)
    }

    /// The seconds the charts show, which is the whole history unless a range narrows it.
    pub(crate) fn view_window(&self) -> Option<crate::chart_axes::TimeWindow> {
        if let Some(window) = self.held_window() {
            return Some(window);
        }

        let anchor = self.range_anchor()?;
        Some(self.range.window(&anchor))
    }

    /// The seconds the charts keep while a second is held, none while none is.
    pub(crate) fn held_window(&self) -> Option<crate::chart_axes::TimeWindow> {
        let anchor = self.hold_anchor()?;
        Some(self.range.held_window(&anchor))
    }

    /// What the range is laid against while a second is held: the hold's anchor second and the
    /// last second the charts held. None while no second is held.
    fn hold_anchor(&self) -> Option<crate::time_range::Anchor> {
        let hold = self.hold.as_ref()?;
        Some(crate::time_range::Anchor {
            selected: hold.anchor_second,
            context_last: hold.last,
            reach_seconds: self.range_reach_seconds(),
        })
    }

    /// What the range is laid against: the selected second, or the hold's anchor second while
    /// one is held, and the last second the charts hold.
    pub(crate) fn range_anchor(&self) -> Option<crate::time_range::Anchor> {
        if let Some(anchor) = self.hold_anchor() {
            return Some(anchor);
        }
        #[cfg(debug_assertions)]
        if let Some(anchor) = self.files_anchor() {
            return Some(anchor);
        }
        if let Some(last) = self.store_view_last_second() {
            return Some(crate::time_range::Anchor {
                selected: last,
                context_last: last,
                reach_seconds: self.range_reach_seconds(),
            });
        }

        let selection = &self.snapshot.as_deref()?.selection;

        Some(crate::time_range::Anchor {
            selected: selection["second"].as_u64()?,
            context_last: crate::live_projection::context_last_second(selection)?,
            reach_seconds: self.range_reach_seconds(),
        })
    }

    /// How many seconds up to the newest it holds the page's range may show: the retention period
    /// of the files it draws from, up to an hour, or the hour the viewer loads.
    pub(crate) fn range_reach_seconds(&self) -> u64 {
        self.files_reach_seconds()
            .unwrap_or(crate::time_range::LOADED_SECONDS)
    }

    /// Spreads the view across every chart that is drawn against the clock.
    fn zoom_panels(&mut self) {
        let Some(view) = self.view_window() else {
            return;
        };
        for panel in &mut self.panels {
            zoom_panel(panel, view);
        }
    }

    /// Shows `range`, which a menu choice or a drag picked, without asking for another reading.
    pub(crate) fn set_range(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        self.range = range;
        self.drag = None;
        if let Some(hold) = &mut self.hold {
            // A range picked while a second is held is laid against that second.
            hold.anchor_second = hold.reading.target.second;
        }
        #[cfg(debug_assertions)]
        self.files_chart_read(cx);
        self.store_view_range_picked();
        self.zoom_panels();
        self.rebuild();
        cx.notify();
    }

    /// Shows a stretch the reader selected, and holds the view at the newest second so the
    /// stretch stays where it was drawn.
    pub(crate) fn select_range(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        self.hold_second(cx);
        self.set_range(range, cx);
    }

    /// Goes back to the whole history, following the newest second.
    pub(crate) fn reset_range(&mut self, cx: &mut Context<Self>) {
        self.hold_let_go();
        let held = self.request.second.take().is_some();
        if held {
            self.request.identity = None;
        }
        self.pinning = Pinning::Unpinned;
        self.set_range(crate::time_range::Range::History, cx);
        if held {
            self.request_reading();
        }
    }

    /// Holds the second now shown, as Pause does, so the view stops following without
    /// blanking. On the live Mac it holds the second as a click does, over the charts as they
    /// were drawn, and elsewhere it asks for the second.
    fn hold_second(&mut self, cx: &mut Context<Self>) {
        if self.request.second.is_some() {
            return;
        }
        let (second, identity) = self.pause_target();
        let Some(second) = second else {
            return;
        };

        if let Some(last) = self.live_window_last() {
            let target = crate::live_hover::Target::of_shown(second, identity);
            self.hold_target(target, last, cx);
            return;
        }
        self.request.second = Some(second);
        self.request.identity = identity;
        self.request_reading();
    }

    /// Asks the worker for the request as it stands, leaving the reading shown until the reply.
    pub(crate) fn request_reading(&mut self) {
        // The files read every second the page shows, a hovered one too.
        #[cfg(debug_assertions)]
        if self.files_draw_request() {
            self.files_rest_reader();
            return;
        }
        if let Some(preview) = &mut self.preview {
            preview.page_reply_kept = false;
        }
        self.share_app_chart_source();
        match self.worker.request(self.page_request()) {
            Ok(generation) => {
                self.generation = generation;
                self.reply_pending = true;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn status(&self) -> String {
        self.status_at(SystemTime::now())
    }

    /// What a reading the page lacks reads: that it is still being read on a newly opened
    /// page, and otherwise `unavailable`.
    pub(crate) fn absent_reading<'a>(&self, unavailable: &'a str) -> &'a str {
        if self.is_opening() {
            return LOADING;
        }
        unavailable
    }

    /// The text a reading shows: `reading`, or that it is still being read on a newly opened
    /// page, which has no readings yet.
    pub(crate) fn shown_reading(&self, reading: String) -> String {
        if self.is_opening() {
            return LOADING.into();
        }
        reading
    }

    /// What a history card reads where the snapshot holds no such history: that it is still
    /// being read on a newly opened page, that the page's App histories are still being read,
    /// and otherwise `unavailable`.
    pub(crate) fn history_absent(&self, unavailable: &str) -> String {
        if self.is_opening() {
            return LOADING.into();
        }
        if let Some(snapshot) = &self.snapshot {
            if snapshot.histories_pending {
                return "Reading App history".into();
            }
        }
        unavailable.into()
    }

    pub(crate) fn status_at(&self, now: SystemTime) -> String {
        // While the Store's budget refuses what it must read next, the page names that in place of
        // what it reads while it waits. A page whose newest second keeps up with the clock still
        // reads Live, so a refusal that clears within three seconds never shows on it.
        let refused = self.worker.budget_refused();
        let waiting = |status: &str| waiting_status(status, refused);
        // Computer shows the machine facts of the latest reading, with no time selection.
        if self.request.route == "computer" {
            return waiting("System snapshot");
        }
        #[cfg(debug_assertions)]
        if self.files_draw_request() {
            return self.files_status_at(now, refused);
        }
        let Some(snapshot) = &self.snapshot else {
            // At launch the store's View draws the page before the worker's first reading.
            if let Some(newest) = self.store_view_last_second() {
                return status_at_newest(newest, self.reader_judged_at(now), refused);
            }
            // A question the budget refused names the budget, and any other error its own notice.
            if let Some(error) = &self.error {
                if error == BUDGET_REFUSED {
                    return BUDGET_REFUSED.into();
                }
                return "Reading unavailable".into();
            }

            if self.pending_snapshot.is_some() {
                return waiting("Reading selection");
            }

            return waiting("No live readings");
        };
        if self.source() == crate::live_source_mode::SourceMode::Recorded {
            return "Recorded".into();
        }

        if self.request.route == "self" {
            return waiting("Reader connected");
        }

        // The store's View the page draws may hold seconds the worker has not read yet, and the
        // worker rests meanwhile, so a run it saw end may not be the run the View follows.
        let view_newest = self.store_view_last_second();
        let worker_newest = snapshot.catalog["last_second"].as_u64();
        if snapshot.catalog["collector_completed"].as_bool() == Some(true)
            && view_newest <= worker_newest
        {
            return waiting("Collector stopped");
        }
        // A held page names a refusal too, since letting go of the hold may end it.
        if self.request.second.is_some() {
            return waiting("Paused");
        }
        let Some(newest) = view_newest.or(worker_newest) else {
            return waiting("No live readings");
        };

        status_at_newest(newest, self.reader_judged_at(now), refused)
    }

    /// When the reader's readings the page shows are judged against the clock: at `now`, and
    /// while a hover shows readings it kept, when the page received them.
    fn reader_judged_at(&self, now: SystemTime) -> SystemTime {
        if self.preview.is_some() {
            self.received_at
        } else {
            now
        }
    }

    pub fn rebuild(&mut self) {
        self.hold_assert_in_step();
        let layout = self
            .preview
            .as_ref()
            .and_then(|preview| preview.layout.clone());
        self.rebuild_anchored(layout);
    }

    fn inspection_body(
        &mut self,
        focus: &gpui::FocusHandle,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let body = list(
            self.list.clone(),
            cx.processor(|this, index: usize, _, cx| this.row(index, cx)),
        )
        .flex_1()
        .min_h_0();

        div()
            .id("flightdeck-inspection")
            .role(gpui::Role::Group)
            .aria_label("History inspection")
            .aria_description(
                "Left and right inspect adjacent seconds, Enter selects the one shown and \
                 Escape returns to the selection",
            )
            .track_focus(focus)
            .tab_stop(false)
            .on_key_down(cx.listener(Self::inspection_keyboard))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.wheel_hold(cx))
            .child(body)
    }
}

/// What a page says while it waits, `status`, or where the Store's budget is `refused`, that the
/// budget is why.
fn waiting_status(status: &str, refused: bool) -> String {
    if refused {
        return BUDGET_REFUSED.into();
    }
    status.into()
}

/// Whether `newest`, the newest second a page shows, keeps up with the clock at `now`, and where
/// it fell behind while the Store's budget is `refused`, that the budget is why.
fn status_at_newest(newest: u64, now: SystemTime, refused: bool) -> String {
    match now.duration_since(UNIX_EPOCH) {
        Ok(now) => {
            let observed = Duration::from_secs(newest);
            if observed > now + Duration::from_secs(3) {
                return "Clock changed".into();
            }
            if now > observed + Duration::from_secs(3) {
                if refused {
                    return BUDGET_REFUSED.into();
                }
                return "Waiting".into();
            }
            "Live".into()
        }
        Err(error) => format!("Clock unavailable: {error}"),
    }
}

#[cfg(debug_assertions)]
#[path = "live_files_chart.rs"]
mod files_chart;

#[cfg(not(debug_assertions))]
impl LiveDashboard {
    /// A release build draws no page from the files.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_draw_request(&self) -> bool {
        false
    }

    /// A release build draws no chart from the files, so its readouts read none of them.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_summary(&self) -> Option<&serde_json::Value> {
        None
    }

    /// A release build reads no files, so no read of them fails.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_read_failed(&self) -> bool {
        false
    }

    /// A release build reads no files, so no read of them fails.
    #[cfg(feature = "automation")]
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_read_failure(&self) -> Option<String> {
        None
    }

    /// A release build reads no files, so it waits on no read of them.
    #[cfg(feature = "automation")]
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_read_ended(&self) -> bool {
        false
    }

    /// A release build draws no heatmap from the files.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_cpu_history(
        &self,
    ) -> Option<
        &std::sync::Arc<crate::live_source::Presentation<crate::live_cpu_history::CPUHistory>>,
    > {
        None
    }

    /// A release build draws no page from the files, so every page reads where the worker does.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_source(&self) -> Option<crate::live_source_mode::SourceMode> {
        None
    }

    /// A release build draws no page from the files, so Settings reads the worker's period.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_shown_recording(&self) -> Option<&std::path::Path> {
        None
    }

    /// A release build draws no chart from the files, so their retention period bounds no range.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_reach_seconds(&self) -> Option<u64> {
        None
    }

    /// A release build ranks no App from the files.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_top_apps(
        &self,
    ) -> Option<(&crate::live_rankings::TopApps, crate::live_hover::Target)> {
        None
    }

    /// A release build lists no App from the files.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_app_list(&self) -> Option<&serde_json::Value> {
        None
    }

    /// A release build lists no process group from the files.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_executables(&self) -> Option<&[crate::live_executables::Executable]> {
        None
    }

    /// A release build draws no bars from the files.
    #[expect(clippy::unused_self, reason = "the test build reads the page's files")]
    pub(crate) fn files_cpu_detail(&self) -> Option<&crate::live_cpu::CPUActivity> {
        None
    }
}
#[path = "live_hold.rs"]
mod hold;
#[path = "live_store_view.rs"]
mod store_view;
#[cfg(all(test, feature = "automation"))]
pub(crate) use store_view::{MAILBOX_LOOKS, MailboxLooks};

pub use store_view::install_store;
pub(crate) use store_view::set_store_active;
#[cfg(feature = "automation")]
pub(crate) use store_view::store_activity;
pub(crate) use store_view::store_query_handle;
#[cfg(all(test, feature = "automation"))]
pub(crate) use store_view::uninstall_store;
#[cfg(test)]
pub(crate) use store_view::{store_active, store_paused, wake_store_with};

#[cfg(test)]
#[path = "live_input_tests.rs"]
pub(crate) mod input_tests;

#[cfg(test)]
#[path = "live_budget_status_tests.rs"]
mod budget_status_tests;

impl LiveDashboard {
    /// The error that stopped the latest refresh, above the page it left in place, else why the
    /// chart a test build drew from the files may not be current.
    fn error_notice(&self) -> Option<gpui::Div> {
        let error = self.error.clone();
        #[cfg(debug_assertions)]
        let error = error.or_else(|| self.files_chart_error().map(ToString::to_string));
        error.map(|error| {
            div()
                .px(px(24.0))
                .py(px(8.0))
                .text_color(rgb(crate::charts::ORANGE))
                .child(error)
        })
    }
}

impl LiveDashboard {
    fn resource_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.install_section_focus(cx);
        self.reading_viewport(window.viewport_size());
        self.install_cpu_focus(window, cx);
        let inspection_focus = self.install_inspection_focus(window, cx);
        let body = self.inspection_body(&inspection_focus, cx);

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.header(cx))
            .child(self.native_notice(cx))
            .children(self.error_notice())
            .child(body)
    }

    fn render_shell(
        &self,
        root_focus: &gpui::FocusHandle,
        body: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let hardware_state = Rc::clone(&self.hardware_state);

        div()
            .id("flightdeck-live")
            .track_focus(root_focus)
            .on_action(|_: &crate::native_workflows::CloseWindow, window, _| {
                window.remove_window();
            })
            .tab_stop(false)
            .role(gpui::Role::Application)
            .accessibility_id("flightdeck.live")
            .aria_label("Flightdeck system monitor")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x11_12_17))
            .text_color(rgb(TEXT))
            .font_family(".AppleSystemUIFont")
            .text_size(px(13.0))
            .line_height(gpui::relative(1.5))
            .on_key_down(crate::dashboard::keyboard_navigation)
            .on_mouse_move(cx.listener(|this, _: &gpui::MouseMoveEvent, _, _| {
                this.pointer = crate::live_hover::controller::PointerPlace::InsideWindow;
            }))
            .on_mouse_exit(cx.listener(|this, _: &gpui::MouseExitEvent, _, cx| {
                this.pointer_left_window(cx);
            }))
            .child(self.brandbar())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.navigation(cx))
                    .child(body),
            )
            .children(self.chart_inspector_overlay(cx))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), _, _| hardware_state.finish_frame(),
                )
                .absolute()
                .top_0()
                .left_0()
                .size(px(0.0)),
            )
            .into_any_element()
    }

    /// The window's own focus, taken at the first frame so a key pressed before any control
    /// has focus still reaches the window's key handler.
    fn install_root_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::FocusHandle {
        if let Some(focus) = &self.root_focus {
            return focus.clone();
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.root_focus = Some(focus.clone());

        focus
    }
}

impl Render for LiveDashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.source();
        if self.rendered_source != Some(source) {
            window.set_window_title(source.title());
            self.rendered_source = Some(source);
        }

        let root_focus = self.install_root_focus(window, cx);
        self.hardware_state.begin_frame(
            self.settings.animate_fans
                && !self.settings.open
                && self.request.route == "overview"
                && !self.native.time_menu_open
                && self.chart_inspector.is_none()
                && self.chart_hover.is_none(),
        );
        #[cfg(debug_assertions)]
        self.files_chart_measure(window, cx);
        // After the files are read, so a frame that reads them is timed as the one that draws
        // them.
        #[cfg(feature = "automation")]
        self.measure_resume_frame(window, cx);
        self.plots.begin_frame();
        self.renders += 1;
        #[cfg(debug_assertions)]
        self.files_chart_rendered(SystemTime::now());
        if self.renders == 1 {
            window.on_next_frame(|window, _| {
                eprintln!(
                    "live first-frame viewport={:?} scale={}",
                    window.viewport_size(),
                    window.scale_factor()
                );
            });
        }

        let body = if self.settings.open {
            self.settings_view(cx).into_any_element()
        } else {
            self.resource_view(window, cx).into_any_element()
        };

        self.render_shell(&root_focus, body, cx)
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_resting_page_keeps_fast_polling_until_store_catch_up_finishes() {
        // Goal: a resumed page takes the fresh View without a quarter-second polling delay.
        // Method: settle the legacy reply and leave only the store's catch-up outstanding.
        let mut page = dashboard();
        page.reply_pending = false;
        page.presence = Presence::Rested;
        page.snapshot.as_mut().unwrap().histories_pending = false;
        page.store_pending = true;

        assert!(page.awaiting_reply());
    }

    #[test]
    fn a_hidden_page_never_fast_polls_its_pending_store() {
        // Goal: pending store work cannot wake a hidden page repeatedly.
        // Method: leave only store catch-up outstanding and inspect the hidden polling policy.
        let mut page = dashboard();
        page.reply_pending = false;
        page.presence = Presence::Hidden;
        page.snapshot.as_mut().unwrap().histories_pending = false;
        page.store_pending = true;

        assert!(!page.awaiting_reply());
    }

    fn dashboard() -> LiveDashboard {
        let root = scratch::directory().join(format!(
            "flightdeck-missing-selection-{}",
            std::process::id()
        ));
        let mut dashboard =
            LiveDashboard::new(Worker::start(root).unwrap(), "overview".into(), None);
        dashboard.snapshot = Some(Box::new(Snapshot {
            generation: dashboard.generation,
            catalog: json!({"first_second":1000,"last_second":1002}),
            selection: crate::live_source::Presentation::Legacy(viewer::Selection::from_json(
                json!({"second":1000,"context_last_second":1000,"selected":{"publication":1},
                "summary":{"memory_total_bytes":4096},"trends":[]}),
            )),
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
            app_chart_source: crate::live_source::AppChartSource::Reading,
            process_history: None,
            rankings: None,
            app_ranks: None,
            app_parts: None,
            read_ms: 0.0,
        }));
        dashboard.expanded = Some(("ticks".into(), 0));
        dashboard.rebuild();
        dashboard
    }

    #[test]
    fn a_request_awaits_its_reply_until_the_worker_answers() {
        // Goal: the app polls the worker quickly exactly while an answer is owed. Method:
        // submit a request, then deliver the worker's answer to it.
        let mut dashboard = dashboard();

        dashboard.submit();
        assert!(dashboard.awaiting_reply());
        let answered = dashboard.generation;
        dashboard.receive(Update::Failed {
            generation: answered,
            message: "Recording read failed".into(),
        });

        assert!(!dashboard.awaiting_reply());
    }

    #[test]
    fn choosing_an_executable_awaits_the_readings_it_asks_for() {
        // Goal: the app polls the worker quickly for the readings a chosen executable asks
        // for, so its process charts appear as soon as they are read rather than at the next
        // tick a quarter second later. Method: choose an executable on a page whose readings
        // are shown and answered.
        let mut dashboard = dashboard();
        let mut shown = dashboard.snapshot.take().unwrap();
        dashboard.submit();
        shown.generation = dashboard.generation;
        assert!(dashboard.receive(Update::Ready(shown)));
        assert!(!dashboard.awaiting_reply());

        dashboard.select_executable(Some("hex:61".into()));

        assert!(dashboard.awaiting_reply());
    }

    #[test]
    fn a_page_awaits_the_app_histories_its_first_readings_leave_pending() {
        // Goal: the app polls the worker quickly while a newly opened page's App histories are
        // read, which the worker starts at once, so its charts appear as soon as they are read
        // rather than at the next tick a quarter second later. Method: receive the answer to
        // the page's request, its first readings with the histories still pending.
        let mut dashboard = dashboard();
        let mut first = dashboard.snapshot.take().unwrap();
        dashboard.submit();
        first.generation = dashboard.generation;
        first.histories_pending = true;

        assert!(dashboard.receive(Update::Ready(first)));

        assert!(dashboard.awaiting_reply());
    }

    #[test]
    fn a_page_awaits_nothing_once_its_readings_bring_the_app_histories() {
        // Goal: the quick poll stops once the page holds every reading it asked for. Method:
        // receive the answer to the page's request with its histories read.
        let mut dashboard = dashboard();
        let mut complete = dashboard.snapshot.take().unwrap();
        dashboard.submit();
        complete.generation = dashboard.generation;
        complete.histories_pending = false;

        assert!(dashboard.receive(Update::Ready(complete)));

        assert!(!dashboard.awaiting_reply());
    }

    #[test]
    fn a_page_opened_for_the_first_time_says_it_is_loading_until_its_reading_arrives() {
        // Goal: the first frame of a page the worker is still reading lays out its rows and
        // charts and shows no "Unavailable", which would flash for the few milliseconds the read
        // takes. Method: open a page with no kept reading, then fail its read.
        let mut dashboard = dashboard();

        dashboard.switch_route("cpu");
        assert!(!dashboard.reading_rows().is_empty());
        assert!(!dashboard.panels.is_empty());
        assert_eq!(dashboard.history_absent("App history unavailable"), LOADING);
        let failed = dashboard.generation;
        dashboard.receive(Update::Failed {
            generation: failed,
            message: "Recording read failed".into(),
        });

        assert_eq!(
            dashboard.history_absent("App history unavailable"),
            "App history unavailable"
        );
    }

    #[test]
    fn a_page_left_and_opened_again_shows_its_last_reading_at_once() {
        // Goal: switching pages never blanks a page the reader has already seen, since every
        // reading is local and the app must feel instant. Method: leave a page that has a
        // reading for one that has none, then return, with no reply from the worker between.
        let mut dashboard = dashboard();

        dashboard.switch_route("cpu");
        assert!(dashboard.snapshot.is_none());
        dashboard.switch_route("overview");

        let shown = dashboard.snapshot.as_ref().unwrap();
        assert_eq!(shown.selection["second"], 1000);
        assert_eq!(dashboard.request.route, "overview");
    }

    /// Readings of the live Mac whose charts hold the newest two seconds and an older reading.
    fn charted_readings() -> Box<Snapshot> {
        use crate::live_store_fixtures::{reading_at, trend_point};

        let mut readings = crate::live_store_page_fixtures::readings(&[
            reading_at(9_999, 0),
            reading_at(10_000, 0),
        ]);
        let older = trend_point(&reading_at(8_000, 0));
        readings.selection.legacy_mut().unwrap()["earlier_trends"] = json!([older]);
        readings
    }

    #[test]
    fn a_page_left_while_it_follows_the_live_mac_keeps_none_of_its_chart_points() {
        // Goal: a page the user leaves while it follows the live Mac keeps a small reading, since
        // the points of its charts are most of a reading and the charts it keeps already draw
        // them. Method: show readings whose charts hold recent and older points, open another
        // page, then look at the reading kept for the page left.
        let mut dashboard = dashboard();
        dashboard.accept(charted_readings());
        let shown = &dashboard.snapshot.as_ref().unwrap().selection;
        assert_ne!(shown.trends().map_or(0, viewer::Trends::len), 0);

        dashboard.switch_route("cpu");

        let kept = &dashboard.visited["overview"].snapshot.selection;
        assert_eq!(kept.trends(), None);
        assert_eq!(kept.get("earlier_trends"), None);
    }

    #[test]
    fn a_page_opened_again_draws_the_charts_it_drew_when_it_was_left() {
        // Goal: a page the user returns to draws at once exactly the charts it drew when the user
        // left it, although it kept none of their points. Method: show readings whose charts hold
        // points, open another page and return with no reply from the worker between, then
        // compare the charts with those drawn before leaving.
        let mut dashboard = dashboard();
        dashboard.accept(charted_readings());
        let drawn: Vec<Panel> = dashboard
            .panels
            .iter()
            .map(|panel| (**panel).clone())
            .collect();
        assert!(!drawn.is_empty());

        dashboard.switch_route("cpu");
        dashboard.switch_route("overview");

        let shown: Vec<Panel> = dashboard
            .panels
            .iter()
            .map(|panel| (**panel).clone())
            .collect();
        assert_eq!(shown, drawn);
    }

    #[test]
    fn a_page_left_while_it_follows_the_live_mac_keeps_none_of_the_chart_points_the_store_admitted()
    {
        // Goal: the reading a page keeps when the user leaves it holds none of its charts' points
        // when the Store admitted that reading, as every reading of the live Mac is. Method: show
        // Overview's reading of a sealed recording read through the Store, open another page, then
        // look at the reading kept for Overview.
        let mut dashboard = dashboard();
        dashboard.accept(crate::live_source::tests::rankings::stored_overview_reading());
        let shown = &dashboard.snapshot.as_ref().unwrap().selection;
        assert_ne!(shown.trends().map_or(0, viewer::Trends::len), 0);

        dashboard.switch_route("cpu");

        let kept = &dashboard.visited["overview"].snapshot.selection;
        assert!(matches!(kept, crate::live_source::Presentation::Store(_)));
        assert_eq!(kept.trends(), None);
        assert_eq!(kept.get("earlier_trends"), None);
    }

    #[test]
    fn a_page_opened_again_from_its_own_entry_keeps_its_chart_points() {
        // Goal: choosing the page already shown leaves nothing, so the page keeps its charts'
        // points and its hovers and steps go on as before. Method: show readings whose charts hold
        // points, choose the page shown, then look at the page's reading.
        let mut dashboard = dashboard();
        dashboard.accept(charted_readings());

        dashboard.switch_route("overview");

        let selection = &dashboard.snapshot.as_ref().unwrap().selection;
        assert_ne!(selection.trends().map_or(0, viewer::Trends::len), 0);
        assert!(selection.get("earlier_trends").is_some());
    }

    #[test]
    fn a_page_opened_while_paused_does_not_show_a_reading_of_another_second() {
        // Goal: a reading kept from the live view is never shown as the paused second's.
        // Method: leave a live page, pause on another second, then return.
        let mut dashboard = dashboard();
        dashboard.switch_route("cpu");

        dashboard.request.second = Some(1001);
        dashboard.switch_route("overview");

        assert!(dashboard.snapshot.is_none());
    }

    #[test]
    fn changing_the_second_hides_the_previous_reading_before_the_worker_returns() {
        // Goal: selecting B cannot present or copy A while the new read is pending.
        // Method: submit a missing second through a dashboard retaining an expanded A row.
        let mut dashboard = dashboard();
        dashboard.request.second = Some(1001);

        dashboard.submit();

        assert!(dashboard.snapshot.is_none());
        assert!(dashboard.expanded.is_none());
        assert!(
            crate::native_workflows::selected_copy(
                dashboard.snapshot.as_deref(),
                &dashboard.request,
                dashboard.expanded.as_ref()
            )
            .is_err()
        );
    }

    #[test]
    fn a_failed_selection_keeps_the_previous_reading_hidden() {
        // Goal: a failed B read cannot restore A's presented data.
        // Method: deliver a current-generation worker failure after selecting B.
        let mut dashboard = dashboard();
        dashboard.request.second = Some(1001);
        dashboard.submit();
        let failed = dashboard.generation;

        assert!(dashboard.receive(Update::Failed {
            generation: failed,
            message: "Recording read failed".into(),
        }));

        assert!(dashboard.snapshot.is_none());
        assert_eq!(dashboard.error.as_deref(), Some("Recording read failed"));
        assert_eq!(dashboard.status(), "Reading unavailable");
    }

    #[test]
    fn superseded_results_cannot_repopulate_a_pending_selection() {
        // Goal: a late A completion cannot replace requested B.
        // Method: submit B and deliver the retained A snapshot through result handling.
        let mut dashboard = dashboard();
        let old = dashboard.snapshot.take().unwrap();
        dashboard.request.second = Some(1002);
        dashboard.submit();

        let accepted = dashboard.receive(Update::Ready(old));

        assert!(!accepted);
        assert!(dashboard.snapshot.is_none());
    }

    #[test]
    fn a_rejected_request_cannot_accept_a_previous_worker_result() {
        // Goal: local validation failure cannot reopen an old generation's presentation.
        // Method: reject an incomplete identity, then deliver the preceding valid result.
        let mut dashboard = dashboard();
        let old = dashboard.snapshot.take().unwrap();
        dashboard.request.identity = Some(json!({"publication":1}));
        dashboard.submit();
        assert!(dashboard.error.is_some());

        let accepted = dashboard.receive(Update::Ready(old));

        assert!(!accepted);
        assert!(dashboard.snapshot.is_none());
    }

    #[test]
    fn a_missing_second_replaces_the_pending_reading_with_explicit_absence() {
        // Goal: a successful gap selection is distinct from pending work and old readings.
        // Method: receive a current-generation empty observation after selecting a gap.
        let mut dashboard = dashboard();
        let mut missing = dashboard.snapshot.take().unwrap();
        dashboard.request.second = Some(1001);
        dashboard.submit();
        missing.generation = dashboard.generation;
        missing.selection = crate::live_source::Presentation::Legacy(viewer::Selection::from_json(
            json!({"second":1001,"context_last_second":1001,"selected":null,
            "summary":null,"trends":[]}),
        ));

        assert!(dashboard.receive(Update::Ready(missing)));

        let selection = &dashboard.snapshot.as_ref().unwrap().selection;
        assert_eq!(selection["second"], 1001);
        assert!(selection["selected"].is_null());
        assert!(dashboard.pending_snapshot.is_none());
        assert!(dashboard.error.is_none());
    }

    #[test]
    fn queued_inputs_keep_context_without_exposing_its_previous_reading() {
        // Goal: rapid keyboard input can use old bounds without presenting stale data.
        // Method: supersede an accepted snapshot twice before a worker result arrives.
        let mut dashboard = dashboard();
        dashboard.request.second = Some(1001);
        dashboard.submit();
        dashboard.request.second = Some(1002);

        dashboard.submit();

        assert!(dashboard.snapshot.is_none());
        assert_eq!(
            dashboard.context_snapshot().unwrap().selection["second"],
            1000
        );
        assert_eq!(dashboard.request.second, Some(1002));
    }

    #[test]
    fn an_advancing_observation_clears_expanded_row_details() {
        // Goal: a reused row index cannot silently disclose another process after a live update.
        // Method: accept a same-second sibling publication with a different row at index zero.
        let mut next = dashboard().snapshot.take().unwrap();
        let mut dashboard = dashboard();
        next.selection.legacy_mut().unwrap()["selected"]["publication"] = json!(2);

        dashboard.accept(next);

        assert!(dashboard.expanded.is_none());
        assert_eq!(
            dashboard.snapshot.as_ref().unwrap().selection["selected"]["publication"],
            2
        );
    }

    #[test]
    fn rereading_the_same_observation_preserves_expanded_details() {
        // Goal: automatic polling of an immutable paused observation keeps its disclosure open.
        // Method: accept another result for the same identity and unchanged table row.
        let next = dashboard().snapshot.take().unwrap();
        let mut dashboard = dashboard();

        dashboard.accept(next);

        assert_eq!(dashboard.expanded, Some(("ticks".into(), 0)));
    }

    #[test]
    fn an_advancing_observation_resets_the_alternatives_page() {
        // Goal: a live update cannot carry a page from a different set of alternatives.
        // Method: accept a sibling publication after opening a later alternatives page.
        let mut next = dashboard().snapshot.take().unwrap();
        let mut dashboard = dashboard();
        dashboard.native.alternative_page = 5;
        next.selection.legacy_mut().unwrap()["selected"]["publication"] = json!(2);

        dashboard.accept(next);

        assert_eq!(dashboard.native.alternative_page, 0);
    }

    #[test]
    fn rereading_the_same_observation_preserves_the_alternatives_page() {
        // Goal: polling an immutable observation does not force its selector back to page one.
        // Method: accept the same identity after opening a later alternatives page.
        let next = dashboard().snapshot.take().unwrap();
        let mut dashboard = dashboard();
        dashboard.native.alternative_page = 5;

        dashboard.accept(next);

        assert_eq!(dashboard.native.alternative_page, 5);
    }
}
