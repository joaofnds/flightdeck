use crate::directory::tests::Scratch;
use crate::full_disk::{Disk, fill, free};
use crate::lifecycle::harness::{
    Mac, Process, files, names, open_listing, recording_path, second_at,
};
use crate::lifecycle::{OPEN_ENTRIES_MAX, Outcome, no_steps};
use crate::second::Second;

#[test]
fn a_full_volume_still_seals_the_last_part_then_waits_for_room() {
    // Goal: a full disk leaves a verified minute and does not start another without a reserve.
    // Method: fill a private image after the append, seal it and try again after freeing space.
    let disk = Disk::attached("reserve", 8).unwrap();
    let path = recording_path(disk.mount());
    let mut mac = Mac::booted_at(1_796_119_200);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 100);
    assert_eq!(process.append(&second), Outcome::Written);
    process.appender.close();
    let filler = disk.mount().join("filler");
    fill(&filler).unwrap();
    mac.wait(60);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(files(&path).len(), 1);
    assert!(open_listing(&path).is_empty());
    second_at(&mut second, &mac, 1, 100);
    assert_eq!(process.append(&second), Outcome::Paused);
    free(&filler).unwrap();
    mac.wait(60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    second_at(&mut second, &mac, 2, 100);
    assert_eq!(process.append(&second), Outcome::Written);
}

#[test]
fn a_backlog_leaves_room_for_the_sealers_temporary_file() {
    // Goal: even a stalled sealer cannot let open parts exhaust the reader's listing.
    // Method: fill every slot except one with unrelated names and then free one more.
    let scratch = Scratch::new("backlog");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(1_796_119_200);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let open = path.join("open");
    for index in 1..OPEN_ENTRIES_MAX {
        std::fs::File::create_new(open.join(index.to_string())).unwrap();
    }
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 1);

    process.append(&second);

    assert!(process.appender.paused());
    assert_eq!(names(&open).len(), OPEN_ENTRIES_MAX - 1);
    std::fs::remove_file(open.join("1")).unwrap();
    mac.wait(60);
    second_at(&mut second, &mac, 1, 1);
    assert_eq!(process.append(&second), Outcome::Written);
}
