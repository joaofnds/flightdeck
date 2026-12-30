use super::saved::{grants, now, reopen};
use super::*;
use recording_files::lifecycle::sensitive::Error;
use std::io;

#[test]
fn all_eligible_processes_include_a_late_arrival_without_enrollment() {
    // Only the late arrival needs a start read. Change both lists of the first
    // child to check that the next scan still reads its descriptors.
    let (root, stores) = grants("automatic");
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible(stores, run, 1).unwrap();
    let timebase = Timebase::read().unwrap();
    let mut first = Workload::new();
    let one = target(timebase, first.child()).unwrap();
    let (position, sample) = sample_enrolled(&[Ok(one)], 1);
    scans.observe(&sample).unwrap();
    scans.confirm(position, &sample).unwrap();

    let original = first.path().to_owned();
    first.replace();
    first.relisten();
    let mut second = Workload::new();
    let two = target(timebase, second.child()).unwrap();
    let (next, both) = sample_enrolled(&[Ok(two), Ok(one)], 2);
    START_READS.set((0, 0));
    let calls = crate::allocator_count::allocator_calls_in(|| {
        scans.observe(&both).unwrap();
        scans.confirm(next, &both).unwrap();
    });
    assert_eq!(calls, 0);
    assert_eq!(START_READS.get(), (1, two.pid));
    first.finish();
    second.finish();

    let mut trial = scans.finish();
    for source in [Source::Files, Source::Network] {
        trial.save(&now(), source).unwrap();
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut network] = reopen(&root);
    let before = place_of(position, &sample).unwrap();
    let sampled = sample.tick.continuous_ns;
    check_file_rows(&first, &original, |take| {
        files
            .lookup_interval(&now(), before, one, sampled, take)
            .unwrap()
    });
    assert_eq!(
        files.lookup_interval(&now(), before, two, sampled, |_, _| unreachable!()),
        Err(Error::Missing)
    );
    let place = place_of(next, &both).unwrap();
    let at = both.tick.continuous_ns;
    for (child, other, identity) in [(&first, &second, one), (&second, &first, two)] {
        check_file_rows(child, child.path(), |take| {
            files
                .lookup_interval(&now(), place, identity, at, take)
                .unwrap()
        });
        check_network_rows(child, Some(other), |take| {
            network
                .lookup_interval(&now(), place, identity, at, take)
                .unwrap()
        });
    }
}

#[test]
fn a_confirmed_start_cannot_keep_a_process_alive() {
    // Repeat both ordinary rows after one child exits. Its sibling still has
    // a verified start, but the stale row must fail the live check.
    let (_root, [files, _]) = grants("stale-row");
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([files], run, 1).unwrap();
    let timebase = Timebase::read().unwrap();
    let mut child = Workload::new();
    let mut sibling = Workload::new();
    let gone = target(timebase, child.child()).unwrap();
    let live = target(timebase, sibling.child()).unwrap();
    let identities = [Ok(gone), Ok(live)];
    let (position, first) = sample_enrolled(&identities, 1);
    scans.observe(&first).unwrap();
    scans.confirm(position, &first).unwrap();
    child.finish();

    let (next, second) = sample_enrolled(&identities, 2);
    START_READS.set((0, 0));
    scans.observe(&second).unwrap();
    scans.confirm(next, &second).unwrap();
    assert_eq!(START_READS.get(), (0, 0));
    sibling.finish();
    let place = place_of(next, &second).unwrap();
    let mut trial = scans.finish();
    assert!(matches!(
        trial.report(place, gone, Source::Files),
        Err(Gap::Failed(_))
    ));
    assert!(trial.report(place, live, Source::Files).is_ok());
    trial.stop(&now()).unwrap();
}

#[test]
fn a_changed_start_and_a_repeated_failed_start_each_need_a_fresh_read() {
    // First confirm the child's real start. Repeat the same wrong start twice
    // so neither PID equality nor a failed scan can vouch for it.
    let (_root, [files, _]) = grants("start-again");
    let mut child = Workload::new();
    let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([files], run, 1).unwrap();
    let (position, first) = sample_enrolled(&[Ok(identity)], 1);
    let mut changed = identity;
    changed.start_awake_ns += 1;
    START_READS.set((0, 0));
    scans.observe(&first).unwrap();
    scans.confirm(position, &first).unwrap();
    assert_eq!(START_READS.get(), (1, identity.pid));

    for tick in [2, 3] {
        let (position, sample) = sample_enrolled(&[Ok(changed)], tick);
        scans.observe(&sample).unwrap();
        scans.confirm(position, &sample).unwrap();
        let place = place_of(position, &sample).unwrap();
        assert_eq!(
            scans.confirmed().report(place, changed, Source::Files),
            Err(Gap::Failed(Failure::Changed))
        );
    }
    assert_eq!(START_READS.get(), (3, identity.pid));
    child.finish();
    scans.finish().stop(&now()).unwrap();
}

#[test]
fn an_unverified_start_has_a_reason_and_does_not_hide_its_neighbour() {
    // Change only the start time, leaving the PID, unique ID and image version intact.
    let (root, [files, _]) = grants("start-time");
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([files], run, 1).unwrap();
    let timebase = Timebase::read().unwrap();
    let mut first = Workload::new();
    let mut second = Workload::new();
    let mut wrong = target(timebase, first.child()).unwrap();
    wrong.start_awake_ns += 1;
    let correct = target(timebase, second.child()).unwrap();
    let (position, sample) = sample_enrolled(&[Ok(wrong), Ok(correct)], 1);
    let place = place_of(position, &sample).unwrap();
    scans.observe(&sample).unwrap();
    scans.confirm(position, &sample).unwrap();
    first.finish();
    second.finish();

    let mut trial = scans.finish();
    let reason = Gap::Failed(Failure::Changed);
    assert_eq!(trial.report(place, wrong, Source::Files), Err(reason));
    assert_eq!(
        trial.save(&now(), Source::Files),
        Err(SaveError::Gap(reason))
    );
    trial.stop(&now()).unwrap();
    drop(trial);
    let [mut files, _] = reopen(&root);
    let at = sample.tick.continuous_ns;
    assert_eq!(
        files.lookup_interval(&now(), place, wrong, at, |_, _| unreachable!()),
        Err(Error::Missing)
    );
    check_file_rows(&second, second.path(), |take| {
        files
            .lookup_interval(&now(), place, correct, at, take)
            .unwrap()
    });
}

#[test]
fn a_writer_that_discovers_the_missing_grant_does_not_forget_a_failed_deletion() {
    // Permission disappears after the final scan. Either the save or stop
    // can be the first operation to discover it.
    for (name, save) in [("lost-at-save", true), ("lost-at-stop", false)] {
        let (root, [files, _]) = grants(name);
        let (run, _) = sample_enrolled(&[], 1);
        let mut scans = PendingScans::eligible([files], run, 1).unwrap();
        let mut child = Workload::new();
        let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
        let (position, sample) = sample_enrolled(&[Ok(identity)], 1);
        scans.observe(&sample).unwrap();
        scans.confirm(position, &sample).unwrap();
        child.finish();
        let mut trial = scans.finish();

        let permission = root.join("allow-files");
        std::fs::remove_file(&permission).unwrap();
        std::fs::create_dir(&permission).unwrap();
        let first = if save {
            trial.save(&now(), Source::Files)
        } else {
            trial.stop(&now())
        };
        assert_eq!(first, Err(SaveError::Storage(Error::PendingDeletion)));
        assert_eq!(
            trial.stop(&now()),
            Err(SaveError::Storage(Error::PendingDeletion))
        );
        std::fs::remove_dir(&permission).unwrap();
        trial.stop(&now()).unwrap();
    }
}

#[test]
fn losing_permission_during_acquisition_retries_deletion_until_it_succeeds() {
    // Block removal of the permission marker, even for the directory's owner.
    // No report or explicit revoke runs between observing the sample and stopping.
    let (root, [files, _]) = grants("blocked-withdrawal");
    let (run, sample) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([files], run, 1).unwrap();
    let permission = root.join("allow-files");
    std::fs::remove_file(&permission).unwrap();
    std::fs::create_dir(&permission).unwrap();
    scans.observe(&sample).unwrap();
    scans.confirm(run, &sample).unwrap();
    let mut trial = scans.finish();
    assert_eq!(
        trial.stop(&now()),
        Err(SaveError::Storage(Error::PendingDeletion))
    );
    let paused = trial.pause_writer(Source::Files);
    std::fs::remove_dir(&permission).unwrap();
    std::fs::write(&permission, b"still invalid").unwrap();
    drop(paused);
    trial.stop(&now()).unwrap();
    assert!(!permission.try_exists().unwrap());
    assert_eq!(
        std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
        0
    );
}

#[test]
fn losing_one_permission_between_samples_ends_only_its_grant() {
    // A held result and a new observation both lose access. Even returning the
    // original permission file cannot reauthorize this scanner.
    let (root, stores) = grants("lost-permission");
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible(stores, run, 1).unwrap();
    let mut child = Workload::new();
    let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
    let (position, first) = sample_enrolled(&[Ok(identity)], 1);
    let place = place_of(position, &first).unwrap();
    scans.observe(&first).unwrap();
    scans.confirm(position, &first).unwrap();
    assert!(
        scans
            .confirmed()
            .report(place, identity, Source::Files)
            .is_ok()
    );

    let permission = root.join("allow-files");
    let moved = root.join("moved");
    std::fs::rename(&permission, &moved).unwrap();
    assert_eq!(
        scans.confirmed().report(place, identity, Source::Files),
        Err(Gap::Off)
    );
    let (next, second) = sample_enrolled(&[Ok(identity)], 2);
    scans.observe(&second).unwrap();
    std::fs::rename(moved, permission).unwrap();
    scans.confirm(next, &second).unwrap();
    child.finish();

    let mut trial = scans.finish();
    let place = place_of(next, &second).unwrap();
    assert_eq!(trial.report(place, identity, Source::Files), Err(Gap::Off));
    assert_eq!(
        trial.save(&now(), Source::Files),
        Err(SaveError::Gap(Gap::Off))
    );
    assert!(trial.report(place, identity, Source::Network).is_ok());
    trial.save(&now(), Source::Network).unwrap();
    trial.stop(&now()).unwrap();
}

#[test]
fn the_archive_keeps_the_files_seen_before_the_writer_caught_up() {
    // Replace a descriptor between two outstanding observations and exit before either append.
    let mut child = Workload::new();
    let (root, stores) = grants("before-append");
    let trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let (position, first) = sample_enrolled(trial.enrollment(), 1);
    let mut early = PendingScans::new(trial, position, 2).unwrap();
    let original = child.path().to_owned();
    let place = place_of(position, &first).unwrap();

    let calls = crate::allocator_count::allocator_calls_in(|| early.observe(&first).unwrap());
    assert_eq!(calls, 0);
    child.replace();
    let (mut next, second) = sample_enrolled(early.confirmed().enrollment(), 2);
    next.part = Some(1);
    early.observe(&second).unwrap();
    child.finish();
    for source in [Source::Files, Source::Network] {
        assert_eq!(
            early.confirmed().report(place, identity, source),
            Err(Gap::Missed)
        );
    }
    let calls =
        crate::allocator_count::allocator_calls_in(|| early.confirm(position, &first).unwrap());
    assert_eq!(calls, 0);
    early.confirm(next, &second).unwrap();
    let mut trial = early.finish();
    for source in [Source::Files, Source::Network] {
        trial.save(&now(), source).unwrap();
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut network] = reopen(&root);
    for (position, sample, path) in [
        (position, &first, original.as_path()),
        (next, &second, child.path()),
    ] {
        let place = place_of(position, sample).unwrap();
        let at = sample.tick.continuous_ns;
        check_file_rows(&child, path, |take| {
            files
                .lookup_interval(&now(), place, identity, at, take)
                .unwrap()
        });
        check_network_rows(&child, None, |take| {
            network
                .lookup_interval(&now(), place, identity, at, take)
                .unwrap()
        });
    }
}

#[test]
fn a_full_queue_preserves_its_head_and_an_unwritten_tick_leaves_no_archive_row() {
    // Retry the same sample after a failed append frees the only slot.
    let mut child = Workload::new();
    let (root, stores) = grants("failed-append");
    let trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let (position, first) = sample_enrolled(trial.enrollment(), 1);
    let (next, second) = sample_enrolled(trial.enrollment(), 2);
    let mut early = PendingScans::new(trial, position, 1).unwrap();

    early.observe(&first).unwrap();
    assert_eq!(
        early.observe(&second).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    early
        .confirm(
            AppendPosition {
                part: None,
                ..position
            },
            &first,
        )
        .unwrap();
    early.observe(&second).unwrap();
    early.confirm(next, &second).unwrap();
    let mut trial = early.finish();
    for source in [Source::Files, Source::Network] {
        trial.save(&now(), source).unwrap();
    }
    trial.stop(&now()).unwrap();
    drop(trial);
    child.finish();

    for mut store in reopen(&root) {
        let place = place_of(position, &first).unwrap();
        assert_eq!(
            store.lookup_interval(
                &now(),
                place,
                identity,
                first.tick.continuous_ns,
                |_, _| unreachable!()
            ),
            Err(Error::Missing)
        );
        let place = place_of(next, &second).unwrap();
        assert!(
            store
                .lookup_interval(
                    &now(),
                    place,
                    identity,
                    second.tick.continuous_ns,
                    |_, _| {}
                )
                .is_ok()
        );
    }
}

#[test]
fn another_run_timestamp_or_process_cannot_claim_pending_rows() {
    // Keep the tick number but change one part of the binding each time.
    let mut child = Workload::new();
    let (_, stores) = grants("binding");
    let trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let (run, _) = sample_enrolled(trial.enrollment(), 1);
    let mut early = PendingScans::new(trial, run, 1).unwrap();
    for tick in 1..=4 {
        let (mut pos, mut second) = sample_enrolled(early.confirmed().enrollment(), tick);
        early.observe(&second).unwrap();
        match tick {
            1 => pos.run = [2; 16],
            2 => second.tick.wall_ns += 1,
            3 => second.processes[0].identity.unique_id += 1,
            _ => pos.boot ^= 1,
        }
        assert_eq!(
            early.confirm(pos, &second).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    let (pos, last) = sample_enrolled(early.confirmed().enrollment(), 5);
    early.observe(&last).unwrap();
    child.finish();
    let mut trial = early.finish();
    for source in [Source::Files, Source::Network] {
        assert_eq!(trial.save(&now(), source), Err(SaveError::Gap(Gap::Missed)));
        assert_eq!(
            trial.report(
                place_of(pos, &last).unwrap(),
                trial.enrollment()[0].unwrap(),
                source
            ),
            Err(Gap::Missed)
        );
    }
    trial.stop(&now()).unwrap();
}

#[test]
fn revocation_during_an_append_withholds_only_that_source() {
    // Withdraw each permission separately before the ordinary writer replies.
    for (root, revoked, retained) in [
        ("no-files", Source::Files, Source::Network),
        ("no-network", Source::Network, Source::Files),
    ] {
        let mut child = Workload::new();
        let (_, stores) = grants(root);
        let trial = Trial::new(stores, &mut [child.child()]).unwrap();
        let identity = trial.enrollment()[0].unwrap();
        let (pos, second) = sample_enrolled(trial.enrollment(), 1);
        let place = place_of(pos, &second).unwrap();
        let mut early = PendingScans::new(trial, pos, 1).unwrap();
        early.observe(&second).unwrap();

        early.revoke(revoked).unwrap();
        early.confirm(pos, &second).unwrap();
        child.finish();

        let mut trial = early.finish();
        assert_eq!(trial.report(place, identity, revoked), Err(Gap::Off));
        assert!(trial.report(place, identity, retained).is_ok());
        assert_eq!(trial.save(&now(), revoked), Err(SaveError::Gap(Gap::Off)));
        trial.save(&now(), retained).unwrap();
        trial.stop(&now()).unwrap();
    }
}

#[test]
fn a_stalled_save_cannot_hold_up_the_next_observation() {
    // Pause the archive writer before sending the first save.
    let mut child = Workload::new();
    let (_, stores) = grants("poll");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let source = Source::Files;
    let (pos, first) = sample_enrolled(trial.enrollment(), 1);
    let resume = trial.pause_writer(source);
    let mut early = PendingScans::new(trial, pos, 1).unwrap();
    early.observe(&first).unwrap();
    early.confirm(pos, &first).unwrap();
    early.start_save(&now(), source).unwrap();

    assert!(!early.poll_save(source).unwrap());
    let (next, second) = sample_enrolled(early.confirmed().enrollment(), 2);
    early.observe(&second).unwrap();
    child.finish();
    drop(resume);
    early.confirm(next, &second).unwrap();

    // A second pause is acknowledged only after the save reply has been sent.
    let barrier = early.pause_writer(source);
    assert!(early.poll_save(source).unwrap());
    drop(barrier);
    let mut trial = early.finish();
    trial.save(&now(), source).unwrap();
    trial.stop(&now()).unwrap();
}

#[test]
fn a_save_that_starts_late_ends_where_it_was_cut() {
    // Confirm one tick on each side of the cut and start the save only after both.
    let mut child = Workload::new();
    let (root, stores) = grants("late-start");
    let trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let (position, first) = sample_enrolled(trial.enrollment(), 1);
    let mut early = PendingScans::new(trial, position, 1).unwrap();
    early.observe(&first).unwrap();
    early.confirm(position, &first).unwrap();

    early.cut_save(Source::Files).unwrap();
    let (next, second) = sample_enrolled(early.confirmed().enrollment(), 2);
    early.observe(&second).unwrap();
    early.confirm(next, &second).unwrap();
    early.start_save(&now(), Source::Files).unwrap();
    let mut trial = early.finish();
    trial.stop(&now()).unwrap();
    child.finish();
    drop(trial);

    let [mut files, _] = reopen(&root);
    let mut lookup = |position, second: &Second| {
        let place = place_of(position, second).unwrap();
        let at = second.tick.continuous_ns;
        let read = files.lookup_interval(&now(), place, identity, at, |_, _| {});
        read.map(|_| ())
    };
    assert_eq!(lookup(position, &first), Ok(()));
    assert_eq!(lookup(next, &second), Err(Error::Missing));
}

#[test]
fn expiration_while_the_writer_is_full_cannot_reopen_the_queue() {
    // All four two-tick slots await one paused consumer when the grant expires.
    let mut child = Workload::new();
    let (_, [files, _]) = grants("expired-in-flight");
    let mut trial = Trial::new([files], &mut [child.child()]).unwrap();
    let (run, _) = sample_enrolled(trial.enrollment(), 1);
    let resume = trial.pause_writer(Source::Files);
    let mut early = PendingScans::new(trial, run, 1).unwrap();
    for tick in 1..=8 {
        let (position, sample) = sample_enrolled(early.confirmed().enrollment(), tick);
        early.observe(&sample).unwrap();
        early.confirm(position, &sample).unwrap();
    }
    let (position, sample) = sample_enrolled(early.confirmed().enrollment(), 9);
    early.observe(&sample).unwrap();
    early.expire();
    early.confirm(position, &sample).unwrap();
    drop(resume);
    child.finish();

    let mut trial = early.finish();
    assert_eq!(
        trial.save(&now(), Source::Files),
        Err(SaveError::Gap(Gap::Expired))
    );
    trial.stop(&now()).unwrap();
}

#[test]
fn only_the_requested_lifetime_is_scanned_even_with_a_readable_sibling() {
    // Include both real children in the ordinary sample. Count native start
    // checks as well as visible observations to catch filtering after a scan.
    let (_root, stores) = grants("restricted");
    let timebase = Timebase::read().unwrap();
    let mut first = Workload::new();
    let mut sibling = Workload::new();
    let one = target(timebase, first.child()).unwrap();
    let two = target(timebase, sibling.child()).unwrap();
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible(stores, run, 1)
        .unwrap()
        .only(std::num::NonZeroU64::new(one.unique_id).unwrap());
    let (position, sample) = sample_enrolled(&[Ok(one), Ok(two)], 1);

    START_READS.set((0, 0));
    scans.observe(&sample).unwrap();
    scans.confirm(position, &sample).unwrap();

    assert_eq!(START_READS.get(), (1, one.pid));
    let place = place_of(position, &sample).unwrap();
    let mut trial = scans.finish();
    for source in [Source::Files, Source::Network] {
        assert!(trial.report(place, one, source).is_ok());
        assert_eq!(trial.report(place, two, source), Err(Gap::Missed));
    }
    trial.stop(&now()).unwrap();
    first.finish();
    sibling.finish();
}
