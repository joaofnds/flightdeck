use super::*;
use crate::directory::tests::Scratch;
use crate::names::open_name;
use crate::read::apps_tests::MORNING;
use crate::read::incident::search::search;
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn quiet_ticks_contribute_no_incident_pages() {
    // Read an empty trial before and after publishing two ticks without events.
    let scratch = Scratch::new("quiet-journal");
    let root = trial(&scratch);
    let empty = read(&root).unwrap();

    quiet(&root, 1);
    quiet(&root, 2);

    assert_eq!(read(&root).unwrap(), empty);
}

#[test]
fn a_quiet_tick_alone_is_searchable() {
    // Search a trial whose only published group has no first page.
    let scratch = Scratch::new("quiet-journal-search");
    let root = trial(&scratch);
    quiet(&root, 1);

    let result = search(&root, MORNING..MORNING + 1, None, None, "cat", || false);

    let matches = result.unwrap().unwrap();
    assert!(matches.members.is_empty());
    assert!(!matches.unidentified);
    assert!(!matches.truncated);
}

#[test]
fn a_zero_count_cannot_hide_a_page() {
    // A group renamed to declare no events must still have its contents checked.
    let scratch = Scratch::new("false-quiet-journal");
    let root = trial(&scratch);
    let group = quiet(&root, 1);

    fs::write(group.join("0"), b"unclaimed").unwrap();

    assert_eq!(read(&root), Err(ReadError::Refused));
}

#[test]
fn even_a_quiet_run_must_have_every_tick() {
    // Omit the middle directory to distinguish a gap from two empty sweeps.
    let scratch = Scratch::new("missing-quiet-tick");
    let root = trial(&scratch);
    quiet(&root, 1);
    quiet(&root, 3);

    assert_eq!(read(&root), Err(ReadError::Refused));
}

#[test]
fn only_the_disposable_settings_recording_reads_trial_groups() {
    // The same missing group must fail the controlled check without
    // changing how incident searches treat an ordinary recording.
    let scratch = Scratch::new("settings-journal");
    let ordinary = scratch.0.join("recording");
    let controlled = scratch.0.join("history-trial/recording");
    for root in [&ordinary, &controlled] {
        fs::create_dir_all(root.join("open")).unwrap();
        fs::create_dir(root.join("trial-events")).unwrap();
        quiet(root, 1);
        quiet(root, 3);
    }

    assert!(read(&ordinary).is_ok());
    assert_eq!(read(&controlled), Err(ReadError::Refused));
}

fn trial(scratch: &Scratch) -> PathBuf {
    let root = scratch.0.join("files");
    fs::create_dir_all(root.join("open")).unwrap();
    fs::create_dir(root.join("trial-events")).unwrap();
    root
}

fn quiet(root: &Path, tick: u64) -> PathBuf {
    let open = open_name(MORNING / 60, [3; 16], 0);
    let name = format!("{}.{tick}.0", open.as_str());
    let group = root.join("trial-events").join(name);
    fs::create_dir(&group).unwrap();
    group
}

fn read(root: &Path) -> Result<Parts, ReadError> {
    Parts::read(root, &(MORNING..MORNING + 1), None)
}

#[test]
fn a_skipped_schedule_slot_must_identify_the_prior_sweep() {
    // Scheduled ticks 1 and 3. Only a link to the actual preceding tick is valid.
    let scratch = Scratch::new("skipped-slot");
    let root = trial(&scratch);
    quiet(&root, 1);
    let name = open_name(MORNING / 60, [3; 16], 0);
    let linked = |previous| {
        root.join("trial-events")
            .join(format!("{}.{previous}+3.0", name.as_str()))
    };
    fs::create_dir(linked(1)).unwrap();
    assert!(read(&root).is_ok());
    fs::rename(linked(1), linked(0)).unwrap();
    assert_eq!(read(&root), Err(ReadError::Refused));
}
