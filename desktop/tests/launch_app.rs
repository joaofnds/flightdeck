//! Opens a test build's bundle through Launch Services, as a click on its icon does, and reads
//! what macOS then runs. The app has the build's own identity and records into files of its own,
//! so an installed Flightdeck is never touched. It shows a window, and each test that lets the app
//! crash waits out the seconds a crash at the start takes, so it runs only where it is asked for:
//! `just launch-check`.

#[cfg(test)]
#[cfg(feature = "automation")]
#[path = "launch_app/opened.rs"]
mod opened;

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
#[cfg(feature = "automation")]
mod automation {
    use std::time::Duration;

    use serde_json::json;

    use super::opened::{Opened, Seen, logged_bytes, seen, seen_once, signal, succeeded};

    /// Past the ten seconds an app must have run for its end to be taken for a crash worth coming
    /// back from.
    const CRASH_RETURNS_AFTER: Duration = Duration::from_secs(11);
    /// Long enough for an app to come back, which takes about a second.
    const RETURN_PASSED: Duration = Duration::from_secs(4);

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn macos_lists_an_opened_app_once_and_launched() {
        // Goal: the process macOS starts is the app, so macOS lists one Flightdeck, which finished
        // launching and whose process lives. An app that stops short of it bounces in the Dock,
        // and one that hands over to another process is listed twice.
        // Method: open the bundle and read what Launch Services lists under its identifier.
        let _app = Opened::closed("one");

        let seen = seen_once("it records", |seen| {
            seen.records() && seen.listed()[0]["ready"] == true
        });

        let pid = seen.pid().unwrap();
        assert_eq!(
            seen.listed(),
            &json!([{"pid": pid, "ready": true, "exited": false}])
        );
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn macos_lists_an_app_opened_with_no_argument_once_with_its_window() {
        // Goal: a click on the icon, which names no argument, leaves one Flightdeck, which
        // finished launching and shows the user's window. An app that handed that open to another
        // process left two, one of them bouncing in the Dock.
        // Method: open the bundle with no argument, on a home folder of the test's own, and read
        // what Launch Services lists once the window is up and the app records in that folder.
        let app = Opened::bare("bare");

        let seen = seen_once("its window opens and it records in its own home", |seen| {
            seen.windows() == 1 && seen.listed()[0]["ready"] == true && app.records_in_own_home()
        });

        let pid = seen.pid().unwrap();
        assert!(app.records_in_own_home());
        assert_eq!(
            seen.listed(),
            &json!([{"pid": pid, "ready": true, "exited": false}])
        );
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_app_started_closed_records_with_no_window() {
        // Goal: an app that comes back after a crash takes no window the user did not ask for.
        // Method: start the app closed and count its windows once it records.
        let _app = Opened::closed("closed");

        let seen = seen_once("it records", Seen::records);

        assert_eq!(seen.windows(), 0);
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_app_started_closed_shows_its_window_when_opened_again() {
        // Goal: a click on the icon of the app that runs shows its window and starts no second
        // app.
        // Method: open the bundle again and read the windows and what Launch Services lists.
        let app = Opened::closed("again");
        let started = seen_once("it records", Seen::records);

        app.open_again();

        let shown = seen_once("its window shows", |seen| seen.windows() == 1);
        assert_eq!(shown.listed(), started.listed());
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_app_that_crashed_comes_back_closed_and_recording() {
        // Goal: a crash costs the recording seconds, not the hours until the user notices.
        // Method: kill the app as a crash does and wait for another process to record seconds
        // past what the first could have written.
        let _app = Opened::closed("crash");
        let started = seen_once("it records", Seen::records);
        let crashed = started.pid().unwrap();
        std::thread::sleep(CRASH_RETURNS_AFTER);
        let newest = seen().newest_second().unwrap();

        succeeded(&signal("-KILL", crashed));

        let again = seen_once("it comes back", |seen| {
            seen.pid().is_some_and(|pid| pid != crashed)
                && seen.newest_second().unwrap() > newest + 3
                && seen.listed().as_array().unwrap().len() == 1
        });
        assert_eq!(again.windows(), 0);
        let pid = again.pid().unwrap();
        assert_eq!(
            again.listed(),
            &json!([{"pid": pid, "ready": true, "exited": false}])
        );
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_app_that_came_back_shows_its_window_when_opened_again() {
        // Goal: the app that came back is the one a click on the icon reaches, so the user gets
        // their window from it and no second app.
        // Method: kill the app, wait for the one that comes back, and open the bundle again.
        let app = Opened::closed("back");
        let crashed = seen_once("it records", Seen::records).pid();
        std::thread::sleep(CRASH_RETURNS_AFTER);
        succeeded(&signal("-KILL", crashed.unwrap()));
        let again = seen_once("it comes back", |seen| {
            seen.pid().is_some_and(|pid| Some(pid) != crashed)
                && seen.listed().as_array().unwrap().len() == 1
                && seen.listed()[0]["ready"] == true
        });

        app.open_again();

        let shown = seen_once("its window shows", |seen| seen.windows() == 1);
        assert_eq!(shown.listed(), again.listed());
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_app_the_user_quit_stays_quit() {
        // Goal: a Quit ends Flightdeck until the user opens it, however long it ran.
        // Method: pick Quit in the menu bar item's menu and look for an app after the time one
        // takes to come back.
        let app = Opened::closed("quit");
        seen_once("it records", Seen::records);
        std::thread::sleep(CRASH_RETURNS_AFTER);

        app.ask("menu-bar pick Quit Flightdeck");

        seen_once("it quits", |seen| seen.pid().is_none());
        std::thread::sleep(RETURN_PASSED);
        assert_eq!(seen().listed(), &json!([]));
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_app_told_to_end_stays_quit() {
        // Goal: SIGTERM, which `kill` and a shutdown send, ends Flightdeck as a Quit does, with no
        // app coming back.
        // Method: send the signal and look for an app after the time one takes to come back.
        let _app = Opened::closed("end");
        let started = seen_once("it records", Seen::records);
        std::thread::sleep(CRASH_RETURNS_AFTER);

        succeeded(&signal("-TERM", started.pid().unwrap()));

        seen_once("it ends", |seen| seen.pid().is_none());
        std::thread::sleep(RETURN_PASSED);
        assert_eq!(seen().listed(), &json!([]));
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn an_opened_app_writes_what_it_says_to_its_log() {
        // Goal: what the app and its recorder say can be read after the fact, though macOS
        // discards the output of an app Launch Services starts.
        // Method: quit an opened app, whose recorder reports as it ends, and measure the log.
        let app = Opened::closed("log");
        seen_once("it records", Seen::records);
        let before = logged_bytes();

        app.ask("menu-bar pick Quit Flightdeck");

        seen_once("it quit", |seen| seen.listed() == &json!([]));
        assert!(logged_bytes() > before);
    }

    #[test]
    #[ignore = "it opens an app through Launch Services; run it with just launch-check"]
    fn a_job_an_earlier_release_left_starts_the_app_and_goes() {
        // Goal: an update from a release that kept its app running as a launchd job leaves one
        // app and no job. launchd starts this release from that job where the earlier app ran when
        // its bundle was replaced, and a job that stayed would be a second thing macOS lists.
        // Method: load a job as that release wrote it, which launchd starts, and read what macOS
        // lists and launchd holds once the app records.
        let app = Opened::by_earlier_job("earlier");

        let seen = seen_once("it records with no job", |seen| {
            seen.records() && !seen.launchd_holds() && seen.listed()[0]["ready"] == true
        });

        let pid = seen.pid().unwrap();
        assert_eq!(
            seen.listed(),
            &json!([{"pid": pid, "ready": true, "exited": false}])
        );
        assert_eq!(seen.windows(), 0);
        assert!(!app.job_plist_stays());
    }
}
