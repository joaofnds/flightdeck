use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::*;
use crate::files::FilesDictionary;
use crate::identity::{IdentityAvailability, ProcessIdentity, ProgramBytes, ProgramReference};
use crate::processes;
use crate::test_process::OwnedChild;
use crate::tracker::{EVENTS_PER_TICK_MAX, Event, EventCreation, Limits};

/// The longest a test waits for the follower to name its child, far past any wait it takes.
const NAMED_WITHIN: Duration = Duration::from_secs(10);

/// Half the total timer budget. A follower that runs out all its waits fails this check.
const CANCEL_WITHIN: Duration = Duration::from_nanos(SLICE_NS * SLICES_MAX / 2);

struct Harness {
    timebase: Timebase,
    tracker: Tracker,
    event_capture: Sweep,
    meter: Meter,
    dictionary: SignallingDictionary,
}

impl Harness {
    fn new(dictionary: SignallingDictionary) -> Self {
        let timebase = Timebase::read().unwrap();
        let limits = Limits {
            process_limit: processes::process_limit().unwrap(),
            events_per_tick_max: EVENTS_PER_TICK_MAX,
        };
        Self {
            timebase,
            tracker: Tracker::new(timebase, Duration::ZERO, limits).unwrap(),
            event_capture: Sweep::new(1),
            meter: Meter::default(),
            dictionary,
        }
    }

    fn quiet() -> Self {
        Self::new(SignallingDictionary::new(b"", mpsc::sync_channel(1).0))
    }

    fn follow_while<T>(&mut self, open: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        follow_while(
            Following {
                timebase: self.timebase,
                tracker: &mut self.tracker,
                event_capture: &mut self.event_capture,
                meter: &mut self.meter,
                dictionary: &mut self.dictionary,
            },
            open,
        )
    }
}

/// A test dictionary that signals once, the first time it names the program `name`, so a test
/// learns that the follower captured its child without a timed wait.
struct SignallingDictionary {
    inner: FilesDictionary,
    name: Vec<u8>,
    named: Option<mpsc::SyncSender<()>>,
}

impl SignallingDictionary {
    fn new(name: &[u8], named: mpsc::SyncSender<()>) -> Self {
        Self {
            inner: FilesDictionary::new(),
            name: name.to_vec(),
            named: Some(named),
        }
    }
}

impl ProgramDictionary for SignallingDictionary {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        if bytes.executable_name == self.name
            && let Some(named) = self.named.take()
        {
            // The channel has room for this one signal and the receiver outlives the join.
            named.try_send(()).unwrap();
        }
        self.inner.intern_program(bytes, program)
    }
}

/// Copies `/bin/cat` under `name`, which no other process runs, signed again so macOS runs the
/// copy, in the test process's scratch directory, which the process removes as it exits.
fn unique_program(name: &str) -> std::path::PathBuf {
    let path = scratch::directory().join(name);
    std::fs::copy("/bin/cat", &path).unwrap();
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&path)
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(signed.success());
    path
}

#[test]
fn keeps_the_start_and_identity_of_a_child_reaped_while_opening() {
    // Goal: a process that starts after the tracker's first listing and ends before the first
    // tick reaches the tick with its program. Method: start a uniquely named child held on its
    // input after the listing; inside the opening, wait for the follower to name it, then end
    // and reap it, and drain the tracker as the first tick would.
    let name = format!("startup-held-{}", std::process::id());
    let program = unique_program(&name);
    let (named, naming) = mpsc::sync_channel(1);
    let mut harness = Harness::new(SignallingDictionary::new(name.as_bytes(), named));
    let mut child = OwnedChild::spawn(Command::new(&program).stdin(Stdio::piped()));
    let pid = child.child.id().cast_signed();

    harness
        .follow_while(|| {
            naming.recv_timeout(NAMED_WITHIN).unwrap();
            drop(child.child.stdin.take());
            assert!(child.wait(NAMED_WITHIN).success());
            Ok(())
        })
        .unwrap();
    let observations: Vec<_> = harness.tracker.drain_observations().collect();

    let start = observations
        .iter()
        .find(|item| matches!(item.event, Event::Start { pid: found, .. } if found == pid))
        .expect("no Start for the child reaped while opening");
    assert!(matches!(
        start.identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { .. }, _)
    ));
}

#[test]
fn gives_what_the_opening_gave_and_leaves_the_tracker_usable() {
    // Goal: following hands the opened value back and returns the tracker ready for the first
    // tick's wait. Method: open a value, then follow once more on this thread.
    let mut harness = Harness::quiet();

    let opened = harness.follow_while(|| Ok(7_u32)).unwrap();
    let deadline = clock::now() + harness.timebase.ticks(1_000_000).unwrap();
    let followed = harness.tracker.follow_until_with_identity(
        deadline,
        &mut harness.meter,
        &mut harness.event_capture,
        &mut harness.dictionary,
    );

    assert_eq!(7, opened);
    assert!(followed.is_ok());
}

#[test]
fn ends_the_following_when_the_opening_fails() {
    // Goal: a failed opening ends the start without waiting on the follower. Method: fail the
    // opening and check that its error comes back before the follower exhausts its waits.
    let mut harness = Harness::quiet();
    let start = Instant::now();

    let opened = harness.follow_while(|| -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::NotFound, "no source"))
    });

    assert_eq!(io::ErrorKind::NotFound, opened.unwrap_err().kind());
    assert!(start.elapsed() < CANCEL_WITHIN);
}

#[test]
fn ends_the_following_when_the_opening_panics() {
    // Goal: a panic while opening reaches the caller rather than leaving the follower following.
    // Method: catch the panic after the join and before the follower exhausts its waits.
    let mut harness = Harness::quiet();
    let start = Instant::now();

    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        harness.follow_while(|| -> io::Result<()> { panic!("opening failed") })
    }));

    assert!(caught.is_err());
    assert!(start.elapsed() < CANCEL_WITHIN);
}
