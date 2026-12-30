use super::*;
use crate::clock::Timebase;
use crate::collector::Collector;
use crate::processes::Usage;
use crate::test_process::OwnedChild;
use crate::tracker::{Event, EventCreation, ExitSource};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn a_child_reaped_before_its_exit_is_read_counts_what_it_used() {
    // Goal: a process whose parent reaps it at once still counts the CPU time it used.
    // Method: let a child work and then wait on its input, and once it was read there, reap it
    // while discovery is held, so its exit finds no process to read.
    let (collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
    let follower = &collector.follower;
    let mut child = OwnedChild::spawn(
        Command::new("/bin/bash")
            .args(["-c", "for ((i = 0; i < 100000; i++)); do :; done; read -r"])
            .stdin(Stdio::piped()),
    );
    let pid = child.child.id().cast_signed();
    let worked = wait_until(follower, |tracking| {
        tracking
            .tracker
            .young_usage(pid)
            .filter(|usage| usage.user_ns > 20_000_000)
    });

    let held = Follower::wait_for(&follower.shared, None);
    drop(child.child.stdin.take());
    assert!(child.wait(Duration::from_secs(10)).code().is_some());
    drop(held);

    let (last, source) = wait_until(follower, |tracking| exit_of(tracking, pid));
    assert!(last.user_ns >= worked.user_ns);
    assert_eq!(
        Some(source.identity().unwrap().unique_id),
        source.watched_unique_id
    );
    assert!(source.verified().is_err());
}

#[test]
fn a_rested_shell_that_runs_another_program_is_read_early_again() {
    // Goal: a shell that waited long enough for the ticks alone to read it, and then became a
    // compiler, still counts what the compiler used where its parent reaps it at once.
    // Method: let a child wait on its input until it is read early no longer, then have it run a
    // program that works, and find that one read early and counted by its exit.
    let (collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
    let follower = &collector.follower;
    let mut child = OwnedChild::spawn(
        Command::new("/bin/bash")
            .args([
                "-c",
                "read -r; exec /bin/bash -c \
                 'for ((i = 0; i < 100000; i++)); do :; done; read -r'",
            ])
            .stdin(Stdio::piped()),
    );
    let pid = child.child.id().cast_signed();
    wait_until(follower, |tracking| tracking.tracker.young_usage(pid));
    wait_until(follower, |tracking| {
        let read = tracking.tracker.young_usage(pid);
        read.is_none().then_some(())
    });

    let input = child.child.stdin.as_mut().unwrap();
    input.write_all(b"\n").unwrap();
    let worked = wait_until(follower, |tracking| {
        tracking
            .tracker
            .young_usage(pid)
            .filter(|usage| usage.user_ns > 20_000_000)
    });
    let held = Follower::wait_for(&follower.shared, None);
    drop(child.child.stdin.take());
    assert!(child.wait(Duration::from_secs(10)).code().is_some());
    drop(held);

    let (last, _) = wait_until(follower, |tracking| exit_of(tracking, pid));
    assert!(last.user_ns >= worked.user_ns);
}

/// The usage the exit of `pid` holds, once discovery has read the exit.
fn exit_of(tracking: &Tracking, pid: i32) -> Option<(Usage, ExitSource)> {
    let mut observations = tracking.tracker.observations().iter();
    observations.find_map(|item| match (&item.event, item.identity.creation) {
        (
            Event::Exit {
                pid: ended, last, ..
            },
            EventCreation::Exit(source),
        ) if *ended == pid => Some((last.unwrap(), source)),
        _ => None,
    })
}

/// What `find` gives once discovery has come that far, within ten seconds.
fn wait_until<T>(follower: &Follower, find: impl Fn(&Tracking) -> Option<T>) -> T {
    for _attempt in 0..10_000 {
        if let Some(found) = find(&Follower::wait_for(&follower.shared, None)) {
            return found;
        }
        thread::sleep(Duration::from_millis(1));
    }
    panic!("discovery did not come this far in ten seconds");
}
