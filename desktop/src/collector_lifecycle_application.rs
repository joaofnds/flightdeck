use std::time::Duration;

use gpui::{App, Context, Entity, Global, WeakEntity};

use super::lifecycle::CollectorSession;
use crate::live_dashboard::LiveDashboard;
use crate::live_timer::Timer;
use crate::live_wake::Wake;

#[cfg(test)]
#[path = "collector_lifecycle_application_tests.rs"]
mod tests;

/// How often the app asks the worker for its answer while one is owed, so a page opens within a
/// frame of the worker finishing its read.
pub(super) const QUICK_POLL_INTERVAL: Duration = Duration::from_millis(8);

struct Collection {
    session: Session,
    timer: Option<Timer>,
    /// Runs only while the worker owes an answer, and is suspended the rest of the time.
    quick_timer: Option<Timer>,
    /// In a test build, what ticks the recording while the agent shows no window, until the first
    /// window's timer takes over.
    #[cfg(debug_assertions)]
    recording_ticks: Option<RecordingTicks>,
    /// What wakes the page from another thread, let go of together at quit, which takes every
    /// source off the run loop, so none is left behind to tick the page:
    /// - the Store's, which marks the View the store hands the page and runs the page's tick to
    ///   take it where no reading of its second is on its way, so a View reaches the charts as
    ///   it arrives. The timer goes on ticking for the page's animation, its notices and the
    ///   collector, and takes any update or View that no wake brought;
    /// - the worker's, which runs the page's tick as the worker leaves it an update, or ends a
    ///   keyed question with no reading, so a reading the Store answered, and the View it came
    ///   with, reach the page as they land rather than at the timer's next tick;
    /// - in a test build, the files', which reads the files the page draws its charts from as
    ///   they change, so a second the recording appends reaches the charts as it lands.
    wakes: Vec<Wake>,
}

impl Global for Collection {}

/// What records for the window: the collector of the ring, or in a test build the recording
/// process on its files.
pub(super) enum Session {
    Ring(CollectorSession),
    #[cfg(debug_assertions)]
    Files(Box<super::recording_process::RecordingProcess>),
}

impl From<CollectorSession> for Session {
    fn from(session: CollectorSession) -> Self {
        Self::Ring(session)
    }
}

impl Session {
    fn tick(&mut self) {
        match self {
            Self::Ring(session) => session.tick(),
            #[cfg(debug_assertions)]
            Self::Files(session) => session.tick(),
        }
    }

    fn status(&self) -> Option<(String, bool)> {
        match self {
            Self::Ring(session) => session.status(),
            #[cfg(debug_assertions)]
            Self::Files(session) => session.status(),
        }
    }

    fn retry(&mut self) {
        match self {
            Self::Ring(session) => session.retry(),
            #[cfg(debug_assertions)]
            Self::Files(session) => session.retry(),
        }
    }

    fn quit(&mut self) -> std::io::Result<()> {
        match self {
            Self::Ring(session) => session.quit().map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!("could not ask the recording to stop: {error}"),
                )
            }),
            #[cfg(debug_assertions)]
            Self::Files(session) => session.quit(),
        }
    }

    /// Puts what the collector reported of itself in `shown` where it changed, and says whether
    /// it did. A recording process reports nothing, since its files hold what it spent.
    fn reports_update(&self, shown: &mut std::rc::Rc<crate::self_reports::SelfReports>) -> bool {
        match self {
            Self::Ring(session) => {
                let reports = session.reports();
                let changed = reports.revision != shown.revision;
                if changed {
                    *shown = std::rc::Rc::new(reports.clone());
                }
                changed
            }
            #[cfg(debug_assertions)]
            Self::Files(_) => false,
        }
    }
}

pub(super) fn install(session: impl Into<Session>, cx: &mut App) {
    cx.set_global(Collection {
        session: session.into(),
        timer: None,
        quick_timer: None,
        #[cfg(debug_assertions)]
        recording_ticks: None,
        wakes: Vec::new(),
    });
    cx.on_app_quit(|cx| {
        let collection = cx.global_mut::<Collection>();
        if let Some(timer) = collection.timer.take() {
            timer.set_running(false);
        }

        if let Some(timer) = collection.quick_timer.take() {
            timer.set_running(false);
        }
        recording_ticks_end(collection);
        // Dropping the wakes takes their sources off the run loop, so nothing they wake on ticks
        // the page once the session is detached.
        collection.wakes.clear();
        if let Err(error) = collection.session.quit() {
            eprintln!("Flightdeck's recording did not end cleanly at quit: {error}");
        }
        std::future::ready(())
    })
    .detach();
}

/// What keeps the recording's ticks coming until it is dropped, such as a `Timer`.
#[cfg(debug_assertions)]
pub(super) type RecordingTicks = Box<dyn std::any::Any>;

/// Ticks the recording at each tick `start` sends while the app shows no window, as the agent
/// does from its start at login, so collection runs whether or not the user has opened the
/// window. The first window's timer, which ticks the recording with its page, takes over from it.
#[cfg(debug_assertions)]
pub(super) fn start_recording_timer(
    cx: &mut App,
    start: impl FnOnce(Box<dyn FnMut()>) -> Result<RecordingTicks, String>,
) -> Result<(), String> {
    let application = cx.to_async();
    let ticks = start(Box::new(move || {
        application.update(|cx| cx.global_mut::<Collection>().session.tick());
    }))?;
    cx.global_mut::<Collection>().recording_ticks = Some(ticks);
    Ok(())
}

/// Ends the hidden recording's ticks, whose work a window's timer or the quit takes over.
#[cfg(debug_assertions)]
fn recording_ticks_end(collection: &mut Collection) {
    collection.recording_ticks = None;
}

/// Release builds have no agent, so their recording has no ticks of its own.
#[cfg(not(debug_assertions))]
fn recording_ticks_end(_collection: &mut Collection) {}

/// The recording's ticks from a `Timer` every `TICK_INTERVAL`, 250 ms.
#[cfg(debug_assertions)]
pub(super) fn start_recording_timer_ticks(
    tick: Box<dyn FnMut()>,
) -> Result<RecordingTicks, String> {
    Ok(Box::new(Timer::start(tick)?))
}

pub(super) fn start_timer(entity: &Entity<LiveDashboard>, cx: &mut App) -> Result<(), String> {
    let page = entity.downgrade();
    let application = cx.to_async();
    let quick_page = page.clone();
    let quick_application = application.clone();
    let wake_page = page.clone();
    let wake_application = application.clone();
    let wake = Wake::start(move || {
        wake_application.update(|cx| {
            // A page whose window let go of it has no View to take.
            if let Some(page) = wake_page.upgrade() {
                page.update(cx, LiveDashboard::wake_from_store);
            }
        });
    })?;
    let worker_page = page.clone();
    let worker_application = application.clone();
    let worker_wake = Wake::start(move || {
        worker_application.update(|cx| {
            // A page whose window let go of it has no update to take.
            if let Some(page) = worker_page.upgrade() {
                page.update(cx, LiveDashboard::wake_from_worker);
            }
        });
    })?;
    #[cfg(debug_assertions)]
    let files_wake = files_wake_start(page.clone(), application.clone())?;
    let timer = Timer::start(move || {
        application.update(|cx| tick(&page, cx));
    })?;
    let quick_timer = Timer::with_interval(QUICK_POLL_INTERVAL, move || {
        quick_application.update(|cx| quick_tick(&quick_page, cx));
    })?;
    quick_timer.set_running(false);
    // The page and the worker get their signals only once every wake and timer has started, so
    // a start that fails leaves no page watching for a wake that was dropped.
    let signal = wake.signal();
    let worker_signal = worker_wake.signal();
    entity.update(cx, |page, cx| {
        page.wake_with(Box::new(move || signal.signal()), cx);
        page.worker
            .wake_page_with(Box::new(move || worker_signal.signal()));
        #[cfg(debug_assertions)]
        {
            let files_signal = files_wake.signal();
            page.files_chart_wake_with(std::sync::Arc::new(move || files_signal.signal()));
        }
    });
    let collection = cx.global_mut::<Collection>();
    collection.timer = Some(timer);
    collection.quick_timer = Some(quick_timer);
    recording_ticks_end(collection);
    collection.wakes = vec![
        wake,
        worker_wake,
        #[cfg(debug_assertions)]
        files_wake,
    ];
    // Every change that sends the worker a request notifies the page, so watching the page here
    // takes each answer within a frame, whichever change sent its request.
    cx.observe(entity, |dashboard, cx| {
        if dashboard.read(cx).awaiting_reply() {
            poll_quickly(cx);
        }
    })
    .detach();
    Ok(())
}

/// In a test build, the wake that reads the files the page draws its charts from, which the
/// page's watch on them signals as they change.
#[cfg(debug_assertions)]
fn files_wake_start(
    page: WeakEntity<LiveDashboard>,
    application: gpui::AsyncApp,
) -> Result<Wake, String> {
    Wake::start(move || {
        application.update(|cx| {
            // A page whose window let go of it has no chart to draw.
            if let Some(page) = page.upgrade() {
                page.update(cx, LiveDashboard::files_chart_wake);
            }
        });
    })
}

/// Starts polling the worker every few milliseconds, until it has answered the last request.
fn poll_quickly(cx: &App) {
    if let Some(collection) = cx.try_global::<Collection>() {
        if let Some(timer) = &collection.quick_timer {
            timer.set_running(true);
        }
    }
}

fn quick_tick(entity: &WeakEntity<LiveDashboard>, cx: &mut App) {
    let settled = entity
        .update(cx, |dashboard, cx| {
            dashboard.tick(cx);
            !dashboard.awaiting_reply()
        })
        .unwrap_or(true);
    if settled {
        if let Some(timer) = &cx.global::<Collection>().quick_timer {
            timer.set_running(false);
        }
    }
}

fn tick(entity: &WeakEntity<LiveDashboard>, cx: &mut App) {
    if entity.update(cx, dashboard_tick).is_err() {
        cx.global_mut::<Collection>().session.tick();
    }
}

fn dashboard_tick(dashboard: &mut LiveDashboard, cx: &mut Context<LiveDashboard>) {
    dashboard.tick(cx);
    super::preferences::remember(dashboard, cx);
    // A request sent with no quick poll, such as the page's first at launch, is still taken
    // within a frame of its answer from the next tick on.
    if dashboard.awaiting_reply() {
        poll_quickly(cx);
    }
    let collection = cx.global_mut::<Collection>();
    let previous = collection.session.status();
    collection.session.tick();
    let mut changed = previous != collection.session.status();
    let reports_changed = collection
        .session
        .reports_update(&mut dashboard.self_reports);
    if reports_changed && dashboard.request.route == "self" {
        changed = true;
    }
    if changed {
        cx.notify();
    }
}

pub fn collector_status(cx: &App) -> Option<(String, bool)> {
    cx.try_global::<Collection>()
        .and_then(|collection| collection.session.status())
}

/// Stops the owned collector and reaps it, which quitting leaves to the collector itself.
#[cfg(test)]
pub(super) fn stop_and_wait(cx: &mut App) -> Result<(), String> {
    match &mut cx.global_mut::<Collection>().session {
        Session::Ring(session) => session.stop_and_wait(),
        #[cfg(debug_assertions)]
        Session::Files(session) => session.quit().map_err(|error| error.to_string()),
    }
}

pub fn retry_collector(cx: &mut App) {
    if cx.try_global::<Collection>().is_some() {
        cx.global_mut::<Collection>().session.retry();
        cx.refresh_windows();
    }
}
