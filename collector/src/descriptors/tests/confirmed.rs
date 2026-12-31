use super::child::spawn_with_streams_only;
use super::saved::{grants, now};
use super::*;
use crate::descriptors::native::VERIFIED;
use crate::test_process::OwnedChild;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

/// A shell that becomes another program, with its PID and its files, when it is told to.
struct ExecChild(OwnedChild);

impl ExecChild {
    /// Starts bash by its own name, since macOS's `/bin/sh` becomes another program about a
    /// millisecond after it starts, which would change the identity the test just read.
    fn new() -> Self {
        Self(spawn_with_streams_only(
            Command::new("/bin/bash")
                .args(["-c", "read order; exec /bin/cat"])
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        ))
    }

    fn identity(&mut self) -> ProcessIdentity {
        target(Timebase::read().unwrap(), &mut self.0.child).unwrap()
    }

    fn exec(&mut self) {
        let before = self.identity();
        let input = self.0.child.stdin.as_mut().unwrap();
        input.write_all(b"\n").unwrap();
        for _attempt in 0..1_000 {
            if self.identity().pid_version != before.pid_version {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the shell never became another program");
    }

    fn finish(mut self) {
        drop(self.0.child.stdin.take());
        assert!(self.0.wait(Duration::from_secs(5)).success());
    }
}

/// Scans the process of `identity` at one tick, and gives the checks of it that took.
fn scan(scans: &mut PendingScans<1>, identity: ProcessIdentity, tick: u64) -> (Place, usize) {
    let (position, sample) = sample_enrolled(&[Ok(identity)], tick);
    VERIFIED.set(0);
    scans.observe(&sample).unwrap();
    scans.confirm(position, &sample).unwrap();

    (place_of(position, &sample).unwrap(), VERIFIED.get())
}

#[test]
fn a_lifetime_the_last_scan_confirmed_is_checked_after_a_scan_alone() {
    // Goal: a process pays for the check before its scan only until one confirmed it. Method:
    // count the checks of three scans of one child.
    let (_root, [files, _]) = grants("confirmed-once");
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([files], run, 1).unwrap();
    let mut child = ExecChild::new();
    let identity = child.identity();

    let checks = [1, 2, 3].map(|tick| scan(&mut scans, identity, tick).1);

    assert_eq!(checks, [2, 1, 1]);
    child.finish();
    scans.finish().stop(&now()).unwrap();
}

#[test]
fn a_confirmed_process_that_ran_another_program_since_gives_nothing() {
    // Goal: the one check still finds that the sample's program image is gone, and the scan after
    // it checks on both sides again. Method: confirm a shell, have it become `cat`, and scan with
    // the shell's identity, then with that of `cat`.
    let (_root, [files, _]) = grants("confirmed-image");
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([files], run, 1).unwrap();
    let mut child = ExecChild::new();
    let shell = child.identity();
    scan(&mut scans, shell, 1);
    child.exec();

    let (place, checks) = scan(&mut scans, shell, 2);

    let changed = Err(Gap::Failed(Failure::Changed));
    assert_eq!(
        scans.confirmed().report(place, shell, Source::Files),
        changed
    );
    assert_eq!(checks, 1);
    let cat = child.identity();
    let (place, checks) = scan(&mut scans, cat, 3);
    let report = scans.confirmed().report(place, cat, Source::Files);
    assert_eq!(report.unwrap().count, 2);
    assert_eq!(checks, 2);
    child.finish();
    scans.finish().stop(&now()).unwrap();
}
