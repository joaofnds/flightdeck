use std::path::PathBuf;

use gpui::{App, AppContext, Pixels, Size, TestAppContext, px, size};

use super::*;
use crate::live_dashboard::LiveDashboard;
use crate::live_source_mode::SourceMode;
use crate::time_range::Range;

#[gpui::test]
fn restoring_the_fan_default_survives_reopening_and_preserves_other_preferences(
    cx: &mut TestAppContext,
) {
    // Save a changed resource view, enable animation, then reset only animation through Settings.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.adjust_window();
    harness.close_windows();
    harness.show();
    let saved = harness.saved_preferences();
    harness.toggle_animation_setting();
    assert_eq!(true, harness.saved_preferences()["animate_fans"]);

    harness.restore_animation_setting();
    assert_eq!(saved, harness.saved_preferences());
    harness.close_windows();
    harness.keep_preferences();
    harness.show();

    assert!(!harness.animation_setting());
    assert_eq!(
        "memory",
        harness.dashboard(|dashboard| dashboard.request.route.clone())
    );
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
    );
    assert_eq!(
        vec!["cpu\tSafari".to_owned()],
        harness.dashboard(|dashboard| dashboard.hidden.clone())
    );
    harness.teardown();
}

#[gpui::test]
fn reopening_restores_the_animation_choice_made_in_settings(cx: &mut TestAppContext) {
    // Toggle through the page, close it, reload preferences, and read a new window's page.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    assert!(!harness.animation_setting());

    harness.toggle_animation_setting();
    harness.close_windows();
    harness.keep_preferences();
    harness.show();

    assert!(harness.animation_setting());
    harness.teardown();
}

#[gpui::test]
fn command_w_closes_the_window_from_its_own_key_dispatch(cx: &mut TestAppContext) {
    // Dispatch the real shortcut inside a window update, then inspect the window registry.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();

    harness.close_with_shortcut();

    assert_eq!(0, harness.window_count());
    harness.teardown();
}

#[gpui::test]
fn closing_the_last_window_keeps_the_owned_collector_running(cx: &mut TestAppContext) {
    // Goal: a closed window leaves the recording going, so no reading is missed meanwhile.
    // Method: own a real collector child, open the live window, close it, and compare the
    // collector's status before and after.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let status_open = harness.collector_status();

    harness.close_windows();

    assert_eq!(0, harness.window_count());
    assert_eq!(status_open, harness.collector_status());
    harness.teardown();
}

#[gpui::test]
fn closing_the_last_window_parks_the_store_until_the_window_shows_again(cx: &mut TestAppContext) {
    // Goal: with no window open the Store takes in nothing, and the window shown again wakes it
    // to reconcile once. Method: show, close and show the live window, asking each time whether
    // the Store runs.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.close_windows();
    let closed = harness.cx.read(crate::live_dashboard::store_active);

    harness.show();

    assert!(!closed);
    assert!(harness.cx.read(crate::live_dashboard::store_active));
    harness.teardown();
}

#[gpui::test]
fn showing_after_the_window_closed_opens_a_live_window(cx: &mut TestAppContext) {
    // Goal: the menu bar brings back the window over the readings collected while it was shut.
    // Method: close the live window, show the app again, and read the window it opened.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.close_windows();

    harness.show();

    assert_eq!(1, harness.window_count());
    assert!(harness.shows_live_dashboard());
    harness.teardown();
}

#[gpui::test]
fn showing_after_a_window_over_files_closed_draws_from_those_files_again(cx: &mut TestAppContext) {
    // Goal: the user's own window, which the files recording draws, comes back from the menu bar
    // drawn from the same files rather than from the ring.
    // Method: show and close the window of a launch over files, show it again, and read which
    // files the window draws from.
    let files = scratch::directory().join("background-reopened-files");
    let mut harness = BackgroundHarness::setup_over(cx, Some(files.clone()));
    harness.show();
    harness.close_windows();

    harness.show();

    let drawn = harness.dashboard(|dashboard| {
        dashboard
            .files_shown_recording()
            .map(std::path::Path::to_path_buf)
    });
    assert_eq!(drawn, Some(files));
    harness.teardown();
}

#[gpui::test]
fn showing_after_the_window_closed_reads_through_the_reader_the_closed_window_kept(
    cx: &mut TestAppContext,
) {
    // Goal: the window opened again shows its readings at once, since it reads through the
    // reader the closed window had open rather than a new one that replays the recording.
    // Method: show and close the live window, show it again, and compare the threads the two
    // windows' readers run on.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let closed = harness.reader(Worker::thread_id);
    harness.close_windows();

    harness.show();

    assert_eq!(closed, harness.reader(Worker::thread_id));
    harness.teardown();
}

#[gpui::test]
fn showing_after_a_window_on_a_saved_recording_closed_follows_the_live_recording(
    cx: &mut TestAppContext,
) {
    // Goal: a recording the user opened read-only in the window never takes the place of the
    // live readings the menu bar brings back.
    // Method: give the live window a saved recording's reader, close it, show the app again,
    // and read the source of the window it opened.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.read_saved_recording();
    harness.close_windows();

    harness.show();

    assert_eq!(SourceMode::Live, harness.reader(Worker::mode));
    harness.teardown();
}

#[gpui::test]
fn showing_after_the_kept_reader_stopped_opens_the_window_over_a_new_reader(
    cx: &mut TestAppContext,
) {
    // Goal: a reader that stopped while the window was shut never leaves the window opened
    // again without readings.
    // Method: close the live window, stop the reader it kept, show the app again, and ask
    // whether the new window's reader runs.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.close_windows();
    harness.stop_kept_reader();

    harness.show();

    assert!(harness.reader(Worker::running));
    harness.teardown();
}

#[gpui::test]
fn showing_after_the_kept_reader_stopped_reads_the_app_s_one_store(cx: &mut TestAppContext) {
    // Goal: the new reader takes up the app's one Store, since a second Store over the ring would
    // take in every publication again. Method: stop the kept reader, show the app, and ask whether
    // the new reader runs a Store of its own.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.close_windows();
    harness.stop_kept_reader();

    harness.show();

    assert!(!harness.reader(Worker::runs_its_own_store));
    harness.teardown();
}

#[gpui::test]
fn quitting_with_the_window_open_keeps_no_reader(cx: &mut TestAppContext) {
    // Goal: quitting stops the open window's reader rather than leaving it reading until the
    // process exits.
    // Method: show the live window, quit the app, and look for a reader the app kept.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();

    harness.quit();

    assert!(!harness.keeps_reader());
    harness.teardown();
}

#[gpui::test]
fn showing_with_the_window_open_opens_no_second_window(cx: &mut TestAppContext) {
    // Goal: the menu bar brings the open window forward rather than stacking another.
    // Method: show the app twice without closing its window, and count the windows.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();

    harness.show();

    assert_eq!(1, harness.window_count());
    harness.teardown();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_click_on_the_menu_bar_icon_times_its_show_from_the_click(cx: &mut TestAppContext) {
    // Goal: the app's own show of its window, which a click on the menu bar icon makes, begins
    // its measurement epoch as it shows the window, since a frame may draw before macOS reports
    // the show, and that report begins no second epoch. Method: open the window and turn
    // measurements on, show it as a click does and read the epoch count, then report the show as
    // macOS does and read it again.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let before = harness.dashboard_update(|dashboard, _| {
        assert!(dashboard.resume_metrics.enable());
        dashboard.resume_metrics.count()
    });

    harness.show();
    let shown = harness.dashboard(|dashboard| dashboard.resume_metrics.count());
    harness.dashboard_update(|dashboard, cx| dashboard.observe_visibility_callback(true, cx));

    let reported = harness.dashboard(|dashboard| dashboard.resume_metrics.count());
    assert_eq!((shown, reported), (before + 1, before + 1));
    harness.teardown();
}

#[gpui::test]
fn showing_after_the_window_closed_opens_it_as_the_user_left_it(cx: &mut TestAppContext) {
    // Goal: closing the window keeps its size, its page, the range picked and the series
    // hidden.
    // Method: resize the window, open a page, pick a range and hide a series, close the
    // window, show the app again, and read the window it opened.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.adjust_window();
    harness.close_windows();

    harness.show();

    assert_eq!(size(px(1000.0), px(700.0)), harness.window_size());
    assert_eq!(
        "memory",
        harness.dashboard(|dashboard| dashboard.request.route.clone())
    );
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
    );
    assert_eq!(
        vec!["cpu\tSafari".to_owned()],
        harness.dashboard(|dashboard| dashboard.hidden.clone())
    );
    harness.teardown();
}

#[gpui::test]
fn reopening_preserves_the_pinned_observation_and_selected_range(cx: &mut TestAppContext) {
    // Goal: closing a pinned window cannot replace its timestamp or range with live defaults.
    // Method: pin an exact observation, select a fixed range, close and reopen the window.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let window = harness.cx.read(|cx| cx.windows()[0]);
    harness
        .cx
        .update_window(window, |view, _, cx| {
            let dashboard = view.downcast::<LiveDashboard>().unwrap();
            dashboard.update(cx, |dashboard, cx| {
                dashboard.pin_target(
                    crate::live_hover::Target::of_identity(
                        100,
                        serde_json::json!({
                            "run": "00000000000000000000000000000001",
                            "boot": "00000000000000000000000000000002",
                            "publication": 7,
                        }),
                    ),
                    cx,
                );
                dashboard.set_range(
                    Range::Between {
                        first: 90,
                        last: 110,
                    },
                    cx,
                );
            });
        })
        .unwrap();
    let request = harness.dashboard(|dashboard| dashboard.request.clone());
    harness.close_windows();

    harness.show();

    assert_eq!(
        request,
        harness.dashboard(|dashboard| dashboard.request.clone())
    );
    assert_eq!(Some(100), harness.dashboard(LiveDashboard::pinned_second));
    assert_eq!(
        Range::Between {
            first: 90,
            last: 110
        },
        harness.dashboard(|dashboard| dashboard.range)
    );
    harness.teardown();
}

#[gpui::test]
fn reopening_a_pin_with_canceled_histories_keeps_its_reading_without_a_new_request(
    cx: &mut TestAppContext,
) {
    // Goal: a pinned reading remains available on reopen without starting any source read.
    // Method: keep unfinished histories, stop the reader, then reopen and inspect the known pin.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let window = harness.cx.read(|cx| cx.windows()[0]);
    harness
        .cx
        .update_window(window, |view, _, cx| {
            let dashboard = view.downcast::<LiveDashboard>().unwrap();
            dashboard.update(cx, |dashboard, cx| {
                dashboard.pin_second(10_000, cx);
                let mut snapshot = crate::live_store_page_fixtures::readings(&[
                    crate::live_store_fixtures::reading_at(10_000, 0),
                ]);
                snapshot.generation = dashboard.generation;
                snapshot.histories_pending = true;
                dashboard.receive(crate::live_source::Update::Ready(snapshot));
                dashboard.set_range(Range::Last(300), cx);
            });
        })
        .unwrap();
    let generation = harness.dashboard(|dashboard| dashboard.generation);
    harness
        .cx
        .update_window(window, |view, _, cx| {
            view.downcast::<LiveDashboard>()
                .unwrap()
                .update(cx, |dashboard, _| {
                    dashboard.worker.stop();
                });
        })
        .unwrap();
    harness.close_windows();

    harness.show();

    assert_eq!(Some(10_000), harness.dashboard(LiveDashboard::shown_second));
    assert_eq!(
        generation,
        harness.dashboard(|dashboard| dashboard.generation)
    );
    assert!(!harness.dashboard(|dashboard| dashboard.reply_pending));
    assert!(harness.reader(Worker::running));
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
    );
    harness.teardown();
}

#[gpui::test]
fn reopening_keeps_the_pin_when_its_reader_stopped_before_close(cx: &mut TestAppContext) {
    // Goal: a failed reader cannot discard the user's timestamp and range on close.
    // Method: pin a window, stop its reader before closing, and reopen over a new reader.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let window = harness.cx.read(|cx| cx.windows()[0]);
    harness
        .cx
        .update_window(window, |view, _, cx| {
            let dashboard = view.downcast::<LiveDashboard>().unwrap();
            dashboard.update(cx, |dashboard, cx| {
                dashboard.pin_second(100, cx);
                dashboard.set_range(Range::Last(300), cx);
                dashboard.worker.stop();
            });
        })
        .unwrap();
    harness.close_windows();

    harness.show();

    assert_eq!(Some(100), harness.dashboard(LiveDashboard::pinned_second));
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
    );
    assert!(harness.reader(Worker::running));
    harness.teardown();
}

#[gpui::test]
fn a_launch_opens_the_window_as_the_last_run_left_it(cx: &mut TestAppContext) {
    // Goal: the size, page, range and hidden series outlast quitting and launching again.
    // Method: resize the window, open a page, pick a range and hide a series, close the
    // window, read the file again as a launch does, show the app, and read the window it
    // opened.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.adjust_window();
    harness.close_windows();

    harness.keep_preferences();
    harness.show();

    assert_eq!(size(px(1000.0), px(700.0)), harness.window_size());
    assert_eq!(
        "memory",
        harness.dashboard(|dashboard| dashboard.request.route.clone())
    );
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
    );
    assert_eq!(
        vec!["cpu\tSafari".to_owned()],
        harness.dashboard(|dashboard| dashboard.hidden.clone())
    );
    harness.teardown();
}

#[gpui::test]
fn a_launch_that_names_a_range_opens_the_window_at_it(cx: &mut TestAppContext) {
    // Goal: a range named with --minutes opens the window at it, though the user left another.
    // Method: pick the last five minutes and close the window, read the file again as a launch
    // does, launch naming the hour, and read the window's range.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.adjust_window();
    harness.close_windows();
    harness.keep_preferences();

    harness.launch(Some(Range::Last(3600)));

    assert_eq!(
        Range::Last(3600),
        harness.dashboard(|dashboard| dashboard.range)
    );
    harness.teardown();
}

#[gpui::test]
fn closing_the_window_saves_what_the_user_set_in_it(cx: &mut TestAppContext) {
    // Goal: the file keeps its field names, since a renamed field loses what an older build
    // saved.
    // Method: resize the window, open a page, pick a range and hide a series, close the
    // window, and read the file.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.adjust_window();

    harness.close_windows();

    let saved = harness.saved_preferences();
    assert!(saved["window"]["display"].is_string());
    assert!(saved["window"]["x"].is_number());
    assert!(saved["window"]["y"].is_number());
    assert_eq!(serde_json::json!(1000.0), saved["window"]["width"]);
    assert_eq!(serde_json::json!(700.0), saved["window"]["height"]);
    assert_eq!("windowed", saved["window"]["state"]);
    assert_eq!("memory", saved["page"]);
    assert_eq!(5, saved["range_minutes"]);
    assert_eq!("cpu\tSafari", saved["hidden_series"][0]);
    harness.teardown();
}

struct BackgroundHarness {
    cx: TestAppContext,
    root: PathBuf,
}

impl BackgroundHarness {
    fn settings_window(&mut self) -> gpui::VisualTestContext {
        let window = self.cx.read(|cx| cx.windows()[0]);
        let mut context = gpui::VisualTestContext::from_window(window, &self.cx);
        context.dispatch_action(crate::native_workflows::OpenSettings);
        context.run_until_parked();
        context
    }

    fn toggle_animation_setting(&mut self) {
        self.click_animation_control("animate-fans");
    }

    fn restore_animation_setting(&mut self) {
        self.click_animation_control("restore-animate-fans");
    }

    fn click_animation_control(&mut self, selector: &'static str) {
        let mut context = self.settings_window();
        let bounds = context.debug_bounds(selector).unwrap();
        context.simulate_click(bounds.center(), gpui::Modifiers::none());
        context.run_until_parked();
    }

    fn animation_setting(&mut self) -> bool {
        self.settings_window()
            .debug_bounds("animate-fans:On")
            .is_some()
    }

    fn close_with_shortcut(&mut self) {
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        self.cx.run_until_parked();
        self.cx
            .update_window(window, |_, window, cx| {
                window.dispatch_keystroke(gpui::Keystroke::parse("cmd-w").unwrap(), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn setup(cx: &TestAppContext) -> Self {
        Self::setup_over(cx, None)
    }

    /// Sets up the app as `setup` does, its window reopening over `files` where some are named.
    fn setup_over(cx: &TestAppContext, files: Option<PathBuf>) -> Self {
        let cx = cx.clone();
        let (session, root, _pid) = super::super::lifecycle::test_child::session(false);
        let reopening = Reopening {
            root: root.clone(),
            hardware: false,
            files,
        };
        let (store, _handle) = crate::live_source::store_start(&root).unwrap();
        cx.update(|cx| {
            crate::live_dashboard::install_store(store, cx);
            super::super::collection::install(session, cx);
            install(reopening, cx);
        });
        Self { cx, root }
    }

    fn show(&mut self) {
        self.cx.update(show);
        self.cx.run_until_parked();
    }

    /// Opens a live window as a launch that named `named_range` with --minutes does.
    fn launch(&mut self, named_range: Option<Range>) {
        let opening = super::super::Opening {
            worker: self
                .cx
                .read(|cx| {
                    Worker::start_from_store(
                        self.root.clone(),
                        crate::live_dashboard::store_query_handle(cx).unwrap(),
                    )
                })
                .unwrap(),
            state: None,
            start: super::super::Start {
                named_page: None,
                named_range,
                seconds: None,
                hardware: false,
                files: None,
            },
            control: None,
        };
        self.cx
            .update(|cx| super::super::open_window(opening, cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    fn close_windows(&mut self) {
        for window in self.cx.read(App::windows) {
            self.cx
                .update_window(window, |_, window, _| window.remove_window())
                .unwrap();
        }
        self.cx.run_until_parked();
    }

    fn keep_preferences(&mut self) {
        let path = self.preferences_path();
        self.cx
            .update(|cx| super::super::preferences::install(path, cx));
    }

    fn preferences_path(&self) -> PathBuf {
        self.root.join("preferences.json")
    }

    fn saved_preferences(&self) -> serde_json::Value {
        let text = std::fs::read(self.preferences_path()).unwrap();
        serde_json::from_slice(&text).unwrap()
    }

    /// Resizes the open window to 1000 by 700 points, opens the memory page as the sidebar
    /// does, sets the range the menu's last five minutes set, and hides Safari's CPU series as
    /// its legend does.
    fn adjust_window(&mut self) {
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .simulate_window_resize(window, size(px(1000.0), px(700.0)));
        self.cx
            .update_window(window, |view, _, cx| {
                let dashboard = view.downcast::<LiveDashboard>().unwrap();
                dashboard.update(cx, |dashboard, cx| {
                    dashboard.navigate("memory", cx);
                    dashboard.set_range(Range::Last(300), cx);
                    dashboard.hidden.push("cpu\tSafari".into());
                });
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn window_size(&mut self) -> Size<Pixels> {
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .update_window(window, |_, window, _| window.bounds().size)
            .unwrap()
    }

    /// Reads `read` off the open window's page.
    fn dashboard<R>(&self, read: impl FnOnce(&LiveDashboard) -> R) -> R {
        self.cx.read(|cx| {
            let window = cx.windows()[0].downcast::<LiveDashboard>().unwrap();
            read(window.read(cx).unwrap())
        })
    }

    /// Runs `update` on the open window's dashboard.
    #[cfg(feature = "automation")]
    fn dashboard_update<R>(
        &mut self,
        update: impl FnOnce(&mut LiveDashboard, &mut gpui::Context<LiveDashboard>) -> R,
    ) -> R {
        self.cx.update(|cx| {
            let window = cx.windows()[0].downcast::<LiveDashboard>().unwrap();
            window
                .update(cx, |dashboard, _, cx| update(dashboard, cx))
                .unwrap()
        })
    }

    /// Reads `read` off the open window's reader.
    fn reader<R>(&self, read: impl FnOnce(&Worker) -> R) -> R {
        self.cx.read(|cx| {
            let window = cx.windows()[0].downcast::<LiveDashboard>().unwrap();
            read(&window.read(cx).unwrap().worker)
        })
    }

    fn keeps_reader(&self) -> bool {
        self.cx.read(|cx| cx.global::<Background>().kept.is_some())
    }

    fn quit(&mut self) {
        self.cx.update(App::shutdown);
    }

    fn stop_kept_reader(&mut self) {
        self.cx.update(|cx| {
            let kept = cx.global_mut::<Background>().kept.as_mut().unwrap();
            kept.worker.as_mut().unwrap().stop();
        });
    }

    /// Gives the open window a reader of the recording opened read-only, as Open Recording does.
    fn read_saved_recording(&mut self) {
        let worker = Worker::start_recorded(self.root.clone()).unwrap();
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .update_window(window, |view, _, cx| {
                let dashboard = view.downcast::<LiveDashboard>().unwrap();
                dashboard.update(cx, |dashboard, _| dashboard.worker = worker);
            })
            .unwrap();
    }

    fn collector_status(&self) -> Option<(String, bool)> {
        self.cx.read(super::super::collector_status)
    }

    fn window_count(&self) -> usize {
        self.cx.read(|cx| cx.windows().len())
    }

    fn shows_live_dashboard(&self) -> bool {
        self.cx.read(|cx| {
            cx.windows()
                .iter()
                .all(|window| window.downcast::<LiveDashboard>().is_some())
        })
    }

    fn teardown(mut self) {
        self.close_windows();
        self.quit();
        super::super::lifecycle::test_child::release(&self.root);
        self.cx
            .update(super::super::collection::stop_and_wait)
            .unwrap();
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}
