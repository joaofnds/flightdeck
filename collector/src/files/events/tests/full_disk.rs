use super::recorder::Recorder;
use super::*;
use recording_files::full_disk::{Disk, fill, free};
use std::path::PathBuf;

/// A recording on a disk of its own, with the file that fills the disk. The disk comes first, so it
/// detaches last, once nothing holds a file on it.
fn attached(label: &str) -> (Disk, PathBuf, Recorder) {
    let disk = Disk::attached(label, 8).unwrap();
    let recorder = Recorder::start(&disk.mount().join("recording"));
    let filler = disk.mount().join("filler");
    (disk, filler, recorder)
}

#[test]
fn a_paused_tick_passes_the_events_a_full_disk_refuses() {
    // Goal: a burst while the disk is full never ends the recording, which waits for room.
    // Method: fill the disk for a tick's second and third blocks, free it before the tick ends,
    // so its pages would fit, and read back the next tick, two of whose blocks wait on the disk.
    let (_disk, filler, mut recorder) = attached("events-paused");
    fill(&filler).unwrap();
    recorder.send(3);
    free(&filler).unwrap();
    recorder.end_paused().unwrap();
    let groups = recorder.groups();
    recorder.send(3);

    let saved = recorder.end_saved().unwrap();

    assert_eq!(groups, 0);
    recorder.check(saved, 3, 3);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_saved_tick_loses_its_own_journal_alone_to_a_full_disk() {
    // Goal: a tick whose pages do not fit leaves none behind, and the next tick saves its own.
    // Method: end a tick with its sample on a full disk, look for what it left, then free the
    // disk and read back the next tick.
    let (_disk, filler, mut recorder) = attached("events-saved");
    recorder.send(1);
    fill(&filler).unwrap();

    recorder.end_saved().unwrap();

    assert_eq!(recorder.groups(), 0);
    free(&filler).unwrap();
    recorder.send(1);
    let saved = recorder.end_saved().unwrap();
    recorder.check(saved, 1, 1);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_burst_refused_part_of_the_way_gives_its_room_back_at_once() {
    // Goal: the samples of the ticks that follow find the room of pages no group will hold.
    // Method: save the first pages of a burst, fill the disk, and at the next tick wait for those
    // pages to go while most of the burst is still to come.
    let (_disk, filler, mut recorder) = attached("events-partway");
    recorder.send(2 * BURST_TICKS);
    recorder.queue_saved().unwrap();
    recorder.queue_unsaved().unwrap();
    recorder.wait_for_staged(|pages| pages == 2);
    fill(&filler).unwrap();

    recorder.queue_unsaved().unwrap();

    recorder.wait_for_staged(|pages| pages == 0);
    assert_eq!(recorder.groups(), 0);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_saved_tick_whose_burst_had_no_room_to_wait_keeps_no_part_of_its_journal() {
    // Goal: a journal never shows a tick with a block of its events missing.
    // Method: refuse the second of three blocks, free the disk before the tick ends, so the
    // pages themselves would fit, and look for a group.
    let (_disk, filler, mut recorder) = attached("events-hole");
    fill(&filler).unwrap();
    recorder.send(2);
    free(&filler).unwrap();
    recorder.send(1);

    recorder.end_saved().unwrap();

    assert_eq!(recorder.groups(), 0);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_journal_refused_for_another_reason_ends_the_writer() {
    // Goal: a full disk alone is survived, since any other refusal means the journal's folder is
    // not what the writer left there.
    // Method: put a folder under the name the tick's group needs first.
    let (_disk, _, mut recorder) = attached("events-refused");
    std::fs::create_dir(recorder.events().join("pending")).unwrap();
    recorder.send(1);

    recorder.end_saved().unwrap_err();

    let ended = recorder.writer.finish().unwrap_err();
    assert_eq!(ended.kind(), io::ErrorKind::AlreadyExists);
}

#[test]
fn a_paused_tick_writes_no_journal_though_its_pages_would_fit() {
    // Goal: a tick with no sample leaves no pages, which would belong to nothing.
    // Method: end a tick whose sample was not saved on a disk with room, and look for a group.
    let (_disk, _, mut recorder) = attached("events-unsaved");
    recorder.send(1);

    recorder.end_paused().unwrap();

    assert_eq!(recorder.groups(), 0);
    recorder.writer.finish().unwrap();
}
