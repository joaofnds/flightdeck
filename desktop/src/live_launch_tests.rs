use collector::recording::format::{READER_PROTOCOL, WRITER_PROTOCOL};
use collector::recording::private::{FileLock, PrivateDirectory, atomic_write, create_private_dir};
use collector::recording::{bootstrap, identity_text, random_identity};

use super::{delete_older_recording, files, probe_configuration, run_configuration, start};
use crate::performance::Options;
use crate::time_range::Range;

#[test]
fn a_default_launch_deletes_an_older_recording() {
    // Goal: the default launch clears a recording the version before this one wrote, which a
    // recorder of this version refuses, so a recording of this version starts at its path.
    // Method: launch with no other argument on a root of protocol 3, then start a recording at
    // that path as the recorder does.
    let parent = older_recording_parent();
    let root = parent.join("flightdeck.recording");
    let refused = collector::recording::check_writer(&root);

    delete_older_recording(&root, &options_of(&[]));
    let identity = recording_started_at(&root);

    std::fs::remove_dir_all(parent).unwrap();
    assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(
        identity.matches(&current_protocols()).count(),
        1,
        "{identity}"
    );
}

#[test]
fn a_window_under_the_control_socket_leaves_an_older_recording() {
    // Goal: driving a build by its control socket never costs the user their recording.
    // Method: launch on an older root with --control, and look for it afterwards.
    assert!(older_recording_outlives(&["--control", "/tmp/unused.sock"]));
}

#[test]
fn a_timed_window_leaves_an_older_recording() {
    // Goal: observing a build for a set time never costs the user their recording.
    // Method: launch on an older root with --seconds, and look for it afterwards.
    assert!(older_recording_outlives(&["--seconds", "900"]));
}

#[test]
fn a_named_recording_stays_where_the_launch_named_it() {
    // Goal: a recording the user names is theirs to keep, so no launch deletes it.
    // Method: launch with --recording over an older recording at the root the launch would
    // otherwise clear, and look for it afterwards.
    assert!(older_recording_outlives(&["--recording", "/tmp/unused"]));
}

#[test]
fn a_default_window_is_the_users_own_on_the_default_recording() {
    // Goal: the window a plain launch opens stops its recording at its quit and replaces
    // another build's helpers.
    // Method: build the collector configuration of a launch with no argument.
    assert!(run_configuration_of(&[]).own_default_recording);
}

#[test]
fn a_window_on_a_named_recording_is_not_the_users_own() {
    // Goal: a window on a recording the launch names never stops or replaces its helpers.
    // Method: build the collector configuration of a launch with --recording.
    assert!(!run_configuration_of(&["--recording", "/tmp/unused"]).own_default_recording);
}

#[test]
fn a_window_on_a_named_recording_keeps_its_rings_lock_in_that_recording() {
    // Goal: a window on a recording the launch names leaves no lock file outside it when its
    // collector outlives it, since the file goes with the recording and every later window on
    // the recording takes it up again.
    // Method: build the collector configuration of a launch with --recording.
    let configuration = run_configuration_of(&["--recording", "/tmp/unused"]);

    assert!(configuration.ring_in_recording);
}

#[test]
fn a_default_window_records_the_users_own_ring() {
    // Goal: a plain launch records the user's own ring, whose lock file stays in its place.
    // Method: build the collector configuration of a launch with no argument.
    assert!(!run_configuration_of(&[]).ring_in_recording);
}

#[test]
fn a_live_check_that_starts_a_collector_is_not_the_users_own_window() {
    // Goal: a headless check of a development build never stops the user's recording or
    // replaces its helpers.
    // Method: build the collector configuration of --live-check --start-collector with neither
    // --recording nor --seconds.
    let options = options_of(&["--live-check", "--start-collector"]);

    let configuration = probe_configuration(std::path::Path::new("/tmp/unused"), &options);

    assert!(!configuration.unwrap().own_default_recording);
}

fn run_configuration_of(arguments: &[&str]) -> super::lifecycle::Configuration {
    run_configuration(std::path::Path::new("/tmp/unused"), &options_of(arguments)).unwrap()
}

fn options_of(arguments: &[&str]) -> Options {
    let arguments: Vec<_> = arguments
        .iter()
        .map(|&argument| argument.to_owned())
        .collect();
    Options::parse_arguments(&arguments).unwrap()
}

/// Whether an older recording at the root the launch is given is still there after a launch with
/// these `arguments`.
fn older_recording_outlives(arguments: &[&str]) -> bool {
    let parent = older_recording_parent();
    let root = parent.join("flightdeck.recording");
    let options = options_of(arguments);

    delete_older_recording(&root, &options);

    let exists = root.exists();
    std::fs::remove_dir_all(parent).unwrap();
    exists
}

/// A new directory holding, named `flightdeck.recording`, a recording of protocol 3, the root
/// the version before this one wrote, set up as this version sets one up with the protocols of
/// its identity written back.
fn older_recording_parent() -> std::path::PathBuf {
    let token = identity_text(random_identity().unwrap());
    let parent = scratch::directory().join(format!("flightdeck-launch-{token}"));
    create_private_dir(&parent).unwrap();
    let root = parent.join("flightdeck.recording");
    create_private_dir(&root).unwrap();
    let directory = PrivateDirectory::open(&root).unwrap();
    let registration = FileLock::try_lock_in(&directory, "registration.lock").unwrap();
    bootstrap::initialize(&directory, &registration, &mut [0; 4097]).unwrap();
    drop(registration);
    let identity = std::fs::read_to_string(root.join("identity")).unwrap();
    assert_eq!(identity.matches(&current_protocols()).count(), 1);
    let older = identity.replace(&current_protocols(), "\n00000003\n00000003\n");
    atomic_write(&root, "identity", older.as_bytes()).unwrap();
    parent
}

/// The reader and writer protocols of this version, as a recording's identity lists them.
fn current_protocols() -> String {
    format!("\n{READER_PROTOCOL:08x}\n{WRITER_PROTOCOL:08x}\n")
}

/// Starts a recording at `root` as the recorder does: it checks that no older writer's recording
/// is there, creates the root, sets it up under its registration lock, and returns its identity.
fn recording_started_at(root: &std::path::Path) -> String {
    collector::recording::check_writer(root).unwrap();
    create_private_dir(root).unwrap();
    let registration = FileLock::wait_short(&root.join("registration.lock")).unwrap();
    collector::recording::recording_identity(root, &registration).unwrap();
    drop(registration);
    std::fs::read_to_string(root.join("identity")).unwrap()
}

#[test]
fn opens_the_window_on_the_page_the_launch_named() {
    // Goal: a page named with --page reaches the window, so it opens over the page kept.
    // Method: read the start of a launch that names a page and of one that names none.
    let named = Options::parse_arguments(&["--page".to_owned(), "cpu".to_owned()]).unwrap();
    let unnamed = Options::parse_arguments(&[]).unwrap();

    assert_eq!(Some("cpu".to_owned()), start(&named, None).named_page);
    assert_eq!(None, start(&unnamed, None).named_page);
}

#[test]
fn opens_the_window_at_the_range_the_launch_named() {
    // Goal: a range named with --minutes reaches the window, so it opens over the range kept.
    // Method: read the start of launches that name the hour, the default history and none.
    let hour = Options::parse_arguments(&["--minutes".to_owned(), "60".to_owned()]).unwrap();
    let history = Options::parse_arguments(&["--minutes".to_owned(), "15".to_owned()]).unwrap();
    let unnamed = Options::parse_arguments(&[]).unwrap();

    assert_eq!(Some(Range::Last(3600)), start(&hour, None).named_range);
    assert_eq!(Some(Range::History), start(&history, None).named_range);
    assert_eq!(None, start(&unnamed, None).named_range);
}

#[test]
fn a_launch_that_names_recording_files_hands_them_to_its_window() {
    // Goal: the files `--files` names reach the start of the window, which hands them to its
    // page. The page's own tests show it draws Overview's CPU chart from them (TASK-224 AC #2).
    // Method: read the start of a launch that names files and of one that names none.
    let named = options_of(&["--files", "/tmp/files", "--recording", "/tmp/ring"]);
    let ring = options_of(&["--recording", "/tmp/ring"]);

    // A launch names its files by their real path, and /tmp is a link to /private/tmp.
    let real = std::fs::canonicalize("/tmp").unwrap().join("files");
    assert_eq!(start(&named, files(&named).unwrap()).files, Some(real));
    assert_eq!(start(&ring, files(&ring).unwrap()).files, None);
}

#[test]
fn a_window_over_recording_files_keeps_no_preferences() {
    // Goal: a window over recording files never reads or writes the user's
    // preferences, which live in the folder of the user's own recording.
    // Method: find where a launch with `--files` keeps its preferences.
    let options = options_of(&["--files", "/tmp/files", "--recording", "/tmp/ring"]);

    let path = super::preferences_path(&options, false);

    assert_eq!(path, None);
}

#[test]
fn a_plain_launch_records_files_in_the_users_flightdeck_folder() {
    // Goal: the user's own launch records through the recording process into the files recording
    // the switch keeps, beside the older recording in the user's Flightdeck folder.
    // Method: find the files of a launch with no argument.
    let home = std::env::var_os("HOME").unwrap();

    let recorded = files(&options_of(&[])).unwrap();

    let expected =
        std::path::PathBuf::from(home).join("Library/Application Support/Flightdeck/recording");
    assert_eq!(recorded, Some(expected));
}

#[test]
fn a_launch_naming_a_ring_recording_records_no_files() {
    // Goal: a launch that names a ring recording and no files reads and records that ring, as
    // the user's File > Open Recording does, until the ring goes.
    // Method: find the files of a launch with `--recording` alone.
    let recorded = files(&options_of(&["--recording", "/tmp/ring"])).unwrap();

    assert_eq!(recorded, None);
}

#[test]
fn a_timed_launch_records_into_no_files_of_the_users() {
    // Goal: observing a build for a set time never records into the user's own files, where
    // the user's own window already runs the one recording process its lock admits.
    // Method: find the files of a launch with `--seconds` alone.
    let recorded = files(&options_of(&["--seconds", "900"])).unwrap();

    assert_eq!(recorded, None);
}
