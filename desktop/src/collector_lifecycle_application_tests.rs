use gpui::TestAppContext;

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
