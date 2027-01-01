use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, AppContext, Pixels, Size, TestAppContext, px, size};
use recording_files::lifecycle::Recording;

use super::super::recording_process::{Configuration, RecordingProcess};
use super::*;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::tests::append_every_reading_of_apps;
use crate::time_range::Range;

#[gpui::test]
fn command_w_closes_a_window_over_files_before_macos_makes_one_active(cx: &mut TestAppContext) {
    // Goal: Command-W closes the window it is sent to even before macOS has made any window
    // active, as at launch.
    // Method: open a window over files of no second, check that no window is active, send it
    // Command-W, and count the windows left.
    let recording = crate::live_projection::files_projection::tests::recording_path("close-key");
    let window = cx.update(|cx| {
        cx.open_window(gpui::WindowOptions::default(), |_, cx| {
            crate::native_workflows::create_dashboard_from_files(
                "settings".into(),
                None,
                recording,
                Box::new(std::time::SystemTime::now),
                cx,
            )
        })
        .unwrap()
    });
    cx.run_until_parked();
    assert!(cx.read(|cx| cx.active_window().is_none()));

    cx.update_window(window.into(), |_, window, cx| {
        window.dispatch_keystroke(gpui::Keystroke::parse("cmd-w").unwrap(), cx);
    })
    .unwrap();
    cx.run_until_parked();

    assert!(cx.read(|cx| cx.windows().is_empty()));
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
fn closing_the_last_window_keeps_the_recording_going(cx: &mut TestAppContext) {
    // Goal: a closed window leaves the recording going, so no reading is missed meanwhile.
    // Method: open the live window, close it, and compare the recording's status before and
    // after.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    let status_open = harness.collector_status();
    assert!(status_open.is_some());

    harness.close_windows();

    assert_eq!(0, harness.window_count());
    assert_eq!(status_open, harness.collector_status());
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
fn settings_asked_for_after_the_window_closed_opens_it_there(cx: &mut TestAppContext) {
    // Goal: Settings… in the menu, or its key in the popover, leads to Settings with no window
    // open, instead of doing nothing.
    // Method: close the live window, send the action as macOS's menu does, and read the window.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.close_windows();

    harness.menu(&crate::application_menus::OpenSettings);

    assert_eq!(1, harness.window_count());
    assert!(harness.dashboard(|dashboard| dashboard.settings.open));
    harness.teardown();
}

#[gpui::test]
fn a_page_asked_for_after_the_window_closed_opens_on_it(cx: &mut TestAppContext) {
    // Goal: a page picked in the View menu while the window is in the Dock or closed shows, instead
    // of being turned off there.
    // Method: close the live window on its first page, send another page's action as macOS's menu
    // does, and read the page of the window.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();
    harness.close_windows();

    harness.menu(&crate::application_menus::OpenPage {
        route: "memory-dashboard",
    });

    assert_eq!(1, harness.window_count());
    let route = harness.dashboard(|dashboard| dashboard.request.route.clone());
    assert_eq!("memory-dashboard", route);
    harness.teardown();
}

#[gpui::test]
fn showing_after_a_window_over_files_closed_draws_from_those_files_again(cx: &mut TestAppContext) {
    // Goal: reopening from the menu bar draws from the same recording.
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
fn quitting_with_the_window_open_keeps_nothing_to_open_again(cx: &mut TestAppContext) {
    // Goal: quitting closes the window for good, so the app keeps nothing of it to show again
    // while it ends.
    // Method: show the live window, quit the app, and look for what the app kept of the window.
    let mut harness = BackgroundHarness::setup(cx);
    harness.show();

    harness.quit();

    assert!(!harness.keeps_window_state());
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
fn a_show_from_the_menu_bar_is_timed_from_the_click(cx: &mut TestAppContext) {
    // Goal: the app's own show of its window, which Open in the menu bar makes, begins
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

#[cfg(feature = "automation")]
#[gpui::test]
fn close_closes_the_window_and_the_app_goes_on_answering(cx: &mut TestAppContext) {
    // Goal: the close command closes the window as the user does, and the app goes on taking
    // commands, answering one that needs the window with how to open it again.
    // Method: launch a window that takes commands, send close, count the windows, and send
    // page.
    let mut harness = BackgroundHarness::setup(cx);
    let commands = harness.launch_controlled();

    let closed = harness.command(&commands, "close");

    assert_eq!(closed, serde_json::json!({"ok": true, "result": null}));
    assert_eq!(harness.window_count(), 0);
    assert_eq!(
        harness.command(&commands, "page"),
        serde_json::json!({"ok": false, "error": "the window is closed; open it with show"})
    );
    harness.teardown();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_key_that_closes_the_window_answers_as_any_other_key(cx: &mut TestAppContext) {
    // Goal: Command-W sent by command closes the window and answers that it was taken, since a
    // driver told it failed would send it again to a window that is gone.
    // Method: launch a window that takes commands, send the key, count the windows, and read its
    // answer.
    let mut harness = BackgroundHarness::setup(cx);
    let commands = harness.launch_controlled();

    let pressed = harness.command(&commands, "key cmd-w");

    assert_eq!(harness.window_count(), 0);
    assert_eq!(
        pressed,
        serde_json::json!({"ok": true, "result": {"handled": true}})
    );
    harness.teardown();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn quit_and_help_answer_while_the_window_is_closed(cx: &mut TestAppContext) {
    // Goal: an app with no window still takes the two commands that need none, so a driver can
    // end the app it closed and read what the app answers to.
    // Method: launch a window that takes commands, send close, then send help and quit, and
    // read both replies.
    let mut harness = BackgroundHarness::setup(cx);
    let commands = harness.launch_controlled();
    harness.command(&commands, "close");

    let help = harness.command(&commands, "help");
    let quit = harness.command(&commands, "quit");

    assert_eq!(help["ok"], true, "{help}");
    assert!(
        help["result"]
            .as_array()
            .unwrap()
            .contains(&"show [aside]".into())
    );
    assert_eq!(quit, serde_json::json!({"ok": true, "result": null}));
    harness.teardown();
}

#[cfg(feature = "automation")]
#[gpui::test]
fn show_opens_a_closed_window_again_on_the_page_it_was_left_on(cx: &mut TestAppContext) {
    // Goal: the show command opens a closed window again, as a click on the menu bar item does,
    // on the page the user left, and that window takes commands too.
    // Method: launch a window that takes commands, open the CPU page, send close and then show,
    // count the windows, and read the route from page.
    let mut harness = BackgroundHarness::setup(cx);
    let commands = harness.launch_controlled();
    harness.command(&commands, "navigate apps-dashboard");
    harness.command(&commands, "close");
    let closed = harness.window_count();

    let shown = harness.command(&commands, "show");

    assert_eq!(shown, serde_json::json!({"ok": true, "result": null}));
    assert_eq!((closed, harness.window_count()), (0, 1));
    assert_eq!(
        harness.command(&commands, "page")["result"]["route"],
        "apps-dashboard"
    );
    harness.teardown();
}

#[gpui::test]
fn showing_after_the_window_closed_opens_it_as_the_user_left_it(cx: &mut TestAppContext) {
    // Goal: closing the window keeps its size, its page and the range picked.
    // Method: resize the window, open a page, pick a range, close the
    // window, show the app again, and read the window it opened.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.adjust_window();
    harness.close_windows();

    harness.show();

    assert_eq!(size(px(1000.0), px(700.0)), harness.window_size());
    assert_eq!(
        "memory-dashboard",
        harness.dashboard(|dashboard| dashboard.request.route.clone())
    );
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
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
                dashboard.pin_target(crate::live_hover::Target::of_second(100), cx);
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
fn a_launch_opens_the_window_as_the_last_run_left_it(cx: &mut TestAppContext) {
    // Goal: the size, page and range outlast quitting and launching again.
    // Method: resize the window, open a page, pick a range, close the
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
        "memory-dashboard",
        harness.dashboard(|dashboard| dashboard.request.route.clone())
    );
    assert_eq!(
        Range::Last(300),
        harness.dashboard(|dashboard| dashboard.range)
    );
    harness.teardown();
}

#[gpui::test]
fn a_launch_draws_each_app_in_the_color_of_the_last_run(cx: &mut TestAppContext) {
    // Goal: an App the user knows by its color has it after quitting and after an update.
    // Method: draw two Apps and close the window, trade their colors in the file, read it again as
    // a launch does, and read the colors the window draws them in and keeps.
    let mut harness = BackgroundHarness::setup(cx);
    let recording = Recording::open(&harness.root.join("recording")).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    append_every_reading_of_apps(&recording, [1; 16], now.as_secs() - 10, 2);
    harness.keep_preferences();
    harness.launch(None);
    harness.remember();
    harness.close_windows();
    let mut saved = harness.saved_preferences();
    let colors: BTreeMap<String, String> =
        serde_json::from_value(saved["app_colors"].clone()).unwrap();
    let [(first, blue), (second, amber)] =
        colors.into_iter().collect::<Vec<_>>().try_into().unwrap();
    assert_ne!(blue, amber);
    let traded = serde_json::json!({ first: amber, second: blue });
    saved["app_colors"] = traded.clone();
    std::fs::write(harness.preferences_path(), saved.to_string()).unwrap();

    harness.keep_preferences();
    harness.launch(None);

    let drawn = harness.dashboard(|dashboard| {
        let mut panels = dashboard.panels.iter();
        let panel = panels.find(|panel| panel.id == "board-cpu");
        let lines = panel.unwrap().lines.iter();
        let colors = lines.filter(|line| line.legend_id.is_some());
        colors.map(|line| line.color.clone()).collect::<Vec<_>>()
    });
    assert_eq!(drawn, [amber, blue]);
    harness.remember();
    assert_eq!(harness.saved_preferences()["app_colors"], traded);
    assert!(harness.saved_preferences()["app_sizes"].is_object());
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
    // Goal: closing the window saves the user's view and window placement.
    // Method: resize the window, open a page, pick a range, close the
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
    assert_eq!("memory-dashboard", saved["page"]);
    assert_eq!(5, saved["range_minutes"]);
    harness.teardown();
}

#[gpui::test]
fn closing_the_window_saves_how_the_user_arranged_a_dashboard(cx: &mut TestAppContext) {
    // Goal: an arrangement outlives the app, which can quit with its window closed.
    // Method: take a module off Everything, close the window, and read the file.
    let mut harness = BackgroundHarness::setup(cx);
    harness.keep_preferences();
    harness.show();
    harness.arrange_everything();
    let arranged = harness.dashboard(|dashboard| dashboard.board.kept.clone());
    assert!(arranged.is_some());

    harness.close_windows();

    let saved = harness.saved_preferences();
    assert_eq!(arranged.as_ref(), saved["dashboards"].get("everything"));
    harness.teardown();
}

struct BackgroundHarness {
    cx: TestAppContext,
    root: PathBuf,
}

impl BackgroundHarness {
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

    /// Sets up the app as `setup` does, its window reopening over `files` where some are named
    /// and otherwise over the files of a new directory. The recording process names a collector
    /// that does not exist, so the test reads the Mac with no process.
    fn setup_over(cx: &TestAppContext, files: Option<PathBuf>) -> Self {
        let cx = cx.clone();
        let root = new_root();
        let files = files.unwrap_or_else(|| root.join("recording"));
        let session = RecordingProcess::new(Configuration {
            binary: PathBuf::from("/nonexistent/collector"),
            recording: files.clone(),
            played: None,
        });
        let reopening = Reopening {
            files,
            controlled: false,
        };
        cx.update(|cx| {
            super::super::collection::install(Box::new(session), cx);
            install(reopening, cx);
        });
        Self { cx, root }
    }

    fn show(&mut self) {
        self.cx.update(show);
        self.cx.run_until_parked();
    }

    /// Picks the menu item that sends `action`.
    fn menu(&mut self, action: &dyn gpui::Action) {
        self.cx.update(|cx| cx.dispatch_action(action));
        self.cx.run_until_parked();
    }

    /// Opens a live window as a launch that named `named_range` with --minutes does.
    fn launch(&mut self, named_range: Option<Range>) {
        let opening = super::super::Opening {
            state: None,
            start: super::super::Start {
                named_page: None,
                named_range,
                seconds: None,
                files: self.root.join("recording"),
            },
            control: None,
            controlled: false,
        };
        self.cx
            .update(|cx| super::super::open_window(opening, cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Opens a live window as a launch that named a control socket does, and answers the
    /// socket's end of its commands.
    #[cfg(feature = "automation")]
    fn launch_controlled(&mut self) -> crate::control::CommandSender {
        let (sender, commands) = crate::control::command_channel();
        let opening = super::super::Opening {
            state: None,
            start: super::super::Start {
                named_page: None,
                named_range: None,
                seconds: None,
                files: self.root.join("recording"),
            },
            control: Some(commands),
            controlled: true,
        };
        self.cx
            .update(|cx| super::super::open_window(opening, cx))
            .unwrap();
        self.cx.run_until_parked();

        sender
    }

    /// What the app answers `line` with, sent as the socket sends it.
    #[cfg(feature = "automation")]
    fn command(
        &mut self,
        commands: &crate::control::CommandSender,
        line: &str,
    ) -> serde_json::Value {
        let replies = commands.ask(line).unwrap();
        self.cx.run_until_parked();

        serde_json::from_str(&replies.try_recv().unwrap()).unwrap()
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

    /// Keeps what the open window shows, as its tick does.
    fn remember(&mut self) {
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .update_window(window, |view, _, cx| {
                let dashboard = view.downcast::<LiveDashboard>().unwrap();
                dashboard.update(cx, |dashboard, cx| {
                    super::super::preferences::remember(dashboard, cx);
                });
            })
            .unwrap();
    }

    fn preferences_path(&self) -> PathBuf {
        self.root.join("preferences.json")
    }

    fn saved_preferences(&self) -> serde_json::Value {
        let text = std::fs::read(self.preferences_path()).unwrap();
        serde_json::from_slice(&text).unwrap()
    }

    /// Resizes the open window to 1000 by 700 points, opens Memory as its tab
    /// does, and sets the range the menu's last five minutes set.
    fn adjust_window(&mut self) {
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .simulate_window_resize(window, size(px(1000.0), px(700.0)));
        self.cx
            .update_window(window, |view, _, cx| {
                let dashboard = view.downcast::<LiveDashboard>().unwrap();
                dashboard.update(cx, |dashboard, cx| {
                    dashboard.navigate("memory-dashboard", cx);
                    dashboard.set_range(Range::Last(300), cx);
                });
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Takes the table of Apps off the Everything page.
    fn arrange_everything(&mut self) {
        let window = self.cx.read(|cx| cx.windows()[0]);
        self.cx
            .simulate_window_resize(window, size(px(1320.0), px(900.0)));
        self.cx
            .update_window(window, |view, window, cx| {
                let dashboard = view.downcast::<LiveDashboard>().unwrap();
                dashboard.update(cx, |dashboard, cx| {
                    dashboard.navigate("everything", cx);
                    dashboard.edit_begin(cx);
                    dashboard.edit_remove(&crate::live_board::Module::Apps, window, cx);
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

    fn keeps_window_state(&self) -> bool {
        self.cx.read(|cx| cx.global::<Background>().kept.is_some())
    }

    fn quit(&mut self) {
        self.cx.update(App::shutdown);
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
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

/// A new directory for the app's preferences and files, which teardown removes.
fn new_root() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = scratch::directory().join(format!("flightdeck-background-{serial}"));

    std::fs::create_dir(&root).unwrap();
    root
}
