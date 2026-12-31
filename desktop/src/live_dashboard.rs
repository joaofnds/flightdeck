use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::charts::facts_means::LineMeans;
use crate::data::Panel;
use crate::live_controls::{STEPPED, TYPED, context_focused, keyboard_navigates};
use crate::live_request::Request;
use gpui::{
    App, Context, Div, ListAlignment, ListState, Render, Stateful, Window, div, list, prelude::*,
    px, rgb,
};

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
    /// Shows the window as the app's own show, which Open in the menu bar makes: puts
    /// the app in the Dock, begins the show's measurement epoch, brings the window forward and
    /// makes the app active.
    pub(crate) fn window_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            self.files_chart_hidden();
        }
        self.presence = self.presence.reported(visible);

        if visible {
            cx.notify();
        }
    }
}

impl LiveDashboard {
    /// The readings of the second the page shows, as the files read them: null before they read
    /// one.
    pub(crate) fn shown_summary(&self) -> &serde_json::Value {
        self.files_summary().unwrap_or(&serde_json::Value::Null)
    }
}

/// What a reading reads on a page whose first reading the files have not given yet.
pub(crate) const LOADING: &str = "Loading";
/// The font macOS writes its own windows in.
pub(crate) const PAGE_FONT: &str = ".AppleSystemUIFont";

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
    /// The dashboards' charts, drawn from the recording's files.
    files_chart: Option<files_chart::FilesChart>,
    process_reads: Rc<RefCell<files_chart::ProcessReads>>,
    pub panels: Vec<Rc<Panel>>,
    /// The files' panels before zooming. A new read can replace them without changing the
    /// window. Keep only their identities so a range change can free the old readings at once.
    panel_sources: Vec<Weak<Panel>>,
    /// The means the page says of `panels` where it shows no one second.
    pub(crate) panel_means: RefCell<LineMeans>,
    presence: Presence,
    /// Why the window cannot follow the files, as when its timers failed to start, shown above
    /// the page.
    pub error: Option<String>,
    /// How often the page says what the Mac does now.
    pub(crate) updates: crate::live_updates::Updates,
    /// Settings overlays the dashboard without changing its route.
    pub settings: crate::live_settings::Settings,
    pub started: Instant,
    pub seconds: Option<u32>,
    pub renders: u64,
    pub(crate) plots: crate::live_plot::Plots,
    pub chart_hover: Option<Rc<ChartHover>>,
    /// Where the pointer stands over a plot, in window coordinates, which anchors the chart
    /// tooltip beside it. None while no plot is under the pointer.
    pub(crate) chart_pointer: Option<gpui::Point<gpui::Pixels>>,
    /// The name pressed last of those a card explains, none once the pointer has left it.
    pub(crate) name_pressed: Option<crate::live_purpose::view::NamePressed>,
    /// Waits for the charts to bring the next second under the pointer.
    pub(crate) hover_crossing: Option<gpui::Task<()>>,
    pub(crate) pointer: crate::live_hover::controller::PointerPlace,
    pub(crate) chart_inspector: Option<crate::live_chart_view::inspector::ChartInspector>,
    pub preview: Option<crate::live_hover::Preview>,
    pub(crate) hover_timings: crate::live_hover::timings::HoverTimings,
    pub(crate) viewport_size: gpui::Size<gpui::Pixels>,
    pub(crate) board: crate::live_board_table::BoardState,
    pub(crate) root_focus: Option<gpui::FocusHandle>,
    /// The button the user clicked last, from which Tab goes on. Held weakly, since it can go away.
    pub(crate) pressed_focus: Option<gpui::WeakFocusHandle>,
    pub native: crate::native_workflows::NativeControls,
    pub(crate) inspection_focus: Option<gpui::FocusHandle>,
    pub(crate) list: ListState,
    last_status: String,
    rendered_source: Option<crate::live_source_mode::SourceMode>,
    /// The stretch of time the charts show.
    pub(crate) range: crate::time_range::Range,
    /// The newest second as the user picked `range`, none where it came with the window.
    pub(crate) range_picked: Option<u64>,
    /// The selection a drag across a chart is making.
    pub(crate) drag: Option<Drag>,
    /// Whether the selected second is pinned, which the end of a hover then shows again.
    pub(crate) pinning: Pinning,
    /// The second of the live Mac the page holds over the readings and the charts it showed
    /// when it was held, while it holds one. It stays private to the page, which lets go of it
    /// only through `hold_let_go`.
    hold: Option<hold::Hold>,
    /// What the charts' seconds are laid against while they stand under a selection being made or
    /// a second a key stepped to, none while they do not.
    stands: Option<crate::time_range::Anchor>,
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
    /// What the points of its graphs showed.
    condense: crate::charts::condense::Condense,
    updates: crate::live_updates::Updates,
    views: board_time::ViewHistory,
    range: crate::time_range::Range,
    range_picked: Option<u64>,
    pinning: Pinning,
    /// The second the page held, which the window opened again shows as the closed one did.
    hold: Option<hold::Hold>,
    /// What the files drew the pages with, which the window opened again draws them with
    /// before its first frame.
    files: Option<files_chart::FilesChart>,
    /// A cancelled read can still own the decoder when this window opens again.
    process_reads: Rc<std::cell::RefCell<files_chart::ProcessReads>>,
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
    pub(crate) moved: bool,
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
            process_reads: Rc::default(),
            panels: Vec::with_capacity(8),
            panel_sources: Vec::new(),
            panel_means: RefCell::default(),
            presence: Presence::Shown,
            error: None,
            updates: crate::live_updates::Updates::default(),
            settings: crate::live_settings::Settings::default(),
            started: Instant::now(),
            seconds,
            renders: 0,
            plots: crate::live_plot::Plots::new(),
            chart_hover: None,
            chart_pointer: None,
            name_pressed: None,
            hover_crossing: None,
            pointer: crate::live_hover::controller::PointerPlace::InsideWindow,
            chart_inspector: None,
            preview: None,
            hover_timings: crate::live_hover::timings::HoverTimings::new(),
            viewport_size: gpui::size(px(0.0), px(0.0)),
            board: crate::live_board_table::BoardState::default(),
            root_focus: None,
            pressed_focus: None,
            native: crate::native_workflows::NativeControls::default(),
            inspection_focus: None,
            list: ListState::new(1, ListAlignment::Top, px(100.0)),
            last_status: String::new(),
            rendered_source: None,
            range: crate::time_range::Range::default(),
            range_picked: None,
            drag: None,
            pinning: Pinning::Unpinned,
            hold: None,
            stands: None,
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
            condense: self.board.condense,
            updates: self.updates,
            views: std::mem::take(&mut self.views),
            range: self.range,
            range_picked: self.range_picked,
            pinning: self.pinning,
            hold: self.hold.take(),
            files: self.files_window_state(),
            process_reads: std::mem::take(&mut self.process_reads),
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
        dashboard.board.condense = state.condense;
        dashboard.updates = state.updates;
        dashboard.files_restore(state.files);
        dashboard.process_reads = state.process_reads;
        dashboard.range = state.range;
        dashboard.range_picked = state.range_picked;
        dashboard.views = state.views;
        dashboard.pinning = state.pinning;
        dashboard.hold = state.hold;
        // The first read of a held page finds nothing new, so nothing else would draw what the
        // closed window drew.
        dashboard.rebuild();

        dashboard
    }

    /// Where the readings of the page shown come from: the live Mac, or a recording the user
    /// opened.
    pub(crate) fn source(&self) -> crate::live_source_mode::SourceMode {
        self.files_source()
            .unwrap_or(crate::live_source_mode::SourceMode::Live)
    }

    pub fn tick(&mut self, cx: &mut Context<Self>) {
        self.native_tick(cx);
        self.tick_presence(cx);
        if self.presence != Presence::Hidden {
            self.preview_tick(cx);
        }
        self.whole_fit(cx);
        self.files_chart_tick(cx);
        self.strip_refresh(cx);
        self.repeats_refresh(cx);
        if self.presence.visible() {
            let status = self.status_at(SystemTime::now());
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
                    "chart_versions":self.plots.versions(),"plots_held":self.plots.held(),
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
        self.clear_readings();
        self.rebuild();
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
        self.discard_preview();
        self.chart_inspector = None;
    }

    pub fn navigate(&mut self, route: &str, cx: &mut Context<Self>) {
        if self.settings.open {
            self.settings.open = false;
            crate::live_launch::menu_bar_pick_color_end(cx);
            if self.request.route == route {
                self.native.cancel_open();
                cx.notify();
                return;
            }
        }

        self.switch_route(route);
        self.files_chart_unlaid();
        self.files_chart_read(cx);
        cx.notify();
    }

    /// Lets go of what the page holds of the recording the app leaves: the user's choices on
    /// it, a hold, and every page kept, since each names readings the opened recording lacks.
    pub(crate) fn accept_recording_reset(&mut self) {
        self.native.close_time_menu();
        self.drag = None;
        self.discard_preview();
        self.hold_let_go();
        // The new recording's page follows its newest second, so nothing stays pinned.
        self.pinning = Pinning::Unpinned;
        self.range_picked = None;
        self.views = board_time::ViewHistory::default();
        self.board.strip = board_strip::StripState::default();
        self.board.repeats.forget();
    }

    pub(crate) fn switch_route(&mut self, route: &str) {
        self.drag = None;
        self.native.close_time_menu();
        self.settings.open = false;
        self.discard_preview();
        self.chart_inspector = None;
        self.edit_finish(Ending::Done);
        self.request.route = route.into();
        self.board.turn_to(route);
        self.panels.clear();
        self.list.reset(1);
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
            page.view_follow();
            page.request.second = second;
            page.select(cx);
        });
    }

    /// The second Pause holds: none where the page holds a second, so it follows the newest
    /// again, and otherwise the newest second the files hold. Charts that stand under a selection
    /// don't reach the seconds that came since, so there it is the last they do.
    pub(crate) fn pause_target(&self) -> Option<u64> {
        if self.request.second.is_some() {
            return None;
        }

        let newest = self.files_newest_second()?;
        let stands = self.stands.as_ref();
        Some(stands.map_or(newest, |stands| stands.context_last.min(newest)))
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
        if let Some(view) = self.view_picked_on(&target, cx) {
            self.view_visit(view, cx);
            return;
        }
        self.pinning = Pinning::Pinned;
        if let Some(last) = self.live_window_last() {
            let last = self.pin_window_last(target.second, last, cx);
            self.hold_target(target, last, cx);
            return;
        }
        self.inspect_target(&target, cx);
    }

    /// The last second of the window a pin of `second` keeps, where the window shown reaches back
    /// from `last`. Charts that follow the clock trail it, so the user can pick a second they still
    /// show just before that window, which then begins where those charts do.
    fn pin_window_last(&self, second: u64, last: u64, cx: &Context<Self>) -> u64 {
        if matches!(self.laid_range(), crate::time_range::Range::Between { .. }) {
            return last;
        }
        let now = cx.background_executor().now();
        let shown = self.plots.oldest_beside(second, now);
        match (self.view_window(), shown) {
            (Some(window), Some(shown)) if second < window.first => last - (window.first - shown),
            _ => last,
        }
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
        self.view_window_asked()
            .map(|window| self.files_window_kept(window))
    }

    fn view_window_asked(&self) -> Option<crate::chart_axes::TimeWindow> {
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
    /// last second the charts held. None while no second is held and the charts do not stand.
    fn hold_anchor(&self) -> Option<crate::time_range::Anchor> {
        let Some(hold) = self.hold.as_ref() else {
            return self.stands;
        };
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

    /// Lays the charts out over `range` as the user picked it, and its caller keeps the view before
    /// it.
    pub(crate) fn range_apply(&mut self, range: crate::time_range::Range, cx: &mut Context<Self>) {
        // One read as the pointer came to its row was picked then, so the read serves it.
        let ahead = self.files_ahead_picked(range);
        let picked = ahead.or_else(|| self.range_picked_second());
        self.range_replace(range, picked, cx);
    }

    /// The second a range picked now is picked at.
    pub(crate) fn range_picked_second(&self) -> Option<u64> {
        // Before the page read one, the newest second is the clock's.
        self.newest_second().or_else(|| self.files_live_second())
    }

    /// Lays the charts out over `range` as the window had it.
    pub(crate) fn range_restore(
        &mut self,
        range: crate::time_range::Range,
        cx: &mut Context<Self>,
    ) {
        self.range_replace(range, None, cx);
    }

    fn range_replace(
        &mut self,
        range: crate::time_range::Range,
        picked: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.range_picked = picked;
        self.native.cancel_open();
        self.leave_processes();
        self.views.range_picked();
        self.drag = None;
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
        self.files_status_at(now)
    }

    pub fn rebuild(&mut self) {
        self.hold_assert_in_step();
        self.files_chart_splice();
    }

    fn inspection_body(
        &mut self,
        focus: &gpui::FocusHandle,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let body = list(
            self.list.clone(),
            cx.processor(|this, _: usize, window, cx| this.board(window, cx)),
        )
        .flex_1()
        .min_h_0();

        div()
            .id("flightdeck-inspection")
            .role(gpui::Role::Group)
            .aria_label("Graphs over time")
            .aria_description(
                "Left and right hold the second before and after the one shown, and Escape goes \
                 back to the latest reading",
            )
            .track_focus(focus)
            .tab_stop(false)
            .on_key_down(cx.listener(Self::inspection_keyboard))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body)
    }
}

/// The status of a page whose newest second keeps up with the clock.
pub(crate) const STATUS_LIVE: &str = "Live";

/// How far behind the clock the newest second of a live page may be.
pub(crate) const LATE_SECONDS_MAX: u64 = 3;

/// Whether `newest`, the newest second a page shows, keeps up with the clock at `now`.
fn status_at_newest(newest: u64, now: SystemTime) -> String {
    match now.duration_since(UNIX_EPOCH) {
        Ok(now) => {
            let observed = Duration::from_secs(newest);
            let late = Duration::from_secs(LATE_SECONDS_MAX);
            if observed > now + late {
                return "Clock changed".into();
            }
            if now > observed + late {
                return "Waiting".into();
            }
            STATUS_LIVE.into()
        }
        Err(error) => format!("Clock unavailable: {error}"),
    }
}

#[path = "live_files_chart.rs"]
mod files_chart;
pub(crate) use files_chart::AppsUsed;
pub(crate) use files_chart::Clock;
pub(crate) use files_chart::LONG_READ;
pub(crate) use files_chart::Wanted;
pub(crate) use files_chart::read_second_or_span;

#[path = "live_charts_motion.rs"]
mod charts_motion;

#[path = "live_board_time.rs"]
mod board_time;
pub(crate) use board_time::Move;

#[path = "live_board_edit.rs"]
mod board_edit;
pub(crate) use board_edit::{DRAWER_MARGIN, DRAWER_WIDTH, Edit, Ending};

#[path = "live_board_single.rs"]
mod board_single;
pub(crate) use board_single::PRESS_OUTSET;

#[path = "live_board_strip.rs"]
mod board_strip;
#[cfg(feature = "automation")]
pub(crate) use board_strip::StripPull;
pub(crate) use board_strip::{HEIGHT as STRIP_HEIGHT, StripState};

#[path = "live_repeats_state.rs"]
mod repeats_state;
pub(crate) use repeats_state::{LaneOf, Pointed, RepeatsState, Span, Told, days_before};

#[path = "live_hold.rs"]
mod hold;
#[path = "live_started_state.rs"]
mod started_state;
pub(crate) use started_state::StartedState;

#[cfg(test)]
#[path = "live_input_tests.rs"]
pub(crate) mod input_tests;

impl LiveDashboard {
    /// Why the window cannot follow the files, over the page it left in place, else why the
    /// charts drawn from the files may not be current.
    pub(crate) fn page_error(&self, cx: &App) -> Option<String> {
        self.error.clone().or_else(|| {
            let error = self.files_chart_error()?;
            let awaited = crate::live_launch::collector_runs(cx) && self.files_awaited();
            (!awaited).then(|| error.to_string())
        })
    }
}

impl LiveDashboard {
    fn resource_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inspection_focus = self.install_inspection_focus(cx);
        self.board_measure_scroll();
        self.board_table_keep();
        self.edit_frame(window, cx);
        let body = self.inspection_body(&inspection_focus, cx);

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(body)
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.native.menu_open() {
            self.native.close_time_menu();
            return true;
        }
        if self.settings.open {
            self.leave_settings(cx);
            return true;
        }
        if self.chart_inspector.is_some() {
            return false;
        }

        let dragging = self.drag.take().is_some() || self.strip_let_go(cx);
        dragging
            || self.board_find_escape(window, cx)
            || self.edit_escape(window, cx)
            || self.board_single_end(cx)
    }

    fn render_shell(
        &self,
        root_focus: &gpui::FocusHandle,
        body: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let strip = self.board_follows_range().then(|| self.board_strip(cx));
        div()
            .id("flightdeck-live")
            .track_focus(root_focus)
            .map(|shell| crate::application_menus::window_actions(shell, cx))
            .tab_stop(false)
            .role(gpui::Role::Application)
            .accessibility_id("flightdeck.live")
            .aria_label("Flightdeck system monitor")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(crate::live_board::ink::TEXT))
            .font_family(PAGE_FONT)
            .text_size(px(13.0))
            .line_height(gpui::relative(1.5))
            .map(|shell| Self::render_shell_keys(shell, cx))
            .on_mouse_move(cx.listener(|this, _: &gpui::MouseMoveEvent, _, _| {
                this.pointer = crate::live_hover::controller::PointerPlace::InsideWindow;
                this.name_pressed_follow();
            }))
            .on_mouse_exit(cx.listener(|this, _: &gpui::MouseExitEvent, _, cx| {
                this.name_pressed = None;
                this.pointer_left_window(cx);
            }))
            .child(self.plots.ground(crate::live_board::ink::WINDOW))
            .child(
                div()
                    .flex_shrink_0()
                    .child(self.board_bar(cx))
                    .children(strip),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(self.edit_drawer(cx)),
            )
            .children(self.drag_listener(cx))
            .children(self.notices(cx))
            .children(self.chart_inspector_overlay(cx))
            .child(crate::live_plot::Plots::finish_frame(cx.weak_entity()))
            .into_any_element()
    }

    /// Has `shell`, the outermost element of the window, act on the keys.
    fn render_shell_keys(shell: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        shell
            .on_key_down(crate::live_controls::keyboard_navigation)
            .capture_any_mouse_up(cx.listener(|page, _, window, cx| {
                page.pressed_focus = page.press_ended(window, cx);
            }))
            .capture_key_down(cx.listener(|page, event: &gpui::KeyDownEvent, window, cx| {
                if keyboard_navigates(event) {
                    page.press_resumed(window, cx);
                }
                if event.keystroke.key == "escape" && page.close_overlay(window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|page, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && page.inspecting_processes() {
                    page.process_escape(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(Self::board_keyboard))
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
        // Another page, Settings, a submitted date and the end of an edit each take away what had
        // the focus. The keys must still reach the page.
        cx.on_focus_lost(window, |page, window, cx| {
            if !page.chart_inspector_focus(window, cx) {
                page.focus_root(window, cx);
            }
        })
        .detach();

        focus
    }

    /// Takes the focus from the control that has it.
    pub(crate) fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = &self.root_focus {
            window.focus(focus, cx);
        }
    }

    /// Whether the keys go to the page itself and not to a control the keyboard led to.
    pub(crate) fn page_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        let focused = window.focused(cx);
        focused.is_none() || focused == self.root_focus || context_focused(STEPPED, window)
    }

    /// Gives the page back the keys as a click ends, and returns the button it pressed. GPUI gives
    /// the keys to whatever is clicked, where a Mac leaves them. A space would then press the
    /// button again, and any key would ring it. What the user goes on in with the keys keeps them.
    fn press_ended(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::WeakFocusHandle> {
        let goes_on = self.charts_focused(window)
            || self.edit_chosen(window).is_some()
            || self.chart_inspector.is_some()
            || context_focused(TYPED, window)
            || context_focused(STEPPED, window);
        let pressed = window.focused(cx).filter(|_| !goes_on)?;
        if self.root_focus.as_ref() == Some(&pressed) {
            return None;
        }

        self.focus_root(window, cx);
        Some(pressed.downgrade())
    }

    /// Has Tab go on from the button the user clicked last, while the page has the keys.
    fn press_resumed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pressed = self.pressed_focus.take();
        let pressed = pressed.and_then(|pressed| pressed.upgrade());
        if let Some(pressed) = pressed.filter(|_| self.page_focused(window, cx)) {
            window.focus(&pressed, cx);
        }
    }

    pub(crate) fn following_live_charts(&self) -> bool {
        self.live_followed() && !self.displayed_pause()
    }

    /// Whether the user asked the charts to follow the live Mac, which they do once they are read.
    pub(crate) fn live_followed(&self) -> bool {
        self.source() == crate::live_source_mode::SourceMode::Live && self.newest_followed()
    }

    /// Whether each new second moves the charts, as one does in a recording opened while it is
    /// still written.
    pub(crate) fn charts_follow_newest(&self) -> bool {
        self.newest_followed() && !self.displayed_pause()
    }

    fn newest_followed(&self) -> bool {
        self.request.second.is_none() && self.drag.is_none()
    }
}

impl crate::live_plot::Page for LiveDashboard {
    fn plots(&self) -> &crate::live_plot::Plots {
        &self.plots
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
        self.process_entered(window, cx);
        if !self.inspecting_processes() {
            self.files_chart_measure(window, cx);
        }
        self.process_request(cx);
        // After the files are read, so a frame that reads them is timed as the one that draws
        // them.
        #[cfg(feature = "automation")]
        self.measure_resume_frame(window, cx);
        #[cfg(feature = "automation")]
        crate::live_purpose::view::frame_begins(cx);
        self.charts_begin_frame(window, cx);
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

        self.chart_inspector_stops_keep(cx);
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
