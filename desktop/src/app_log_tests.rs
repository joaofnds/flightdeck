use std::io;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

use super::{BOUND_INTERVAL, BYTES_MAX};

/// A folder of the test's own, removed with it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path =
            scratch::directory().join(format!("flightdeck-log-{name}-{}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        scratch::test_directory_removed(&self.0);
    }
}

#[test]
fn a_log_past_its_bound_is_emptied_and_one_within_it_is_kept() {
    // Goal: the app's log never grows without bound across its starts.
    // Method: bound a file one byte past the limit and one at it.
    let folder = Folder::new("log");
    let long = folder.0.join("long.log");
    let short = folder.0.join("short.log");
    let bound = usize::try_from(BYTES_MAX).unwrap();
    std::fs::write(&long, vec![b'x'; bound + 1]).unwrap();
    std::fs::write(&short, vec![b'x'; bound]).unwrap();

    for path in [&long, &short] {
        let file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        super::bound_descriptor(std::os::fd::AsRawFd::as_raw_fd(&file)).unwrap();
    }

    assert_eq!(std::fs::metadata(long).unwrap().len(), 0);
    assert_eq!(std::fs::metadata(short).unwrap().len(), BYTES_MAX);
}

#[test]
fn a_log_opened_without_append_takes_its_next_line_at_its_start_once_emptied() {
    // Goal: a writer of the log goes on at the start of the emptied file rather than past the
    // end it had, which would leave the file as long as before.
    // Method: bound a log opened to write at its offset, then write one more byte.
    let folder = Folder::new("offset-log");
    let path = folder.0.join("offset.log");
    let mut log = std::fs::File::create(&path).unwrap();
    log_past_bound(&mut log);

    super::bound_descriptor(log.as_raw_fd()).unwrap();
    io::Write::write_all(&mut log, b"y").unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), b"y");
}

#[gpui::test]
fn a_log_that_passes_its_bound_while_the_app_runs_is_emptied_at_each_interval(
    cx: &mut gpui::TestAppContext,
) {
    // Goal: the app's log stays bounded however long the app runs, since each window the
    // user opens writes to it.
    // Method: keep a log bounded, and grow it one byte past the bound in each of two intervals.
    let folder = Folder::new("running-log");
    let path = folder.0.join("running.log");
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    let kept = super::Log {
        descriptors: vec![log.as_raw_fd()],
    };
    cx.update(|cx| kept.bound_keep(cx));
    cx.run_until_parked();

    log_past_bound(&mut log);
    cx.executor().advance_clock(BOUND_INTERVAL);
    cx.run_until_parked();
    let first = std::fs::metadata(&path).unwrap().len();
    log_past_bound(&mut log);
    cx.executor().advance_clock(BOUND_INTERVAL);
    cx.run_until_parked();

    assert_eq!(first, 0);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
}

#[test]
fn output_macos_gave_nowhere_to_go_is_written_to_the_log() {
    // Goal: what an app Launch Services started says of itself can be read afterwards, since
    // macOS discards its standard output and error.
    // Method: open the log over two descriptors that discard, and write through each.
    let folder = Folder::new("opened-log");
    let path = folder.0.join("app.log");
    let discard = || std::fs::File::options().write(true).open("/dev/null");
    let mut discarded = [discard().unwrap(), discard().unwrap()];
    let descriptors = [discarded[0].as_raw_fd(), discarded[1].as_raw_fd()];

    let opened = super::open_descriptors(&path, &descriptors).unwrap();
    io::Write::write_all(&mut discarded[0], b"a").unwrap();
    io::Write::write_all(&mut discarded[1], b"b").unwrap();

    assert_eq!(opened.unwrap().descriptors, descriptors);
    assert_eq!(std::fs::read(&path).unwrap(), b"ab");
}

#[test]
fn output_that_goes_somewhere_is_left_where_it_goes() {
    // Goal: a start from a terminal, or with its output sent to a file, keeps its output there.
    // Method: open the log over a descriptor on a file, and write through it.
    let folder = Folder::new("kept-output");
    let path = folder.0.join("app.log");
    let kept_path = folder.0.join("kept.txt");
    let mut kept = std::fs::File::create(&kept_path).unwrap();

    let opened = super::open_descriptors(&path, &[kept.as_raw_fd()]).unwrap();
    io::Write::write_all(&mut kept, b"a").unwrap();

    assert!(opened.is_none());
    assert_eq!(std::fs::read(&kept_path).unwrap(), b"a");
    assert!(!path.exists());
}

#[test]
fn a_file_the_user_sent_output_to_is_never_emptied_beside_the_log() {
    // Goal: the app empties only its own log, so a start with one output discarded and the
    // other sent to a file leaves that file whole, however long it is.
    // Method: open the log over a descriptor that discards and one on a file past the bound,
    // then bound the log.
    let folder = Folder::new("beside-log");
    let path = folder.0.join("app.log");
    let kept_path = folder.0.join("kept.txt");
    let mut kept = std::fs::File::create(&kept_path).unwrap();
    log_past_bound(&mut kept);
    let discarded = std::fs::File::options()
        .write(true)
        .open("/dev/null")
        .unwrap();

    let log = super::open_descriptors(&path, &[discarded.as_raw_fd(), kept.as_raw_fd()]);
    let log = log.unwrap().unwrap();
    log.bound().unwrap();

    assert_eq!(log.descriptors, [discarded.as_raw_fd()]);
    assert_eq!(std::fs::metadata(&kept_path).unwrap().len(), BYTES_MAX + 1);
}

/// Writes one byte more than the log keeps to `log`.
fn log_past_bound(log: &mut std::fs::File) {
    let bytes = vec![b'x'; usize::try_from(BYTES_MAX).unwrap() + 1];
    io::Write::write_all(log, &bytes).unwrap();
}
