//! Goal: the popover opens whole under the item, keeps up with the recording, closes as macOS's own
//! do, and leads to the second the user presses.
//! Method: each test opens it over a recording it wrote, with a clock of its own, acts on it as a
//! user does and reads what it says or which window the app shows then.
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
use recording_files::lifecycle::Recording;

use super::*;
use crate::live_dashboard::LiveDashboard;
use crate::live_launch::background::{Reopening, install, live_window};
use crate::live_launch::recording_process::{Configuration, RecordingProcess};
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, recording_path,
};
use crate::menu_bar_popover::Said;
use crate::time_range::Range;

const FIRST: u64 = 1_796_119_200;

struct Harness {
    cx: TestAppContext,
    recording: PathBuf,
    /// Seconds after `FIRST`.
    now: Rc<Cell<f64>>,
}

impl Harness {
    /// The app over a recording whose three seconds from `FIRST` read two Apps, with no window.
    fn setup(cx: &TestAppContext, label: &str) -> Self {
        let recording = recording_path(label);
        append(&recording, 1, 0);
        Self::setup_over(cx, recording)
    }

    fn setup_over(cx: &TestAppContext, recording: PathBuf) -> Self {
        let session = RecordingProcess::new(Configuration {
            binary: PathBuf::from("/nonexistent/collector"),
            recording: recording.clone(),
            played: None,
        });
        Self::setup_recorded_by(cx, recording, session)
    }

    fn setup_recorded_by(
        cx: &TestAppContext,
        recording: PathBuf,
        session: RecordingProcess,
    ) -> Self {
        let cx = cx.clone();
        let reopening = Reopening {
            files: recording.clone(),
            controlled: false,
        };
        cx.update(|cx| {
            crate::live_launch::collection::install(Box::new(session), cx);
            install(reopening, cx);
        });
        Self {
            cx,
            recording,
            now: Rc::new(Cell::new(3.5)),
        }
    }

    /// Opens the popover, and gives what stands for its window.
    fn open(&self) -> VisualTestContext {
        let now = Rc::clone(&self.now);
        let clock = move || UNIX_EPOCH + Duration::from_secs_f64(now.get()) + FIRST_AFTER_EPOCH;
        self.cx
            .update(|cx| open(None, Box::new(clock), cx))
            .unwrap();
        self.cx.run_until_parked();
        let window = self.window().unwrap();
        VisualTestContext::from_window(window.into(), &self.cx)
    }

    fn window(&self) -> Option<WindowHandle<Popover>> {
        self.cx.read(|cx| cx.global::<Opened>().window)
    }

    fn click_the_item(&self) {
        self.cx.update(toggle);
        self.cx.run_until_parked();
    }

    fn said(&self) -> Said {
        let window = self.window().unwrap();
        self.cx.read(|cx| {
            let now = cx.background_executor().now();
            window.read(cx).unwrap().said(now)
        })
    }

    /// Passes a tick of the app's timer `seconds` after `FIRST`, by which the recorder has written
    /// `appended` ticks.
    fn follow(&self, seconds: f64, appended: u64) {
        self.now.set(seconds);
        self.cx.update(|cx| follow(Some(appended), cx));
        self.cx.run_until_parked();
    }

    /// The second the live window holds, and whether the user picked it.
    fn held(&self) -> Option<u64> {
        self.cx.read(|cx| {
            let window = live_window(cx).expect("the app shows no window");
            window.read(cx).unwrap().pinned_second()
        })
    }

    fn show_the_window_over(&self, range: Range) {
        self.cx.update(background::show);
        self.cx.run_until_parked();
        self.cx.update(|cx| {
            let window = live_window(cx).unwrap();
            let ranged = |page: &mut LiveDashboard, _: &mut Window, cx: &mut Context<_>| {
                page.set_range(range, cx);
            };
            window.update(cx, ranged).unwrap();
        });
        self.cx.run_until_parked();
    }
}

const FIRST_AFTER_EPOCH: Duration = Duration::from_secs(FIRST);

/// Has `run` read two Apps in three seconds from `seconds` after `FIRST`.
fn append(recording: &Path, run: u8, seconds: u64) {
    let recording = Recording::open(recording).unwrap();
    append_every_reading_of_apps(&recording, [run; 16], FIRST + seconds, 2);
}

/// Points at the middle of the processor's plot.
fn point_at_the_graph(popover: &mut VisualTestContext) -> Point<Pixels> {
    let graph = popover.debug_bounds("popover-graph").unwrap();
    // The three seconds read stand at its right end.
    let place = point(graph.right() - px(5.0), graph.center().y);
    popover.simulate_mouse_move(place, None, Modifiers::none());
    popover.run_until_parked();
    place
}

#[gpui::test]
fn it_opens_with_its_readings(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-opens");

    harness.open();

    let said = harness.said();
    assert!(said.processor.starts_with("Now, "), "{}", said.processor);
    let names: Vec<_> = said.apps.iter().map(|app| &*app.name).collect();
    assert_eq!(names, ["Alpha", "Every"]);
}

#[gpui::test]
fn it_is_as_tall_as_all_it_holds(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-tall");

    let mut popover = harness.open();

    let button = popover.debug_bounds("Open Flightdeck").unwrap();
    let sides = harness.cx.update(|cx| view::sides(None, cx));
    assert_eq!(button.bottom(), sides.height - px(14.0));
    assert_eq!(button.right(), sides.width - px(14.0));
}

#[gpui::test]
fn it_reads_each_second_the_recorder_writes(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-follows");
    harness.open();
    let window = harness.window().unwrap();
    let newest = |harness: &Harness| {
        harness.cx.read(|cx| {
            let read = window.read(cx).unwrap().read.as_ref();
            read.unwrap().minutes.newest.wall_second
        })
    };
    assert_eq!(newest(&harness), FIRST + 2);

    append(&harness.recording, 2, 3);
    harness.follow(6.5, 3);

    assert_eq!(newest(&harness), FIRST + 5);
}

#[gpui::test]
fn it_says_that_a_recording_has_no_reading(cx: &mut TestAppContext) {
    let recording = recording_path("popover-empty");
    Recording::open(&recording).unwrap();
    let harness = Harness::setup_over(cx, recording);

    harness.open();

    let said = harness.said();
    assert_eq!(said.processor, "No reading");
    assert!(said.rows.iter().all(|row| row.reading == "No reading"));
}

#[gpui::test]
fn a_second_click_on_the_item_closes_it(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-toggles");
    harness.click_the_item();
    assert!(harness.window().is_some());

    harness.click_the_item();

    assert!(harness.cx.read(|cx| cx.windows().is_empty()));
}

#[gpui::test]
fn escape_closes_it(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-escape");
    let mut popover = harness.open();

    popover.simulate_keystrokes("escape");

    assert!(harness.cx.read(|cx| cx.windows().is_empty()));
}

#[gpui::test]
fn the_press_on_the_item_that_closed_it_does_not_open_it_again(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-pressed");
    let mut popover = harness.open();
    popover.update(|window, _| window.activate_window());
    popover.run_until_parked();

    popover.deactivate_window();
    assert!(harness.cx.read(|cx| cx.windows().is_empty()));
    harness.click_the_item();
    assert!(harness.cx.read(|cx| cx.windows().is_empty()));

    // The next press is a press of its own.
    harness.click_the_item();
    assert!(harness.window().is_some());
}

#[gpui::test]
fn it_says_the_second_under_the_pointer_until_the_pointer_leaves(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-pointed");
    let mut popover = harness.open();

    point_at_the_graph(&mut popover);
    let pointed = harness.said();
    popover.simulate_mouse_move(point(px(20.0), px(5.0)), None, Modifiers::none());
    popover.run_until_parked();

    assert!(!pointed.processor.starts_with("Now, "));
    assert_ne!(pointed.over, "Average of 5 minutes");
    assert!(harness.said().processor.starts_with("Now, "));
}

#[gpui::test]
fn a_press_on_the_graph_opens_the_closed_window_at_that_second(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-press");
    let mut popover = harness.open();
    let place = point_at_the_graph(&mut popover);
    let window = harness.window().unwrap();
    let pointed = harness.cx.read(|cx| {
        let now = cx.background_executor().now();
        window.read(cx).unwrap().pointed_second(now)
    });

    popover.simulate_click(place, Modifiers::none());

    assert!(pointed.is_some());
    assert_eq!(harness.held(), pointed);
    assert!(harness.window().is_none());
}

#[gpui::test]
fn a_press_on_the_graph_leaves_a_range_that_lacks_the_second(cx: &mut TestAppContext) {
    // The window shows an hour of yesterday.
    let harness = Harness::setup(cx, "popover-press-between");
    let yesterday = FIRST - 86_400;
    harness.show_the_window_over(Range::Between {
        first: yesterday,
        last: yesterday + 3_599,
    });

    harness.cx.update(|cx| background::show_second(FIRST, cx));
    harness.cx.run_until_parked();

    assert_eq!(harness.held(), Some(FIRST));
    let shown = harness.cx.read(|cx| {
        let window = live_window(cx).unwrap();
        window.read(cx).unwrap().view_window().unwrap().seconds()
    });
    assert!(shown.contains(&FIRST), "{shown:?}");
}

#[gpui::test]
fn its_button_opens_the_window_and_picks_no_second(cx: &mut TestAppContext) {
    let harness = Harness::setup(cx, "popover-button");
    let mut popover = harness.open();
    let button = popover.debug_bounds("Open Flightdeck").unwrap();

    popover.simulate_click(button.center(), Modifiers::none());

    assert_eq!(harness.held(), None);
    assert!(harness.window().is_none());
}

#[gpui::test]
fn the_window_opens_while_the_popover_stands(cx: &mut TestAppContext) {
    // The popover is a window too, and is none that the app can bring forward in its place.
    let harness = Harness::setup(cx, "popover-beside");
    harness.open();

    let shown = harness.cx.update(background::shown);

    assert_eq!(shown, Ok(()));
    assert!(harness.cx.read(|cx| live_window(cx).is_some()));
}

mod with_a_recording_in_trouble {
    use super::*;
    use crate::live_launch::collection::start_recording_timer;
    use crate::live_launch::collection::tests::Paced;
    use crate::live_launch::recording_process::tests::session_stopped;

    /// A tick of the app's timer, which the test sends.
    type Tick = Rc<std::cell::RefCell<Option<Box<dyn FnMut()>>>>;

    impl Harness {
        /// The app over three seconds of a recording that stopped since `reason`.
        fn setup_stopped(cx: &TestAppContext, label: &str, reason: &str) -> Self {
            let recording = recording_path(label);
            append(&recording, 1, 0);
            Self::setup_recorded_by(cx, recording, session_stopped(reason))
        }

        /// How tall the popover is and how tall it is without a notice.
        fn heights(&self) -> (Pixels, Pixels) {
            let window = self.window().unwrap();
            self.cx.update(|cx| {
                let shown = window.update(cx, |_, window, _| window.bounds().size.height);
                (shown.unwrap(), view::sides(None, cx).height)
            })
        }

        /// What it says is wrong, as the control socket gives it.
        fn notice(&self) -> Option<Notice> {
            let window = self.window().unwrap();
            self.cx.read(|cx| window.read(cx).unwrap().notice.clone())
        }
    }

    #[gpui::test]
    fn it_opens_tall_enough_to_say_what_is_wrong(cx: &mut TestAppContext) {
        let harness = Harness::setup_stopped(cx, "popover-in-trouble", "the disk is full");

        let mut popover = harness.open();

        let status = ("Recording stopped: the disk is full".to_owned(), true);
        assert_eq!(harness.notice(), Some(Notice::new(status, None, FIRST)));
        let (shown, without) = harness.heights();
        let notice = popover.debug_bounds("popover-notice").unwrap();
        assert_eq!(shown, without + notice.size.height + px(12.0));
        let button = popover.debug_bounds("Open Flightdeck").unwrap();
        assert_eq!(button.bottom(), shown - px(14.0));
    }

    #[gpui::test]
    fn a_press_on_try_again_starts_the_recording_and_takes_the_notice_away(
        cx: &mut TestAppContext,
    ) {
        let harness = Harness::setup_stopped(cx, "popover-retry", "the disk is full");
        let mut popover = harness.open();
        let retry = popover.debug_bounds("Try again").unwrap();

        popover.simulate_click(retry.center(), Modifiers::none());

        assert_eq!(harness.notice(), None);
        assert!(popover.debug_bounds("popover-notice").is_none());
        let (shown, without) = harness.heights();
        assert_eq!(shown, without);
    }

    #[gpui::test]
    fn escape_still_closes_it_after_a_press_on_try_again(cx: &mut TestAppContext) {
        let harness = Harness::setup_stopped(cx, "popover-retry-escape", "the disk is full");
        let mut popover = harness.open();
        let retry = popover.debug_bounds("Try again").unwrap();
        popover.simulate_click(retry.center(), Modifiers::none());

        popover.simulate_keystrokes("escape");

        assert!(harness.window().is_none());
    }

    #[gpui::test]
    fn an_open_one_says_so_as_the_recording_fails(cx: &mut TestAppContext) {
        let harness = Harness::setup(cx, "popover-fails");
        harness.open();
        assert_eq!(harness.notice(), None);
        let held: Tick = Rc::default();
        let holding = Rc::clone(&held);
        let started = harness.cx.update(|cx| {
            start_recording_timer(cx, move |tick| {
                *holding.borrow_mut() = Some(tick);
                Ok(Box::new(Paced::default()))
            })
        });
        started.unwrap();

        // The recorder it starts is missing.
        (held.borrow_mut().as_mut().unwrap())();
        harness.cx.run_until_parked();

        assert!(harness.notice().is_some());
        let (shown, without) = harness.heights();
        assert!(shown > without);
    }
}

mod the_corner {
    use super::*;

    /// The upper left corner under an item that begins at `left` on a screen 1512 points wide.
    fn corner_under(left: f32) -> Point<Pixels> {
        corner(&Place {
            display: 1,
            screen: size(px(1512.0), px(982.0)),
            item: Bounds::new(point(px(left), px(0.0)), size(px(72.0), px(33.0))),
        })
    }

    #[test]
    fn stands_under_the_left_edge_of_the_item() {
        assert_eq!(corner_under(900.0), point(px(900.0), px(35.0)));
    }

    #[test]
    fn leaves_the_popover_whole_at_the_right_end_of_the_bar() {
        assert_eq!(corner_under(1_400.0).x, px(1512.0 - 328.0 - 8.0));
    }

    #[test]
    fn leaves_the_popover_whole_at_the_left_end_of_the_bar() {
        assert_eq!(corner_under(-30.0).x, px(8.0));
    }
}
