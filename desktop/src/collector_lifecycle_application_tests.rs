use std::path::Path;

use gpui::{AppContext, TestAppContext};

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
fn the_same_recorder_recovers_from_silence_with_the_window_open_and_closed(
    cx: &mut TestAppContext,
) {
    // Goal: The notice follows actual progress before, during and after showing a window.
    // Method: Suspend the real recorder twice and deliver ticks on each side of a window close.
    let recording = scratch::directory().join("recording-silence");
    install_recording(cx, &recording);
    let hidden = || cx.update(|app| app.global_mut::<Collection>().session.tick());
    wait_until(cx, hidden, |app| collector_status(app).is_none());
    let pid = leader_of(&recording);
    signal(pid, libc::SIGSTOP);
    wait_until(cx, hidden, stalled);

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

#[cfg(feature = "automation")]
#[gpui::test]
fn retry_recording_restarts_a_recording_that_stopped(cx: &mut TestAppContext) {
    // Goal: the retry-recording command restarts a recording that stopped, as a press on Retry
    // recording does.
    // Method: install a session whose collector path names nothing, tick it until three
    // starts in a row have failed and the recording stops, open the window, send
    // retry-recording, and read whether the recording still offers a retry.
    let recording = scratch::directory().join("recording-retry-command");
    let session = RecordingProcess::new(super::super::recording_process::Configuration {
        binary: std::path::PathBuf::from("/nonexistent/collector"),
        recording: recording.clone(),
    });
    cx.update(|app| install(Box::new(session), app));
    let hidden = || cx.update(|app| app.global_mut::<Collection>().session.tick());
    wait_until(cx, hidden, |app| {
        matches!(collector_status(app), Some((_, true)))
    });
    let window = recording_window(cx, &recording);

    let reply = cx
        .update_window(window.into(), |_, window, app| {
            let dashboard = window.root::<LiveDashboard>().unwrap().unwrap();
            crate::control::execute(&["retry-recording"], &dashboard, window, app)
        })
        .unwrap();

    assert_eq!(reply, Ok(serde_json::Value::Null));
    assert!(matches!(cx.read(collector_status), Some((_, false))));
    cx.update(gpui::App::shutdown);
}

fn install_recording(cx: &TestAppContext, recording: &Path) {
    let session = RecordingProcess::new(super::super::recording_process::Configuration {
        binary: collector_built(),
        recording: recording.to_path_buf(),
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
        notice.starts_with("No recording progress") || notice.starts_with("Recording stalled")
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
