use super::saved::{grants, now, reopen};
use super::*;
use recording_files::lifecycle::sensitive::Error;
use std::io;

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
