use super::{
    MORNING, Mac, Process, mode_set, no_steps, notices_of, open_part, recording_path, run, seconds,
};
use crate::directory::tests::Scratch;
use crate::lifecycle::Notice;
use crate::lifecycle::harness::read_seconds;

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

    let interrupted = process.sealer.pass(&mac.reading(), &mut |step| {
        if step == super::Step::RetentionDeleted {
            return Err(super::Crash);
        }
        Ok(())
    });

    assert!(interrupted.is_err());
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
    assert!(next.sealer.has_deferred_seals());
    mode_set(&closed, 0o600);
    seconds(&mut next, &mut mac, 0, 2, 60);

    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(closed.exists());
    mac.wait(60);
    next.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(!closed.exists());
    assert!(!next.sealer.has_deferred_seals());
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
    assert!(closed.exists());
    mac.wait(1);
    mac.step_wall(-86_400);
    std::fs::write(path.join("period"), b"broken").unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(closed.exists());
    assert!(
        notices_of(&mut process)
            .iter()
            .any(|n| matches!(n, Notice::PeriodUnread(_)))
    );

    super::period_set(&path, 60);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    mode_set(&day, 0o700);
    assert!(!closed.exists());
    assert!(current.exists());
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

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(super::names(&second).len(), 1);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(kept.exists());
    assert!(!second.exists());
}
