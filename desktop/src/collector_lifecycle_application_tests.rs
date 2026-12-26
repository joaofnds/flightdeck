use std::path::Path;

use gpui::{AppContext, TestAppContext};

use super::super::recording_process::STARTING;
use super::super::recording_process::tests::{collector_built, leader_of, signal};
use super::*;

/// The tick a source sends, which the test holds and sends itself.
type HeldTick = std::rc::Rc<std::cell::RefCell<Option<Box<dyn FnMut()>>>>;

#[gpui::test]
fn the_recording_ticks_with_no_window_at_each_tick_of_its_source(cx: &mut TestAppContext) {
    // Goal: an agent with no window records, since each tick of its source ticks the session.
    // Method: install a session whose collector path names nothing, start its ticks from a
    // source this test holds, send one tick, and read the status before and after.
    let session = RecordingProcess::new(super::super::recording_process::Configuration {
        binary: std::path::PathBuf::from("/nonexistent/collector"),
        recording: std::path::PathBuf::from("/nonexistent/recording"),
        played: None,
    });
    cx.update(|app| install(Box::new(session), app));
    let held: HeldTick = std::rc::Rc::default();
    let holding = std::rc::Rc::clone(&held);
    cx.update(|app| {
        start_recording_timer(app, move |tick| {
            *holding.borrow_mut() = Some(tick);
            Ok(Box::new(()))
        })
    })
    .unwrap();
    let before = cx.update(|app| collector_status(app));

    (held.borrow_mut().as_mut().unwrap())();

    let after = cx.update(|app| collector_status(app)).unwrap();
    assert_eq!(before, Some(("Starting the recording".to_owned(), false)));
    assert!(after.0.starts_with("Recording restarts in"), "{after:?}");
}

#[gpui::test]
fn the_window_says_nothing_of_a_start_until_it_goes_wrong(cx: &mut TestAppContext) {
    // Goal: a launch pushes no graph down with a notice that goes a second later, and a recording
    // that cannot start is still said to.
    // Method: install a session whose collector path names nothing, and read what the window
    // draws before its first tick, which is a start, and after it, which fails.
    let session = RecordingProcess::new(super::super::recording_process::Configuration {
        binary: std::path::PathBuf::from("/nonexistent/collector"),
        recording: std::path::PathBuf::from("/nonexistent/recording"),
        played: None,
    });
    cx.update(|app| install(Box::new(session), app));
    let starting = cx.update(|app| (collector_status(app), collector_notice(app)));

    cx.update(|app| app.global_mut::<Collection>().session.tick());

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
