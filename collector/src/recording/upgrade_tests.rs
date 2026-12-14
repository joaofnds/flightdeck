use std::cell::Cell;
use std::fs;
use std::time::{Duration, Instant};

use super::*;
use crate::recording::legacy_fixture;

struct Fixture {
    old: PathBuf,
    files: PathBuf,
}

impl Fixture {
    /// Makes a legacy recording whose recorder left its control file, as 0.3.54 does.
    fn new() -> Self {
        let legacy = legacy_fixture::legacy(4);
        drop(Control::create(&legacy.old).unwrap());
        Self {
            old: legacy.old,
            files: legacy.files,
        }
    }

    fn lock(&self, name: &str) -> private::FileLock {
        private::FileLock::try_lock(&self.old.join(name)).unwrap()
    }

    fn begin(&self, timer: &mut FakeTimer<impl FnMut(u32)>) -> io::Result<Upgrade> {
        Upgrade::begin_with(&self.old, &self.files, timer)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(self.old.parent().unwrap()).unwrap();
    }
}

/// A monotonic clock that advances by what it is asked to sleep, scaled by `pace`, plus `late`
/// on the first sleep and `drift` after each reading, and runs `during` with the number of each
/// sleep, so a test acts while the launch waits.
struct FakeTimer<F> {
    now: Cell<Instant>,
    pace: u32,
    late: Duration,
    drift: Duration,
    slept: Vec<Duration>,
    sleeps: u32,
    during: F,
}

impl<F: FnMut(u32)> FakeTimer<F> {
    fn new(pace: u32, during: F) -> Self {
        Self {
            now: Cell::new(Instant::now()),
            pace,
            late: Duration::ZERO,
            drift: Duration::ZERO,
            slept: Vec::new(),
            sleeps: 0,
            during,
        }
    }

    fn late(mut self, late: Duration) -> Self {
        self.late = late;
        self
    }

    fn drift(mut self, drift: Duration) -> Self {
        self.drift = drift;
        self
    }
}

impl<F: FnMut(u32)> Timer for FakeTimer<F> {
    fn now(&self) -> Instant {
        let now = self.now.get();
        self.now.set(now + self.drift);
        now
    }

    fn sleep(&mut self, duration: Duration) {
        let mut now = self.now.get() + duration * self.pace;
        if self.sleeps == 0 {
            now += self.late;
        }
        self.now.set(now);
        self.slept.push(duration);
        self.sleeps += 1;
        (self.during)(self.sleeps);
    }
}

#[test]
fn a_recorder_that_releases_its_locks_after_the_stop_hands_over_its_policy() {
    // Goal: the first launch succeeds when 0.3.54 takes a while to exit after the stop.
    // Method: hold two role locks and release them on the third sleep.
    let fixture = Fixture::new();
    let held = Cell::new(Some((fixture.lock("lock"), fixture.lock("recorder.lock"))));
    let mut timer = FakeTimer::new(1, |sleep| {
        if sleep == 3 {
            held.take();
        }
    });

    let upgrade = fixture.begin(&mut timer);

    assert!(upgrade.is_ok());
    assert_eq!(timer.sleeps, 3);
    assert!(Control::open(&fixture.old).unwrap().stopping());
    assert_eq!(fs::read(fixture.files.join("period")).unwrap(), b"60");
}

#[test]
fn the_launch_waits_with_no_role_lock_of_its_own() {
    // Goal: waiting never keeps the stopping recorder from a lock it takes in order.
    // Method: hold the last role lock, and take the first one during each sleep.
    let fixture = Fixture::new();
    let _persister = fixture.lock("persister.lock");
    let taken = Cell::new(0);
    let mut timer = FakeTimer::new(1, |_| {
        drop(fixture.lock("registration.lock"));
        taken.set(taken.get() + 1);
    });

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(taken.get(), timer.sleeps);
    assert!(taken.get() > 0);
}

#[test]
fn a_recorder_that_keeps_its_locks_past_the_wait_refuses_the_launch() {
    // Goal: a recorder that never exits ends the launch with a timeout and leaves both roots.
    // Method: hold a role lock while the clock advances by each sleep.
    let fixture = Fixture::new();
    let _recorder = fixture.lock("recorder.lock");
    let mut timer = FakeTimer::new(1, |_| {});

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(timer.sleeps, 100);
    assert!(fixture.old.join("identity").exists());
    assert!(!fixture.files.exists());
}

#[test]
fn a_clock_that_does_not_advance_still_ends_the_wait() {
    // Goal: the wait has a fixed number of attempts whatever the clock reads.
    // Method: hold a role lock while the clock stands still.
    let fixture = Fixture::new();
    let _recorder = fixture.lock("recorder.lock");
    let mut timer = FakeTimer::new(0, |_| {});

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(timer.sleeps + 1, STOP_RELEASE_ATTEMPTS_MAX);
}

#[test]
fn a_policy_changed_during_the_wait_refuses_the_launch_at_once() {
    // Goal: the wait never adopts a recording whose policy moved after it was read.
    // Method: change the legacy period during the first sleep, then release the lock.
    let fixture = Fixture::new();
    let held = Cell::new(Some(fixture.lock("recorder.lock")));
    let mut timer = FakeTimer::new(1, |_| {
        private::atomic_write(&fixture.old.join("retention"), "period", b"86400").unwrap();
        held.take();
    });

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.files.exists());
}

#[test]
fn a_recording_replaced_during_the_wait_refuses_the_launch_at_once() {
    // Goal: the wait never adopts another recording at the same path.
    // Method: rewrite the identity during the first sleep, then release the lock.
    let fixture = Fixture::new();
    let held = Cell::new(Some(fixture.lock("recorder.lock")));
    let mut timer = FakeTimer::new(1, |_| {
        format::create(&fixture.old, Identity([3, 4])).unwrap();
        held.take();
    });

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.files.exists());
}

#[test]
fn a_held_lock_without_a_control_file_refuses_the_launch_at_once() {
    // Goal: only a stop this launch asked for is waited on.
    // Method: remove the control file and hold a role lock.
    let fixture = Fixture::new();
    fs::remove_file(fixture.old.join("recorder.control")).unwrap();
    let _recorder = fixture.lock("recorder.lock");
    let mut timer = FakeTimer::new(1, |_| {});

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(timer.sleeps, 0);
}

#[test]
fn a_linked_role_lock_refuses_the_launch_at_once() {
    // Goal: an unsafe lock file is never waited on, since no exit repairs it.
    // Method: give a role lock a second hard link.
    let fixture = Fixture::new();
    fs::write(fixture.old.join("collector.lock"), b"").unwrap();
    fs::hard_link(
        fixture.old.join("collector.lock"),
        fixture.old.join("collector.link"),
    )
    .unwrap();
    let mut timer = FakeTimer::new(1, |_| {});

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(timer.sleeps, 0);
}

#[test]
fn a_sleep_past_the_wait_refuses_the_launch_though_the_locks_came_free() {
    // Goal: a launch that wakes past its wait never resumes the migration.
    // Method: sleep twenty seconds once, and release the lock during that sleep.
    let fixture = Fixture::new();
    let held = Cell::new(Some(fixture.lock("recorder.lock")));
    let mut timer = FakeTimer::new(1, |_| {
        held.take();
    })
    .late(Duration::from_secs(20));

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.files.exists());
}

#[test]
fn the_last_sleep_ends_at_the_wait() {
    // Goal: no sleep asks past what remains of the wait.
    // Method: hold a role lock, and leave fifty milliseconds after the first sleep.
    let fixture = Fixture::new();
    let _recorder = fixture.lock("recorder.lock");
    let mut timer = FakeTimer::new(1, |_| {}).late(Duration::from_millis(9_850));

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        timer.slept,
        [Duration::from_millis(100), Duration::from_millis(50)]
    );
}

#[test]
fn a_role_lock_renamed_while_held_refuses_the_launch() {
    // Goal: a new file at a held lock's path never stands in for the lock the recorder holds.
    // Method: hold the recorder lock, then move it aside and leave an unheld file in its place.
    let fixture = Fixture::new();
    let _recorder = fixture.lock("recorder.lock");
    let mut timer = FakeTimer::new(1, |_| {
        fs::rename(
            fixture.old.join("recorder.lock"),
            fixture.old.join("recorder.moved"),
        )
        .unwrap();
        drop(fixture.lock("recorder.lock"));
    });

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.files.exists());
}

#[test]
fn a_role_lock_unlinked_while_held_refuses_the_launch() {
    // Goal: the launch never makes a lock file again for a recorder that still holds the old one.
    // Method: hold the recorder lock, then unlink its path.
    let fixture = Fixture::new();
    let _recorder = fixture.lock("recorder.lock");
    let mut timer = FakeTimer::new(1, |_| {
        fs::remove_file(fixture.old.join("recorder.lock")).unwrap();
    });

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.old.join("recorder.lock").exists());
    assert!(!fixture.files.exists());
}

#[test]
fn locks_taken_after_the_wait_ran_out_are_let_go() {
    // Goal: the reads between the last sleep and the locks cannot carry the launch past the wait.
    // Method: end the first sleep at the wait's last instant, let each reading of the clock
    // advance it a millisecond, and release the lock during that sleep.
    let fixture = Fixture::new();
    let held = Cell::new(Some(fixture.lock("recorder.lock")));
    let mut timer = FakeTimer::new(1, |_| {
        held.take();
    })
    .late(Duration::from_millis(9_898))
    .drift(Duration::from_millis(1));

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::TimedOut);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.files.exists());
    drop(fixture.lock("recorder.lock"));
}

#[test]
fn a_later_role_lock_replaced_behind_a_busy_one_refuses_the_launch() {
    // Goal: a lock the first try never reached is still held to the file it named at the stop.
    // Method: hold the first and last role locks, replace the last with an unheld file during the
    // first sleep, then release the first.
    let fixture = Fixture::new();
    let registration = Cell::new(Some(fixture.lock("registration.lock")));
    let _persister = fixture.lock("persister.lock");
    let mut timer = FakeTimer::new(1, |_| {
        fs::rename(
            fixture.old.join("persister.lock"),
            fixture.old.join("persister.moved"),
        )
        .unwrap();
        drop(fixture.lock("persister.lock"));
        registration.take();
    });

    let upgrade = fixture.begin(&mut timer);

    assert_eq!(upgrade.err().unwrap().kind(), io::ErrorKind::InvalidData);
    assert_eq!(timer.sleeps, 1);
    assert!(!fixture.files.exists());
}
