use super::{
    MORNING, Mac, Process, mode_set, no_steps, notices_of, open_part, recording_path, run, seconds,
};
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::read_seconds;
use crate::lifecycle::{Cleanup, Notice};

#[test]
fn a_renamed_minute_counts_only_once_its_directory_is_synced() {
    // Goal: a visible minute can still be lost before the directory sync.
    // Method: interrupt one pass after rename and the next after sync but before cleanup.
    let scratch = Scratch::new("sealed-tick");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 4, 20);

    let mut stop_after = |at| {
        let interrupted = process.sealer.pass(&mac.reading(), &mut |step| {
            if step == at {
                return Err(super::Crash);
            }
            Ok(())
        });
        assert!(interrupted.is_err());
        process.sealer.sealed_tick()
    };

    assert_eq!(stop_after(super::Step::MinuteRenamed), 0);
    assert_eq!(stop_after(super::Step::MinuteDirectorySynced), 2);
}

#[test]
fn sealing_an_older_part_late_keeps_the_highest_durable_tick() {
    // Goal: a retry cannot move the reported tick backwards.
    // Method: make the first part unreadable while the second seals, then retry it.
    let scratch = Scratch::new("seal-order");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 7, 20);
    let first = open_part(&path, 0);
    mode_set(&first, 0o000);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(process.sealer.sealed_tick(), 5);
    mode_set(&first, 0o600);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(!first.exists());
    assert_eq!(process.sealer.sealed_tick(), 5);
}

#[test]
fn an_unpublished_cutoff_never_authorizes_cleanup() {
    // Goal: a reader and the remover use the same published clock after sleep.
    // Method: block clock replacement and unblock it on the next pass.
    let scratch = Scratch::new("expiry-unpublished");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 3, 60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let before = super::files(&path);
    assert_eq!(before.len(), 2);
    std::fs::create_dir(path.join(".clock.tmp")).unwrap();
    mac.wait(86_401);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(
        before
            .iter()
            .all(|(date, name)| path.join(date).join(name).exists())
    );
    assert!(notices_of(&mut process).iter().any(|notice| matches!(
        notice,
        Notice::Failed {
            step: crate::lifecycle::PassStep::ClockWrite,
            ..
        }
    )));
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            failed: true,
            incomplete: true,
            ..Cleanup::default()
        })
    );
    std::fs::remove_dir(path.join(".clock.tmp")).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(!process.sealer.cleanup().unwrap().failed);
    assert!(
        before
            .iter()
            .all(|(date, name)| !path.join(date).join(name).exists())
    );
}

#[test]
fn the_oldest_unattempted_part_has_an_age() {
    // Goal: report the time waiting even when all attempted seals succeeded.
    // Method: close one part beyond the pass limit, then wait a further minute.
    let scratch = Scratch::new("backlog-age");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 63, 60);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(notices_of(&mut process).contains(&Notice::SealBacklog {
        count: 1,
        oldest_seconds: 120,
    }));
    assert_eq!(process.sealer.backlog_age_seconds(), Some(120));
    assert!(notices_of(&mut process).is_empty());
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(process.sealer.backlog_age_seconds(), None);
}

#[test]
fn interrupted_cleanup_leaves_the_new_cutoff_visible() {
    // Goal: a reader arriving between unlinks sees no expired sample.
    // Method: stop the first pass after a long sleep at the first deletion.
    use crate::lines::Line;
    use crate::read::{Points, Reader};

    let scratch = Scratch::new("expiry-crash");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    seconds(&mut process, &mut mac, 0, 3, 60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    let range = MORNING..MORNING + 180;
    reader
        .read_seconds(&path, range.clone(), &mut points)
        .unwrap();
    assert_eq!(points.count(), 2);
    super::period_set(&path, 180);
    mac.wait(240);
    mac.step_wall(-86_400);

    let before = process.sealer.cleanup();
    let interrupted = process.sealer.pass(&mac.reading(), &mut |step| {
        if step == super::Step::RetentionDeleted {
            return Err(super::Crash);
        }
        Ok(())
    });

    assert!(interrupted.is_err());
    assert_eq!(process.sealer.cleanup(), before);
    reader.read_seconds(&path, range, &mut points).unwrap();
    assert_eq!(points.count(), 0);
}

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
    assert_eq!(next.sealer.sealed_tick(), 0);
    assert!(next.sealer.has_deferred_seals());
    mode_set(&closed, 0o600);
    seconds(&mut next, &mut mac, 0, 2, 60);

    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(closed.exists());
    let calls = crate::allocator_count::allocator_calls_in(|| {
        assert!(next.sealer.has_deferred_seals());
        assert_eq!(next.sealer.backlog_age_seconds(), Some(120));
        assert_eq!(next.sealer.sealed_tick(), 0);
    });
    assert_eq!(calls, 0);
    mac.wait(60);
    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(!closed.exists());
    assert!(!next.sealer.has_deferred_seals());
    assert_eq!(next.sealer.backlog_age_seconds(), None);
    assert_eq!(next.sealer.sealed_tick(), 0);
    let saved = read_seconds(&path, &|_| false);
    assert_eq!(saved.len(), 6);
    assert!(saved.values().all(|count| *count == 1));
    assert!(!notices_of(&mut next).contains(&Notice::OpenFileMisnamed));
}

#[test]
fn an_expired_closed_part_leaves_even_while_its_day_refuses_renames() {
    // Goal: a lone intact open part survives a failed seal only while its period keeps it.
    // Method: block publication, damage the policy, step the wall back and restore a short period.
    let scratch = Scratch::new("expiry");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let day = path.join("2026-12-01");
    std::fs::create_dir(&day).unwrap();
    std::fs::write(day.join(".DS_Store"), []).unwrap();
    mode_set(&day, 0o500);
    seconds(&mut process, &mut mac, 0, 4, 20);
    let closed = open_part(&path, 0);
    let current = open_part(&path, 1);
    super::period_set(&path, 60);
    mac.wait(20);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let kept_at_cutoff = closed.exists();
    mac.wait(1);
    mac.step_wall(-86_400);
    std::fs::write(path.join("period"), b"broken").unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let kept_without_period = closed.exists();
    let notices = notices_of(&mut process);
    let deferred = process.sealer.cleanup();

    super::period_set(&path, 60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    mode_set(&day, 0o700);
    assert!(kept_at_cutoff);
    assert!(kept_without_period);
    assert!(notices.iter().any(|n| matches!(n, Notice::PeriodUnread(_))));
    assert_eq!(
        deferred,
        Some(Cleanup {
            failed: true,
            incomplete: true,
            ..Cleanup::default()
        })
    );
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 1,
            ..Cleanup::default()
        })
    );
    assert!(!closed.exists());
    assert!(current.exists());
}

#[test]
fn a_full_batch_of_refused_names_cannot_hide_a_later_file_in_the_same_day() {
    // Goal: a repeated listing of the same refused names must still make progress.
    // Method: directories refuse unlink. Leave just the final listed name a regular file.
    let scratch = Scratch::new("expiry-blocked");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let day = path.join("2026-12-01");
    std::fs::create_dir(&day).unwrap();
    for part in 0..4_097 {
        let name = crate::names::minute_name(MORNING / 60, run(2), part, 1);
        std::fs::create_dir(day.join(name.as_str())).unwrap();
    }
    crate::directory::FAIL_LIST_AFTER.set((crate::lifecycle::DAY_ENTRIES_MAX, 4_097));

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let interrupted = process.sealer.cleanup().unwrap();
    assert!(interrupted.incomplete);
    assert!(interrupted.failed);
    assert_eq!(interrupted.remaining, 4_097);
    assert_eq!(interrupted.removed, 0);

    let last = std::fs::read_dir(&day)
        .unwrap()
        .last()
        .unwrap()
        .unwrap()
        .path();
    std::fs::remove_dir(&last).unwrap();
    std::fs::write(&last, []).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(!last.exists());
    assert_eq!(super::names(&day).len(), 4_096);
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 1,
            remaining: 4_096,
            incomplete: false,
            failed: true
        })
    );
}

#[test]
fn failed_unlinks_cannot_spend_the_budget_of_a_writable_day() {
    // Goal: a refused deletion never counts as progress.
    // Method: refuse every unlink in a full batch ahead of one writable minute.
    let scratch = Scratch::new("expiry-denied");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let first = path.join("2026-12-01");
    let second = path.join("2026-12-02");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    for part in 0..4_096 {
        let name = crate::names::minute_name(MORNING / 60, run(2), part, 1);
        std::fs::write(first.join(name.as_str()), []).unwrap();
    }
    let last = crate::names::minute_name(MORNING / 60 + 1_440, run(2), 4_096, 1);
    std::fs::write(second.join(last.as_str()), []).unwrap();
    mode_set(&first, 0o500);
    let mut removed = 0;

    process
        .sealer
        .pass(&mac.reading(), &mut |step| {
            if step == super::Step::RetentionDeleted {
                removed += 1;
            }
            Ok(())
        })
        .unwrap();

    mode_set(&first, 0o700);
    assert_eq!(removed, 1);
    assert!(!second.exists());
    assert_eq!(super::names(&first).len(), 4_096);
    assert!(notices_of(&mut process).contains(&Notice::NoticesDropped));
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 1,
            remaining: 4_096,
            incomplete: false,
            failed: true
        })
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 4_096,
            ..Cleanup::default()
        })
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(process.sealer.cleanup(), Some(Cleanup::default()));
}

#[test]
fn a_newer_file_in_an_earlier_day_cannot_strand_4097_expired_minutes() {
    // Goal: retention follows elapsed time across a reversed day and drains in bounded passes.
    // Method: put a fresh stamp in the first day and 4,097 expired names in the second.
    let scratch = Scratch::new("reverse-days");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let first = path.join("2026-12-01");
    let second = path.join("2026-12-02");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let name = |part, stamp| crate::names::minute_name(MORNING / 60, run(2), part, stamp);
    let kept = first.join(name(0, MORNING).as_str());
    std::fs::write(&kept, []).unwrap();
    for part in 1..=4_097 {
        std::fs::write(second.join(name(part, 1).as_str()), []).unwrap();
    }

    assert_eq!(process.sealer.cleanup(), None);
    let calls = crate::allocator_count::allocator_calls_in(|| {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        assert!(process.sealer.cleanup().is_some());
    });
    assert_eq!(calls, 0);
    assert_eq!(super::names(&second).len(), 1);
    assert!(notices_of(&mut process).contains(&Notice::DeletionLimit));
    let cleanup = process.sealer.cleanup().unwrap();
    assert_eq!(cleanup.removed, 4_096);
    assert_eq!(cleanup.remaining, 1);
    assert!(!cleanup.incomplete);
    assert!(!cleanup.failed);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 1,
            ..Cleanup::default()
        })
    );
    assert!(kept.exists());
    assert!(!second.exists());
}

#[test]
fn reaching_the_limit_leaves_later_days_unassessed() {
    // Goal: a full batch can leave an unknown number of files in later days.
    // Method: put exactly one batch in the first day and one more minute in the second.
    let scratch = Scratch::new("expiry-later-day");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, run(1), &mut no_steps).unwrap();
    let first = path.join("2026-12-01");
    let second = path.join("2026-12-02");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    for part in 0..4_096 {
        let name = crate::names::minute_name(MORNING / 60, run(2), part, 1);
        std::fs::write(first.join(name.as_str()), []).unwrap();
    }
    let last = crate::names::minute_name(MORNING / 60 + 1_440, run(2), 4_096, 1);
    std::fs::write(second.join(last.as_str()), []).unwrap();

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 4_096,
            remaining: 0,
            incomplete: true,
            failed: false
        })
    );
    assert!(second.join(last.as_str()).exists());
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(
        process.sealer.cleanup(),
        Some(Cleanup {
            removed: 1,
            ..Cleanup::default()
        })
    );
}
