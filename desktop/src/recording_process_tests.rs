use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{Configuration, RecordingProcess};
use crate::live_dashboard::LiveDashboard;

#[cfg(all(feature = "process-history", not(feature = "automation")))]
#[test]
fn process_history_starts_the_ordinary_recorder_without_granting_either_source() {
    // Start the app's own recording in an empty home with the non-probe helpers.
    use crate::performance::Options;
    use recording_files::directory::Directory;
    use recording_files::lifecycle::sensitive::{Source, descriptors::Store};

    let home = scratch::directory().join("history-home");
    let options = Options::parse_arguments(&[]).unwrap();
    let (installed, files) = super::super::prepare(&options, Some(home.as_os_str())).unwrap();
    let mut session = installed.collector;
    assert!(matches!(session.history, Some(super::HistoryScope::All)));
    session.configuration.binary = history_recorder(&home);
    session.tick();
    let recovered = tick_until(&mut session, Duration::from_secs(15), |status| {
        status.is_none() && home.join("resumed").exists()
    });
    let progress = session.progress().map(|report| report.appended);
    session.quit().unwrap();

    assert!(home.join("started").exists(), "no history helper");
    assert!(home.join("ready").exists(), "startup failure was permanent");
    assert!(recovered, "the failed socket stopped history");
    assert!(home.join("finished").exists(), "worker did not drain");
    assert!(progress.is_some_and(|count| count > 0));
    let parent = Directory::open(files.parent().unwrap()).unwrap();
    for source in [Source::Files, Source::Network] {
        assert!(Store::choice_in(&parent, source).unwrap().is_none());
    }
}

// Drop the first handshake and close the second socket after acknowledging it.
// The third worker runs the actual history protocol with both sources off.
#[cfg(all(feature = "process-history", not(feature = "automation")))]
fn history_recorder(home: &std::path::Path) -> PathBuf {
    let collector = collector_built();
    let copy = home.join("collector");
    std::fs::copy(&collector, &copy).unwrap();
    std::os::unix::fs::symlink(
        collector.with_file_name("recording_build"),
        home.join("real"),
    )
    .unwrap();
    let helper = home.join("recording_build");
    std::fs::write(
        &helper,
        r#"#!/bin/sh
dir=${0%/*}
if [ "$3" != "--process-history-worker" ]; then exec "$dir/real" "$@"; fi
if [ ! -f "$dir/started" ]; then touch "$dir/started"; exit 1; fi
if [ ! -f "$dir/ready" ]; then touch "$dir/ready"; printf R; exit 1; fi
touch "$dir/resumed"
"$dir/real" "$@" && touch "$dir/finished"
"#,
    )
    .unwrap();
    std::fs::set_permissions(helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    copy
}

#[test]
fn a_started_recording_shows_no_notice_once_the_process_records() {
    // Goal: the app starts the recording process on its recording, and shows nothing once the
    // process says it records.
    // Method: tick a new session on a new recording until its notice goes.
    let scratch = Scratch::new("records");
    let mut session = RecordingProcess::new(scratch.configuration());

    session.tick();
    let starting = session.status();
    let recording = tick_until(&mut session, Duration::from_secs(30), |status| {
        status.is_none()
    });

    assert_eq!(starting, Some(("Starting the recording".to_owned(), false)));
    assert!(recording, "{:?}", session.status());
    assert!(session.progress().is_some_and(|report| report.appended > 0));
    session.quit().unwrap();
}

#[test]
fn three_quick_exits_on_a_held_recording_stop_it_with_the_lock_s_reason() {
    // Goal: a recording another process holds stops after three tries, with the reason the
    // recording process wrote, and a retry.
    // Method: hold the recording's lock as a recording process would, and tick a session on it.
    let scratch = Scratch::new("held");
    let held = scratch.hold();
    let mut session = RecordingProcess::new(scratch.configuration());

    let stopped = stopped_status(&mut session);

    assert_eq!(
        stopped,
        Some((
            "Recording stopped: another recording process holds the lock".to_owned(),
            true
        ))
    );
    drop(held);
}

#[test]
fn three_quick_exits_on_a_refused_directory_stop_it_with_the_refusal() {
    // Goal: a recording directory the process refuses stops the recording after three tries,
    // with the reason the recording process wrote, and a retry.
    // Method: make the recording a directory other users may open, and tick a session on it.
    let scratch = Scratch::new("refused");
    let recording = scratch.path.join("recording");
    std::fs::DirBuilder::new()
        .mode(0o755)
        .create(&recording)
        .unwrap();
    // The umask narrows the mode a directory is made with, so the mode is set after.
    std::fs::set_permissions(&recording, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut session = RecordingProcess::new(scratch.configuration());

    let stopped = stopped_status(&mut session);

    assert_eq!(
        stopped,
        Some((
            "Recording stopped: the data directory is refused".to_owned(),
            true
        ))
    );
}

#[test]
fn a_retry_once_the_lock_is_free_starts_the_recording_again() {
    // Goal: the user's retry starts a stopped recording once its cause is gone.
    // Method: stop a session by holding its recording's lock, let go of the lock, and retry.
    let scratch = Scratch::new("retry");
    let held = scratch.hold();
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(60),
        |status| { matches!(status, Some((_, true))) }
    ));
    drop(held);

    session.retry();
    let recording = tick_until(&mut session, Duration::from_secs(30), |status| {
        status.is_none()
    });

    assert!(recording, "{:?}", session.status());
    session.quit().unwrap();
}

#[test]
fn a_killed_recording_process_is_started_again() {
    // Goal: a recording process that dies is started again on its own.
    // Method: kill a recording process that records, and tick until another one records.
    let scratch = Scratch::new("killed");
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    let first = leader_of(&scratch.path.join("recording"));

    signal(first, libc::SIGKILL);
    let restarted = tick_until(&mut session, Duration::from_secs(30), |status| {
        status
            .as_ref()
            .is_some_and(|(notice, _)| notice.starts_with("Recording restarts in 1 s"))
    });
    let recording = tick_until(&mut session, Duration::from_secs(30), |status| {
        status.is_none()
    });

    assert!(restarted, "{:?}", session.status());
    assert!(recording, "{:?}", session.status());
    assert_ne!(leader_of(&scratch.path.join("recording")), first);
    session.quit().unwrap();
}

/// Set in the process the next test starts as its app, naming its recording.
const LET_GO_APP_RECORDING: &str = "FLIGHTDECK_LET_GO_APP_RECORDING";

#[test]
fn a_process_the_app_lets_go_is_ended_without_holding_up_a_tick() {
    // Goal: ending a process the app cannot follow never holds up the window's tick, even while
    // the process does not stop when asked, and the recording then stops with the reason and no
    // process left.
    // Method: start this test binary again as an app that ignores SIGTERM, which the processes
    // it starts inherit, with `yes` as its recording process, whose first line names no
    // protocol. That app times each tick until the recording stops, and expects the reason to
    // quote the first line `yes` writes, which some versions of macOS make of every argument
    // and others of the first alone.
    if let Some(recording) = std::env::var_os(LET_GO_APP_RECORDING) {
        let_go_app_record(std::path::Path::new(&recording));
        return;
    }
    let scratch = Scratch::new("let-go");

    let status = test_app(
        "a_process_the_app_lets_go_is_ended_without_holding_up_a_tick",
        LET_GO_APP_RECORDING,
        &scratch.path.join("recording"),
    )
    .stdout(std::process::Stdio::null())
    .status()
    .unwrap();

    assert!(status.success(), "{status}");
}

/// The app of the let-go test, which checks what its ticks did.
fn let_go_app_record(recording: &std::path::Path) {
    // SAFETY: setting a signal's disposition to ignore touches no memory. This process runs
    // this one test, so only its recording process inherits the disposition.
    let previous = unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    assert_ne!(previous, libc::SIG_ERR);
    let configuration = Configuration {
        binary: PathBuf::from("/usr/bin/yes"),
        recording: recording.to_path_buf(),
        played: None,
    };
    let first_line = first_line_written(&configuration);
    let mut session = RecordingProcess::new(configuration);

    let ticks = ticks_until(&mut session, Duration::from_secs(30), |status| {
        matches!(status, Some((_, true)))
    });

    assert!(ticks.met, "{:?}", session.status());
    assert!(
        ticks.longest < Duration::from_secs(1),
        "{:?}",
        ticks.longest
    );
    assert_eq!(
        session.status(),
        Some((
            format!(
                "Recording stopped: the recording process is of another build of Flightdeck: \
                 its first line was \"{first_line}\""
            ),
            true
        ))
    );
    assert_eq!(leaders_of(recording), Vec::<u32>::new());
}

/// The first line the program of `configuration` writes when started as the app starts its
/// recording process, read from a run of its own, which the call then kills.
fn first_line_written(configuration: &Configuration) -> String {
    use std::io::BufRead;
    let mut program = configuration
        .command()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();

    let read = std::io::BufReader::new(program.stdout.take().unwrap()).read_line(&mut line);
    program.kill().unwrap();
    program.wait().unwrap();

    read.unwrap();
    line.strip_suffix('\n').unwrap().to_owned()
}

#[test]
fn quitting_leaves_no_process_of_the_recording() {
    // Goal: quitting the app leaves neither the recording process nor any process it started.
    // Method: quit a session whose process records, then look for any process in its group.
    let scratch = Scratch::new("quit");
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    let group = i32::try_from(leader_of(&scratch.path.join("recording"))).unwrap();

    session.quit().unwrap();
    // SAFETY: a signal of 0 checks the group without sending anything.
    let found = unsafe { libc::killpg(group, 0) };
    let error = std::io::Error::last_os_error();

    assert_eq!(found, -1);
    assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
}

#[test]
fn a_quit_of_a_process_that_did_not_exit_cleanly_fails() {
    // Goal: a quit says when the recording process ended other than by exiting with code 0, so
    // no caller takes a crash for a clean end.
    // Method: start a session whose process is a program that runs until a signal ends it,
    // `yes`, and quit it.
    let scratch = Scratch::new("quit-unclean");
    let mut session = RecordingProcess::new(Configuration {
        binary: PathBuf::from("/usr/bin/yes"),
        recording: scratch.path.join("recording"),
        played: None,
    });
    session.tick();

    let quit = session.quit();

    assert_eq!(
        quit.unwrap_err().to_string(),
        "the recording process ended on signal 15"
    );
}

#[test]
fn a_collector_that_cannot_start_stops_the_recording_with_the_reason() {
    // Goal: a build whose collector is missing says so, rather than show a start that never
    // comes.
    // Method: tick a session whose collector path names nothing, until it stops.
    let mut session = RecordingProcess::new(Configuration {
        binary: PathBuf::from("/nonexistent/collector"),
        recording: PathBuf::from("/nonexistent/recording"),
        played: None,
    });

    let stopped = tick_until(&mut session, Duration::from_secs(30), |status| {
        matches!(status, Some((_, true)))
    });

    assert!(stopped, "{:?}", session.status());
    assert_eq!(
        session.status(),
        Some((
            "Recording stopped: the recording process could not start from \
             /nonexistent/collector: No such file or directory (os error 2)"
                .to_owned(),
            true
        ))
    );
}

/// Set in the process the next test starts as the app it kills, naming its recording.
const KILLED_APP_RECORDING: &str = "FLIGHTDECK_KILLED_APP_RECORDING";

#[test]
fn an_app_that_is_killed_leaves_no_recording_process() {
    // Goal: the recording process ends with the app however the app ends, a crash or a kill
    // included, which never reach the app's quit, and seals its last file as it goes.
    // Method: start this test binary again as an app whose session records, kill that app
    // with SIGKILL once its recording process records, and look for the process.
    if let Some(recording) = std::env::var_os(KILLED_APP_RECORDING) {
        killed_app_record(PathBuf::from(recording));
    }
    let scratch = Scratch::new("killed-app");
    let recording = scratch.path.join("recording");
    let mut app = killed_app_started(&recording);
    killed_app_recording(&mut app);
    let process = leader_of(&recording);

    signal(app.id(), libc::SIGKILL);
    app.wait().unwrap();
    let ended = process_ends_within(process, Duration::from_secs(10));

    assert!(ended, "the recording process {process} outlived its app");
    let parts = recording_files::parts::Parts::listed(&recording).unwrap();
    assert!(
        parts.last_sealed(),
        "the last file was left unsealed: {parts:?}"
    );
}

/// What the app of the killed-app test says once its recording process records.
const KILLED_APP_RECORDS: &str = "the killed app's recording process records";

/// The app of the killed-app test: records until it is killed, saying so once its recording
/// process records.
fn killed_app_record(recording: PathBuf) -> ! {
    let mut session = RecordingProcess::new(Configuration {
        binary: collector_built(),
        recording,
        played: None,
    });
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    println!("{KILLED_APP_RECORDS}");
    for _tick in 0..1_200 {
        session.tick();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the app was not killed within a minute");
}

/// This test binary started as the app of the killed-app test, on `recording`.
fn killed_app_started(recording: &std::path::Path) -> std::process::Child {
    test_app(
        "an_app_that_is_killed_leaves_no_recording_process",
        KILLED_APP_RECORDING,
        recording,
    )
    .stdout(std::process::Stdio::piped())
    .spawn()
    .unwrap()
}

/// This test binary, to run the test `test` of this module alone as an app on `recording`,
/// which it names in the environment `variable`.
fn test_app(test: &str, variable: &str, recording: &std::path::Path) -> std::process::Command {
    let name = format!("{}::{test}", module_path!().split_once("::").unwrap().1);
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", &name, "--no-capture", "--test-threads=1"])
        .env(variable, recording)
        .stdin(std::process::Stdio::null());
    command
}

/// Waits for the killed-app test's app to say its recording process records.
fn killed_app_recording(app: &mut std::process::Child) {
    use std::io::BufRead;
    let output = std::io::BufReader::new(app.stdout.take().unwrap());
    // The test harness writes its own words before the app's on the same line.
    for line in output.lines().take(64) {
        if line.unwrap().ends_with(KILLED_APP_RECORDS) {
            return;
        }
    }
    signal(app.id(), libc::SIGKILL);
    app.wait().unwrap();
    panic!("the app never said its recording process records");
}

/// The recording process on `recording`, found from outside the app as `leaders_of` finds it,
/// waiting up to 10 s for it to appear.
pub(in super::super) fn leader_of(recording: &std::path::Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let leaders = leaders_of(recording);
        if let [leader] = leaders.as_slice() {
            return *leader;
        }
        assert!(leaders.is_empty(), "{leaders:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no process records on {}", recording.display());
}

/// The processes on `recording`, found from outside the app as any observer would: those that
/// lead a group of their own and whose arguments name the recording, since a recording process's
/// builders join its group.
fn leaders_of(recording: &std::path::Path) -> Vec<u32> {
    let found = std::process::Command::new("/usr/bin/pgrep")
        .args(["-f", "--"])
        .arg(recording)
        .output()
        .unwrap();
    let listed = String::from_utf8(found.stdout).unwrap();
    listed
        .lines()
        .map(|line| line.parse::<i32>().unwrap())
        // SAFETY: `getpgid` reads the group of the pid it is given and writes nothing.
        .filter(|&pid| unsafe { libc::getpgid(pid) } == pid)
        .map(|pid| u32::try_from(pid).unwrap())
        .collect()
}

/// Whether the process `pid`, which another process started, is gone within `limit`.
fn process_ends_within(pid: u32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let pid = i32::try_from(pid).unwrap();
    while Instant::now() < deadline {
        // SAFETY: a signal of 0 checks the process without sending anything.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[gpui::test]
fn quitting_the_app_over_a_recording_process_leaves_no_process(cx: &mut gpui::TestAppContext) {
    // Goal: the recording process does not outlive the app.
    // Method: install a session whose process records as the window's, quit the app, and look
    // for any process in the process's group.
    let scratch = Scratch::new("app-quit");
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    let group = i32::try_from(leader_of(&scratch.path.join("recording"))).unwrap();
    cx.update(|app| super::super::collection::install(Box::new(session), app));

    cx.update(gpui::App::shutdown);
    // SAFETY: a signal of 0 checks the group without sending anything.
    let found = unsafe { libc::killpg(group, 0) };
    let error = std::io::Error::last_os_error();

    assert_eq!(found, -1);
    assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
}

/// The collector the app of this test's build starts. Cargo puts a test in its profile's `deps`
/// and the programs of that profile, both workspaces' alike, one directory up, where the app finds
/// its helpers.
pub(in super::super) fn collector_built() -> PathBuf {
    let test = std::env::current_exe().unwrap();
    let deps = test.parent().unwrap();
    assert_eq!(deps.file_name(), Some(std::ffi::OsStr::new("deps")));
    let app = deps.parent().unwrap().join("flightdeck");
    let collector = collector::helpers::helper_of(&app, "collector").unwrap();
    assert!(
        collector.is_file(),
        "{} is not built: just desktop-test builds it",
        collector.display()
    );
    collector
}

/// A session whose process said three times that it stopped since `reason`, as soon as it started.
pub(in super::super) fn session_stopped(reason: &str) -> RecordingProcess {
    let nowhere = PathBuf::from("/nonexistent");
    let mut session = RecordingProcess::new(Configuration {
        binary: nowhere.join("collector"),
        recording: nowhere.join("recording"),
        played: None,
    });
    for run in 0..3 {
        let now = Duration::from_secs(run * 5);
        session.policy.started(now);
        session.policy.told(now, collector::files::told::PROTOCOL);
        session.policy.told(now, &format!("stopped: {reason}"));
        session.policy.exited(now, "exited with code 1");
    }
    session
}

/// The status of `session` once it offers a retry, ticking it for up to a minute, or the status
/// it holds when the minute passes.
fn stopped_status(session: &mut RecordingProcess) -> Option<(String, bool)> {
    tick_until(session, Duration::from_secs(60), |status| {
        matches!(status, Some((_, true)))
    });
    session.status()
}

/// Ticks `session` every 50 ms until its status meets `done`, giving whether it did within
/// `limit`.
fn tick_until(
    session: &mut RecordingProcess,
    limit: Duration,
    done: impl Fn(&Option<(String, bool)>) -> bool,
) -> bool {
    ticks_until(session, limit, done).met
}

/// What `ticks_until` saw: whether the status met its condition, and the longest tick.
struct Ticks {
    met: bool,
    longest: Duration,
}

/// Ticks `session` every 50 ms until its status meets `done` or `limit` passes, timing each tick.
fn ticks_until(
    session: &mut RecordingProcess,
    limit: Duration,
    done: impl Fn(&Option<(String, bool)>) -> bool,
) -> Ticks {
    let deadline = Instant::now() + limit;
    let mut longest = Duration::ZERO;
    while Instant::now() < deadline {
        let tick = Instant::now();
        session.tick();
        longest = longest.max(tick.elapsed());
        if done(&session.status()) {
            return Ticks { met: true, longest };
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ticks {
        met: false,
        longest,
    }
}

pub(in super::super) fn signal(pid: u32, signal: libc::c_int) {
    // SAFETY: the test's own session started the process, which no other test signals.
    let sent = unsafe { libc::kill(i32::try_from(pid).unwrap(), signal) };
    assert_eq!(sent, 0);
}

/// A new directory in the test process's directory, removed when dropped.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let path = scratch::directory().join(format!(
            "flightdeck-recording-process-{label}-{}-{}",
            std::process::id(),
            since.as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self { path }
    }

    /// The session's configuration on the recording in this directory.
    fn configuration(&self) -> Configuration {
        Configuration {
            binary: collector_built(),
            recording: self.path.join("recording"),
            played: None,
        }
    }

    /// Holds the recording's lock as a recording process does, until the file is dropped.
    fn hold(&self) -> std::fs::File {
        let recording = self.path.join("recording");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&recording)
            .unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(recording.join("lock"))
            .unwrap();
        // SAFETY: the descriptor is the file's own, open while the call runs.
        let taken = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(taken, 0);
        lock
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A failure to remove the directory while a failed test unwinds is reported, not
        // asserted, since a panic during the unwind would abort every test of the binary.
        let removed = std::fs::remove_dir_all(&self.path);
        if std::thread::panicking() {
            if let Err(error) = removed {
                eprintln!("{} stayed: {error}", self.path.display());
            }
            return;
        }
        removed.unwrap();
    }
}

/// The full disk's tests and what they need. The desktop's tests run twice, once with automation
/// and once without, and the pause test waits up to a minute for the next wall minute, so these
/// tests run without it only.
#[cfg(not(feature = "automation"))]
mod full_disk {
    use std::time::Duration;

    use recording_files::full_disk::{Disk, fill, free};

    use super::{Configuration, RecordingProcess, collector_built, stopped_status, tick_until};

    #[test]
    fn a_full_disk_shows_the_recording_paused_until_it_resumes_on_its_own() {
        // Goal: the user sees that a full disk paused the recording, and the notice goes once the
        // process finds room again, with nothing for the user to do.
        // Method: record on a small disk image, fill the disk, then free it, ticking the session.
        let disk = Disk::attached("pause", 8).unwrap();
        let mut session = RecordingProcess::new(Configuration {
            binary: collector_built(),
            recording: disk.mount().join("recording"),
            played: None,
        });
        assert!(tick_until(
            &mut session,
            Duration::from_secs(30),
            Option::is_none
        ));
        let filler = disk.mount().join("filler");
        fill(&filler).unwrap();

        let paused = tick_until(&mut session, Duration::from_secs(30), |status| {
            status == &Some(("Recording paused: the disk is full".to_owned(), false))
        });
        free(&filler).unwrap();
        let resumed = tick_until(&mut session, Duration::from_secs(150), Option::is_none);

        assert!(paused, "{:?}", session.status());
        assert!(resumed, "{:?}", session.status());
        session.quit().unwrap();
    }

    #[test]
    fn three_quick_exits_on_a_full_disk_stop_it_with_the_disk_s_reason() {
        // Goal: a recording the process cannot make for want of space stops after three tries,
        // with the reason the recording process wrote, and a retry.
        // Method: fill a small disk image, and tick a session on a new recording there.
        let disk = Disk::attached("start", 2).unwrap();
        fill(&disk.mount().join("filler")).unwrap();
        let mut session = RecordingProcess::new(Configuration {
            binary: collector_built(),
            recording: disk.mount().join("recording"),
            played: None,
        });

        let stopped = stopped_status(&mut session);

        assert_eq!(
            stopped,
            Some(("Recording stopped: the disk is full".to_owned(), true))
        );
    }
}

#[gpui::test]
fn the_window_shows_hidden_recording_failures_and_the_latest_progress(
    cx: &mut gpui::TestAppContext,
) {
    // Goal: A failure heard while hidden appears immediately on opening, with its detail.
    // Method: Feed the supervisor a partial sample, then open a real page and its Settings.
    let scratch = Scratch::new("hidden-progress");
    let mut context = open_after_reports(
        cx,
        &scratch,
        &[
            "recording",
            "progress 1 recording 9 9 8 7 1250000000 1 32 0 1",
        ],
    );

    assert!(context.debug_bounds("collector-status").is_some());
    context.dispatch_action(crate::native_workflows::OpenSettings);
    context.run_until_parked();
    assert!(context.debug_bounds("collector-status").is_some());
    assert!(context.debug_bounds("recording-progress").is_some());
    assert!(context.debug_bounds("settings-value:9 s").is_some());
    assert!(
        context
            .debug_bounds("1 second and 32 readings lost.")
            .is_some()
    );
    cx.update(gpui::App::shutdown);
}

#[gpui::test]
fn settings_over_an_opened_recording_leaves_out_what_this_run_recorded_and_deleted(
    cx: &mut gpui::TestAppContext,
) {
    // Goal: this run writes no recording the user opened, so Settings never states what the run
    // recorded and deleted beside the space the opened recording takes.
    // Method: feed the supervisor a cleanup and a sample, open Settings and look for both, then
    // open another recording and look again.
    let scratch = Scratch::new("opened-progress");
    let mut context = open_after_reports(
        cx,
        &scratch,
        &[
            "recording",
            "cleanup 1 12 3 1 0",
            "progress 1 recording 9 9 8 7 1250000000 1 32 0 1",
        ],
    );
    let page = context.update(|window, _| window.root::<LiveDashboard>().flatten().unwrap());
    let stated = |context: &mut gpui::VisualTestContext| {
        page.update(context, LiveDashboard::open_settings);
        context.run_until_parked();
        [
            "recording-progress",
            "The last cleanup deleted 12 old files. At least 3 are still to go.",
        ]
        .map(|selector| context.debug_bounds(selector).is_some())
    };
    let opened = scratch.path.join("opened");
    recording_files::lifecycle::Recording::open(&opened).unwrap();

    let live = stated(&mut context);
    page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
    });
    context.run_until_parked();
    let recorded = stated(&mut context);

    assert_eq!((live, recorded), ([true, true], [false, false]));
    cx.update(gpui::App::shutdown);
}

#[gpui::test]
fn the_window_shows_hidden_cleanup_before_the_first_tick(cx: &mut gpui::TestAppContext) {
    // Goal: Opening a hidden window shows the latest cleanup even before the first sample. Files
    // still to delete go by themselves, so only Settings tells of them.
    // Method: Feed two cleanup passes to the supervisor and open the dashboard and Settings.
    let scratch = Scratch::new("hidden-cleanup");
    let mut context = open_after_reports(
        cx,
        &scratch,
        &["recording", "cleanup 1 1 0 0 0", "cleanup 1 12 3 1 0"],
    );

    assert!(context.debug_bounds("collector-status").is_none());
    context.dispatch_action(crate::native_workflows::OpenSettings);
    context.run_until_parked();
    assert!(
        context
            .debug_bounds("The last cleanup deleted 12 old files. At least 3 are still to go.")
            .is_some()
    );
    assert!(context.debug_bounds("recording-progress").is_none());
    cx.update(gpui::App::shutdown);
}

#[gpui::test]
fn a_completed_cleanup_leaves_only_the_settings_detail(cx: &mut gpui::TestAppContext) {
    // Goal: The user can see what was removed after the cleanup warning clears.
    // Method: Follow a failed pass with a complete one before opening the window.
    let scratch = Scratch::new("hidden-complete");
    let mut context = open_after_reports(
        cx,
        &scratch,
        &[
            "progress 1 recording 1 1 0 0 0 0 0 0 0",
            "cleanup 1 0 1 0 1",
            "cleanup 1 1 0 0 0",
        ],
    );

    assert!(context.debug_bounds("collector-status").is_none());
    context.dispatch_action(crate::native_workflows::OpenSettings);
    context.run_until_parked();
    assert!(
        context
            .debug_bounds("The last cleanup deleted 1 old file.")
            .is_some()
    );
    cx.update(gpui::App::shutdown);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn retry_recording_restarts_a_recording_that_stopped(cx: &mut gpui::TestAppContext) {
    // Goal: the retry-recording command restarts a recording that stopped, as a press on Retry
    // recording does.
    // Method: give a session three quick exits in a row, which stop the recording, open its
    // window, send retry-recording, and read whether the recording still offers a retry.
    let scratch = Scratch::new("retry-command");
    let mut session = RecordingProcess::new(scratch.configuration());
    for exit in 0..3 {
        let started = Duration::from_secs(600 * exit);
        assert_eq!(session.policy.step(started), super::Action::Start);
        session.policy.started(started);
        session.policy.told(started, super::told::PROTOCOL);
        session
            .policy
            .exited(started + Duration::from_secs(5), "exited with code 1");
    }
    let mut context = open_session(cx, &scratch, session);
    let stopped = context.update(|_, app| crate::live_launch::collector_status(app));

    let reply = command(&mut context, "retry-recording");

    assert!(matches!(stopped, Some((_, true))));
    assert_eq!(reply, Ok(serde_json::Value::Null));
    let retried = context.update(|_, app| crate::live_launch::collector_status(app));
    assert!(matches!(retried, Some((_, false))));
    cx.update(gpui::App::shutdown);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn page_answers_what_the_recording_says_of_itself(cx: &mut gpui::TestAppContext) {
    // Goal: page answers the notice the window draws of its recording and whether it draws the
    // Retry recording control beside it.
    // Method: tell a session that its scan of the network interfaces failed, open its window,
    // and read the recording from page.
    let scratch = Scratch::new("page-recording");
    let mut context = open_after_reports(
        cx,
        &scratch,
        &[
            "recording",
            "progress 1 recording 9 9 8 7 1250000000 1 32 0 1",
        ],
    );

    let page = command(&mut context, "page").unwrap();

    assert_eq!(
        page["recording"],
        serde_json::json!({
            "notice": "Network traffic could not be read. Everything else is still recorded.",
            "retry": false,
        })
    );
    cx.update(gpui::App::shutdown);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn page_answers_what_settings_says_of_the_recording(cx: &mut gpui::TestAppContext) {
    // Goal: page answers what Settings draws of the recording of this run and of the last cleanup,
    // and how far each stage of the recording got, which Settings leaves out.
    // Method: tell a session its progress and a cleanup pass, open its window, send settings,
    // and read the settings from page.
    let scratch = Scratch::new("page-settings-recording");
    let mut context = open_after_reports(
        cx,
        &scratch,
        &[
            "recording",
            "progress 1 recording 9 9 8 7 1250000000 1 32 0 1",
            "cleanup 1 12 3 1 0",
        ],
    );
    assert_eq!(
        command(&mut context, "settings"),
        Ok(serde_json::Value::Null)
    );

    let settings = command(&mut context, "page").unwrap()["settings"].clone();

    assert_eq!(
        settings["progress"],
        serde_json::json!({
            "recorded": "9 s",
            "lost": "1 second and 32 readings lost.",
            "sampled": 9,
            "appended": 9,
            "durable": 8,
            "sealed": 7,
            "backlog_ms": 1250,
            "lost_ticks": 1,
            "lost_values": 32,
        })
    );
    assert_eq!(
        settings["retention"]["cleanup"],
        "The last cleanup deleted 12 old files. At least 3 are still to go."
    );
    cx.update(gpui::App::shutdown);
}

/// What the window of `context` answers the command `line` names.
#[cfg(feature = "automation")]
fn command(context: &mut gpui::VisualTestContext, line: &str) -> Result<serde_json::Value, String> {
    let words: Vec<&str> = line.split_whitespace().collect();

    context.update(|window, app| {
        let dashboard = window
            .root::<crate::live_dashboard::LiveDashboard>()
            .unwrap()
            .unwrap();
        crate::control::execute(&words, &dashboard, window, app)
    })
}

fn open_after_reports(
    cx: &mut gpui::TestAppContext,
    scratch: &Scratch,
    lines: &[&str],
) -> gpui::VisualTestContext {
    let mut session = RecordingProcess::new(scratch.configuration());
    session.policy.started(Duration::ZERO);
    session.policy.told(Duration::ZERO, super::told::PROTOCOL);
    for line in lines {
        session.policy.told(Duration::ZERO, line);
    }

    open_session(cx, scratch, session)
}

/// A window on the recording of `scratch`, whose recording `session` runs.
fn open_session(
    cx: &mut gpui::TestAppContext,
    scratch: &Scratch,
    session: RecordingProcess,
) -> gpui::VisualTestContext {
    cx.update(|app| super::super::collection::install(Box::new(session), app));

    let window = cx.update(|app| {
        app.open_window(gpui::WindowOptions::default(), |_, app| {
            crate::native_workflows::create_dashboard_from_files(
                "memory".into(),
                None,
                scratch.configuration().recording,
                Box::new(std::time::SystemTime::now),
                app,
            )
        })
        .unwrap()
    });
    let context = gpui::VisualTestContext::from_window(window.into(), cx);
    context.run_until_parked();
    context
}
