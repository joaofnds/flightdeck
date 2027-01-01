//! Drives the built app through the built `flightctl` alone, as a check of a change to the app
//! does, with its window hidden throughout.

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
#[cfg(feature = "automation")]
mod automation {
    use std::path::PathBuf;
    use std::process::Command;

    use serde_json::Value;

    /// An app recording into a folder of its own, which quits once the test lets go of it.
    struct App {
        folder: PathBuf,
    }

    impl App {
        /// Starts an app in the folder `label` names, which is short, since macOS takes a socket's
        /// path of at most 103 bytes.
        fn start(label: &str) -> Self {
            Self::start_with(label, &[])
        }

        /// Starts an app that shows the seconds `readings` states in place of this Mac's.
        fn start_playing(label: &str, readings: &str) -> Self {
            let text = scratch::directory().join(format!("{label}.txt"));
            std::fs::write(&text, readings).unwrap();
            Self::start_with(label, &["--play", text.to_str().unwrap()])
        }

        fn start_with(label: &str, options: &[&str]) -> Self {
            let folder = scratch::directory().join(label);
            let app = Self { folder };
            let started = app.flightctl("--start", &app.folder, options);
            assert_eq!(started.len(), 1);
            app
        }

        /// Asks for the state until `reached` holds of it, for at most ten seconds.
        fn state_once(&self, reached: impl Fn(&Value) -> bool) -> Value {
            for _ in 0..100 {
                let state = self.ask("state");
                if reached(&state) {
                    return state;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("the app did not get there: {}", self.ask("state"));
        }

        /// The result of `command`, which the app must accept.
        fn ask(&self, command: &str) -> Value {
            let mut reply = self.reply(command);
            assert_eq!(reply["ok"], true, "{command}: {reply}");
            reply["result"].take()
        }

        /// Why the app refused `command`.
        fn refusal(&self, command: &str) -> String {
            let reply = self.reply(command);
            assert_eq!(reply["ok"], false, "{command}: {reply}");
            reply["error"].as_str().unwrap().to_owned()
        }

        fn reply(&self, command: &str) -> Value {
            let socket = self.folder.join("control.sock");
            let mut replies = self.flightctl("--socket", &socket, &["--command", command]);
            assert_eq!(replies.len(), 1);
            replies.remove(0)
        }

        fn flightctl(&self, flag: &str, path: &std::path::Path, options: &[&str]) -> Vec<Value> {
            let mut run = Command::new(env!("CARGO_BIN_EXE_flightctl"));
            run.arg(flag).arg(path).args(options);
            let output = run.output().unwrap();
            let log = std::fs::read_to_string(self.folder.join("flightdeck.log"));
            let text = std::str::from_utf8(&output.stdout).unwrap();
            let replies: Vec<_> = text
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert!(!replies.is_empty(), "{output:?} {log:?}");
            replies
        }

        /// What `controls` lists.
        fn controls(&self) -> Vec<Value> {
            self.ask("controls").as_array().unwrap().clone()
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let mut quit = Command::new(env!("CARGO_BIN_EXE_flightctl"));
            quit.arg("--socket").arg(self.folder.join("control.sock"));
            let quit = quit.args(["--command", "quit"]).output();
            let quits = quit.as_ref().is_ok_and(|quit| quit.status.success());
            let failing = std::thread::panicking();
            if failing || !quits {
                // The folder goes with the test, and its log is all that says what the app met.
                let log = std::fs::read_to_string(self.folder.join("flightdeck.log"));
                eprintln!("quit: {quit:?}\nthe app's log: {}", log.unwrap_or_default());
            }
            // A test that fails because the app ended must still say so.
            assert!(failing || quits);
        }
    }

    #[test]
    fn a_control_is_listed_and_pressed_by_its_name() {
        // Goal: a check finds each control on the page and presses it through its own handler,
        // with no list of names kept anywhere and no point of the window.
        // Method: find the tab of the Memory page, press it, and read the page and the tab.
        let app = App::start("press");
        let memory = |controls: Vec<Value>| {
            let mut named = controls
                .into_iter()
                .filter(|control| control["name"] == "Memory");
            named.find(|control| control["role"] == "Button").unwrap()
        };
        let before = memory(app.controls());

        app.ask("press Memory");

        assert_eq!(app.ask("page")["route"], "memory-dashboard");
        assert!(before["width"].as_f64().unwrap() > 0.0);
        assert!(before["height"].as_f64().unwrap() > 0.0);
        assert_eq!(
            app.refusal("press No such control"),
            "the window shows no control named \"No such control\"; controls lists them"
        );
    }

    /// Two seconds in which two Apps called Alpha, each in a folder of its own, used half a core.
    const NAMESAKES: &str = "\
cpus 1 1
second 1700000000
process 100 alpha /Applications/Alpha.app
usage user_ns 0
process 200 beta /Users/Shared/Alpha.app
usage user_ns 0
second 1700000001
process 100 alpha /Applications/Alpha.app
usage user_ns 500000000
process 200 beta /Users/Shared/Alpha.app
usage user_ns 500000000
";

    #[test]
    fn two_apps_of_one_name_are_listed_and_pressed_apart() {
        // Goal: a Mac that runs two Apps of one name shows and colors each as its own, to a screen
        // reader and to a press.
        // Method: open a recording of two such Apps on a dashboard, press the second row of that
        // name in the table, then the first, and read which App the graphs color each time.
        let app = App::start("names");
        let recording = app.folder.join("stated");
        assert_eq!(recording_files::stated::write(NAMESAKES, &recording), Ok(2));
        app.ask(&format!("open-recording {}", recording.display()));
        app.ask("navigate everything");

        // A graph's key names an App as its row does, and only a row holds the button that opens
        // it, which follows the row.
        let rows = || {
            let controls = app.controls();
            let opened = controls
                .windows(2)
                .filter(|pair| pair[1]["name"] == "What ran in Alpha");
            let rows: Vec<Value> = opened.map(|pair| pair[0].clone()).collect();
            assert_eq!(rows.len(), 2);
            rows
        };
        let singled = [1, 0].map(|row| {
            app.ask(&format!("press #{}", rows()[row]["place"]));
            app.ask("page")["board"]["singled"]
                .as_str()
                .unwrap()
                .to_owned()
        });

        assert_ne!(singled[0], singled[1]);
    }

    /// Three seconds in which the App in `/Applications` used most, except in the last, where the
    /// one in `/Users/Shared` did, with two programs.
    const NAMESAKE_LEADS: &str = "\
cpus 1 1
second 1700000000
process 100 alpha /Applications/Alpha.app
usage user_ns 0
process 200 beta /Users/Shared/Alpha.app
usage user_ns 0
process 201 gamma /Users/Shared/Alpha.app
usage user_ns 0
second 1700000001
process 100 alpha /Applications/Alpha.app
usage user_ns 900000000
process 200 beta /Users/Shared/Alpha.app
usage user_ns 0
process 201 gamma /Users/Shared/Alpha.app
usage user_ns 0
second 1700000002
process 100 alpha /Applications/Alpha.app
usage user_ns 100000000
process 200 beta /Users/Shared/Alpha.app
usage user_ns 200000000
process 201 gamma /Users/Shared/Alpha.app
usage user_ns 300000000
";

    #[test]
    fn an_app_that_shares_its_name_is_split_into_its_own_programs() {
        // Goal: the Simple page says which programs the App that used most ran, where the chart
        // gives that App a number after its name because another has the same.
        // Method: hold the one second in which the numbered App used most, and read its programs.
        let app = App::start("split");
        let recording = app.folder.join("stated");
        let written = recording_files::stated::write(NAMESAKE_LEADS, &recording);
        assert_eq!(written, Ok(3));
        app.ask(&format!("open-recording {}", recording.display()));
        app.ask("navigate simple");
        app.ask("hold 1700000002");

        let shares = app.ask("page")["board"]["flow"]["shares"].take();
        assert_eq!(shares[0]["name"], "Alpha (2)");
        let programs = shares[0]["programs"].as_array().unwrap();
        let names: Vec<_> = programs.iter().map(|program| &program["name"]).collect();
        assert_eq!(names, ["gamma", "beta"]);
    }

    #[test]
    fn a_key_presses_the_button_that_has_the_keyboard() {
        // Goal: a check picks from a list without the pointer, as a person does. A button takes
        // Enter as the key comes up.
        // Method: open the list of what the graphs' points show, whose way in use has the
        // keyboard, step to the next and press Enter.
        let app = App::start("key-up");
        app.ask("navigate everything");
        assert_eq!(app.ask("page")["condense"], "average");
        app.ask("press What each point of a graph shows: Average");
        app.ask("key tab");

        app.ask("key enter");

        assert_eq!(app.ask("page")["condense"], "busiest");
    }

    #[test]
    fn a_menu_is_picked_and_text_is_typed() {
        // Goal: a check reaches what macOS hands the app, a pick in its menus and the keys a person
        // types, and hears of a pick or a key that nothing takes.
        // Method: type into the table's Find field with and without the keyboard there, then open
        // Settings and a page from the menus, and read the field.
        let app = App::start("type");
        app.ask("navigate everything");
        app.ask("wait");

        assert_eq!(app.refusal("type q"), "nothing takes the key 'q'");
        app.ask("press Find an app, a program or a process");
        app.ask("type Café 2");
        assert_eq!(app.ask("controls find an app")[0]["value"], "Café 2");

        app.ask("main-menu pick Settings…");
        assert_eq!(app.ask("state")["settings_open"], true);
        app.ask("main-menu pick Memory");
        assert_eq!(app.ask("page")["route"], "memory-dashboard");
        assert_eq!(
            app.refusal("main-menu pick Nothing"),
            "no menu has an item \"Nothing\"; main-menu lists them"
        );
    }

    #[test]
    fn the_menus_offer_the_keys_every_mac_app_has() {
        // Goal: Command-H hides the app and Command-M minimizes its window, as they do anywhere on
        // the Mac, and no two items share a key.
        // Method: read the menus macOS holds, with the modifiers of each key.
        let app = App::start("menus");
        app.ask("navigate everything");
        app.ask("wait");

        let items = app.ask("main-menu");
        let items = items.as_array().unwrap();
        let key = |title: &str| {
            let item = items.iter().find(|item| item["title"] == title);
            item.map(|item| item["key"].as_str().unwrap())
        };

        assert_eq!(key("Hide Flightdeck"), Some("cmd-h"));
        assert_eq!(key("Hide Others"), Some("alt-cmd-h"));
        assert_eq!(key("Minimize"), Some("cmd-m"));
        assert_eq!(key("Close Window"), Some("cmd-w"));
        assert_eq!(key("Quit Flightdeck"), Some("cmd-q"));
        assert_eq!(key("About Flightdeck"), Some(""));
        let keys = items.iter().map(|item| item["key"].as_str().unwrap());
        let mut keys: Vec<_> = keys.filter(|key| !key.is_empty()).collect();
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count);
    }

    #[test]
    #[ignore = "it takes the screen for a moment; run it with just launch-check"]
    fn a_shown_window_goes_to_full_screen_and_back() {
        // Goal: a check moves on once the window is where it asked for it. macOS ignores a way back
        // asked for during the way there, so an early answer would leave the window in full screen.
        // Method: ask for both one after the other, and read where the window is after each.
        let app = App::start("full");
        app.ask("show");

        app.ask("full-screen on");
        assert_eq!(app.ask("state")["full_screen"], true);

        app.ask("full-screen off");
        assert_eq!(app.ask("state")["full_screen"], false);
    }

    /// Two seconds of the past, then a spike, two missed ticks and a recorder that stops.
    const EVENTFUL: &str = "\
cpus 1 1
second 1000
process 100 alpha /Applications/Alpha.app
usage user_ns 100000000
second 1001
process 100 alpha /Applications/Alpha.app
usage user_ns 100000000
now
second 1002
process 100 alpha /Applications/Alpha.app
usage user_ns 1900000000
miss 1005
process 100 alpha /Applications/Alpha.app
usage user_ns 200000000
stop the test ends it
second 1006
process 100 alpha /Applications/Alpha.app
usage user_ns 200000000
";

    #[test]
    fn a_live_window_shows_a_spike_a_gap_and_a_stopped_recorder() {
        // Goal: what a live window draws of a busy second, of ticks its recorder missed and of a
        // recorder that stops is checked against readings known beforehand, which this Mac's own
        // never are.
        // Method: play a text that states all three, wait until the app says the recorder stopped,
        // and read the graph's points. Then wait for the recorder the app starts in its place.
        let app = App::start_playing("play", EVENTFUL);
        app.ask("navigate everything");
        let recorder = app.state_once(|state| state["recorder_pid"].is_number());

        let stopped = app.state_once(|state| {
            let said = state["recording_status"][0].as_str();
            said.is_some_and(|said| said.contains("the test ends it"))
        });
        app.ask("wait");
        let chart = app.ask("chart board-cpu");
        let points = chart["points"].as_array().unwrap();
        let first = points[0]["first_second"].as_u64().unwrap();
        let read: Vec<_> = points
            .iter()
            .map(|point| {
                let second = point["first_second"].as_u64().unwrap();
                (second - first, point["readings"][0].as_str().unwrap())
            })
            .collect();

        // A run's first second and one after a missed tick have no rate, so each reads nothing and
        // never zero.
        let expected = [
            (0, "No reading"),
            (1, "5.0%"),
            (2, "95%"),
            (5, "No reading"),
        ];
        assert_eq!(read, expected);
        assert_eq!(stopped["recorder_pid"], Value::Null);
        app.state_once(|state| {
            let pid = &state["recorder_pid"];
            pid.is_number() && *pid != recorder["recorder_pid"]
        });
    }

    #[test]
    fn a_picture_taken_at_once_does_not_wait_for_the_page() {
        // Goal: a check can look at what the page shows while it still reads, and learns from the
        // reply that it does.
        // Method: open a recording of two Apps, ask for the page and a picture of it at once in one
        // go, then for one that waits, and read what each reply says and the pictures' sizes.
        let app = App::start("at-once");
        let recording = app.folder.join("stated");
        assert_eq!(recording_files::stated::write(NAMESAKES, &recording), Ok(2));
        app.ask(&format!("open-recording {}", recording.display()));
        let picture = |name: &str, how: &str| {
            let path = app.folder.join(name);
            let reply = app.ask(&format!("screenshot {}{how}", path.display()));
            let bytes = std::fs::read(path).unwrap();
            assert!(bytes.starts_with(b"\x89PNG"));
            assert!(reply["settled"].is_boolean());
            (reply["width"].clone(), reply["settled"].clone())
        };

        app.ask("navigate everything");
        let (at_once_width, _) = picture("at-once.png", " at-once");
        let (width, settled) = picture("settled.png", "");

        assert_eq!(at_once_width, width);
        assert_eq!(settled, true);
        assert_eq!(
            app.refusal("screenshot /tmp/page.png now"),
            "screenshot takes at-once after its path, not now"
        );
    }

    #[test]
    fn every_color_picked_in_the_panel_of_colors_is_taken() {
        // Goal: a user who opens macOS's panel of colors again picks there as they did before.
        // Method: open the look of the menu bar's memory in Settings, twice open the panel from
        // there and pick a color, and read each time what color memory has.
        let app = App::start("colors");
        app.ask("menu-bar");
        app.ask("settings");
        app.ask("press Memory, how it looks");

        let taken = ["#ff0000", "#00ff00"].map(|color| {
            app.ask("press Another color");
            let choice = app.ask(&format!("menu-bar color {color}"));
            let readings = choice["readings"].as_array().unwrap();
            let memory = readings.iter().find(|one| one["reading"] == "memory");
            memory.unwrap()["paint"].clone()
        });

        assert_eq!(taken, ["#ff0000", "#00ff00"]);
    }

    #[test]
    fn every_control_has_a_name() {
        // Goal: a screen reader and a check reach every control by a name, on every page and in
        // everything that opens over one, and the app draws no two under one identity, over which
        // this build stops.
        // Method: open a recording of two Apps that share a name, lead the app through each page
        // and each thing that opens, and look for a control to press or set that has no name.
        let app = App::start("walk");
        let recording = app.folder.join("stated");
        assert_eq!(recording_files::stated::write(NAMESAKES, &recording), Ok(2));
        app.ask(&format!("open-recording {}", recording.display()));

        let pages = [
            "simple",
            "everything",
            "apps-dashboard",
            "memory-dashboard",
            "disk-dashboard",
            "power-dashboard",
        ];
        let mut nameless = Vec::new();
        for page in pages {
            nameless.extend(nameless_after(&app, &format!("navigate {page}")));
        }
        let steps = [
            "navigate everything",
            "list programs",
            "list apps",
            "table board-cpu",
            "table none",
            "hold 1700000001",
            "range menu",
            "key escape",
            "edit begin",
            "edit focus board-cpu",
            "edit cancel",
            "process find",
            "process search alpha",
            "navigate everything",
            "settings",
        ];
        for step in steps {
            nameless.extend(nameless_after(&app, step));
        }

        assert_eq!(nameless, Vec::<String>::new());
    }

    /// The controls with no name that the window shows after `step`, each beside the step.
    fn nameless_after(app: &App, step: &str) -> Vec<String> {
        app.ask(step);
        let controls = app.controls();
        assert!(!controls.is_empty(), "{step} shows no control");

        let nameless = controls.iter().filter(|control| {
            let acts = control["pressable"] == true || control["role"] == "Slider";
            acts && control["name"] == ""
        });
        nameless
            .map(|control| format!("{step}: {control}"))
            .collect()
    }
}
