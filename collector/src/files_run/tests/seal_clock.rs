use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use recording_files::build_process::Clock;

use super::super::{Isolation, STOP_LOOK, seal_clock::SealClock};
use super::AcquisitionRun;

#[test]
fn a_seal_rests_as_long_as_it_owes() {
    // Goal: a long rest does not end at the first look for a stop. Method: rest two looks and a
    // half while the run goes on, by the clock the seals are paced by.
    let mut run = AcquisitionRun::open("seal-rests", Isolation::Ordinary);
    run.first_second();
    let clock = SealClock::new(run.shared.clone());
    let rest = STOP_LOOK * 5 / 2;
    let began_ns = clock.awake_ns();

    clock.rest(rest.as_nanos().try_into().unwrap()).unwrap();

    let rested = Duration::from_nanos(clock.awake_ns() - began_ns);
    assert!(rested >= rest, "{rested:?}");
}

#[test]
fn the_end_of_a_run_ends_a_seal_s_rest() {
    // Goal: a quit never waits for a rest. Method: end the run while a seal rests an hour.
    const WAIT: Duration = Duration::from_secs(10);
    let mut run = AcquisitionRun::open("seal-rest-ends", Isolation::Ordinary);
    run.first_second();
    let clock = SealClock::new(run.shared.clone());
    let (resting, begun) = sync_channel(1);
    let (rested, ended) = sync_channel(1);
    std::thread::spawn(move || {
        resting.send(()).unwrap();
        rested.send(clock.rest(3_600_000_000_000).is_ok()).unwrap();
    });
    begun.recv_timeout(WAIT).unwrap();

    let before = Instant::now();
    run.appender.end();

    assert_eq!(ended.recv_timeout(WAIT), Ok(true));
    assert!(before.elapsed() < WAIT);
}
