//! The retention clock across a reboot (docs/recording-format.md, Retention): a clock that never
//! runs behind a second it placed, whatever the wall clock did.
use super::harness::{Mac, Process, SECOND_NS, files, recording_path, second_at};
use super::no_steps;
use crate::directory::tests::Scratch;
use crate::names::{FileName, name_parse};
use crate::second::Second;

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;

#[test]
fn a_recovery_after_the_wall_clock_went_back_and_a_reboot_stamps_no_older_than_its_seconds() {
    // Goal: a wall clock set back before a reboot leaves the clock where the last pass saved it,
    // and a minute recovered then is stamped no older than the newest second it holds, so it
    // never expires before its seconds do.
    // Method: record ten seconds and pass, so the clock is saved; record 40 seconds more, stop as
    // a crash would, set the wall clock an hour back, reboot, start, and read the stamp of the
    // recovered minute against its newest second's place.
    let scratch = Scratch::new("clock-back");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let offset_ns = process.sealer.clock().progress_ns() - mac.continuous_ns;
    let mut second = Second::new();
    for tick in 0..10 {
        second_at(&mut second, &mac, tick, 1);
        process.append(&second);
        mac.wait(1);
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    for tick in 10..50 {
        second_at(&mut second, &mac, tick, 1);
        process.append(&second);
        mac.wait(1);
    }
    let newest_place = (offset_ns + mac.continuous_ns - SECOND_NS) / SECOND_NS;
    drop(process);
    mac.step_wall(-3_600);
    mac.reboot(60);

    let restarted = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();

    let stamps: Vec<u64> = files(&path)
        .iter()
        .filter_map(|(date, name)| match name_parse(date, name) {
            Ok(FileName::Minute { stamp, .. }) => Some(stamp),
            _ => None,
        })
        .collect();
    drop(restarted);
    assert_eq!(stamps.len(), 1);
    assert!(stamps[0] >= newest_place, "{stamps:?} below {newest_place}");
}
