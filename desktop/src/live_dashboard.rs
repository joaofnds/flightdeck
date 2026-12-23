use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::charts::TEXT;
use crate::data::Panel;
use crate::hardware_motion::{HardwareState, reduce_motion};
use crate::live_request::Request;
use gpui::{
    App, Context, ListAlignment, ListState, Render, Window, div, list, prelude::*, px, rgb,
};

/// The sidebar's groups: the boards first, then the older pages in their prototype's order.
pub const NAVIGATION: [&[&str]; 4] = [
    &[
        crate::live_simple::SIMPLE_ROUTE,
        crate::live_projection::EVERYTHING_ROUTE,
    ],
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
    pub(crate) fn window_show(&mut self, window: &mut Window, cx: &mut gpui::App) {
        cx.set_activation_policy(gpui::ActivationPolicy::Regular);
        #[cfg(feature = "automation")]
        self.resume_begin_show();
        self.prepare_show(cx);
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
        if !visible {
            self.pointer = crate::live_hover::controller::PointerPlace::OutsideWindow;
            self.plots.stop_motion(cx);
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

/// The color behind the older pages.
const WINDOW: u32 = 0x0011_1217;

/// What a reading reads on a page whose first reading the files have not given yet.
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
    pub request: Request,
    /// The charts of each of `FILES_ROUTES` drawn from the recording's files.
    files_chart: Option<files_chart::FilesChart>,
    incident: Rc<std::cell::RefCell<files_chart::IncidentReads>>,
    pub panels: Vec<Rc<Panel>>,
    presence: Presence,
    /// Why the window cannot follow the files, as when its timers failed to start, shown above
    /// the page.
    pub error: Option<String>,
    pub rows: Vec<Row>,
    pub expanded: Option<(String, usize)>,
    pub hidden: Vec<String>,
    pub(crate) sections: crate::live_sections::Sections,
    pub hardware_state: Rc<crate::hardware_motion::HardwareState>,
    /// Settings overlays the resource page without changing its query route.
    pub settings: crate::live_settings::Settings,
    pub started: Instant,
    pub seconds: Option<u32>,
    pub renders: u64,
    pub(crate) plots: crate::live_plot::Plots,
    pub reveal_hardware: bool,
    pub chart_hover: Option<Rc<ChartHover>>,
    /// Where the pointer stands over a plot, in window coordinates, which anchors the chart
    /// tooltip beside it. None while no plot is under the pointer.
    pub(crate) chart_pointer: Option<gpui::Point<gpui::Pixels>>,
    pub(crate) pointer: crate::live_hover::controller::PointerPlace,
    pub(crate) chart_inspector: Option<crate::live_chart_view::inspector::ChartInspector>,
    pub preview: Option<crate::live_hover::Preview>,
    pub(crate) hover_timings: crate::live_hover::timings::HoverTimings,
    pub(crate) row_heights:
        Rc<std::cell::RefCell<std::collections::BTreeMap<String, gpui::Pixels>>>,
    pub(crate) header_height: Rc<std::cell::Cell<gpui::Pixels>>,
    pub(crate) viewport_size: gpui::Size<gpui::Pixels>,
    /// The Apps page's picker whose choices are open, if any.
    pub picker: Option<Picker>,
    /// The order the App picker lists its Apps in and the search that narrows them.
    pub(crate) app_list: crate::live_app_views::AppList,
    pub(crate) app_table_scroll: gpui::ScrollHandle,
    pub(crate) board: crate::live_board_table::BoardState,
    pub cpu_inspection: Option<crate::live_cpu_history::CPUInspection>,
    pub cpu_history_focus: Option<gpui::FocusHandle>,
    pub(crate) root_focus: Option<gpui::FocusHandle>,
    pub native: crate::native_workflows::NativeControls,
    pub(crate) inspection_focus: Option<gpui::FocusHandle>,
    pub(crate) list: ListState,
    pub(crate) wheel_hold: Rc<crate::live_wheel::WheelHold>,
    last_status: (String, Option<String>),
    rendered_source: Option<crate::live_source_mode::SourceMode>,
    /// The stretch of time the charts show.
    pub(crate) range: crate::time_range::Range,
    /// The selection a drag across a chart is making.
    pub(crate) drag: Option<Drag>,
    pub(crate) interval: Option<Interval>,
    /// Whether the selected second is pinned, which the end of a hover then shows again.
    pub(crate) pinning: Pinning,
    /// The second of the live Mac the page holds over the readings and the charts it showed
    /// when it was held, while it holds one. It stays private to the page, which lets go of it
    /// only through `hold_let_go`.
    hold: Option<hold::Hold>,
    /// The ranges back and forward return to.
    views: board_time::ViewHistory,
}

pub(crate) struct WindowState {
    request: Request,
    dashboard: crate::live_graphs::Dashboard,
    /// What the app keeps of where the dashboard's modules stand.
    kept: Option<serde_json::Value>,
    /// How the dashboards of the other pages were left.
    left: std::collections::BTreeMap<&'static str, crate::live_dashboards::Left>,
    views: board_time::ViewHistory,
    range: crate::time_range::Range,
    pinning: Pinning,
    hidden: Vec<String>,
    /// The second the page held, which the window opened again shows as the closed one did.
    hold: Option<hold::Hold>,
    /// What the files drew the pages with, which the window opened again draws them with
    /// before its first frame.
    files: Option<files_chart::FilesChart>,
    /// A cancelled read can still own the decoder when this window opens again.
    incident: Rc<std::cell::RefCell<files_chart::IncidentReads>>,
}

/// Whether macOS presents the window, and whether the page's tick has caught up with that, since
/// a hidden window's charts let go of what they read and read nothing nobody sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    /// Not yet shown. macOS reports a new window hidden until it puts it on the screen, so a
    /// window still hidden at its first tick is one it hides.
    Opening,
    Shown,
    /// Hidden, until the next tick ends any hover and lets go of what the charts read.
    Hiding,
    Hidden,
    /// Shown again, until the next tick.
    Showing,
}

impl Presence {
    /// Whether macOS presents the window.
    fn visible(self) -> bool {
        matches!(self, Presence::Shown | Presence::Showing)
    }

    /// The presence once macOS reports whether it presents the window.
    fn reported(self, visible: bool) -> Self {
        if visible {
            match self {
                Presence::Opening | Presence::Hiding => Presence::Shown,
                Presence::Hidden => Presence::Showing,
                Presence::Shown | Presence::Showing => self,
            }
        } else {
            match self {
                Presence::Shown => Presence::Hiding,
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
    pub(crate) compare: bool,
    pub(crate) moved: bool,
}

pub(crate) struct Interval {
    pub(crate) chart: String,
    pub(crate) from: u64,
    pub(crate) to: u64,
    resume: bool,
}

impl Interval {
    pub(crate) fn ends(&self) -> [u64; 2] {
        [self.from.min(self.to), self.from.max(self.to)]
    }
}

/// What stands around a page. A board has every page of its own in its bar, and no sidebar.
struct ShellLook {
    background: u32,
    bar: gpui::AnyElement,
    sidebar: Option<gpui::AnyElement>,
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
    /// The hovered plot measures the pointer before any plot paints.
    /// Plots sliding together share its place between samples.
    pub(crate) fraction: std::cell::Cell<Option<f32>>,
}

pub enum Row {
    /// Every module of the board, which places its own.
    Board,
    Summary,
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
    /// GPU memory and the driver's readings at the selected second.
    GpuDriverDetails(Option<Rc<Panel>>),
    OverviewRankings(Vec<usize>),
    OverviewAppHistories(Vec<usize>),
    /// The Overview's utilization panel beside the load, power and heat chart.
    OverviewAnalysis(Option<Rc<Panel>>),
    MemoryAttribution(Option<Rc<Panel>>),
    /// The Memory page's captured quantities, folded under the All memory quantities details.
    MemoryQuantities,
    AppAttribution(crate::live_app_charts::Metric, Option<Rc<Panel>>),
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
    /// The Energy page's fan speed beside the thermal pressure, then the fans' readings at the
    /// selected time.
    EnergyCooling {
        fans: Option<Rc<Panel>>,
        thermal: Option<Rc<Panel>>,
    },
    SMCTemperatureSummary,
    /// First index in a row of the hottest-first list, so only visible rows build cells.
    SMCTemperatures(usize),
    Heading(String),
    Disclosure(crate::live_sections::Section),
    Hardware,
    App(usize),
    Executable(usize),
    Inventory,
    Spacer(gpui::Pixels),
}

impl LiveDashboard {
    fn new_idle(request: Request, seconds: Option<u32>) -> Self {
        let mut dashboard = Self::new_idle_unbuilt(request, seconds);
        dashboard.board.turn_to(&dashboard.request.route);
        dashboard.rebuild();
        dashboard
    }

    /// The page of `request` before it has built anything to draw.
    fn new_idle_unbuilt(request: Request, seconds: Option<u32>) -> Self {
        Self {
            #[cfg(feature = "automation")]
            resume_metrics: crate::live_resume_metrics::ResumeMetrics::default(),
            request,
            files_chart: None,
            incident: Rc::default(),
            panels: Vec::with_capacity(8),
            presence: Presence::Shown,
            error: None,
            rows: Vec::with_capacity(4096),
            expanded: None,
            hidden: Vec::with_capacity(64),
            sections: crate::live_sections::Sections::default(),
            hardware_state: Rc::new(HardwareState::new(reduce_motion)),
            settings: crate::live_settings::Settings::default(),
            started: Instant::now(),
            seconds,
            renders: 0,
            plots: crate::live_plot::Plots::new(),
            reveal_hardware: false,
            chart_hover: None,
            chart_pointer: None,
            pointer: crate::live_hover::controller::PointerPlace::InsideWindow,
            chart_inspector: None,
            preview: None,
            hover_timings: crate::live_hover::timings::HoverTimings::new(),
            row_heights: Rc::new(std::cell::RefCell::new(std::collections::BTreeMap::new())),
            header_height: Rc::new(std::cell::Cell::new(px(0.0))),
            viewport_size: gpui::size(px(0.0), px(0.0)),
            picker: None,
            app_list: crate::live_app_views::AppList::default(),
            app_table_scroll: gpui::ScrollHandle::new(),
            board: crate::live_board_table::BoardState::default(),
            cpu_inspection: None,
            cpu_history_focus: None,
            root_focus: None,
            native: crate::native_workflows::NativeControls::default(),
            inspection_focus: None,
            list: ListState::new(0, ListAlignment::Top, px(100.0)),
            wheel_hold: Rc::default(),
            last_status: (String::new(), None),
            rendered_source: None,
            range: crate::time_range::Range::default(),
            drag: None,
            interval: None,
            pinning: Pinning::Unpinned,
            hold: None,
            views: board_time::ViewHistory::default(),
        }
    }

    pub(crate) fn window_state(&mut self) -> WindowState {
        self.files_live_again();
        self.edit_finish(Ending::Done);
        WindowState {
            request: self.request.clone(),
            // Copies, since what this page keeps is saved after it hands over its state.
            dashboard: self.board.dashboard.clone(),
            kept: self.board.kept.clone(),
            left: self.board.left.clone(),
            views: std::mem::take(&mut self.views),
            range: self.range,
            pinning: self.pinning,
            hidden: self.hidden.clone(),
            hold: self.hold.take(),
            files: self.files_window_state(),
            incident: std::mem::take(&mut self.incident),
        }
    }

    pub(crate) fn restore(state: WindowState) -> Self {
        let mut dashboard = Self::new_idle(state.request, None);
        // GPUI can report a plot under a stationary pointer as hovered on the first
        // layout. Keep the restored second until the pointer moves in the new window.
        dashboard.pointer = crate::live_hover::controller::PointerPlace::OutsideWindow;
        dashboard.board.dashboard = state.dashboard;
        dashboard.board.kept = state.kept;
        dashboard.board.left = state.left;
        dashboard.files_restore(state.files);
        dashboard.incident = state.incident;
        dashboard.range = state.range;
        dashboard.views = state.views;
        dashboard.pinning = state.pinning;
        dashboard.hidden = state.hidden;
        dashboard.hold = state.hold;

        dashboard
    }

    /// Where the readings of the page shown come from: the live Mac, or a recording the user
    /// opened.
    pub(crate) fn source(&self) -> crate::live_source_mode::SourceMode {
        self.files_source()
            .unwrap_or(crate::live_source_mode::SourceMode::Live)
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
        self.tick_presence(cx);
        if self.presence != Presence::Hidden {
            self.preview_tick(cx);
        }
        self.files_chart_tick(cx);
        self.strip_refresh(cx);
        if self.presence.visible() {
            let status = self.source_status_at(SystemTime::now());
            if self.last_status != status {
                self.last_status = status;
                cx.notify();
            }
        }
        self.tick_deadline(cx);
    }

    fn tick_deadline(&mut self, cx: &mut Context<Self>) {
        if let Some(seconds) = self.seconds {
            if self.started.elapsed() >= Duration::from_secs(u64::from(seconds)) {
                self.seconds = None;
                let files_chart = self.files_chart_report();
                let report = serde_json::json!({"mode":"live", "route":self.request.route,
                    "elapsed_seconds":self.started.elapsed().as_secs_f64(),
                    "renders":self.renders,
                    "hardware_animation":self.hardware_state.animation_statistics(),
                    "plot_renders":self.plots.renders(),"plots_held":self.plots.held(),
                    "curve_builds":self.plots.curve_builds(),
                    "hovers":self.hover_timings.report(),
                    "files_chart":files_chart});
                println!("{report}");
                cx.quit();
            }
        }
    }

    /// Ends the hover of a window macOS hides and lets go of what its charts read, or settles a
    /// window it shows again, whose charts read the files at the next frame.
    fn tick_presence(&mut self, cx: &mut Context<Self>) {
        if self.presence == Presence::Opening {
            self.presence = Presence::Hiding;
        }
        match self.presence {
            Presence::Hiding => {
                self.end_reading_preview(cx);
                // A window macOS hid from the start hides here, with no report of a hide.
                self.files_chart_hidden();
                self.presence = Presence::Hidden;
            }
            Presence::Showing => self.presence = Presence::Shown,
            Presence::Opening | Presence::Shown | Presence::Hidden => {}
        }
    }

    pub fn submit(&mut self) {
        self.native.cancel_open();
        self.leave_processes();
        self.native.alternative_page = 0;
        self.clear_readings();
        self.install_loading_panels();
        self.rebuild();
    }

    /// Gives a page with no readings to show the charts its readings will fill, empty, so each
    /// row takes its final size before the files draw it and that draw moves nothing.
    fn install_loading_panels(&mut self) {
        match crate::live_projection::empty_panels(self.charts_route()) {
            Ok(panels) => self.panels = panels,
            Err(error) => eprintln!("Empty charts of the page: {error}"),
        }
    }

    /// Whether the page settles at its next tick, which the quick poll brings within a frame
    /// rather than at the quarter-second tick: a window hidden or shown again, or a hover the
    /// files have not completed.
    pub(crate) fn awaiting_reply(&self) -> bool {
        if matches!(self.presence, Presence::Hiding | Presence::Showing) {
            return true;
        }
        if self.presence == Presence::Hidden {
            return false;
        }

        self.preview_awaiting_reply()
    }

    /// End pending timings when the whole page goes away, without rebuilding it.
    fn discard_preview(&mut self) {
        if let Some(preview) = self.preview.take() {
            self.hover_ended(&preview);
        }
        self.chart_hover = None;
    }

    fn clear_readings(&mut self) {
        self.panels.clear();
        self.expanded = None;
        self.discard_preview();
        self.chart_inspector = None;
        self.cpu_inspection = None;
    }

    /// The page whose charts this one shows. Every page of a dashboard shows those of Everything,
    /// so they share what they read.
    pub(crate) fn charts_route(&self) -> &str {
        if crate::live_dashboards::Shipped::of(&self.request.route).is_some() {
            crate::live_projection::EVERYTHING_ROUTE
        } else {
            &self.request.route
        }
    }

    pub fn navigate(&mut self, route: &str, cx: &mut Context<Self>) {
        if self.settings.open {
            self.settings.open = false;
            if self.request.route == route {
                self.native.cancel_open();
                cx.notify();
                return;
            }
        }

        self.switch_route(route);
        cx.notify();
    }

    /// Lets go of what the page holds of the recording the app leaves: the user's choices on
    /// it, a hold, and every page kept, since each names readings the opened recording lacks.
    pub(crate) fn accept_recording_reset(&mut self) {
        self.native.close_time_menu();
        self.expanded = None;
        self.request.executable = None;
        self.drag = None;
        self.app_list.shown = None;
        self.hidden.clear();
        self.discard_preview();
        self.hold_let_go();
        // The new recording's page follows its newest second, so nothing stays pinned.
        self.pinning = Pinning::Unpinned;
        self.views = board_time::ViewHistory::default();
        self.board.strip = board_strip::StripState::default();
        self.picker = None;
        self.cpu_inspection = None;
        self.native.alternative_page = 0;
    }

    pub(crate) fn switch_route(&mut self, route: &str) {
        self.interval = None;
        self.drag = None;
        self.native.close_time_menu();
        self.settings.open = false;
        if self.request.route != route {
            self.sections.reset();
        }
        self.discard_preview();
        self.chart_inspector = None;
        self.edit_finish(Ending::Done);
        self.request.route = route.into();
        self.board.turn_to(route);
        self.expanded = None;
        self.panels.clear();
        self.rows.clear();
        self.reset_section_rows();
        self.rebuild();
        self.submit();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        let second = self.pause_target();
        // Pause holds the newest second without pinning it, and the latest reading lets go of
        // a pin. It holds the second as a click does, over the charts as they were drawn.
        self.pinning = Pinning::Unpinned;
        if let Some(second) = second {
            if let Some(last) = self.live_window_last() {
                let target = crate::live_hover::Target::of_second(second);
                self.hold_target(target, last, cx);
                return;
            }
        }
        self.range_changed_by(cx, |page, cx| {
            if let crate::time_range::Range::Between { first, last } = page.range {
                page.range = crate::time_range::Range::seconds(last - first + 1);
            }
            page.request.second = second;
            page.select(cx);
        });
    }

    /// The second Pause holds: none where the page holds a second, so it follows the newest
    /// again, and otherwise the newest second the files hold.
    pub(crate) fn pause_target(&self) -> Option<u64> {
        if self.request.second.is_some() {
            return None;
        }

        self.files_newest_second()
    }

    /// Selects `second`, as the control socket's `inspect` does.
    #[cfg(any(test, feature = "automation"))]
    pub fn inspect(&mut self, second: u64, cx: &mut Context<Self>) {
        let target = crate::live_hover::Target::of_second(second);
        self.inspect_target(&target, cx);
    }

    /// Selects the reading of `target`, from the first row of each of the page's tables.
    fn inspect_target(&mut self, target: &crate::live_hover::Target, cx: &mut Context<Self>) {
        self.inspect_target_request(target);
        self.select(cx);
    }

    /// Makes `target` the request's second.
    fn inspect_target_request(&mut self, target: &crate::live_hover::Target) {
        self.native.cancel_open();
        self.request.second = Some(target.second);
    }

    /// Selects `second` and holds every page to it, so the end of a hover shows its readings
    /// again until the latest reading or the range's reset lets it go.
    pub(crate) fn pin_second(&mut self, second: u64, cx: &mut Context<Self>) {
        self.pin_target(crate::live_hover::Target::of_second(second), cx);
    }

    /// Selects the reading of `target` and holds every page to it, as `pin_second` does. On the
    /// live Mac the page holds it over the readings and the charts it shows, which keep the
    /// window they were drawn in, and asks the reader for no window around it. A saved
    /// recording's page selects it, which lays the window around it.
    pub(crate) fn pin_target(&mut self, target: crate::live_hover::Target, cx: &mut Context<Self>) {
        self.interval = None;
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

    /// Shows the request's second, or the newest where it names none, letting go of any hold.
    pub(crate) fn select(&mut self, cx: &mut Context<Self>) {
        self.hold_let_go();
        self.submit();
        cx.notify();
    }

    /// The seconds the charts show, which is the whole history unless a range narrows it.
    pub(crate) fn view_window(&self) -> Option<crate::chart_axes::TimeWindow> {
        if let Some(window) = self.pending_window().or_else(|| self.held_window()) {
            return Some(window);
        }

        let anchor = self.range_anchor()?;
        Some(self.laid_range().window(&anchor))
    }

    /// The seconds the charts keep while a second is held, none while none is.
    pub(crate) fn held_window(&self) -> Option<crate::chart_axes::TimeWindow> {
        let anchor = self.hold_anchor()?;
        Some(self.laid_range().held_window(&anchor))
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

    /// What the range is laid against: the hold's anchor second while one is held, and otherwise
    /// the files' newest second, and the last second the charts hold.
    pub(crate) fn range_anchor(&self) -> Option<crate::time_range::Anchor> {
        self.hold_anchor().or_else(|| self.files_anchor())
    }

    /// How many seconds up to the newest it holds the page's range may show: the retention period
    /// of the files it draws from, limited by the window, or the default hour.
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
        self.range_changed_by(cx, |page, cx| page.range_apply(range, cx));
    }

    /// Lays the charts out over `range`, which its caller keeps the view before it for.
    pub(crate) fn range_apply(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        self.native.cancel_open();
        self.leave_processes();
        self.views.range_picked();
        self.drag = None;
        self.interval = None;
        if let Some(hold) = &mut self.hold {
            // A range picked while a second is held is laid against that second.
            hold.anchor_second = hold.reading.target.second;
        }
        self.range_lay(range, cx);
    }

    fn range_lay(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        self.range = range;
        self.files_chart_read(cx);
        self.zoom_panels();
        self.rebuild();
        cx.notify();
    }

    /// Shows a stretch the reader selected, and holds the view at the newest second so the
    /// stretch stays where it was drawn.
    pub(crate) fn select_range(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        self.range_changed_by(cx, |page, cx| {
            page.hold_second(cx);
            if page.board_shown() {
                page.hold_range_end(range, cx);
            }
            page.range_apply(range, cx);
        });
    }

    /// Holds the last second of `range` unless the user picked a second inside it. A board's
    /// modules read the range they show, and one held outside it would leave them no reading.
    fn hold_range_end(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        let crate::time_range::Range::Between { first, last } = range else {
            return;
        };
        let picked = self.pinned_second();
        if picked.is_some_and(|second| (first..=last).contains(&second)) {
            return;
        }
        self.pinning = Pinning::Unpinned;
        match self.live_window_last() {
            Some(end) => self.hold_target(crate::live_hover::Target::of_second(last), end, cx),
            None => self.request.second = Some(last),
        }
    }

    /// Goes back to the whole history, following the newest second.
    pub(crate) fn reset_range(&mut self, cx: &mut Context<Self>) {
        self.range_changed_by(cx, |page, cx| {
            page.hold_let_go();
            page.request.second = None;
            page.pinning = Pinning::Unpinned;
            page.range_apply(crate::time_range::Range::History, cx);
        });
    }

    /// Holds the second now shown, as Pause does, so the view stops following without
    /// blanking. It holds the second as a click does, over the charts as they were drawn.
    fn hold_second(&mut self, cx: &mut Context<Self>) {
        let Some(second) = self.pause_target() else {
            return;
        };
        match self.live_window_last() {
            Some(last) => {
                self.hold_target(crate::live_hover::Target::of_second(second), last, cx);
            }
            None => self.request.second = Some(second),
        }
    }

    #[cfg(any(test, feature = "automation"))]
    pub fn status(&self) -> String {
        self.status_at(SystemTime::now())
    }

    pub(crate) fn status_at(&self, now: SystemTime) -> String {
        // Computer shows the machine facts of the latest reading, with no time selection.
        if self.request.route == "computer" {
            return "System snapshot".into();
        }

        self.files_status_at(now)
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

/// Whether `newest`, the newest second a page shows, keeps up with the clock at `now`.
fn status_at_newest(newest: u64, now: SystemTime) -> String {
    match now.duration_since(UNIX_EPOCH) {
        Ok(now) => {
            let observed = Duration::from_secs(newest);
            if observed > now + Duration::from_secs(3) {
                return "Clock changed".into();
            }
            if now > observed + Duration::from_secs(3) {
                return "Waiting".into();
            }
            "Live".into()
        }
        Err(error) => format!("Clock unavailable: {error}"),
    }
}

#[path = "live_files_chart.rs"]
mod files_chart;
pub(crate) use files_chart::Clock;
pub(crate) use files_chart::Wanted;
#[cfg(feature = "automation")]
pub(crate) use files_chart::page_app_key;

#[path = "live_board_time.rs"]
mod board_time;
pub(crate) use board_time::Move;

#[path = "live_board_edit.rs"]
mod board_edit;
pub(crate) use board_edit::{DRAWER_MARGIN, DRAWER_WIDTH, Edit, Ending};

#[path = "live_board_single.rs"]
mod board_single;

#[path = "live_board_strip.rs"]
mod board_strip;
#[cfg(feature = "automation")]
pub(crate) use board_strip::StripPull;
pub(crate) use board_strip::{HEIGHT as STRIP_HEIGHT, StripState};

#[path = "live_hold.rs"]
mod hold;

#[cfg(test)]
#[path = "live_input_tests.rs"]
pub(crate) mod input_tests;

impl LiveDashboard {
    /// Why the window cannot follow the files, above the page it left in place, else why the
    /// charts drawn from the files may not be current.
    pub(crate) fn page_error(&self, cx: &App) -> Option<String> {
        self.error.clone().or_else(|| {
            let error = self.files_chart_error()?;
            let awaited = crate::live_launch::collector_runs(cx) && self.files_awaited();
            (!awaited).then(|| error.to_string())
        })
    }

    fn error_notice(&self, cx: &App) -> Option<gpui::Div> {
        self.page_error(cx).map(|error| {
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
        self.board_measure_scroll();
        self.edit_frame(window, cx);
        let body = self.inspection_body(&inspection_focus, cx);
        let header = (!self.board_shown()).then(|| self.header(cx).into_any_element());

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .children(header)
            .child(self.native_notice(cx))
            .children(self.error_notice(cx))
            .child(body)
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.native.time_menu_open {
            self.native.close_time_menu();
            return true;
        }
        if self.chart_inspector.is_some() || self.picker == Some(Picker::App) {
            return false;
        }

        let dragging = self.drag.take().is_some() || self.strip_let_go();
        self.clear_interval(cx)
            || dragging
            || self.edit_escape(window, cx)
            || self.board_single_end(cx)
    }

    fn shell_look(&self, cx: &mut Context<Self>) -> ShellLook {
        if crate::live_dashboards::Shipped::of(&self.request.route).is_some() {
            return ShellLook {
                background: crate::live_board::ink::WINDOW,
                bar: gpui::div()
                    .flex_shrink_0()
                    .child(self.board_bar(cx))
                    .children(self.board_shown().then(|| self.board_strip(cx)))
                    .into_any_element(),
                sidebar: None,
            };
        }
        ShellLook {
            background: WINDOW,
            bar: self.brandbar().into_any_element(),
            sidebar: Some(self.navigation(cx).into_any_element()),
        }
    }

    fn render_shell(
        &self,
        root_focus: &gpui::FocusHandle,
        body: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let ShellLook {
            background,
            bar,
            sidebar,
        } = self.shell_look(cx);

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
            .bg(rgb(background))
            .text_color(rgb(TEXT))
            .font_family(".AppleSystemUIFont")
            .text_size(px(13.0))
            .line_height(gpui::relative(1.5))
            .on_key_down(crate::live_controls::keyboard_navigation)
            .capture_key_down(cx.listener(|page, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && page.close_overlay(window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|page, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && page.inspecting_processes() {
                    page.process_back(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::board_keyboard))
            .on_mouse_move(cx.listener(|this, _: &gpui::MouseMoveEvent, _, _| {
                this.pointer = crate::live_hover::controller::PointerPlace::InsideWindow;
            }))
            .on_mouse_exit(cx.listener(|this, _: &gpui::MouseExitEvent, _, cx| {
                this.pointer_left_window(cx);
            }))
            .child(bar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(sidebar)
                    .child(body)
                    .children(self.edit_drawer(cx)),
            )
            .children(self.chart_inspector_overlay(cx))
            .child(self.frame_end())
            .into_any_element()
    }

    /// Drawn last, so what it ends knows everything the frame drew.
    fn frame_end(&self) -> impl gpui::IntoElement + use<> {
        let hardware_state = Rc::clone(&self.hardware_state);
        let finish_plots = self.plots.finish_frame();
        let end = move |cx: &mut gpui::App| {
            hardware_state.finish_frame();
            finish_plots(cx);
        };

        gpui::canvas(|_, _, _| (), move |_, (), _, cx| end(cx))
            .absolute()
            .top_0()
            .left_0()
            .size(px(0.0))
    }

    /// The window's own focus, taken at the first frame so a key pressed before any control
    /// has focus still reaches the window's key handler.
    fn install_root_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::FocusHandle {
        if let Some(focus) = &self.root_focus {
            // A submitted date removes the focused field, and the end of an edit the focused
            // module. The keys must still reach the page.
            if (self.native.time_menu_open || self.board_shown()) && window.focused(cx).is_none() {
                window.focus(focus, cx);
            }
            return focus.clone();
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.root_focus = Some(focus.clone());

        focus
    }

    /// Takes the focus from the control that has it.
    pub(crate) fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = &self.root_focus {
            window.focus(focus, cx);
        }
    }

    /// Whether the window draws nothing over the charts, neither a menu nor a cursor.
    fn charts_clear(&self, cx: &gpui::App) -> bool {
        !self.settings.open
            && !self.native.time_menu_open
            && self.chart_inspector.is_none()
            && self.chart_hover.is_none()
            && self.board.edit.is_none()
            && !crate::live_plot_glide::Cover::raised(cx)
    }

    /// Whether a new second slides the charts in rather than draw them where they come to rest.
    /// Under the pointer or a menu no layer can carry a chart, and a window that drew every step
    /// of a board's fifteen would cost several times the app's limit for as long as it lies there.
    fn charts_slide(&self, clear: bool) -> bool {
        self.following_live_charts() && (clear || !self.board_shown())
    }

    pub(crate) fn following_live_charts(&self) -> bool {
        self.source() == crate::live_source_mode::SourceMode::Live && self.charts_follow_newest()
    }

    /// Whether each new second moves the charts, as one does in a recording opened while it is
    /// still written.
    pub(crate) fn charts_follow_newest(&self) -> bool {
        self.request.second.is_none()
            && !self.displayed_pause()
            && self.reading_origin() != Some(crate::live_hover::Origin::Keyboard)
            && self.drag.is_none()
            && self.chart_inspector.is_none()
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
        if !self.inspecting_processes() {
            self.files_chart_measure(window, cx);
        }
        self.incident_request(cx);
        // After the files are read, so a frame that reads them is timed as the one that draws
        // them.
        #[cfg(feature = "automation")]
        self.measure_resume_frame(window, cx);
        let clear = self.charts_clear(cx);
        let following = window.is_visible()
            && self.charts_slide(clear)
            && !cx.reduce_motion()
            && !self.hardware_state.reduce_motion();
        self.plots
            .begin_frame(following.then(|| cx.background_executor().now()), clear);
        self.renders += 1;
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
        } else if let Some(processes) = self.process_view(cx) {
            processes
        } else {
            self.resource_view(window, cx).into_any_element()
        };

        self.render_shell(&root_focus, body, cx)
    }
}
