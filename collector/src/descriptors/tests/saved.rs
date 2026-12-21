use super::*;
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::retention::{ClockReading, RetentionPeriod};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

fn now() -> ClockReading {
    crate::recording::retention_reading(Timebase::read().unwrap()).unwrap()
}

fn grants(name: &str) -> (PathBuf, [Store; 2]) {
    let root = scratch::directory().join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let files = Store::start(&root, Source::Files, 1, &now()).unwrap();
    let network = Store::start(&root, Source::Network, 2, &now()).unwrap();
    (root, [files, network])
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
    for (place, _) in [first, second] {
        trial.save(&now(), place, identity, Source::Files).unwrap();
        trial
            .save(&now(), place, identity, Source::Network)
            .unwrap();
    }
    trial.stop(&now()).unwrap();
    drop(trial);

    let mut files = Store::open(&root, Source::Files, 1, &now(), RetentionPeriod::DEFAULT).unwrap();
    let mut network =
        Store::open(&root, Source::Network, 2, &now(), RetentionPeriod::DEFAULT).unwrap();
    for ((place, sampled), path) in [(first, original.as_path()), (second, child.path())] {
        check_file_rows(&child, path, |take| {
            files
                .lookup(&now(), place, identity, sampled, take)
                .unwrap()
        });
        check_network_rows(&child, None, |take| {
            network
                .lookup(&now(), place, identity, sampled, take)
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
    let identity = trial.enrollment()[0].unwrap();
    let (place, _) = capture(&mut trial, 1);

    trial.revoke(Source::Files).unwrap();
    assert_eq!(
        trial.save(&now(), place, identity, Source::Files),
        Err(SaveError::Gap(Gap::Off))
    );
    trial.stop(&now()).unwrap();
    assert_eq!(
        trial.save(&now(), place, identity, Source::Network),
        Err(SaveError::Gap(Gap::Off))
    );

    let fresh_root = scratch::directory().join("fresh");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&fresh_root)
        .unwrap();
    let files = Store::start(&fresh_root, Source::Files, 3, &now()).unwrap();
    let mut fresh = Trial::new([files], &mut [child.child()]).unwrap();
    assert_eq!(
        fresh.save(&now(), place, identity, Source::Files),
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
