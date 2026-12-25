use std::os::unix::fs::MetadataExt;

use super::{settings_space_bytes, settings_space_read, settings_space_text};
use crate::live_projection::files_projection::tests::recording_path;

#[test]
fn the_room_a_recording_takes_counts_the_files_of_its_folder_and_of_each_day() {
    // Goal: Settings gives the room the whole recording takes, not that of its newest day.
    // Method: write a file in a folder and one in each of two days in it, and compare the room
    // read with what `stat` gives the three.
    let recording = recording_path("settings-space");
    let files = ["period", "2026-12-24/a.minute", "2026-12-25/b.minute"];
    let mut expected = 0;
    for (index, name) in files.into_iter().enumerate() {
        let path = recording.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![1; 10_000 * (index + 1)]).unwrap();
        expected += std::fs::metadata(&path).unwrap().blocks() * 512;
    }

    let bytes = settings_space_bytes(&recording);

    assert!(expected > 60_000);
    assert_eq!(bytes.unwrap(), expected);
}

#[test]
fn a_recording_not_started_yet_takes_no_room() {
    let recording = recording_path("settings-space-none");

    assert_eq!(settings_space_bytes(&recording).unwrap(), 0);
}

#[test]
fn a_folder_that_does_not_read_gives_no_reading_instead_of_a_zero() {
    // Goal: a refused read never looks like an empty recording.
    // Method: read a file where the recording's folder should be.
    let recording = recording_path("settings-space-refused");
    std::fs::create_dir_all(recording.parent().unwrap()).unwrap();
    std::fs::write(&recording, "no folder").unwrap();

    let read = settings_space_read(settings_space_bytes(&recording));

    assert_eq!(read.stated().as_deref(), Some("No reading"));
    std::fs::remove_file(&recording).unwrap();
}

#[test]
fn the_room_reads_in_the_units_disks_are_sold_in() {
    assert_eq!(settings_space_text(1_640_000_000), "1.6 GB");
}
