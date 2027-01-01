#[cfg(feature = "process-history")]
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use gpui::{AppContext, TestAppContext};

#[cfg(feature = "process-history")]
use super::super::recording_process::HistoryScope;
use super::super::recording_process::STARTING;
use super::super::recording_process::tests::{collector_built, leader_of, signal};
use super::*;

/// The tick a source sends, which the test holds and sends itself.
type HeldTick = std::rc::Rc<std::cell::RefCell<Option<Box<dyn FnMut()>>>>;

/// A source that keeps how long each tick was put off.
#[derive(Clone, Default)]
pub(in crate::live_launch) struct Paced(std::rc::Rc<std::cell::RefCell<Vec<Duration>>>);

impl Ticks for Paced {
    fn put_off(&self, wait: Duration) {
        self.0.borrow_mut().push(wait);
    }
}

/// Ticks `app` without a window, as the source this gives back does, whose tick `held` holds.
fn start_paced(app: &mut App, held: &HeldTick) -> Paced {
    let paced = Paced::default();
    let (ticks, holding) = (paced.clone(), std::rc::Rc::clone(held));
    start_recording_timer(app, move |tick| {
        *holding.borrow_mut() = Some(tick);
        Ok(Box::new(ticks))
    })
    .unwrap();
    paced
}

#[gpui::test]
fn the_recording_ticks_with_no_window_at_each_tick_of_its_source(cx: &mut TestAppContext) {
    // Goal: an agent with no window records, since each tick of its source ticks the session.
    // Method: install a session whose collector path names nothing, start its ticks from a
    // source this test holds, send one tick, and read the status before and after.
    install_missing(cx);
    let held: HeldTick = std::rc::Rc::default();
    let paced = cx.update(|app| start_paced(app, &held));
    let before = cx.update(|app| collector_status(app));

    (held.borrow_mut().as_mut().unwrap())();

    let after = cx.update(|app| collector_status(app)).unwrap();
    assert_eq!(before, Some(("Starting the recording".to_owned(), false)));
    assert!(after.0.starts_with("Recording restarts in"), "{after:?}");
    // A start that waits for its time waits for no tick besides.
    assert!(paced.0.borrow().is_empty());
}

#[gpui::test]
fn a_recorder_that_runs_ticks_a_closed_app_once_a_second(cx: &mut TestAppContext) {
    // Goal: the app hardly works while its window is closed, since it runs all day.
    // Method: tick a real recorder with no window until its first second is told, and read how
    // long the source was asked to wait.
    install_recording(cx, &scratch::directory().join("recording-paced"));
    let held: HeldTick = std::rc::Rc::default();
    let paced = cx.update(|app| start_paced(app, &held));

    let step = || (held.borrow_mut().as_mut().unwrap())();
    wait_until(cx, step, |app| collector_progress(app).is_some());

    assert_eq!(paced.0.borrow().last(), Some(&Duration::from_secs(1)));
    cx.update(gpui::App::shutdown);
}

#[gpui::test]
fn the_window_says_nothing_of_a_start_until_it_goes_wrong(cx: &mut TestAppContext) {
    // Goal: a launch pushes no graph down with a notice that goes a second later, and a recording
    // that cannot start is still said to.
    // Method: install a session whose collector path names nothing, and read what the window
    // draws before its first tick, which is a start, and after it, which fails.
    install_missing(cx);
    let starting = cx.update(|app| (collector_status(app), collector_notice(app)));

    tick_missing(cx);

    assert_eq!(starting, (Some((STARTING.to_owned(), false)), None));
    let (notice, _) = cx.update(|app| collector_notice(app)).unwrap();
    assert!(notice.starts_with("Recording restarts in"), "{notice}");
}

#[gpui::test]
fn the_same_recorder_recovers_from_silence_with_the_window_open_and_closed(
    cx: &mut TestAppContext,
) {
    // Goal: The notice, and what the menu bar marks, follow actual progress before, during and
    // after showing a window.
    // Method: Suspend the real recorder twice and deliver ticks on each side of a window close.
    let recording = scratch::directory().join("recording-silence");
    install_recording(cx, &recording);
    let hidden = || cx.update(|app| app.global_mut::<Collection>().session.tick());
    wait_until(cx, hidden, |app| collector_status(app).is_none());
    assert_eq!(cx.read(collector_failing), None);
    let pid = leader_of(&recording);
    signal(pid, libc::SIGSTOP);
    wait_until(cx, hidden, stalled);
    assert_eq!(
        cx.read(collector_failing),
        cx.read(collector_status).map(|status| status.0)
    );

    let window = recording_window(cx, &recording);
    let dashboard = window.root(cx).unwrap().downgrade();
    let mut context = gpui::VisualTestContext::from_window(window.into(), cx);
    context.run_until_parked();
    assert!(context.debug_bounds("collector-status").is_some());

    let driving = cx.clone();
    let step = || driving.update(|app| tick(&dashboard, app));
    signal(pid, libc::SIGCONT);
    wait_until(cx, step, |app| collector_status(app).is_none());
    context.run_until_parked();
    assert!(context.debug_bounds("collector-status").is_none());
    signal(pid, libc::SIGSTOP);
    wait_until(cx, step, stalled);
    context.run_until_parked();
    assert!(context.debug_bounds("collector-status").is_some());

    cx.update_window(window.into(), |_, window, _| window.remove_window())
        .unwrap();
    context.run_until_parked();
    assert!(cx.read(|app| app.windows().is_empty()));
    signal(pid, libc::SIGCONT);
    wait_until(cx, step, |app| collector_status(app).is_none());

    assert_eq!(cx.read(collector_failing), None);
    assert_eq!(leader_of(&recording), pid);
    cx.update(gpui::App::shutdown);
}

#[gpui::test]
fn three_hidden_crashes_stop_the_recorder_until_the_user_retries(cx: &mut TestAppContext) {
    // Goal: Repeated crashes with no window leave a stopped recording the user can restart.
    // Method: Kill three successive helpers, open the window, click Retry and read progress.
    let recording = scratch::directory().join("recording-crashes");
    install_recording(cx, &recording);
    let hidden = || cx.update(|app| app.global_mut::<Collection>().session.tick());
    for _run in 0..3 {
        wait_until(cx, hidden, |app| collector_status(app).is_none());
        signal(leader_of(&recording), libc::SIGKILL);
        wait_until(cx, hidden, |app| collector_status(app).is_some());
    }
    wait_until(cx, hidden, |app| {
        matches!(collector_status(app), Some((_, true)))
    });
    let window = recording_window(cx, &recording);
    let dashboard = window.root(cx).unwrap().downgrade();
    let mut context = gpui::VisualTestContext::from_window(window.into(), cx);
    context.run_until_parked();
    let retry = context.debug_bounds("Retry recording").unwrap();

    context.simulate_click(retry.center(), gpui::Modifiers::none());
    let step = || cx.update(|app| tick(&dashboard, app));
    wait_until(cx, step, |app| collector_status(app).is_none());
    context.run_until_parked();

    assert!(cx.read(|app| collector_progress(app).unwrap().appended > 0));
    assert!(context.debug_bounds("Retry recording").is_none());
    assert!(context.debug_bounds("collector-status").is_none());
    cx.update(gpui::App::shutdown);
}

#[gpui::test]
fn a_recording_about_to_begin_shows_no_error(cx: &mut TestAppContext) {
    // Goal: the first second of a new recording says that it starts, and not that its files, which
    // nothing has written yet, could not be read.
    // Method: open a page over a recording that does not exist, in an app that records nothing and
    // then in one whose recorder has not started.
    let recording = scratch::directory().join("recording-awaited");
    let window = recording_window(cx, &recording);
    let page = window.root(cx).unwrap();
    page.update(cx, LiveDashboard::tick);
    cx.run_until_parked();
    let error = |cx: &TestAppContext| page.read_with(cx, LiveDashboard::page_error);
    assert_eq!(
        error(cx).as_deref(),
        Some("The recording's files could not be read: entity not found")
    );

    install_recording(cx, &recording);

    assert_eq!(error(cx), None);
    assert!(cx.read(collector_status).is_some());
    cx.update(gpui::App::shutdown);
}

#[cfg(feature = "process-history")]
#[gpui::test]
fn clicking_on_turns_on_the_history_of_files(cx: &mut TestAppContext) {
    // Goal: a user turns the history on with the pointer, where the commands of a driven app go
    // past the click.
    // Method: click On and then Off, which asks before it deletes only where the history is on.
    let mut settings = history_settings(cx, "history-files-clicked");

    click(&mut settings, "history-files-on");

    click(&mut settings, "history-files-off");
    assert!(settings.debug_bounds("history-files-delete").is_some());
    assert!(settings.debug_bounds("history-network-delete").is_none());
}

#[cfg(feature = "process-history")]
#[gpui::test]
fn clicking_on_turns_on_the_history_of_internet_sockets(cx: &mut TestAppContext) {
    // Goal and method as above, for the other history.
    let mut settings = history_settings(cx, "history-network-clicked");

    click(&mut settings, "history-network-on");

    click(&mut settings, "history-network-off");
    assert!(settings.debug_bounds("history-network-delete").is_some());
    assert!(settings.debug_bounds("history-files-delete").is_none());
}

/// Settings of a window over a new recording with both histories off. Its recorder never starts, so
/// nothing of this Mac is read.
#[cfg(feature = "process-history")]
fn history_settings(cx: &TestAppContext, folder: &str) -> gpui::VisualTestContext {
    let recording = scratch::directory().join(folder).join("recording");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&recording)
        .unwrap();
    install_missing(cx);
    cx.update(|app| {
        app.global_mut::<Collection>().session.history = Some(HistoryScope::All);
    });
    let window = recording_window(cx, &recording);
    let mut settings = gpui::VisualTestContext::from_window(window.into(), cx);
    settings.run_until_parked();

    click(&mut settings, "board-settings");
    settings
}

#[cfg(feature = "process-history")]
fn click(window: &mut gpui::VisualTestContext, control: &'static str) {
    let bounds = window.debug_bounds(control).unwrap();
    window.simulate_click(bounds.center(), gpui::Modifiers::none());
    window.run_until_parked();
}

/// Has the app record with a collector that does not exist, which is starting until the first tick
/// finds that out.
pub(crate) fn install_missing(cx: &TestAppContext) {
    let session = RecordingProcess::new(super::super::recording_process::Configuration {
        binary: std::path::PathBuf::from("/nonexistent/collector"),
        recording: std::path::PathBuf::from("/nonexistent/recording"),
        played: None,
    });
    cx.update(|app| install(Box::new(session), app));
}

/// Ticks what `install_missing` installed, which says from then on that it cannot record.
pub(crate) fn tick_missing(cx: &TestAppContext) {
    cx.update(|app| app.global_mut::<Collection>().session.tick());
}

fn install_recording(cx: &TestAppContext, recording: &Path) {
    let session = RecordingProcess::new(super::super::recording_process::Configuration {
        binary: collector_built(),
        recording: recording.to_path_buf(),
        played: None,
    });
    cx.update(|app| install(Box::new(session), app));
}

fn recording_window(cx: &TestAppContext, recording: &Path) -> gpui::WindowHandle<LiveDashboard> {
    cx.update(|app| {
        app.open_window(gpui::WindowOptions::default(), |_, app| {
            crate::native_workflows::create_dashboard_from_files(
                "memory".into(),
                None,
                recording.to_path_buf(),
                Box::new(std::time::SystemTime::now),
                app,
            )
        })
        .unwrap()
    })
}

fn stalled(app: &App) -> bool {
    collector_status(app).is_some_and(|(notice, _)| {
        notice.starts_with("No new readings") || notice.starts_with("The disk has kept")
    })
}

fn wait_until(cx: &TestAppContext, step: impl Fn(), done: impl Fn(&App) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        step();
        if cx.read(&done) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!(
        "Unexpected recording status: {:?}",
        cx.read(collector_status)
    );
}
