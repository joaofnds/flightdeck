use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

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
fn three_quick_exits_on_a_held_recording_stop_it_with_the_lock_s_reason() {
    // Goal: a recording another process holds stops after three tries, with the reason the
    // recording process wrote, and a retry.
    // Method: hold the recording's lock as a recording process would, and tick a session on it.
    let scratch = Scratch::new("held");
    let held = scratch.hold();
    let mut session = RecordingProcess::new(scratch.configuration());

    let stopped = tick_until(&mut session, Duration::from_secs(60), |status| {
        matches!(status, Some((_, true)))
    });

    assert!(stopped, "{:?}", session.status());
    assert_eq!(
        session.status(),
        Some((
            "Recording stopped: another recording process holds the lock".to_owned(),
            true
        ))
    );
    drop(held);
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
    // Goal: quitting the app leaves neither the recording process nor any process it started.
    // Method: quit a session whose process records, then look for any process in its group.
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
    assert_eq!(session.process_id(), None);
}

#[test]
fn a_full_disk_shows_the_recording_paused_until_it_resumes_on_its_own() {
    // Goal: the user sees that a full disk paused the recording, and the notice goes once the
    // process finds room again, with nothing for the user to do.
    // Method: record on a small disk image, fill the disk, then free it, ticking the session.
    let disk = Disk::attached();
    let mut session = RecordingProcess::new(Configuration {
        binary: collector_binary(),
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

/// The files-mode collector the root workspace's test build makes, with `recording_build` beside
/// it.
fn collector_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../target/debug/collector")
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
        let image = scratch.0.join("disk.dmg");
        let mount = scratch.0.join("mount");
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
        // test's own failure is the one that shows.
        if std::thread::panicking() {
            if !detached {
                eprintln!("the disk image at {} stayed attached", self.mount.display());
            }
            return;
        }
        assert!(detached, "{}", self.mount.display());
        assert!(self.scratch.0.exists());
    }
}

fn run(command: &mut std::process::Command) {
    let status = command.status().unwrap();
    assert!(status.success(), "{command:?}: {status}");
}

/// A new directory under the temporary directory, removed when dropped.
struct Scratch(PathBuf);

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
        Self(path)
    }

    /// The session's configuration on the recording in this directory.
    fn configuration(&self) -> Configuration {
        Configuration {
            binary: collector_binary(),
            recording: self.0.join("recording"),
        }
    }

    /// Holds the recording's lock as a recording process does, until the file is dropped.
    fn hold(&self) -> std::fs::File {
        let recording = self.0.join("recording");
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
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
