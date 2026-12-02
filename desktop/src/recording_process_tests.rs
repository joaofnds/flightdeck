use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use collector::files::channel::{ChannelPaths, channel_paths};

use super::{Configuration, RecordingProcess};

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
    session.quit().unwrap();
}

#[test]
fn a_recording_whose_lock_another_holds_shows_the_refusal_its_process_serves() {
    // Goal: a recording the process cannot take shows why at once, with a retry, while the
    // process that was refused goes on serving that reason rather than exit and be started
    // over.
    // Method: hold the recording's lock as a recording process would, and tick a session on it
    // until it offers a retry.
    let scratch = Scratch::new("held");
    let held = scratch.hold();
    let mut session = RecordingProcess::new(scratch.configuration());

    let refused = tick_until(&mut session, Duration::from_secs(30), |status| {
        matches!(status, Some((_, true)))
    });

    assert!(refused, "{:?}", session.status());
    assert_eq!(
        session.status(),
        Some((
            "Recording stopped: another recording process holds the lock".to_owned(),
            true
        ))
    );
    assert!(session.process_id().is_some());
    drop(held);
}

#[test]
fn a_retry_once_the_lock_is_free_records_in_the_same_process() {
    // Goal: the user's retry reaches the process that was refused, which records once its
    // cause is gone.
    // Method: refuse a session by holding its recording's lock, let go of the lock, retry, and
    // compare the process that records with the one refused.
    let scratch = Scratch::new("retry");
    let held = scratch.hold();
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        |status| { matches!(status, Some((_, true))) }
    ));
    let refused = session.process_id();
    drop(held);

    session.retry();
    let recording = tick_until(&mut session, Duration::from_secs(30), |status| {
        status.is_none()
    });

    assert!(recording, "{:?}", session.status());
    assert_eq!(session.process_id(), refused);
    session.quit().unwrap();
}

#[test]
fn a_second_app_on_a_recording_follows_the_process_that_serves_it() {
    // Goal: an app opened on a recording another app records shows that recording's state, and
    // leaves no process of its own.
    // Method: let one session record, then tick a second on the same recording until it shows
    // the recording under way.
    let scratch = Scratch::new("second");
    let mut first = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut first,
        Duration::from_secs(30),
        Option::is_none
    ));
    let mut second = RecordingProcess::new(scratch.configuration());

    let following = tick_until(&mut second, Duration::from_secs(30), |status| {
        status.is_none()
    });

    assert!(following, "{:?}", second.status());
    assert_eq!(second.process_id(), None);
    first.quit().unwrap();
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
    let first = session.process_id().unwrap();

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
    assert_ne!(session.process_id(), Some(first));
    session.quit().unwrap();
}

#[test]
fn quitting_leaves_no_process_of_the_recording() {
    // Goal: quitting the app leaves neither the recording process nor any process it started,
    // nor the socket it served on.
    // Method: quit a session whose process records, then look for any process in its group and
    // for the socket.
    let scratch = Scratch::new("quit");
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    let group = i32::try_from(session.process_id().unwrap()).unwrap();

    session.quit().unwrap();
    // SAFETY: a signal of 0 checks the group without sending anything.
    let found = unsafe { libc::killpg(group, 0) };
    let error = std::io::Error::last_os_error();

    assert_eq!(found, -1);
    assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
    assert!(!scratch.channel().socket.exists());
}

#[test]
fn a_collector_that_cannot_start_stops_the_recording_with_the_reason() {
    // Goal: a build whose collector is missing says so, rather than show a start that never
    // comes.
    // Method: tick a session whose collector path names nothing, until it stops.
    let mut session = RecordingProcess::new(Configuration {
        binary: PathBuf::from("/nonexistent/collector"),
        recording: PathBuf::from("/nonexistent/recording"),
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
    let process = killed_app_process(&mut app);

    signal(app.id(), libc::SIGKILL);
    app.wait().unwrap();
    let ended = process_ends_within(process, Duration::from_secs(10));

    assert!(ended, "the recording process {process} outlived its app");
    let open = std::fs::read_dir(recording.join("open")).unwrap().count();
    assert_eq!(open, 0, "the last file was left unsealed");
}

/// The app of the killed-app test: records until it is killed, saying its recording process's
/// pid once that records.
fn killed_app_record(recording: PathBuf) -> ! {
    let mut session = RecordingProcess::new(Configuration {
        binary: collector_built(),
        recording,
    });
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    println!("recording process {}", session.process_id().unwrap());
    for _tick in 0..1_200 {
        session.tick();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the app was not killed within a minute");
}

/// This test binary started as the app of the killed-app test, on `recording`.
fn killed_app_started(recording: &std::path::Path) -> std::process::Child {
    let name = format!(
        "{}::an_app_that_is_killed_leaves_no_recording_process",
        module_path!().split_once("::").unwrap().1
    );
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--no-capture", "--test-threads=1"])
        .env(KILLED_APP_RECORDING, recording)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

/// The pid of the recording process the killed-app test's app says records.
fn killed_app_process(app: &mut std::process::Child) -> u32 {
    use std::io::BufRead;
    let output = std::io::BufReader::new(app.stdout.take().unwrap());
    // The test harness writes its own words before the app's on the same line.
    for line in output.lines().take(64) {
        if let Some((_, pid)) = line.unwrap().rsplit_once("recording process ") {
            return pid.parse().unwrap();
        }
    }
    signal(app.id(), libc::SIGKILL);
    app.wait().unwrap();
    panic!("the app never said its recording process records");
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
    // Goal: the app's quit reaches a test build's recording process as it reaches the ring's
    // collector, so the process does not outlive the app.
    // Method: install a session whose process records as the window's, quit the app, and look
    // for any process in the process's group.
    let scratch = Scratch::new("app-quit");
    let mut session = RecordingProcess::new(scratch.configuration());
    assert!(tick_until(
        &mut session,
        Duration::from_secs(30),
        Option::is_none
    ));
    let group = i32::try_from(session.process_id().unwrap()).unwrap();
    let session = super::super::collection::Session::Files(Box::new(session));
    cx.update(|app| super::super::collection::install(session, app));

    cx.update(gpui::App::shutdown);
    // SAFETY: a signal of 0 checks the group without sending anything.
    let found = unsafe { libc::killpg(group, 0) };
    let error = std::io::Error::last_os_error();

    assert_eq!(found, -1);
    assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
}

/// The collector `just desktop-test` built for these tests, with `recording_build` beside it, which
/// it names in `FLIGHTDECK_TEST_COLLECTOR`, since a test of this workspace cannot name a program
/// of the root workspace through Cargo.
fn collector_built() -> PathBuf {
    let Some(collector) = std::env::var_os("FLIGHTDECK_TEST_COLLECTOR") else {
        panic!("run these tests with just desktop-test, which names the collector it built");
    };
    PathBuf::from(collector)
}

/// Ticks `session` every 50 ms until its status meets `done`, giving whether it did within
/// `limit`.
fn tick_until(
    session: &mut RecordingProcess,
    limit: Duration,
    done: impl Fn(&Option<(String, bool)>) -> bool,
) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        session.tick();
        if done(&session.status()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn signal(pid: u32, signal: libc::c_int) {
    // SAFETY: the test's own session started the process, which no other test signals.
    let sent = unsafe { libc::kill(i32::try_from(pid).unwrap(), signal) };
    assert_eq!(sent, 0);
}

/// A new directory under the temporary directory, removed when dropped unless `keep` says to
/// leave it, with the files of its recording's channel.
struct Scratch {
    path: PathBuf,
    keep: bool,
    _channel: ChannelFiles,
}

/// The files of a recording's channel, which lie in the user's temporary directory outside any
/// scratch directory, removed when dropped.
struct ChannelFiles(ChannelPaths);

impl ChannelFiles {
    fn of(recording: &std::path::Path) -> Self {
        Self(channel_paths(recording).unwrap())
    }
}

impl Drop for ChannelFiles {
    fn drop(&mut self) {
        for path in [&self.0.socket, &self.0.lock] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => eprintln!("{} stayed: {error}", path.display()),
            }
        }
    }
}

impl Scratch {
    fn new(label: &str) -> Self {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let path = std::env::temp_dir().join(format!(
            "flightdeck-recording-process-{label}-{}-{}",
            std::process::id(),
            since.as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self {
            _channel: ChannelFiles::of(&path.join("recording")),
            path,
            keep: false,
        }
    }

    /// The session's configuration on the recording in this directory.
    fn configuration(&self) -> Configuration {
        Configuration {
            binary: collector_built(),
            recording: self.path.join("recording"),
        }
    }

    /// The channel of the recording in this directory.
    fn channel(&self) -> ChannelPaths {
        channel_paths(&self.path.join("recording")).unwrap()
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
        if self.keep {
            return;
        }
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

/// The full disk's test and what it needs. The desktop's tests run twice, the second time with
/// automation, and this test waits up to a minute for the next wall minute, so it runs in the
/// first only.
#[cfg(not(feature = "automation"))]
mod full_disk {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{
        ChannelFiles, Configuration, RecordingProcess, Scratch, collector_built, tick_until,
    };

    #[test]
    fn a_full_disk_shows_the_recording_paused_until_it_resumes_on_its_own() {
        // Goal: the user sees that a full disk paused the recording, and the notice goes once the
        // process finds room again, with nothing for the user to do.
        // Method: record on a small disk image, fill the disk, then free it, ticking the session.
        let disk = Disk::attached();
        let _channel = ChannelFiles::of(&disk.mount.join("recording"));
        let mut session = RecordingProcess::new(Configuration {
            binary: collector_built(),
            recording: disk.mount.join("recording"),
        });
        assert!(tick_until(
            &mut session,
            Duration::from_secs(30),
            Option::is_none
        ));
        let filler = disk.mount.join("filler");
        fill(&filler);

        let paused = tick_until(&mut session, Duration::from_secs(30), |status| {
            status == &Some(("Recording paused: the disk is full".to_owned(), false))
        });
        std::fs::remove_file(&filler).unwrap();
        let resumed = tick_until(&mut session, Duration::from_secs(150), Option::is_none);

        assert!(paused, "{:?}", session.status());
        assert!(resumed, "{:?}", session.status());
        session.quit().unwrap();
    }

    /// Writes zeros to `path` until the disk refuses more.
    fn fill(path: &std::path::Path) {
        use std::io::Write;
        let mut file = std::fs::File::create(path).unwrap();
        // Each size down to a byte, so no room a smaller write could take is left.
        for size in [65_536, 4_096, 512, 1] {
            let chunk = vec![0_u8; size];
            for _chunk in 0..1_024 * 1_024 {
                if let Err(error) = file.write_all(&chunk) {
                    assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
                    break;
                }
            }
        }
    }

    /// An 8 MiB disk image attached under a scratch directory, detached when dropped, before the
    /// directory goes.
    struct Disk {
        mount: PathBuf,
        // Dropped after the image is detached, as fields drop in their order after `drop`.
        scratch: Scratch,
    }

    impl Disk {
        fn attached() -> Self {
            let scratch = Scratch::new("disk");
            let image = scratch.path.join("disk.dmg");
            let mount = scratch.path.join("mount");
            run(std::process::Command::new("hdiutil")
                .args([
                    "create", "-quiet", "-size", "8m", "-fs", "HFS+", "-layout", "NONE",
                ])
                .args(["-volname", "fdpause"])
                .arg(&image));
            run(std::process::Command::new("hdiutil")
                .args([
                    "attach",
                    "-quiet",
                    "-nobrowse",
                    "-noautoopen",
                    "-mountpoint",
                ])
                .arg(&mount)
                .arg(&image));
            Self { mount, scratch }
        }
    }

    impl Drop for Disk {
        fn drop(&mut self) {
            let detached = std::process::Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(&self.mount)
                .status()
                .is_ok_and(|status| status.success());
            // A detach that fails while a failed test unwinds is reported, not asserted, so the
            // test's own failure is the one that shows, and the scratch directory is left, since
            // removing it would reach into the disk still mounted there.
            if std::thread::panicking() {
                if !detached {
                    eprintln!("the disk image at {} stayed attached", self.mount.display());
                    self.scratch.keep = true;
                }
                return;
            }
            assert!(detached, "{}", self.mount.display());
            assert!(self.scratch.path.exists());
        }
    }

    fn run(command: &mut std::process::Command) {
        let status = command.status().unwrap();
        assert!(status.success(), "{command:?}: {status}");
    }
}
