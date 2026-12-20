//! The retention clock across a reboot (docs/recording-format.md, Retention): a clock that never
//! runs behind a second it placed, whatever the wall clock did.
use std::path::{Path, PathBuf};

use super::harness::{
    Mac, Process, SECOND_NS, files, open_listing, period_set, read_seconds, recording_path,
    second_at,
};
use super::{Crash, DAY_ENTRIES_MAX, Failure, Notice, PassStep, Step, no_steps};
use crate::directory::Directory;
use crate::directory::tests::Scratch;
use crate::names::{FileName, date_name, name_parse};
use crate::read::{Points, Reader, retained_window};
use crate::second::Second;

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;

fn one_tick(path: &Path, mac: &Mac, run: [u8; 16], tick: u64) -> Process {
    let mut process = Process::start(path, mac, run, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, mac, tick, 1);
    assert_eq!(process.append(&second), super::Outcome::Written);
    process
}

fn seal_one(path: &Path, mac: &Mac) {
    let mut process = one_tick(path, mac, [1; 16], 1);
    process.appender.end();
    process
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();
}

#[test]
fn a_period_shortened_after_restart_uses_the_recovered_clock_before_the_first_pass() {
    // Let Settings shorten the period while the reader still has the previous run cached.
    let scratch = Scratch::new("clock-settings");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let recorded = mac.wall_ns / SECOND_NS;
    seal_one(&path, &mac);
    period_set(&path, 600);
    mac.wait(230);
    let _process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let mut points = Points::new(&[]);
    let range = recorded..recorded + 1;
    reader
        .read_seconds(&path, range.clone(), &mut points)
        .unwrap();
    assert_eq!(points.count(), 1);

    period_set(&path, 60);
    reader.read_seconds(&path, range, &mut points).unwrap();

    assert_eq!(points.count(), 0);
    assert_eq!(retained_window(&path).unwrap(), Some((60, recorded + 170)));
    assert_eq!(files(&path).len(), 1);
}

#[test]
fn a_refused_startup_clock_write_leaves_the_last_cutoff_until_the_next_pass() {
    // Refuse the replacement at startup, then let the next seal publish and clean up.
    let scratch = Scratch::new("clock-start");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    seal_one(&path, &mac);
    period_set(&path, 60);
    let before = retained_window(&path).unwrap();
    std::fs::create_dir(path.join(".clock.tmp")).unwrap();
    mac.wait(230);

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();

    let mut notices = Vec::new();
    process.sealer.notices(|notice| notices.push(notice));
    assert!(notices.iter().any(|notice| matches!(
        notice,
        Notice::Failed {
            step: PassStep::ClockWrite,
            ..
        }
    )));
    assert_eq!(retained_window(&path).unwrap(), before);
    assert_eq!(files(&path).len(), 1);
    std::fs::remove_dir(path.join(".clock.tmp")).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(
        retained_window(&path).unwrap(),
        Some((60, mac.wall_ns / SECOND_NS - 60))
    );
    assert!(files(&path).is_empty());
}

#[test]
fn a_wall_clock_correction_cannot_erase_history_when_the_saved_clock_is_damaged() {
    // Goal: a damaged clock gives no evidence that the recording is a week old.
    // Method: leave an empty later day and a truncated clock beside a sealed reading.
    let scratch = Scratch::new("clock-damaged");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    seal_one(&path, &mac);
    std::fs::write(path.join("clock"), b"cut").unwrap();
    Directory::open(&path)
        .unwrap()
        .make_directory(&date_name(MORNING / 86_400 + 1))
        .unwrap();
    mac.step_wall(7 * 86_400);
    mac.reboot(0);

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(read_seconds(&path, &|_| false).len(), 1);
}

#[test]
fn losing_the_clock_and_a_day_listing_cannot_make_a_week_pass() {
    // Fail the listing of the only sealed minute. A retry can establish its age.
    let scratch = Scratch::new("clock-unlisted");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    seal_one(&path, &mac);
    std::fs::remove_file(path.join("clock")).unwrap();
    mac.step_wall(7 * 86_400);
    mac.reboot(0);
    crate::directory::FAIL_LIST_AFTER.set((DAY_ENTRIES_MAX, 0));

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(crate::directory::FAIL_LIST_AFTER.get(), (0, 0));
    assert_eq!(read_seconds(&path, &|_| false).len(), 1);
}

#[test]
fn a_lost_clock_still_counts_the_time_since_a_minute_in_this_boot() {
    // The sealed minute knows the continuous clock even when wall time went back.
    let scratch = Scratch::new("clock-minute");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    seal_one(&path, &mac);
    period_set(&path, 60);
    std::fs::remove_file(path.join("clock")).unwrap();
    mac.step_wall(-86_400);
    mac.wait(61);

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(read_seconds(&path, &|_| false).is_empty());
}

#[test]
fn a_misnamed_minute_or_day_cannot_set_a_lost_clock() {
    // Neither a genuine minute copied under a new stamp nor a summary name
    // is evidence that the checked minute expired.
    let scratch = Scratch::new("clock-name");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    seal_one(&path, &mac);
    std::fs::remove_file(path.join("clock")).unwrap();
    let (date, minute) = files(&path).pop().unwrap();
    let day = path.join(date);
    let fake = crate::names::minute_name(MORNING / 60 + 1, [1; 16], 0, 1_900_000_000);
    std::fs::copy(day.join(minute), day.join(fake.as_str())).unwrap();
    std::fs::write(day.join("day-2000000000.day"), []).unwrap();

    let process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();

    assert_eq!(process.sealer.clock().stamp(), MORNING + 60);
}

#[test]
fn a_last_seal_past_the_saved_clock_ages_from_the_start_of_the_next_boot() {
    // Interrupt shutdown between removal of the open file and publication of the clock.
    let scratch = Scratch::new("clock-stop");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    period_set(&path, 60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    mac.wait(40);
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    process.append(&second);
    process.appender.end();
    let stopped = process.sealer.pass_last(&mac.reading(), &mut |step| {
        if step == Step::OpenDeleted {
            Err(Crash)
        } else {
            Ok(())
        }
    });
    assert!(stopped.is_err());
    drop(process);
    mac.reboot(0);
    mac.wait(31);

    let mut restarted = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();

    assert!(read_seconds(&path, &|_| false).is_empty());
}

/// Keep the original file outside the recording until the test restores it.
struct HiddenPart {
    source: PathBuf,
    held: PathBuf,
}

impl HiddenPart {
    fn hide(path: &Path) -> Self {
        let source = path.join("open").join(&open_listing(path)[0].0);
        let held = path.with_file_name("held");
        std::fs::rename(&source, &held).unwrap();
        std::fs::create_dir(&source).unwrap();
        Self { source, held }
    }

    fn restore(self) {
        std::fs::remove_dir(&self.source).unwrap();
        std::fs::rename(self.held, self.source).unwrap();
    }
}

/// Lose the clock and leave the recording's only open part unreadable.
fn unreadable_part(path: &Path, mac: &Mac) -> HiddenPart {
    drop(one_tick(path, mac, [1; 16], 1));
    std::fs::remove_file(path.join("clock")).unwrap();
    HiddenPart::hide(path)
}

fn assert_only_second(path: &Path, now: u64) {
    let mut points = Points::new(&[]);
    Reader::new()
        .read_seconds(path, MORNING..now + 1, &mut points)
        .unwrap();
    assert_eq!(points.count(), 1);
    assert_eq!(points.wall_second(0), now);
}

#[test]
fn an_unreadable_part_can_still_date_the_recording_on_the_next_start() {
    // Fail to recover the only timestamp, then restore it on the same boot.
    let scratch = Scratch::new("clock-unknown");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let old = unreadable_part(&path, &mac);
    period_set(&path, 60);
    let failed = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    assert_eq!(failed.sealer.seals_dropped(), 1);
    assert!(!path.join("clock").try_exists().unwrap());
    drop(failed);
    mac.wait(230);
    old.restore();

    let mut restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();

    assert!(files(&path).is_empty());
}

#[test]
fn a_restored_part_cannot_hide_a_newer_minute_that_outlived_its_clock_write() {
    // The new minute is the only evidence of the time used for this boot.
    let scratch = Scratch::new("clock-fresh");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let old = unreadable_part(&path, &mac);
    period_set(&path, 60);
    mac.wait(230);
    let mut fresh = one_tick(&path, &mac, [2; 16], 2);
    fresh.appender.end();
    std::fs::create_dir(path.join(".clock.tmp")).unwrap();
    fresh
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();
    drop(fresh);
    std::fs::remove_dir(path.join(".clock.tmp")).unwrap();
    assert!(!path.join("clock").try_exists().unwrap());
    old.restore();

    let _restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();

    let now = mac.wall_ns / SECOND_NS;
    assert_only_second(&path, now);
}

#[test]
fn two_open_runs_from_one_boot_share_their_age_in_either_recovery_order() {
    // Reverse the order of the two runs, then repeat across a reboot. Only the new tick fits.
    for (fresh_run, reboot) in [
        ([0; 16], false),
        ([2; 16], false),
        ([0; 16], true),
        ([2; 16], true),
    ] {
        let scratch = Scratch::new("clock-order");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING);
        let old = unreadable_part(&path, &mac);
        period_set(&path, 60);
        mac.wait(230);
        drop(one_tick(&path, &mac, fresh_run, 2));
        old.restore();
        if reboot {
            mac.reboot(0);
        }

        let mut restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();
        restarted
            .sealer
            .pass(&mac.reading(), &mut no_steps)
            .unwrap();

        let kept = read_seconds(&path, &|_| false);
        assert_eq!(
            kept.keys().copied().collect::<Vec<_>>(),
            [(fresh_run, 0, 2)]
        );
    }
}

#[test]
fn a_restored_minute_keeps_the_same_first_tick_at_a_fractional_cutoff() {
    // The two ticks have different fractions of a second. Rounding the last
    // tick down must not put the first one on the far side of the cutoff.
    let scratch = Scratch::new("clock-subsecond");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut old = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for (tick, elapsed_ns) in [(1, 300_000_000), (2, 1_500_000_000)] {
        mac.continuous_ns += elapsed_ns;
        mac.wall_ns += elapsed_ns;
        second_at(&mut second, &mac, tick, 1);
        old.append(&second);
    }
    drop(old);
    std::fs::remove_file(path.join("clock")).unwrap();
    let old = HiddenPart::hide(&path);
    period_set(&path, 60);
    mac.wait(58);
    mac.continuous_ns += 200_000_000;
    mac.wall_ns += 200_000_000;
    let mut fresh = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    fresh.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(fresh);
    old.restore();
    let mut points = Points::new(&[]);
    let range = MORNING + 60..MORNING + 62;
    Reader::new()
        .read_seconds(&path, range.clone(), &mut points)
        .unwrap();
    assert_eq!(points.count(), 2);

    let _restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();
    Reader::new()
        .read_seconds(&path, range, &mut points)
        .unwrap();

    assert_eq!(points.count(), 2);
}

#[test]
fn a_part_restored_after_a_fresh_seal_cannot_expire_the_fresh_tick_on_reboot() {
    // Recover the old file on either side of the reboot and check both the reader and cleanup.
    for recover_before_reboot in [true, false] {
        check_restored_part(recover_before_reboot);
    }
}

fn check_restored_part(recover_before_reboot: bool) {
    // Both runs share a boot, but the second had to start without the first one's clock.
    let scratch = Scratch::new("clock-restored");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let old = unreadable_part(&path, &mac);
    period_set(&path, 60);
    mac.wait(230);
    let mut fresh = one_tick(&path, &mac, [2; 16], 2);
    fresh.appender.end();
    fresh
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();
    drop(fresh);
    old.restore();
    let now = mac.wall_ns / SECOND_NS;
    assert_only_second(&path, now);
    if recover_before_reboot {
        drop(Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap());
    }

    mac.reboot(0);
    let mut restarted = Process::start(&path, &mac, [4; 16], &mut no_steps).unwrap();
    assert_only_second(&path, now);
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();

    let kept = read_seconds(&path, &|_| false);
    assert_eq!(kept.keys().copied().collect::<Vec<_>>(), [([2; 16], 0, 2)]);
}

#[test]
fn a_restored_part_from_two_boots_ago_cannot_expire_a_fresh_minute() {
    // Hide the old part for one boot. The fresh recorder has no clock to resume.
    let scratch = Scratch::new("clock-deferred");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let old = unreadable_part(&path, &mac);
    mac.reboot(0);
    let mut fresh = one_tick(&path, &mac, [2; 16], 2);
    assert_eq!(fresh.sealer.clock().progress_ns(), mac.continuous_ns);
    fresh.appender.end();
    fresh
        .sealer
        .pass_last(&mac.reading(), &mut no_steps)
        .unwrap();
    drop(fresh);
    old.restore();
    mac.reboot(0);

    let mut restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();

    assert!(read_seconds(&path, &|_| false).contains_key(&([2; 16], 0, 2)));
}

#[test]
fn a_lost_clock_resumes_from_the_latest_reading_even_in_an_earlier_day() {
    // Step the wall clock back between readings. Recover the second both sealed and open.
    for sealed in [true, false] {
        let scratch = Scratch::new("clock-moved");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING);
        seal_one(&path, &mac);
        period_set(&path, 60);
        mac.wait(50);
        mac.step_wall(-86_400);
        let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        process.append(&second);
        if sealed {
            process.appender.end();
            process
                .sealer
                .pass_last(&mac.reading(), &mut no_steps)
                .unwrap();
        }
        drop(process);
        std::fs::remove_file(path.join("clock")).unwrap();

        let mut restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();
        mac.wait(60);
        restarted
            .sealer
            .pass(&mac.reading(), &mut no_steps)
            .unwrap();

        let kept = read_seconds(&path, &|_| false);
        assert_eq!(kept.keys().copied().collect::<Vec<_>>(), [([2; 16], 0, 1)]);
    }
}

#[test]
fn an_open_tick_does_not_gain_another_minute_at_reboot() {
    // Stay on the new boot past the configured minute before restarting the recorder.
    let scratch = Scratch::new("clock-open");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    period_set(&path, 60);
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    process.append(&second);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(process);
    assert_eq!(open_listing(&path).len(), 1);
    mac.reboot(0);
    mac.wait(90);

    let mut restarted = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();

    assert!(read_seconds(&path, &|_| false).is_empty());
}

#[test]
fn a_week_forward_on_reboot_cannot_erase_the_last_day_of_readings() {
    // Goal: a wall clock correction cannot spend the retention period.
    // Method: seal one reading, restart a week ahead and check the file on the first pass,
    // at exactly one day of continuous time and one second later.
    let scratch = Scratch::new("clock-ahead");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    seal_one(&path, &mac);
    let recorded = read_seconds(&path, &|_| false);
    assert_eq!(recorded.len(), 1);

    mac.step_wall(7 * 86_400);
    mac.reboot(0);
    let mut restarted = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(read_seconds(&path, &|_| false), recorded);

    mac.wait(86_400 - mac.continuous_ns / SECOND_NS);
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(read_seconds(&path, &|_| false), recorded);
    mac.wait(1);
    restarted
        .sealer
        .pass(&mac.reading(), &mut no_steps)
        .unwrap();
    assert!(read_seconds(&path, &|_| false).is_empty());
}

/// Save the clock after ten seconds. Lose the recorder forty seconds later,
/// then reboot with the wall clock an hour behind.
fn restart_with_a_lagging_clock(path: &Path) -> (Mac, u64) {
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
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
    (mac, newest_place)
}

#[test]
fn a_failed_clock_write_can_be_rebuilt_from_the_sealed_minute() {
    // The durable minute is all the next restart has after the clock write fails.
    let scratch = Scratch::new("clock-unwritable");
    let path = recording_path(&scratch.0);
    let (mut mac, newest) = restart_with_a_lagging_clock(&path);
    std::fs::create_dir(path.join(".clock.tmp")).unwrap();

    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut notices = Vec::new();
    process.sealer.notices(|notice| notices.push(notice));
    assert!(notices.iter().any(|notice| matches!(
        notice,
        Notice::Failed {
            step: PassStep::ClockWrite,
            ..
        }
    )));
    drop(process);
    assert!(open_listing(&path).is_empty());
    std::fs::remove_dir(path.join(".clock.tmp")).unwrap();
    mac.wait(3);
    let restarted = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();

    assert_eq!(
        restarted.sealer.clock().stamp(),
        newest + mac.continuous_ns / SECOND_NS
    );
    assert!(open_listing(&path).is_empty());
    assert_eq!(read_seconds(&path, &|_| false).len(), 50);
}

#[test]
fn the_clock_correction_survives_a_crash_just_after_the_open_part_is_deleted() {
    // Restart before the first normal pass can save anything.
    let scratch = Scratch::new("clock-back");
    let path = recording_path(&scratch.0);
    let (mut mac, newest_place) = restart_with_a_lagging_clock(&path);

    let crash = Process::start(&path, &mac, [2; 16], &mut |step| {
        if step == Step::OpenDeleted {
            return Err(Crash);
        }
        Ok(())
    });
    assert!(matches!(crash, Err(Failure::Crash)));

    let stamps: Vec<u64> = files(&path)
        .iter()
        .filter_map(|(date, name)| match name_parse(date, name) {
            Ok(FileName::Minute { stamp, .. }) => Some(stamp),
            _ => None,
        })
        .collect();
    assert_eq!(stamps.len(), 1);
    assert_eq!(stamps[0], newest_place);
    mac.wait(3);

    let again = Process::start(&path, &mac, [3; 16], &mut no_steps).unwrap();
    assert_eq!(
        again.sealer.clock().stamp(),
        newest_place + mac.continuous_ns / SECOND_NS
    );
}
