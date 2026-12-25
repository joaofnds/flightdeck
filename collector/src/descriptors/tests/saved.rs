use super::*;
use recording_files::lifecycle::Recording;
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::retention::{ClockReading, RetentionPeriod};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

pub(super) fn now() -> ClockReading {
    crate::recording::retention_reading(Timebase::read().unwrap()).unwrap()
}

pub(super) fn grants(name: &str) -> (PathBuf, [Store; 2]) {
    let root = private_root(name);
    let stores = allow(&root);
    (root, stores)
}

pub(super) fn with_recording(name: &str) -> (PathBuf, Recording, [Store; 2]) {
    let root = private_root(name);
    let recording = Recording::create_trial(&root.join("files")).unwrap();
    let stores = allow(&root);
    (root, recording, stores)
}

fn private_root(name: &str) -> PathBuf {
    let root = scratch::directory().join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    root
}

fn allow(root: &std::path::Path) -> [Store; 2] {
    let files = Store::start_minutes(root, Source::Files, 1, &now()).unwrap();
    let network = Store::start_minutes(root, Source::Network, 2, &now()).unwrap();
    [files, network]
}

pub(super) fn reopen(root: &std::path::Path) -> [Store; 2] {
    [(Source::Files, 1), (Source::Network, 2)].map(|(source, grant)| {
        Store::open_minutes(root, source, grant, &now(), RetentionPeriod::DEFAULT).unwrap()
    })
}

pub(super) fn check_held(
    root: &std::path::Path,
    child: &Workload,
    row: &recording_files::read::incident::Observation,
) {
    let [mut files, mut network] = reopen(root);
    let time = row.continuous_ns;
    let now = now();
    check_file_rows(child, child.path(), |take| {
        files
            .lookup_interval(&now, row.place, row.identity, time, take)
            .unwrap()
    });
    check_network_rows(child, None, |take| {
        network
            .lookup_interval(&now, row.place, row.identity, time, take)
            .unwrap()
    });
}

fn capture(trial: &mut Trial<2>, tick: u64) -> (Place, u64) {
    let (position, second) = sample_enrolled(trial.enrollment(), tick);

    let calls = crate::allocator_count::allocator_calls_in(|| trial.record(position, &second));

    assert_eq!(calls, 0);
    (
        place_of(position, &second).unwrap(),
        second.tick.continuous_ns,
    )
}

#[test]
fn a_child_started_during_recording_has_no_earlier_files_or_sockets() {
    // Keep both ticks in the same trial. Query the actual files and endpoints
    // only after the children and the in-memory history are gone.
    let mut first = Workload::new();
    let (root, stores) = grants("arrival");
    let mut trial = Trial::new(stores, &mut [first.child()]).unwrap();
    let (before, earlier) = capture(&mut trial, 1);
    let mut later = Workload::new();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        trial.enroll_child(later.child()).unwrap();
    });
    assert_eq!(calls, 0);
    let identity = trial.enrollment()[1].unwrap();
    let (after, sampled) = capture(&mut trial, 2);
    later.finish();
    first.finish();
    for source in [Source::Files, Source::Network] {
        trial.save(&now(), source).unwrap();
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut network] = reopen(&root);
    for store in [&mut files, &mut network] {
        assert_eq!(
            store.lookup_interval(&now(), before, identity, earlier, |_, _| unreachable!()),
            Err(Error::Missing)
        );
    }
    check_file_rows(&later, later.path(), |take| {
        files
            .lookup_interval(&now(), after, identity, sampled, take)
            .unwrap()
    });
    check_network_rows(&later, Some(&first), |take| {
        network
            .lookup_interval(&now(), after, identity, sampled, take)
            .unwrap()
    });
}

#[test]
fn a_departed_child_keeps_only_its_earlier_files_and_sockets() {
    // Omit the reaped child from the next ordinary tick. Look up both
    // identities at that tick after reopening the two archives.
    let mut child = Workload::new();
    let mut sibling = Workload::new();
    let (root, stores) = grants("departure");
    let mut trial = Trial::new(stores, &mut [child.child(), sibling.child()]).unwrap();
    let departed = trial.enrollment()[0].unwrap();
    let remaining = trial.enrollment()[1].unwrap();
    let (before, earlier) = capture(&mut trial, 1);
    child.finish();
    sibling.replace();
    let (position, second) = sample_enrolled(&[Ok(remaining)], 2);
    let after = place_of(position, &second).unwrap();
    let sampled = second.tick.continuous_ns;

    trial.record(position, &second);
    sibling.finish();
    for source in [Source::Files, Source::Network] {
        assert_eq!(trial.report(after, departed, source), Err(Gap::Missed));
        trial.save(&now(), source).unwrap();
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut network] = reopen(&root);
    for store in [&mut files, &mut network] {
        assert_eq!(
            store.lookup_interval(&now(), after, departed, sampled, |_, _| unreachable!()),
            Err(Error::Missing)
        );
    }
    for (worker, other, identity, place, time) in [
        (&child, &sibling, departed, before, earlier),
        (&sibling, &child, remaining, after, sampled),
    ] {
        check_file_rows(worker, worker.path(), |take| {
            files
                .lookup_interval(&now(), place, identity, time, take)
                .unwrap()
        });
        check_network_rows(worker, Some(other), |take| {
            network
                .lookup_interval(&now(), place, identity, time, take)
                .unwrap()
        });
    }
}

#[test]
fn a_final_process_row_never_triggers_a_scan_after_exit() {
    // A final usage row shares its tick with the exit. Give the surviving
    // sibling an exit for a different lifetime under its PID as well.
    use recording_files::second::{EventKind, ExitNoticed, SecondEvent};

    let mut child = Workload::new();
    let mut sibling = Workload::new();
    let (_root, stores) = grants("final-row");
    let mut trial = Trial::new(stores, &mut [child.child(), sibling.child()]).unwrap();
    let departed = trial.enrollment()[0].unwrap();
    let remaining = trial.enrollment()[1].unwrap();
    capture(&mut trial, 1);
    child.finish();
    let (position, mut second) = sample_enrolled(trial.enrollment(), 2);
    let place = place_of(position, &second).unwrap();
    let earlier = ProcessIdentity {
        unique_id: remaining.unique_id + 1,
        ..remaining
    };
    for (number, identity) in [(1, departed), (2, earlier)] {
        second.events.push(SecondEvent {
            number,
            identity,
            program: 0,
            kind: EventKind::Exit(ExitNoticed::OnExit),
            exit: None,
        });
    }

    let calls = crate::allocator_count::allocator_calls_in(|| trial.record(position, &second));
    sibling.finish();

    assert_eq!(calls, 0);
    for source in [Source::Files, Source::Network] {
        assert_eq!(trial.report(place, departed, source), Err(Gap::Missed));
        assert!(trial.report(place, remaining, source).is_ok());
        trial.save(&now(), source).unwrap();
    }
    trial.stop(&now()).unwrap();
}

#[test]
fn late_children_share_the_trial_limit_without_displacing_a_previous_child() {
    // Fill the trial one child at a time. Repeat the first enrollment and
    // try one too many, then check every original child at the same tick.
    let (_, stores) = grants("arrival-limit");
    let mut first = Workload::new();
    let mut trial = Trial::new(stores, &mut [first.child()]).unwrap();
    let mut others = Vec::with_capacity(TARGETS);
    for _ in 1..TARGETS {
        let mut child = Workload::new();
        trial.enroll_child(child.child()).unwrap();
        others.push(child);
    }

    trial.enroll_child(first.child()).unwrap();
    let mut extra = Workload::new();
    assert_eq!(trial.enroll_child(extra.child()), Err(Gap::Full));
    extra.finish();
    assert_eq!(trial.enrollment().len(), TARGETS);
    let (place, _) = capture(&mut trial, 1);
    for (identity, child) in trial
        .enrollment()
        .iter()
        .zip(std::iter::once(&first).chain(&others))
    {
        let identity = identity.unwrap();
        assert_eq!(identity.pid, child.pid());
        assert!(trial.report(place, identity, Source::Files).is_ok());
    }
    for child in &mut others {
        child.finish();
    }
    first.finish();
    trial.stop(&now()).unwrap();
}

#[test]
fn a_gone_child_or_a_stopped_trial_cannot_extend_enrollment() {
    // Try the reaped child while capture is active, then a live one after stop.
    let (_, stores) = grants("arrival-refused");
    let mut first = Workload::new();
    let mut trial = Trial::new(stores, &mut [first.child()]).unwrap();
    let mut gone = Workload::new();
    gone.finish();

    assert_eq!(
        trial.enroll_child(gone.child()),
        Err(Gap::Failed(Failure::Gone))
    );
    trial.stop(&now()).unwrap();
    assert_eq!(trial.enroll_child(first.child()), Err(Gap::Off));
    assert_eq!(trial.enrollment().len(), 1);
    first.finish();
}

#[test]
fn a_late_child_cannot_restart_a_revoked_or_expired_trial() {
    // Revoke both choices in one trial and reach the time limit in another.
    // Neither may add the second child to the original enrollment.
    let mut first = Workload::new();
    let (_, stores) = grants("arrival-revoked");
    let mut revoked = Trial::new(stores, &mut [first.child()]).unwrap();
    let (_, stores) = grants("arrival-expired");
    let mut expired = Trial::new(stores, &mut [first.child()]).unwrap();
    revoked.revoke(Source::Files).unwrap();
    revoked.revoke(Source::Network).unwrap();
    expired.expire();
    let mut later = Workload::new();

    assert_eq!(revoked.enroll_child(later.child()), Err(Gap::Off));
    assert_eq!(expired.enroll_child(later.child()), Err(Gap::Expired));
    assert_eq!(revoked.enrollment().len(), 1);
    assert_eq!(expired.enrollment().len(), 1);
    later.finish();
    first.finish();
}

#[test]
fn the_reopened_observations_distinguish_reused_numbers_after_exit() {
    // Reuse a descriptor twice. Ask each store for the two saved observations only
    // after the child has exited and the collector has destroyed its memory copy.
    let mut child = Workload::new();
    let original = child.path().to_owned();
    let (root, stores) = grants("reuse");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();

    let first = capture(&mut trial, 1);
    child.replace();
    let second = capture(&mut trial, 2);
    child.finish();
    trial.save(&now(), Source::Files).unwrap();
    trial.save(&now(), Source::Network).unwrap();
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut network] = reopen(&root);
    for ((place, sampled), path) in [(first, original.as_path()), (second, child.path())] {
        check_file_rows(&child, path, |take| {
            files
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap()
        });
        check_network_rows(&child, None, |take| {
            network
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap()
        });
    }
}

#[test]
fn a_shared_interval_covers_both_children_but_a_failed_scan_leaves_its_own_gap() {
    // Scan both processes, then repeat with the first gone. The stale ordinary
    // identity must yield no rows, even though its sibling is still observed.
    let mut child = Workload::new();
    let mut sibling = Workload::new();
    let (root, stores) = grants("siblings");
    let mut trial = Trial::new(stores, &mut [child.child(), sibling.child()]).unwrap();
    let first = trial.enrollment()[0].unwrap();
    let last = trial.enrollment()[1].unwrap();
    let (place, sampled) = capture(&mut trial, 1);
    let begun = trial.report(place, first, Source::Files).unwrap();
    let ended = trial.report(place, last, Source::Files).unwrap();
    let shared = Interval {
        first_ns: begun.interval.first_ns,
        last_ns: ended.interval.last_ns,
    };
    let finished = now().continuous_ns;
    child.finish();
    let (later, time) = capture(&mut trial, 2);
    sibling.finish();

    for source in [Source::Files, Source::Network] {
        let reason = trial.report(later, first, source).unwrap_err();
        assert!(matches!(reason, Gap::Failed(_)));
        assert_eq!(trial.save(&now(), source), Err(SaveError::Gap(reason)));
        assert!(trial.report(later, last, source).is_ok());
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut network] = reopen(&root);
    for (worker, other, identity) in [(&child, &sibling, first), (&sibling, &child, last)] {
        check_file_rows(worker, worker.path(), |take| {
            let reading = files
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap();
            assert!(reading.interval.first_ns >= sampled);
            assert!(reading.interval.last_ns > reading.interval.first_ns);
            assert!(reading.interval.last_ns <= finished);
            assert_eq!(reading.interval, shared);
            reading
        });
        check_network_rows(worker, Some(other), |take| {
            let reading = network
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap();
            assert_eq!(reading.interval, shared);
            reading
        });
    }
    for store in [&mut files, &mut network] {
        assert_eq!(
            store.lookup_interval(&now(), later, first, time, |_, _| unreachable!()),
            Err(Error::Missing)
        );
    }
    check_file_rows(&sibling, sibling.path(), |take| {
        let reading = files
            .lookup_interval(&now(), later, last, time, take)
            .unwrap();
        assert!(reading.interval.first_ns >= time);
        reading
    });
}

#[test]
fn publication_batches_ticks_and_resumes_each_source_independently() {
    // Fix the wall minutes so the test cannot depend on the clock at launch.
    // Publish files in two steps. Give network a clock from between the minutes
    // so only its first write succeeds, then retry with the current clock.
    let mut child = Workload::new();
    let (root, stores) = grants("minutes");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let mut held = Vec::new();
    let mut between = None;
    for tick in 1..=4 {
        let (position, mut second) = sample_enrolled(trial.enrollment(), tick);
        second.tick.wall_ns = (57 + tick) * SECOND_NS;
        trial.record(position, &second);
        held.push((
            place_of(position, &second).unwrap(),
            second.tick.continuous_ns,
        ));
        if tick == 2 {
            between = Some(now());
            trial.save(&now(), Source::Files).unwrap();
        }
    }
    child.finish();
    trial.save(&now(), Source::Files).unwrap();
    assert_eq!(
        trial.save(&between.unwrap(), Source::Network),
        Err(SaveError::Storage(Error::Denied))
    );
    trial.save(&now(), Source::Network).unwrap();
    trial.stop(&now()).unwrap();
    drop(trial);

    // One access marker and two compressed files, regardless of the four scans.
    assert_eq!(
        std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
        3
    );
    let [mut files, mut network] = reopen(&root);
    for (place, sampled) in held {
        check_file_rows(&child, child.path(), |take| {
            files
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap()
        });
        check_network_rows(&child, None, |take| {
            network
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap()
        });
    }
}

#[test]
fn pending_observations_cannot_follow_a_grant_into_another_trial() {
    // Revoke one source before saving, stop the other, then try the same place
    // and identity with a new file grant while the same child is still live.
    let mut child = Workload::new();
    let (_, stores) = grants("initial");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    capture(&mut trial, 1);

    trial.revoke(Source::Files).unwrap();
    assert_eq!(
        trial.save(&now(), Source::Files),
        Err(SaveError::Gap(Gap::Off))
    );
    trial.stop(&now()).unwrap();
    assert_eq!(
        trial.save(&now(), Source::Network),
        Err(SaveError::Gap(Gap::Off))
    );

    let fresh_root = scratch::directory().join("fresh");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&fresh_root)
        .unwrap();
    let files = Store::start_minutes(&fresh_root, Source::Files, 3, &now()).unwrap();
    let mut fresh = Trial::new([files], &mut [child.child()]).unwrap();
    assert_eq!(
        fresh.save(&now(), Source::Files),
        Err(SaveError::Gap(Gap::Missed))
    );
    child.finish();
}

#[test]
fn two_grants_for_one_source_do_not_authorize_capture() {
    // Two independent directories each authorize files. Neither can act as network.
    let mut child = Workload::new();
    let (_, [first, _]) = grants("first");
    let (_, [second, _]) = grants("second");

    let trial = Trial::new([first, second], &mut [child.child()]);

    assert!(matches!(trial, Err(error) if error.kind() == io::ErrorKind::InvalidInput));
    child.finish();
}

#[test]
fn a_stopped_or_revoked_store_cannot_start_a_new_capture() {
    // Change the grants before enrollment, then offer each store on its own.
    let mut child = Workload::new();
    let (_, [mut files, mut network]) = grants("disabled");
    files.stop(&now()).unwrap();
    network.revoke().unwrap();

    for store in [files, network] {
        let trial = Trial::new([store], &mut [child.child()]);
        assert!(matches!(trial, Err(error) if error.kind() == io::ErrorKind::InvalidInput));
    }
    child.finish();
}

#[test]
fn the_scanner_refuses_a_store_that_cannot_publish_minutes() {
    // Offer a valid grant in the list layout. Refuse before inspecting a child.
    let mut child = Workload::new();
    let root = scratch::directory().join("list-only");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let files = Store::start(&root, Source::Files, 1, &now()).unwrap();

    let trial = Trial::new([files], &mut [child.child()]);

    assert!(matches!(trial, Err(error) if error.kind() == io::ErrorKind::InvalidInput));
    child.finish();
}

#[test]
fn a_wholly_expired_minute_cannot_block_a_fresh_one() {
    // Put the retention floor between two scans on opposite sides of a
    // wall minute and flush once. Only the newer observation must survive.
    let mut child = Workload::new();
    let (root, [mut files, _]) = grants("short");
    let period = RetentionPeriod::from_seconds(60).unwrap();
    files.maintain(&now(), period).unwrap();
    let mut trial = Trial::new([files], &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let (position, mut second) = sample_enrolled(trial.enrollment(), 1);
    second.tick.wall_ns = 59 * SECOND_NS;
    trial.record(position, &second);
    let expired = place_of(position, &second).unwrap();
    let mut later = now();
    later.continuous_ns += 60 * SECOND_NS;
    let (position, mut fresh) = sample_enrolled(trial.enrollment(), 2);
    fresh.tick.wall_ns = 60 * SECOND_NS;
    trial.record(position, &fresh);
    let kept = place_of(position, &fresh).unwrap();
    child.finish();

    assert_eq!(
        trial.save(&later, Source::Files),
        Err(SaveError::Storage(Error::Expired))
    );
    assert_eq!(
        trial.report(expired, identity, Source::Files),
        Err(Gap::Expired)
    );
    let wrong = ProcessIdentity {
        pid: identity.pid + 1,
        ..identity
    };
    assert_eq!(
        trial.report(expired, wrong, Source::Files),
        Err(Gap::Missed)
    );
    let absent = Place {
        part: expired.part + 1,
        ..expired
    };
    assert_eq!(
        trial.report(absent, identity, Source::Files),
        Err(Gap::Missed)
    );
    assert!(trial.report(kept, identity, Source::Files).is_ok());
    trial.stop(&later).unwrap();
    drop(trial);

    let mut files = Store::open_minutes(&root, Source::Files, 1, &later, period).unwrap();
    let missed = files.lookup_interval(
        &later,
        expired,
        identity,
        second.tick.continuous_ns,
        |_, _| unreachable!(),
    );
    assert!(matches!(missed, Err(Error::Expired | Error::Missing)));
    check_file_rows(&child, child.path(), |take| {
        files
            .lookup_interval(&later, kept, identity, fresh.tick.continuous_ns, take)
            .unwrap()
    });
}

#[test]
fn a_stalled_file_writer_loses_only_its_overflow_and_accepts_a_fresh_list() {
    // Keep a save in flight while eight ticks fill the queue. Change the
    // file only on the lost tick, so reuse cannot depend on its bytes.
    let mut child = Workload::new();
    let original = child.path().to_owned();
    let (root, stores) = grants("stalled");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let first = capture(&mut trial, 1);
    let release = trial.pause_writer(Source::Files);
    trial.start_save(&now(), Source::Files).unwrap();
    let mut pending = Vec::new();
    for tick in 2..=9 {
        pending.push(capture(&mut trial, tick));
        trial.save(&now(), Source::Network).unwrap();
    }
    child.replace();

    let lost = capture(&mut trial, 10);
    assert_eq!(
        trial.report(lost.0, identity, Source::Files),
        Err(Gap::Full)
    );
    // The failed file offer cannot turn an already published network
    // observation into a full network queue.
    let prior = pending.last().unwrap().0;
    assert!(trial.report(prior, identity, Source::Files).is_ok());
    assert_eq!(
        trial.report(prior, identity, Source::Network),
        Err(Gap::Missed)
    );
    trial.save(&now(), Source::Network).unwrap();
    drop(release);
    trial.finish_save(Source::Files).unwrap();
    assert_eq!(
        trial.save(&now(), Source::Files),
        Err(SaveError::Gap(Gap::Full))
    );
    let fresh = capture(&mut trial, 11);
    trial.save(&now(), Source::Files).unwrap();
    trial.save(&now(), Source::Network).unwrap();
    child.finish();
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, mut peers] = reopen(&root);
    for (place, sampled) in std::iter::once(first).chain(pending) {
        check_file_rows(&child, &original, |take| {
            files
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap()
        });
    }
    assert_eq!(
        files.lookup_interval(&now(), lost.0, identity, lost.1, |_, _| unreachable!()),
        Err(Error::Missing)
    );
    check_network_rows(&child, None, |take| {
        peers
            .lookup_interval(&now(), lost.0, identity, lost.1, take)
            .unwrap()
    });
    check_file_rows(&child, child.path(), |take| {
        files
            .lookup_interval(&now(), fresh.0, identity, fresh.1, take)
            .unwrap()
    });
}

#[test]
fn revoking_a_source_with_a_save_and_ticks_pending_leaves_only_the_other_archive() {
    // Drop the pause immediately before revocation. Whether the writer
    // starts that flush or skips it, deletion must finish before the reply.
    let mut child = Workload::new();
    let (root, stores) = grants("revoking");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    capture(&mut trial, 1);
    trial.save(&now(), Source::Files).unwrap();
    let release = trial.pause_writer(Source::Files);
    capture(&mut trial, 2);
    trial.start_save(&now(), Source::Files).unwrap();
    let (place, sampled) = capture(&mut trial, 3);

    drop(release);
    trial.revoke(Source::Files).unwrap();

    assert_eq!(
        std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
        0
    );
    assert_eq!(trial.report(place, identity, Source::Files), Err(Gap::Off));
    let later = capture(&mut trial, 4);
    assert_eq!(
        trial.report(later.0, identity, Source::Files),
        Err(Gap::Off)
    );
    assert_eq!(
        trial.start_save(&now(), Source::Files),
        Err(SaveError::Gap(Gap::Off))
    );
    trial.start_save(&now(), Source::Network).unwrap();
    child.finish();
    trial.stop(&now()).unwrap();
    drop(trial);

    assert_eq!(
        std::fs::read_dir(root.join("trial-paths")).unwrap().count(),
        0
    );
    let mut peers =
        Store::open_minutes(&root, Source::Network, 2, &now(), RetentionPeriod::DEFAULT).unwrap();
    check_network_rows(&child, None, |take| {
        peers
            .lookup_interval(&now(), place, identity, sampled, take)
            .unwrap()
    });
}

#[test]
fn finishing_a_save_covers_only_the_ticks_before_its_request() {
    // Stopping waits for the requested
    // write but must not silently include the tick queued behind it.
    let mut child = Workload::new();
    let (root, stores) = grants("cut");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let first = capture(&mut trial, 1);
    let release = trial.pause_writer(Source::Files);
    let clock = now();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        trial.start_save(&clock, Source::Files).unwrap();
    });
    assert_eq!(calls, 0);
    let later = capture(&mut trial, 2);
    assert_eq!(
        trial.start_save(&now(), Source::Files),
        Err(SaveError::Storage(Error::Busy))
    );

    drop(release);
    trial.stop(&now()).unwrap();
    child.finish();
    drop(trial);

    let [mut files, _] = reopen(&root);
    check_file_rows(&child, child.path(), |take| {
        files
            .lookup_interval(&now(), first.0, identity, first.1, take)
            .unwrap()
    });
    assert_eq!(
        files.lookup_interval(&now(), later.0, identity, later.1, |_, _| unreachable!()),
        Err(Error::Missing)
    );
}

#[test]
fn stopping_preserves_the_reason_for_an_empty_pending_save() {
    // No successful append occurred. Stopping both archives must still
    // distinguish the missing scan from a failed write.
    let mut child = Workload::new();
    let (_, stores) = grants("empty-save");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    trial.start_save(&now(), Source::Files).unwrap();
    child.finish();

    assert_eq!(trial.stop(&now()), Err(SaveError::Gap(Gap::Missed)));
}

#[test]
fn a_saved_list_survives_replacement_only_in_the_archive() {
    // Change the file after publication. Only the new reading should still
    // be held by the scanner, while the archive must answer both questions.
    let mut child = Workload::new();
    let original = child.path().to_owned();
    let (root, stores) = grants("replacement");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let first = capture(&mut trial, 1);
    for source in [Source::Files, Source::Network] {
        trial.save(&now(), source).unwrap();
    }

    child.replace();
    let second = capture(&mut trial, 2);
    for source in [Source::Files, Source::Network] {
        trial.save(&now(), source).unwrap();
        assert_eq!(trial.report(first.0, identity, source), Err(Gap::Missed));
        assert!(trial.report(second.0, identity, source).is_ok());
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let [mut files, _] = reopen(&root);
    for ((place, sampled), path) in [(first, original.as_path()), (second, child.path())] {
        check_file_rows(&child, path, |take| {
            files
                .lookup_interval(&now(), place, identity, sampled, take)
                .unwrap()
        });
    }
}
