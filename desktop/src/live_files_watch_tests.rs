use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TrySendError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use recording_files::lifecycle::{Appender, Outcome, Recording};
use recording_files::names::open_name;
use recording_files::second::Second;

use super::FilesWatch;
use crate::live_projection::files_projection::tests::{
    appender_start, cpu_second_at, recording_path,
};

/// 2026-12-01 at 10:00 UTC, the first second of a minute.
const MORNING: u64 = 1_796_119_200;
/// How long a test waits for the watch, far past the moment an append reaches it.
pub(crate) const WAIT: Duration = Duration::from_secs(5);

#[test]
fn an_append_to_a_file_the_recording_appends_to_signals() {
    // Goal: a second appended to an open file wakes the watch, so the chart can draw it as it
    // lands rather than at the page's next tick (TASK-224 AC #3).
    // Method: append a second, watch the recording, append the next second of the same minute,
    // and wait for the watch's signal.
    let path = recording_path("watch-append");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append(&mut appender, 0);
    let (signal, signaled) = signal_channel();
    let mut watch = FilesWatch::start(&path, signal).unwrap();

    append(&mut appender, 1);

    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    assert!(!watch.take_directories_changed());
}

#[test]
fn the_watch_tells_when_it_saw_the_files_change() {
    // Goal: a timed run can tell how long a second took from its append to the chart, so the
    // watch keeps the moment it saw the append.
    // Method: append a second, watch the recording, note the clock, append the next second, and
    // wait for the watch's signal.
    let path = recording_path("watch-changed-at");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    append(&mut appender, 0);
    let (signal, signaled) = signal_channel();
    let watch = FilesWatch::start(&path, signal).unwrap();
    assert_eq!(watch.changed_ns(), None);
    let before_ns = wall_ns_now();

    append(&mut appender, 1);

    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    let changed_ns = watch.changed_ns().unwrap();
    assert!(changed_ns >= before_ns);
    assert!(changed_ns <= wall_ns_now());
}

#[test]
fn an_append_to_a_file_opened_after_the_watch_began_signals() {
    // Goal: the watch follows the file of each new minute or run, which the recording opens
    // after the watch began.
    // Method: watch a recording with no open file, append a second, which opens one, and wait
    // for the watch to see it. Then append the next second of the same minute, and wait for
    // the watch's signal of a change it saw from then on, since the first append may have left
    // a signal behind.
    let path = recording_path("watch-new-file");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let (signal, signaled) = signal_channel();
    let watch = FilesWatch::start(&path, signal).unwrap();
    append(&mut appender, 0);
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    let before_ns = wall_ns_now();

    append(&mut appender, 1);

    assert!(signaled_when(&signaled, || {
        watch.changed_ns().is_some_and(|time| time >= before_ns)
    }));
}

#[test]
fn a_watch_let_go_of_ends_its_thread() {
    // Goal: a page that stops drawing the chart from the files leaves no thread watching them.
    // Method: watch a recording, let go of the watch on another thread, and wait for the
    // watch's signal to be let go of with the thread that held it.
    let path = recording_path("watch-end");
    let _recording = Recording::open(&path).unwrap();
    let (signal, signaled) = signal_channel();
    let watch = FilesWatch::start(&path, signal).unwrap();

    thread::spawn(move || drop(watch));

    assert_eq!(
        signaled.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    );
}

#[test]
fn a_watch_whose_files_are_gone_signals_why_it_stopped() {
    // Goal: a watch that can no longer follow the files says why, and wakes the page to show
    // it, rather than leaving the page waiting for appends that will never wake it.
    // Method: watch a recording, remove it, and wait for the watch's signal.
    let path = recording_path("watch-removed");
    let recording = Recording::open(&path).unwrap();
    let (signal, signaled) = signal_channel();
    let watch = FilesWatch::start(&path, signal).unwrap();

    drop(recording);
    std::fs::remove_dir_all(&path).unwrap();

    assert!(signaled_when(&signaled, || watch.failure().is_some()));
    assert_eq!(
        watch.failure().map(io::Error::kind),
        Some(io::ErrorKind::NotFound)
    );
}

#[test]
fn a_directory_replaced_before_registration_cannot_start_a_watch() {
    // Replace the directory after opening its descriptor but before the queue can
    // report the move. Both directories still exist.
    let path = recording_path("watch-before-registration");
    let _recording = Recording::open(&path).unwrap();
    let open = path.join("open");
    let directory = super::event_only_open(&open).unwrap();
    std::fs::rename(&open, path.join("previous")).unwrap();
    std::fs::create_dir(&open).unwrap();

    let error = super::checked_directory(directory, &open).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[test]
fn replacing_the_open_directory_stops_the_watch_on_the_old_directory() {
    // A replacement can already be in place when the thread wakes. Rename an empty
    // directory over the watched one so the path never disappears.
    let path = recording_path("watch-replaced");
    let _recording = Recording::open(&path).unwrap();
    let replacement = path.join("replacement");
    std::fs::create_dir(&replacement).unwrap();
    let (signal, signaled) = signal_channel();
    let watch = FilesWatch::start(&path, signal).unwrap();

    std::fs::rename(replacement, path.join("open")).unwrap();

    assert!(signaled_when(&signaled, || watch.failure().is_some()));
    assert_eq!(
        watch.failure().map(io::Error::kind),
        Some(io::ErrorKind::NotFound)
    );
}

#[test]
fn moving_the_recording_stops_the_watch_even_when_its_open_directory_moves_with_it() {
    // A rename of the parent leaves the watched children intact under the wrong path.
    let path = recording_path("watch-moved");
    let _recording = Recording::open(&path).unwrap();
    let (signal, signaled) = signal_channel();
    let watch = FilesWatch::start(&path, signal).unwrap();

    std::fs::rename(&path, path.with_file_name("moved")).unwrap();

    assert!(signaled_when(&signaled, || watch.failure().is_some()));
    assert_eq!(
        watch.failure().map(io::Error::kind),
        Some(io::ErrorKind::NotFound)
    );
}

#[test]
fn a_chart_and_a_separate_selection_can_both_cross_midnight() {
    // Goal: a correction on either side of either midnight wakes the page.
    // Method: change one day at a time, consuming the watch signal before the next.
    use recording_files::names::date_name;
    use recording_files::period::Period;

    let path = recording_path("watch-midnights");
    let _recording = Recording::open(&path).unwrap();
    let directories = [0, 1, 2, 3].map(|day| path.join(date_name(day).as_str()));
    for day in &directories {
        std::fs::create_dir(day).unwrap();
    }
    let (signal, signaled) = signal_channel();
    let mut watch = FilesWatch::start(&path, signal).unwrap();
    let midnight = Period::Day.seconds();
    for day in directories {
        watch.follow_days(
            &path,
            3 * midnight - 60..3 * midnight + 60,
            Some(midnight - 1..midnight + 1),
        );
        std::fs::write(day.join("minute"), []).unwrap();
        assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
        assert!(watch.take_directories_changed());
        assert!(watch.failure().is_none());
    }
}

#[cfg(feature = "automation")]
#[test]
fn a_correction_inside_a_long_chart_wakes_the_page() {
    // Replace a minute in a middle day, away from both the latest tick and the hold.
    use recording_files::names::date_name;
    use recording_files::period::Period;

    let path = recording_path("watch-older-day");
    let _recording = Recording::open(&path).unwrap();
    let middle = path.join(date_name(45).as_str());
    std::fs::create_dir(&middle).unwrap();
    let (signal, signaled) = signal_channel();
    let mut watch = FilesWatch::start(&path, signal).unwrap();
    let day = Period::Day.seconds();
    watch.follow_days(&path, 2 * day - 1..92 * day, Some(day - 1..day + 1));
    assert!(watch.failure().is_none());

    std::fs::write(middle.join("minute"), []).unwrap();
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    assert!(watch.take_directories_changed());
}

#[test]
fn a_recording_with_as_many_open_files_as_the_watch_follows_is_watched() {
    // Goal: the watch follows every open file up to its bound.
    // Method: append a second of each of sixteen runs, which leaves sixteen open files, and
    // watch the recording.
    let path = recording_path("watch-sixteen");
    let recording = Recording::open(&path).unwrap();
    let _appenders = runs_appended(&recording, 16);
    let (signal, _signaled) = signal_channel();

    let watch = FilesWatch::start(&path, signal);

    assert!(watch.is_ok());
}

#[test]
fn a_recording_with_more_open_files_than_the_watch_follows_cannot_be_watched() {
    // Goal: a recording that holds more open files than the watch follows is refused, rather
    // than watched in part, which would miss the appends to the files left out.
    // Method: append a second of each of seventeen runs, which leaves seventeen open files, and
    // watch the recording.
    let path = recording_path("watch-seventeen");
    let recording = Recording::open(&path).unwrap();
    let _appenders = runs_appended(&recording, 17);
    let (signal, _signaled) = signal_channel();

    let watch = FilesWatch::start(&path, signal);

    assert_eq!(
        watch.err().map(|error| error.kind()),
        Some(io::ErrorKind::Other)
    );
}

#[test]
fn a_fifo_named_like_an_open_file_leaves_the_watch_beginning() {
    // Goal: a FIFO where an open file belongs, which no writer holds open, does not keep the
    // watch from beginning, since the page begins it on the window's thread, and a watch that
    // waits there for a writer stops the window.
    // Method: make a FIFO named like an open file, and begin the watch on a thread of its own.
    let path = recording_path("watch-fifo");
    let _recording = Recording::open(&path).unwrap();
    let fifo = open_name(MORNING / 60, [1; 16], 0);
    let fifo_path = CString::new(
        path.join("open")
            .join(fifo.as_str())
            .into_os_string()
            .into_vec(),
    )
    .unwrap();
    // A child process made to run mkfifo(1) would hold another test's recording lock from its
    // start until it execs, and that test would find its own recording locked.
    // SAFETY: the path is NUL-ended and outlives the call.
    let made = unsafe { libc::mkfifo(fifo_path.as_ptr(), 0o600) };
    assert_eq!(made, 0);
    let (began, beginning) = mpsc::channel();

    thread::spawn(move || {
        let (signal, _signaled) = signal_channel();
        let watch = FilesWatch::start(&path, signal);
        began.send(watch.is_ok()).unwrap();
    });

    assert!(beginning.recv_timeout(WAIT).is_ok());
}

#[test]
fn a_link_named_like_an_open_file_leaves_the_watch_beginning_whatever_it_points_at() {
    // Goal: a link where an open file belongs draws no reading, since a reader refuses it, so the
    // watch opens no file it points at, which a crafted recording may place anywhere on the Mac
    // (TASK-224.8 security review finding 7).
    // Method: link a name like an open file's to a file in a directory nobody may search, and
    // begin the watch.
    let path = recording_path("watch-link");
    let _recording = Recording::open(&path).unwrap();
    let locked = path.with_file_name("watch-link-locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("target"), b"").unwrap();
    let link = open_name(MORNING / 60, [1; 16], 0);
    std::os::unix::fs::symlink(locked.join("target"), path.join("open").join(link.as_str()))
        .unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (signal, _signaled) = signal_channel();

    let watch = FilesWatch::start(&path, signal);

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(watch.err().map(|error| error.kind()), None);
}

#[test]
fn a_recording_that_has_made_no_files_cannot_be_watched() {
    // Goal: a watch begun before the recording process made its files says so, so the page can
    // begin it again once they exist.
    // Method: watch a recording that does not exist.
    let (signal, _signaled) = signal_channel();

    let watch = FilesWatch::start(Path::new("/nonexistent/recording"), signal);

    assert_eq!(
        watch.err().map(|error| error.kind()),
        Some(io::ErrorKind::NotFound)
    );
}

/// A signal for a watch, and what it says each time the watch signals. It holds one signal, as
/// a wake does, since a test waits for one at a time. A signal after the test let go of what it
/// says goes unheard, since the watch outlives it until the page or watch that owns it drops.
pub(crate) fn signal_channel() -> (Arc<dyn Fn() + Send + Sync>, Receiver<()>) {
    let (sender, receiver) = mpsc::sync_channel(1);
    let signal = move || match sender.try_send(()) {
        Ok(()) | Err(TrySendError::Full(()) | TrySendError::Disconnected(())) => {}
    };
    (Arc::new(signal), receiver)
}

/// Several changes can wake the same watch. Skip earlier wakes without extending the wait.
pub(crate) fn signaled_when(signaled: &Receiver<()>, ready: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    // Each pass takes a signal or ends the wait, which the deadline bounds.
    loop {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if signaled.recv_timeout(left).is_err() {
            return false;
        }
        if ready() {
            return true;
        }
    }
}

/// The appenders of `count` runs, each of which has appended its first second, so each holds
/// an open file.
fn runs_appended(recording: &Recording, count: u8) -> Vec<Appender> {
    (0..count)
        .map(|run| {
            let mut appender = appender_start(recording, [run; 16]);
            append(&mut appender, 0);
            appender
        })
        .collect()
}

/// The wall clock now, in nanoseconds since the epoch.
fn wall_ns_now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(now.as_nanos()).unwrap()
}

/// Appends tick `tick` of the run, at `tick` seconds past `MORNING`.
fn append(appender: &mut Appender, tick: u64) {
    let mut second = Second::new();
    cpu_second_at(&mut second, MORNING + tick, tick);
    let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
    assert_eq!(outcome, Outcome::Written);
}
