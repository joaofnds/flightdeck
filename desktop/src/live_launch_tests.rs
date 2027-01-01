use std::os::unix::fs::PermissionsExt;

use super::{prepare, start};
use crate::performance::Options;
use crate::time_range::Range;

#[cfg(feature = "process-history")]
#[test]
fn process_history_never_follows_a_named_recording_by_default() {
    // Even a directory named like the user's own has no implicit permission to scan.
    let options = options_of(&["--files", "/tmp/recording"]);
    let (installed, _) = prepare(&options, None).unwrap();
    assert!(installed.collector.history.is_none());
}

#[test]
fn a_first_launch_can_open_the_recording_before_preferences_are_saved() {
    // Let the recorder open its own directory in a home with no Flightdeck files.
    let home = scratch::directory().join("first-launch");
    let (_, files) = prepare(&options_of(&[]), Some(home.as_os_str())).unwrap();

    recording_files::lifecycle::Recording::open(&files).unwrap();
}

#[test]
fn a_launch_closes_the_users_folder_to_everyone_else() {
    // Goal: the private histories take the folder whoever made it, since registering the launch
    // agent makes it first, at the mode the umask leaves.
    // Method: make the folder open to others and prepare a launch over it.
    let home = scratch::directory().join("open-folder");
    let support = home.join("Library/Application Support/Flightdeck");
    std::fs::create_dir_all(&support).unwrap();
    std::fs::set_permissions(&support, std::fs::Permissions::from_mode(0o755)).unwrap();

    prepare(&options_of(&[]), Some(home.as_os_str())).unwrap();

    let folder = std::fs::File::open(&support).unwrap();
    assert!(recording_files::lifecycle::owned_private(&folder).unwrap());
}

#[test]
fn a_plain_launch_uses_only_its_recording_and_preferences() {
    // Leave an unusable sibling beside the recording and prepare a launch in an isolated home.
    let home = scratch::directory().join("plain-launch");
    let support = home.join("Library/Application Support/Flightdeck");
    std::fs::create_dir_all(&support).unwrap();
    let sibling = support.join("flightdeck.recording");
    std::fs::write(&sibling, b"untouched").unwrap();

    let (installed, files) = prepare(&options_of(&[]), Some(home.as_os_str())).unwrap();

    assert_eq!(files, support.join("recording"));
    assert_eq!(installed.reopening.unwrap().files, files);
    assert_eq!(
        installed.preferences_path,
        Some(support.join("preferences.json"))
    );
    assert_eq!(std::fs::read(sibling).unwrap(), b"untouched");
}

#[test]
fn an_agent_reopens_over_its_named_files_without_the_users_preferences() {
    // Prepare the agent with an explicit destination and check what survives closing its window.
    let options = options_of(&["--agent", "--files", "/tmp/files"]);

    let (installed, files) = prepare(&options, None).unwrap();

    assert_eq!(installed.reopening.unwrap().files, files);
    assert_eq!(installed.preferences_path, None);
}

#[test]
fn an_agent_that_takes_commands_is_the_one_a_user_has() {
    // Goal: a check of the agent's life meets the agent users have, its menu bar item included,
    // while a window started only to be driven stays out of the user's menu bar.
    // Method: prepare both with a socket and read what each reopens as.
    let agent = options_of(&["--agent", "--files", "/tmp/files", "--control", "/tmp/s"]);
    let driven = options_of(&["--files", "/tmp/files", "--control", "/tmp/s"]);

    let (agent, _) = prepare(&agent, None).unwrap();
    let (driven, _) = prepare(&driven, None).unwrap();

    assert!(!agent.reopening.unwrap().controlled);
    assert!(driven.reopening.unwrap().controlled);
}

#[test]
fn a_closed_start_reopens_over_its_named_files() {
    // Goal: an app that came back with its window closed has a window to show once the user
    // opens it again.
    // Method: prepare a closed start over named files and read what it reopens over.
    let options = options_of(&["--files", "/tmp/files", "--closed"]);

    let (installed, files) = prepare(&options, None).unwrap();

    assert_eq!(installed.reopening.unwrap().files, files);
}

#[test]
fn a_closed_start_that_takes_commands_is_the_one_a_user_has() {
    // Goal: a check of the app's return after a crash meets the app users have, its menu bar
    // item included.
    // Method: prepare a closed start with a socket and read what it reopens as.
    let options = options_of(&["--files", "/tmp/files", "--control", "/tmp/s", "--closed"]);

    let (installed, _) = prepare(&options, None).unwrap();

    assert!(!installed.reopening.unwrap().controlled);
}

#[test]
fn a_launch_on_named_files_keeps_preferences_in_the_folder_it_names() {
    // Prepare such a launch and check where it keeps them.
    let options = options_of(&["--files", "/tmp/files", "--preferences", "/tmp/kept"]);

    let (installed, _) = prepare(&options, None).unwrap();

    assert_eq!(
        installed.preferences_path,
        Some("/private/tmp/kept/preferences.json".into())
    );
}

fn options_of(arguments: &[&str]) -> Options {
    let arguments: Vec<_> = arguments
        .iter()
        .map(|&argument| argument.to_owned())
        .collect();
    Options::parse_arguments(&arguments).unwrap()
}

#[test]
fn opens_the_window_on_the_page_the_launch_named() {
    // Goal: a page named with --page reaches the window, so it opens over the page kept.
    // Method: read the start of a launch that names a page and of one that names none.
    let named =
        Options::parse_arguments(&["--page".to_owned(), "memory-dashboard".to_owned()]).unwrap();
    let unnamed = Options::parse_arguments(&[]).unwrap();

    assert_eq!(
        Some("memory-dashboard".to_owned()),
        start(&named, unused()).named_page
    );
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
    // page. The page's own tests show it draws the processor graph from them (TASK-224 AC #2).
    // Method: read the start of a launch that names files.
    let named = options_of(&["--files", "/tmp/files"]);

    let (_, files) = prepare(&named, None).unwrap();
    let started = start(&named, files);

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

    let (installed, _) = prepare(&options, None).unwrap();

    assert_eq!(installed.preferences_path, None);
    assert!(installed.reopening.is_none());
}

/// Files a test that reads only the start of a window names and never opens.
fn unused() -> std::path::PathBuf {
    std::path::PathBuf::from("/tmp/unused")
}
