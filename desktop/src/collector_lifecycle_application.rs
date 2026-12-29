use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Context, Entity, Global, WeakEntity};

use super::recording_process::RecordingProcess;
use crate::live_dashboard::LiveDashboard;
use crate::live_timer::Timer;
use crate::live_wake::Wake;

#[cfg(test)]
#[path = "collector_lifecycle_application_tests.rs"]
pub(super) mod tests;

/// How often the app ticks the page while it settles, so a window hidden or shown again, or a
/// hover, settles within a frame.
pub(super) const QUICK_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// How often the recording ticks while no window of the app is open. The recorder tells the menu
/// bar of a second once a second, and each tick costs the closed app as much whatever it finds.
const UNSEEN_TICK_INTERVAL: Duration = Duration::from_secs(1);

struct Collection {
    session: Box<RecordingProcess>,
    /// What ticks the recording, that of the agent until its first window brings its own.
    ticks: Option<RecordingTicks>,
    /// Runs only while the page settles, and is suspended the rest of the time.
    quick_timer: Option<Timer>,
    /// What wakes the page from another thread, let go of at quit, which takes every source off
    /// the run loop, so none is left behind to tick the page: the files', which reads the files
    /// the page draws its charts from as they change, so a second the recording appends reaches
    /// the charts as it lands.
    wakes: Vec<Wake>,
}

impl Global for Collection {}

pub(super) fn install(session: Box<RecordingProcess>, cx: &mut App) {
    cx.set_global(Collection {
        session,
        ticks: None,
        quick_timer: None,
        wakes: Vec::new(),
    });
    cx.on_app_quit(|cx| {
        let collection = cx.global_mut::<Collection>();
        // Dropping the timers and the wakes takes them off the run loop, so nothing ticks the page
        // once the session is detached.
        collection.ticks = None;
        collection.quick_timer = None;
        collection.wakes.clear();
        if let Err(error) = collection.session.quit() {
            eprintln!("Flightdeck's recording did not end cleanly at quit: {error}");
        }
        std::future::ready(())
    })
    .detach();
}

/// What keeps the recording's ticks coming until it is dropped, such as a `Timer`.
pub(super) trait Ticks {
    /// Has the next tick come `wait` from now, and those after it as before.
    fn put_off(&self, wait: Duration);
}

pub(super) type RecordingTicks = Box<dyn Ticks>;

impl Ticks for Timer {
    fn put_off(&self, wait: Duration) {
        Self::put_off(self, wait);
    }
}

/// Ticks the recording while the agent runs without a window, including after a crash restart.
/// The first window's timer takes over when it starts ticking the recording with its page.
pub(super) fn start_recording_timer(
    cx: &mut App,
    start: impl FnOnce(Box<dyn FnMut()>) -> Result<RecordingTicks, String>,
) -> Result<(), String> {
    let application = cx.to_async();
    let ticks = start(Box::new(move || {
        application.update(|cx| {
            tick_unseen(cx);
        });
    }))?;
    cx.global_mut::<Collection>().ticks = Some(ticks);
    Ok(())
}

/// The recording's ticks from a `Timer` every `TICK_INTERVAL`, 250 ms.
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
    let files_wake = files_wake_start(page.clone(), application.clone())?;
    let timer = Timer::start(move || {
        application.update(|cx| tick(&page, cx));
    })?;
    let quick_timer = Timer::with_interval(QUICK_POLL_INTERVAL, move || {
        quick_application.update(|cx| quick_tick(&quick_page, cx));
    })?;
    quick_timer.set_running(false);
    // The page gets its signal only once the wake and every timer has started, so a start that
    // fails leaves no page watching for a wake that was dropped.
    let files_signal = files_wake.signal();
    entity.update(cx, |page, _| {
        page.files_chart_wake_with(std::sync::Arc::new(move || files_signal.signal()));
    });
    let collection = cx.global_mut::<Collection>();
    collection.ticks = Some(Box::new(timer));
    collection.quick_timer = Some(quick_timer);
    collection.wakes = vec![files_wake];
    // Every change that leaves the page to settle notifies it, so watching the page here settles
    // it within a frame, whichever change it was.
    cx.observe(entity, |dashboard, cx| {
        if dashboard.read(cx).awaiting_reply() {
            poll_quickly(cx);
        }
    })
    .detach();
    Ok(())
}

/// The wake that reads the files the page draws its charts from, which the
/// page's watch on them signals as they change.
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

/// Starts ticking the page every few milliseconds, until it settles.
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
        tick_unseen(cx);
    } else {
        menu_bar_follow(cx);
    }
}

/// Ticks the recording and the menu bar while the app has no window, and puts the next tick off
/// where nothing waits on it.
fn tick_unseen(cx: &mut App) {
    cx.global_mut::<Collection>().session.tick();
    menu_bar_follow(cx);
    let collection = cx.global::<Collection>();
    if super::popover::is_open(cx) || !collection.session.follows() {
        return;
    }

    if let Some(ticks) = &collection.ticks {
        ticks.put_off(UNSEEN_TICK_INTERVAL);
    }
}

/// Has the menu bar, and what a click there opened, show what the recorder has written since the
/// last tick.
fn menu_bar_follow(cx: &mut App) {
    let appended = collector_progress(cx).map(|progress| progress.appended);
    let recent = collector_recent(cx).cloned();
    super::menu_bar::follow(
        std::time::SystemTime::now(),
        appended,
        recent.as_deref(),
        cx,
    );
    let item = cx.try_global::<crate::menu_bar::MenuBarItem>();
    let studios = item.and_then(|item| item.warn(collector_failing(cx).as_deref()));
    if let Some(studios) = studios {
        super::menu_bar::arranged(studios, cx);
    }
    super::popover::follow(appended, cx);
}

fn dashboard_tick(dashboard: &mut LiveDashboard, cx: &mut Context<LiveDashboard>) {
    dashboard.tick(cx);
    super::preferences::remember(dashboard, cx);
    // A page left to settle with no quick poll, such as a window macOS hides at launch, still
    // settles within a frame from the next tick on.
    if dashboard.awaiting_reply() {
        poll_quickly(cx);
    }
    let collection = cx.global_mut::<Collection>();
    let previous = collection.session.status();
    let reports = dashboard.settings.open.then(|| {
        (
            collection.session.progress().copied(),
            collection.session.cleanup().copied(),
        )
    });
    collection.session.tick();
    if previous != collection.session.status()
        || reports.is_some_and(|(progress, cleanup)| {
            progress.as_ref() != collection.session.progress()
                || cleanup.as_ref() != collection.session.cleanup()
        })
    {
        cx.notify();
    }
}

pub fn collector_progress(cx: &App) -> Option<&collector::files::told::Progress> {
    cx.try_global::<Collection>()
        .and_then(|collection| collection.session.progress())
}

/// What the last seconds read, none where the recorder told of none for long.
pub(super) fn collector_recent(cx: &App) -> Option<&Rc<crate::menu_bar_recent::Recent>> {
    cx.try_global::<Collection>()
        .and_then(|collection| collection.session.recent())
}

pub fn collector_cleanup(cx: &App) -> Option<&recording_files::lifecycle::Cleanup> {
    cx.try_global::<Collection>()
        .and_then(|collection| collection.session.cleanup())
}

/// Whether the app records, so that a recording with no files yet is about to get them.
pub fn collector_runs(cx: &App) -> bool {
    cx.has_global::<Collection>()
}

/// The process that records, where one runs.
#[cfg(feature = "automation")]
pub fn collector_pid(cx: &App) -> Option<u32> {
    let collection = cx.try_global::<Collection>()?;
    collection.session.pid()
}

pub fn collector_status(cx: &App) -> Option<(String, bool)> {
    cx.try_global::<Collection>()
        .and_then(|collection| collection.session.status())
}

/// Whether the recorder has yet to append its first second, and nothing says that it cannot.
pub fn collector_starts(cx: &App) -> bool {
    collector_status(cx).is_some_and(|(status, _)| status == super::recording_process::STARTING)
}

/// What the window draws of the recording's status. A start takes about a second, and a row that
/// came and went with it would push every graph down and up again at each launch, so the window
/// says nothing of a start until it takes long.
pub fn collector_notice(cx: &App) -> Option<(String, bool)> {
    collector_status(cx).filter(|(status, _)| status != super::recording_process::STARTING)
}

/// What is wrong with the recording, none where nothing is or where it still keeps every second.
pub(super) fn collector_failing(cx: &App) -> Option<String> {
    let session = &cx.try_global::<Collection>()?.session;
    if !session.failing() {
        return None;
    }
    let Some((status, _)) = session.status() else {
        unreachable!("a recording that fails says why");
    };
    Some(status)
}

pub fn retry_collector(cx: &mut App) {
    if cx.try_global::<Collection>().is_some() {
        cx.global_mut::<Collection>().session.retry();
        cx.refresh_windows();
    }
}

#[cfg(feature = "process-history")]
pub(crate) fn process_history_enabled(cx: &App) -> bool {
    cx.try_global::<Collection>()
        .is_some_and(|app| app.session.history.is_some())
}

#[cfg(feature = "automation")]
pub(crate) fn replay_history_burst(cx: &mut App) -> Result<(), String> {
    cx.global_mut::<Collection>().session.replay_history_burst()
}

#[cfg(feature = "automation")]
pub(crate) fn history_quit(cx: &mut App) -> Result<(), String> {
    cx.global_mut::<Collection>()
        .session
        .quit()
        .map_err(|error| error.to_string())
}

/// The headless platform has no native timer to poll the recording process.
#[cfg(feature = "automation")]
pub(crate) fn history_tick(cx: &mut App) -> u64 {
    cx.global_mut::<Collection>().session.tick();
    collector_progress(cx).map_or(0, |progress| progress.appended)
}
