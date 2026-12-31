use crate::directory::tests::Scratch;
use crate::full_disk::{Disk, fill, free};
use crate::lifecycle::harness::{
    Mac, Process, files, names, open_listing, recording_path, second_at,
};
use crate::lifecycle::{OPEN_ENTRIES_MAX, Outcome, no_steps};
use crate::second::{PROCESS_READINGS, Second, Usage};

#[test]
fn an_invalid_reserve_pauses_recording_without_reporting_a_full_disk() {
    // Goal: a damaged reserve has a distinct pause reason and can be repaired.
    // Method: restart with an oversized file, then remove it and run another pass.
    let scratch = Scratch::new("oversized");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(1_796_119_200);
    drop(Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap());
    let reserve = path.join("reserve");
    let file = std::fs::File::options().write(true).open(&reserve).unwrap();
    file.set_len((1 << 20) + 1).unwrap();
    drop(file);
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 1);

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    let outcome = process.append(&second);

    assert!(process.appender.paused());
    assert_eq!(outcome, Outcome::ReserveUnavailable);
    std::fs::remove_file(reserve).unwrap();
    mac.wait(60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    second_at(&mut second, &mac, 1, 1);
    assert_eq!(process.append(&second), Outcome::Written);
}

#[test]
fn a_sparse_reserve_does_not_count_as_space_for_a_seal() {
    // Goal: a previous interruption cannot leave the recorder trusting a hole.
    // Method: restart with a reserve of the right length but no allocated blocks.
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("sparse");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(1_796_119_200);
    drop(Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap());
    let reserve = path.join("reserve");
    let file = std::fs::File::options().write(true).open(&reserve).unwrap();
    file.set_len(0).unwrap();
    file.set_len(1 << 20).unwrap();
    drop(file);

    let _process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();

    assert!(std::fs::metadata(reserve).unwrap().blocks() * 512 >= 1 << 20);
}

#[test]
fn a_large_last_minute_can_seal_on_a_full_volume() {
    // Goal: the initial reserve alone cannot accommodate a large minute.
    // Method: append high entropy readings, fill the volume and check the published size.
    let disk = Disk::attached("large", 32).unwrap();
    let path = recording_path(disk.mount());
    let mut mac = Mac::booted_at(1_796_119_200);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let mut random = 1_u64;
    for tick in 0..20 {
        second_at(&mut second, &mac, tick, 2_000);
        for row in &mut second.processes {
            let mut values = [0; PROCESS_READINGS];
            for value in &mut values {
                random = random
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                *value = i64::try_from(random >> 48).unwrap();
            }
            row.usage = Usage::read(values);
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    process.appender.close();
    let input = path.join("open").join(&open_listing(&path)[0].0);
    let open_bytes = std::fs::metadata(input).unwrap().len();
    fill(&disk.mount().join("filler")).unwrap();

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let minutes = files(&path);
    assert_eq!(minutes.len(), 1);
    let minute = path.join(&minutes[0].0).join(&minutes[0].1);
    let minute_bytes = std::fs::metadata(minute).unwrap().len();
    eprintln!("Open bytes {open_bytes}, minute bytes {minute_bytes}");
    assert!(minute_bytes > 1 << 20);
    assert!(open_listing(&path).is_empty());
}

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

#[test]
fn a_sealer_is_awaited_from_a_pause_until_the_appends_resume() {
    // Goal: the deletions that make room come after a pass's seals, so those rest no more.
    // Method: pause at a reserve the sealer could not keep, restore it, and append a minute later.
    let scratch = Scratch::new("awaited-paused");
    let mut mac = Mac::booted_at(1_796_119_200);
    let path = recording_path(&scratch.0);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let shared = std::sync::Arc::clone(&process.appender.shared);
    let mut second = Second::new();
    let mut awaited_after = |tick, reserve: Option<std::io::ErrorKind>| {
        shared.reserve.report(reserve);
        second_at(&mut second, &mac, tick, 1);
        process.append(&second);
        shared.reserve.report(None);
        mac.wait(60);
        shared.sealer_awaited()
    };

    let recording = awaited_after(0, None);
    let paused = awaited_after(1, Some(std::io::ErrorKind::StorageFull));
    let resumed = awaited_after(2, None);

    assert_eq!([recording, paused, resumed], [false, true, false]);
}

#[test]
fn a_sealer_is_awaited_once_its_run_ends() {
    // Goal: a stop waits for a pass, so its seals rest no more. Method: end a run that records.
    let scratch = Scratch::new("awaited-ended");
    let mac = Mac::booted_at(1_796_119_200);
    let path = recording_path(&scratch.0);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 1);
    process.append(&second);
    assert!(!process.appender.shared.sealer_awaited());

    process.appender.end();

    assert!(process.appender.shared.sealer_awaited());
}
