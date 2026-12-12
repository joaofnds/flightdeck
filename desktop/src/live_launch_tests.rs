use collector::recording::format::{READER_PROTOCOL, WRITER_PROTOCOL};
use collector::recording::private::{FileLock, PrivateDirectory, atomic_write, create_private_dir};
use collector::recording::{bootstrap, identity_text, random_identity};

use super::{delete_older_recording, files, start, users_own};
use crate::performance::Options;
use crate::time_range::Range;

#[test]
fn a_default_launch_deletes_an_older_recording() {
    // Goal: the default launch clears a recording the version before this one wrote, which a
    // recorder of this version refuses, so a recording of this version starts at its path.
    // Method: end the older recording at a root of protocol 3 as a plain launch does, then start
    // a recording at that path as the recorder does.
    let parent = older_recording_parent();
    let root = parent.join("flightdeck.recording");
    let refused = collector::recording::check_writer(&root);

    delete_older_recording(&root);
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
fn a_plain_launch_opens_the_users_own_window() {
    // Goal: the window a launch with no argument opens is the user's own, which outlives its
    // closing, keeps their preferences and ends an older version's recording.
    // Method: ask whether a launch with no argument is the user's own.
    assert!(users_own(&options_of(&[])));
}

#[test]
fn a_launch_naming_files_opens_a_window_not_the_users_own() {
    // Goal: a window over files the launch names, as every timed or controlled window is, never
    // costs the user their recording or their preferences.
    // Method: ask whether a launch with `--files` is the user's own.
    assert!(!users_own(&options_of(&["--files", "/tmp/files"])));
}

fn options_of(arguments: &[&str]) -> Options {
    let arguments: Vec<_> = arguments
        .iter()
        .map(|&argument| argument.to_owned())
        .collect();
    Options::parse_arguments(&arguments).unwrap()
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

    assert_eq!(Some("cpu".to_owned()), start(&named, unused()).named_page);
    assert_eq!(None, start(&unnamed, unused()).named_page);
}

#[test]
fn opens_the_window_at_the_range_the_launch_named() {
    // Goal: a range named with --minutes reaches the window, so it opens over the range kept.
    // Method: read the start of launches that name the hour, the default history and none.
    let hour = Options::parse_arguments(&["--minutes".to_owned(), "60".to_owned()]).unwrap();
    let history = Options::parse_arguments(&["--minutes".to_owned(), "15".to_owned()]).unwrap();
    let unnamed = Options::parse_arguments(&[]).unwrap();

    assert_eq!(Some(Range::Last(3600)), start(&hour, unused()).named_range);
    assert_eq!(Some(Range::History), start(&history, unused()).named_range);
    assert_eq!(None, start(&unnamed, unused()).named_range);
}

#[test]
fn a_launch_that_names_recording_files_hands_them_to_its_window() {
    // Goal: the files `--files` names reach the start of the window, which hands them to its
    // page. The page's own tests show it draws Overview's CPU chart from them (TASK-224 AC #2).
    // Method: read the start of a launch that names files.
    let named = options_of(&["--files", "/tmp/files"]);

    let started = start(&named, files(&named).unwrap());

    // A launch names its files by their real path, and /tmp is a link to /private/tmp.
    let real = std::fs::canonicalize("/tmp").unwrap().join("files");
    assert_eq!(started.files, real);
}

#[test]
fn a_window_over_recording_files_keeps_no_preferences() {
    // Goal: a window over recording files never reads or writes the user's
    // preferences, which live in the folder of the user's own recording.
    // Method: find where a launch with `--files` keeps its preferences.
    let options = options_of(&["--files", "/tmp/files"]);

    let path = super::preferences_path(&options);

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
    assert_eq!(recorded, expected);
}

/// Files a test that reads only the start of a window names and never opens.
fn unused() -> std::path::PathBuf {
    std::path::PathBuf::from("/tmp/unused")
}
