//! Follows a test build's launch agent through its life on this Mac, under the build's own
//! identity, so an installed Flightdeck is never touched. It loads a job into launchd and shows a
//! window, so it runs only where it is asked for: `just agent-check`.

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
#[cfg(feature = "automation")]
mod automation {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};
    use std::time::Duration;

    use serde_json::Value;

    /// How often, and how many times, a check looks again for what macOS does in its own time.
    /// launchd starts a job again ten seconds after its last start at the soonest, and an app
    /// that quits seals its recording first.
    const POLL: Duration = Duration::from_millis(200);
    const POLLS_MAX: u32 = 150;
    /// Past the ten seconds in which launchd holds back a restart, so an agent that is still
    /// stopped by then stays stopped.
    const RESTART_PASSED: Duration = Duration::from_secs(12);

    /// The bundle's agent, which goes, with its plist, once the test lets go of it.
    struct Agent {
        executable: PathBuf,
        folder: PathBuf,
        /// The log launchd makes for it, where no earlier agent had made one.
        log_made: Option<PathBuf>,
    }

    impl Agent {
        /// Registers the agent of the bundle beside the built app. One that is there already is
        /// somebody's, so the check stops rather than replace it.
        fn register() -> Self {
            let built = Path::new(env!("CARGO_BIN_EXE_flightdeck"));
            let executable = built.with_file_name("Flightdeck.app/Contents/MacOS/flightdeck");
            assert!(executable.exists(), "run it with just agent-check");
            assert_eq!(installed()["launchd_holds"], false, "{}", installed());
            let folder = scratch::directory().join("agent");
            std::fs::create_dir_all(&folder).unwrap();
            let home = PathBuf::from(std::env::var_os("HOME").unwrap());
            let log = home.join("Library/Logs/dev.flightdeck.desktop.build.log");
            let agent = Self {
                executable,
                folder,
                log_made: (!log.exists()).then_some(log),
            };

            let mut register = Command::new(&agent.executable);
            register.arg("--agent-register");
            register.arg("--files").arg(agent.folder.join("recording"));
            register.arg("--control").arg(agent.socket());
            succeeded(&register.output().unwrap());
            agent
        }

        fn socket(&self) -> PathBuf {
            self.folder.join("control.sock")
        }

        /// The result of `command`, which the agent must accept.
        fn ask(&self, command: &str) -> Value {
            let mut run = Command::new(env!("CARGO_BIN_EXE_flightctl"));
            run.arg("--socket").arg(self.socket());
            let output = run.args(["--command", command]).output().unwrap();
            succeeded(&output);
            let mut reply: Value = serde_json::from_slice(&output.stdout).unwrap();
            reply["result"].take()
        }

        fn unregister(&self) -> Output {
            let mut unregister = Command::new(&self.executable);
            unregister.arg("--agent-unregister").output().unwrap()
        }
    }

    impl Drop for Agent {
        fn drop(&mut self) {
            let unregistered = self.unregister();
            // A test that fails must still say why, and what the agent wrote may say it.
            if std::thread::panicking() {
                return;
            }
            succeeded(&unregistered);
            if let Some(log) = &self.log_made {
                std::fs::remove_file(log).unwrap();
            }
        }
    }

    fn succeeded(output: &Output) {
        assert!(output.status.success(), "{output:?}");
    }

    /// What `flightctl --installed build` says of the test build's app.
    fn installed() -> Value {
        let mut run = Command::new(env!("CARGO_BIN_EXE_flightctl"));
        let output = run.args(["--installed", "build"]).output().unwrap();
        succeeded(&output);
        let mut reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        reply["result"].take()
    }

    /// What `installed` says once `reached` holds of it.
    fn installed_once(what: &str, reached: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..POLLS_MAX {
            let installed = installed();
            if reached(&installed) {
                return installed;
            }
            std::thread::sleep(POLL);
        }
        panic!("{what}: {}", installed());
    }

    /// The process of the one app that runs, or none.
    fn pid(installed: &Value) -> Option<i64> {
        let apps = installed["apps"].as_array().unwrap();
        assert!(apps.len() <= 1, "{installed}");
        apps.first().map(|app| app["pid"].as_i64().unwrap())
    }

    fn windows(installed: &Value) -> usize {
        let windows = installed["apps"][0]["windows"].as_array();
        windows.map_or(0, Vec::len)
    }

    /// Whether the recording's newest second is at most three behind the clock.
    fn records(installed: &Value) -> bool {
        let age = installed["recording"]["age_seconds"].as_u64();
        age.is_some_and(|age| age <= 3)
    }

    #[test]
    #[ignore = "it loads a job into launchd and shows a window; run it with just agent-check"]
    fn an_agent_outlives_a_crash_stays_quit_and_leaves_nothing_behind() {
        // Goal: launchd runs the app as docs/architecture.md says it does. The agent records with
        // no window, shows one when asked, comes back by itself after a crash, stays quit after a
        // Quit until the user opens the app, and an unregistration leaves nothing. The unit tests
        // hold this against a launchd of their own, which cannot say what macOS does.
        // Method: register the build's agent, drive it through its life with flightctl, and read
        // each stage from outside the app. The stages share one agent, since launchd holds one job
        // of the label.
        let agent = Agent::register();
        let started = installed_once("it records", |now| pid(now).is_some() && records(now));
        assert_eq!(windows(&started), 0);

        agent.ask("show");
        installed_once("its window shows", |now| windows(now) == 1);

        let crashed = pid(&started).unwrap();
        let kill = Command::new("/bin/kill")
            .args(["-KILL", &crashed.to_string()])
            .output();
        succeeded(&kill.unwrap());
        let again = installed_once("it comes back after a crash", |now| {
            pid(now).is_some_and(|pid| pid != crashed) && records(now)
        });
        assert_eq!(windows(&again), 0);

        agent.ask("menu-bar pick Quit Flightdeck");
        installed_once("it quits", |now| pid(now).is_none());
        std::thread::sleep(RESTART_PASSED);
        let quit = installed();
        assert_eq!(pid(&quit), None);
        assert_eq!(quit["launchd_holds"], true);

        succeeded(&Command::new(&agent.executable).output().unwrap());
        installed_once("an open brings it back", |now| {
            windows(now) == 1 && records(now)
        });

        succeeded(&agent.unregister());
        let gone = installed_once("it is gone", |now| pid(now).is_none());
        assert_eq!(gone["launchd_holds"], false);
        // The plist named the recording, so with it goes what the command knows of one.
        assert_eq!(gone["recording"], Value::Null);
    }
}
