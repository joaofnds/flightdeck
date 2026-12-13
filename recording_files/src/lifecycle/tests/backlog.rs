use super::{
    MORNING, Mac, Process, mode_set, no_steps, notices_of, open_part, recording_path, run, seconds,
};
use crate::directory::tests::Scratch;
use crate::lifecycle::Notice;
use crate::lifecycle::harness::read_seconds;

#[test]
fn a_fourth_failed_seal_recovers_without_another_restart() {
    // Goal: a previous run can recover while its successor records the same part number.
    // Method: fail three normal passes and startup, restore access and run two more passes.
    let scratch = Scratch::new("backoff");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut first = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut first, &mut mac, 0, 4, 20);
    let closed = open_part(&path, 0);
    mode_set(&closed, 0o000);
    for _ in 0..3 {
        first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        mac.wait(60);
    }
    assert_eq!(first.sealer.seals_dropped(), 1);
    drop(first);
    let mut next = Process::start(&path, &mac, run(2), &mut no_steps).unwrap();
    assert_eq!(next.sealer.seals_dropped(), 1);
    mode_set(&closed, 0o600);
    seconds(&mut next, &mut mac, 0, 2, 60);

    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(closed.exists());
    mac.wait(60);
    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(!closed.exists());
    let saved = read_seconds(&path, &|_| false);
    assert_eq!(saved.len(), 6);
    assert!(saved.values().all(|count| *count == 1));
    assert!(!notices_of(&mut next).contains(&Notice::OpenFileMisnamed));
}
