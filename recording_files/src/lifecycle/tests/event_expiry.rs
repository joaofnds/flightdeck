use std::path::{Path, PathBuf};

use super::{
    MORNING, Mac, Process, Scratch, minute_files, mode_set, no_steps, open_part, period_set,
    recording_path, run, seconds,
};
use crate::allocator_count::allocator_calls_in;
use crate::lifecycle::Cleanup;

// Only the names govern removal. A page may be empty after a failed write.
fn overflow(path: &Path) -> PathBuf {
    let open = open_part(path, 0);
    let part = path.join("events").join(open.file_name().unwrap());
    let group = part.join("1.0.24000");
    std::fs::create_dir_all(&group).unwrap();
    for index in 0..6 {
        std::fs::write(group.join(index.to_string()), []).unwrap();
    }
    part
}

#[test]
fn an_overflow_survives_sealing_and_expires_with_its_minute() {
    // Keep six pages across the seal, then count their unlinks and allocations at expiry.
    let scratch = Scratch::new("event-retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 120);
    seconds(&mut process, &mut mac, 1, 2, 60);
    let part = overflow(&path);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(part.join("1.0.24000/5").exists());
    assert_eq!(minute_files(&path).len(), 1);
    mac.wait(61);
    let calls = allocator_calls_in(|| {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    });

    assert_eq!(calls, 0);
    assert!(!part.exists());
    assert!(minute_files(&path).is_empty());
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 7,
            ..Cleanup::default()
        })
    );
}

#[test]
fn an_expired_open_part_loses_its_overflow_even_if_the_seal_fails() {
    // Refuse the seal by denying publication and expire the intact open file and its pages.
    let scratch = Scratch::new("open-event-retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 60);
    seconds(&mut process, &mut mac, 1, 2, 60);
    let part = overflow(&path);
    let closed = open_part(&path, 0);
    let day = path.join("2026-12-01");
    std::fs::create_dir(&day).unwrap();
    std::fs::write(day.join(".DS_Store"), []).unwrap();
    mode_set(&day, 0o500);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    mode_set(&day, 0o700);

    assert!(!part.exists());
    assert!(!closed.exists());
}

#[test]
fn a_link_cannot_redirect_cleanup_and_a_later_pass_resumes_it() {
    // Replace the last page with a link, then remove the obstruction and retry the pass.
    let scratch = Scratch::new("event-link");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 60);
    seconds(&mut process, &mut mac, 1, 2, 60);
    let part = overflow(&path);
    let outside = scratch.0.join("outside");
    std::fs::write(&outside, b"saved").unwrap();
    let last = part.join("1.0.24000/5");
    std::fs::remove_file(&last).unwrap();
    std::os::unix::fs::symlink(&outside, &last).unwrap();

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(process.sealer.cleanup().unwrap().failed);
    assert!(last.is_symlink());
    assert_eq!(minute_files(&path).len(), 1);
    std::fs::remove_file(&last).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(std::fs::read(outside).unwrap(), b"saved");
    assert!(!part.exists());
    assert!(minute_files(&path).is_empty());
}

#[test]
fn losing_the_final_tick_isolates_its_overflow_and_keeps_the_prefix() {
    // Tear only the second tick after its event pages have been published.
    let scratch = Scratch::new("torn-event-retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 1, 2, 1);
    let part = overflow(&path);
    std::fs::rename(part.join("1.0.24000"), part.join("2.0.24000")).unwrap();
    drop(process);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(open_part(&path, 0))
        .unwrap();
    file.set_len(file.metadata().unwrap().len() - 1).unwrap();
    drop(file);

    let _next = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
    assert_eq!(super::read_seconds(&path, &|_| false).len(), 1);
    assert!(!part.exists());
    assert_eq!(super::names(&path.join("events")).len(), 1);
}

#[test]
fn an_unrecoverable_header_keeps_the_overflow_as_dated_evidence() {
    // Corrupt the only sample, restart, and advance beyond the evidence retention period.
    let scratch = Scratch::new("damaged-event-retention");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    period_set(&path, 60);
    seconds(&mut process, &mut mac, 1, 1, 1);
    let part = overflow(&path);
    drop(process);
    std::fs::write(open_part(&path, 0), b"torn").unwrap();

    let mut next = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
    let events = path.join("events");
    assert!(!part.exists());
    assert_eq!(super::names(&events).len(), 1);
    mac.wait(61);
    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(super::names(&events).is_empty());
    assert!(super::names(&path.join("damaged")).is_empty());
}
