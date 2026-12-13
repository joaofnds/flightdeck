use super::{files, start, users_own};
use crate::performance::Options;
use crate::time_range::Range;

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
