use super as tests;
use super::super::*;
use crate::files::FilesDictionary;
use crate::identity::ProcessIdentity;
use crate::programs::sweep::Sweep;

/// A look interval short enough that a test sleeps past it, so a poll after that sleep looks.
const LOOK_INTERVAL: Duration = Duration::from_millis(1);
/// A timer no tracker arms, which a test arms itself on the tracker's queue.
const SAFETY_TIMER: usize = 3;
/// Far enough off that a poll that returns at once always returns before it.
const SAFETY_NS: u64 = 10_000_000_000;
const EV_DELETE: u16 = 0x2;

const _: () = assert!(SAFETY_TIMER != DEADLINE_TIMER);
const _: () = assert!(SAFETY_TIMER != LOOK_TIMER);

/// A tracker on a queue of its own that watches only this test process, with nothing to drain,
/// and a meter, a sweep and a dictionary to poll it with.
struct Polled {
    tracker: Tracker,
    meter: Meter,
    sweep: Sweep,
    dictionary: FilesDictionary,
}

impl Polled {
    fn watching_this_process(look_interval: Duration) -> Self {
        let mut tracker = tests::tracker_alone(look_interval, EVENTS_PER_TICK_MAX);
        let mut meter = Meter::default();
        // A pid the first scan listed is known, so a listing without it lets the next one watch
        // it on the tracker's own queue.
        tracker.observe(&[], &mut meter).unwrap();
        tracker
            .observe(&[std::process::id().cast_signed()], &mut meter)
            .unwrap();
        tracker.drain_observations().for_each(drop);

        Self {
            tracker,
            meter,
            sweep: Sweep::new(4),
            dictionary: FilesDictionary::new(),
        }
    }

    fn poll(&mut self) -> io::Result<()> {
        self.tracker
            .poll_with_identity(&mut self.meter, &mut self.sweep, &mut self.dictionary)
    }

    fn poll_through(
        &mut self,
        wait: impl FnMut(&mut Tracker) -> io::Result<usize>,
    ) -> io::Result<()> {
        self.tracker.poll_inner(
            &mut self.meter,
            Some(&mut ProgramCapture {
                identities: &mut self.sweep,
                dictionary: &mut self.dictionary,
            }),
            wait,
        )
    }
}

/// Changes `queue` by `change` alone, taking no event, and gives the receipt `change` asks for.
fn apply(queue: &OwnedFd, change: Kevent) -> Option<Kevent> {
    let none_pending = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let mut eventlist = [Kevent::new(0, 0, 0, 0, 0); EVENTS_PER_WAIT_MAX];
    let taken = take_events(
        queue.as_raw_fd(),
        &[change],
        &mut eventlist,
        Some(&none_pending),
    )
    .unwrap();
    eventlist[..taken].first().copied()
}

/// Arms a timer on `tracker`'s queue that wakes a poll that waits by mistake, so the test fails
/// rather than hangs.
fn arm_safety_timer(tracker: &Tracker) {
    let timebase = Timebase::read().unwrap();
    let at_ticks = clock::now() + timebase.ticks(SAFETY_NS).unwrap();
    let mut timer = follow_until_timer(LOOK_TIMER, at_ticks).unwrap();
    timer.ident = SAFETY_TIMER;

    assert!(apply(&tracker.queue, timer).is_none());
}

/// Whether the safety timer was still armed, which deleting it tells, so no wait took it.
fn disarm_safety_timer(tracker: &Tracker) -> bool {
    let deletion = Kevent::new(SAFETY_TIMER, EVFILT_TIMER, EV_DELETE | EV_RECEIPT, 0, 0);
    let receipt = apply(&tracker.queue, deletion).expect("a receipt for the deletion");

    assert!(receipt.flags & EV_ERROR != 0);
    receipt.data == 0
}

#[test]
fn a_poll_records_the_start_of_a_child_forked_before_it() {
    // Goal: a poll takes the fork already pending and looks for the new process at once, so a
    // child forked before it starts with its program's identity, without waiting for a deadline.
    // Method: watch this process, sleep past the look interval, fork a held child and poll
    // once. Start the walk just before the child so reaped children of concurrent tests
    // cannot leave enough vacant pids to stop the walk before it reaches this one.
    let mut polled = Polled::watching_this_process(LOOK_INTERVAL);
    std::thread::sleep(LOOK_INTERVAL);
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    polled.tracker.newest = pid - 1;

    polled.poll().unwrap();
    let drained: Vec<_> = polled.tracker.drain_observations().collect();
    let counts = polled.tracker.counts();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    let start = drained
        .iter()
        .find(|item| matches!(item.event, Event::Start { pid: found, .. } if found == pid))
        .unwrap_or_else(|| panic!("no start for child {pid}: {drained:?}"));
    assert!(matches!(
        start.identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { .. }, _)
    ));
    assert!(counts.forks > 0);
    assert_eq!(1, counts.leading_walks);
}

#[test]
fn a_poll_with_nothing_pending_returns_at_once_with_nothing_recorded() {
    // Goal: a poll never waits, so one with no event pending returns at once and records nothing.
    // Method: poll a tracker whose own queue watches no process, with a safety timer armed far
    // off on that queue, then drain and disarm it. A poll that waited would take that timer
    // rather than hang, and deleting it would then find it gone.
    let mut tracker = tests::tracker_alone(LOOK_INTERVAL, EVENTS_PER_TICK_MAX);
    arm_safety_timer(&tracker);

    tracker
        .poll_with_identity(
            &mut Meter::default(),
            &mut Sweep::new(4),
            &mut FilesDictionary::new(),
        )
        .unwrap();
    let drained = tracker.drain_observations().count();

    assert!(
        disarm_safety_timer(&tracker),
        "the poll waited for the safety timer"
    );
    assert_eq!(0, drained);
}

#[test]
fn a_poll_leaves_the_look_it_defers_to_the_next_wait() {
    // Goal: a poll that takes a fork inside the look interval arms no deadline and keeps the look
    // timer it defers for the next wait to arm, which still returns at its own deadline.
    // Method: watch this process with a look interval of an hour, fork a child, poll once, read
    // the timers left to arm, then follow to a deadline a few milliseconds away.
    let mut polled = Polled::watching_this_process(Duration::from_hours(1));
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));

    polled.poll().unwrap();
    let deferred: Vec<_> = polled
        .tracker
        .timers
        .iter()
        .map(|timer| timer.ident)
        .collect();
    tests::follow_for(&mut polled.tracker, &mut Meter::default(), 5);
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert_eq!(vec![LOOK_TIMER], deferred);
    assert_eq!(0, polled.tracker.counts().walks());
}

#[test]
fn a_signal_before_a_poll_returns_lets_the_tracker_go_on() {
    // Goal: a signal that ends a poll before it returns any event is no failure of the poll, so
    // acquisition goes on and the tracker still takes calls.
    // Method: poll through a wait that a signal ends, then read the counts and poll for real.
    let mut polled = Polled::watching_this_process(LOOK_INTERVAL);

    let polled_through_signal =
        polled.poll_through(|_tracker| Err(io::ErrorKind::Interrupted.into()));

    polled_through_signal.unwrap();
    assert_eq!(0, polled.tracker.counts().walks());
    polled.poll().unwrap();
}

#[test]
fn a_signal_in_the_poll_of_a_tracker_holding_a_start_polls_again() {
    // Goal: as in a follow, a signal that ends a poll's wait while the tracker holds a start
    // neither ends the poll nor loses the start, so the poll waits again.
    // Method: hold a child's start, poll through a signal and then an empty batch, count the
    // waits and drain.
    let mut polled = Polled::watching_this_process(LOOK_INTERVAL);
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    polled
        .tracker
        .observe(&[std::process::id().cast_signed(), pid], &mut polled.meter)
        .unwrap();
    let mut waits = 0;

    let returned = polled.poll_through(|_tracker| {
        waits += 1;
        if waits == 1 {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(0)
        }
    });
    let drained: Vec<_> = polled.tracker.drain_observations().collect();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    returned.unwrap();
    assert_eq!(2, waits);
    assert_eq!(1, drained.len());
    assert!(matches!(drained[0].event, Event::Start { pid: found, .. } if found == pid));
}

#[test]
fn an_interruption_reported_in_a_returned_batch_is_a_failure() {
    // Goal: a partially handled batch cannot be resumed like an interrupted wait.
    // Method: deliver a fork and a kernel error together, then check the poll cannot
    // mistake the error for a signal that arrived before the wait returned.
    const EINTR: isize = 4;
    let mut polled = Polled::watching_this_process(LOOK_INTERVAL);

    let failed = polled.poll_through(|tracker| {
        tracker.eventlist[0] = Kevent::new(1, EVFILT_PROC, 0, NOTE_FORK, 0);
        tracker.eventlist[1] = Kevent::new(2, EVFILT_PROC, EV_ERROR, 0, EINTR);
        Ok(2)
    });

    assert_eq!(io::ErrorKind::Other, failed.unwrap_err().kind());
    assert!(polled.tracker.failed);
}

#[test]
fn a_poll_whose_wait_fails_reports_the_failure() {
    // Goal: a failure of the poll's wait other than a signal reaches the caller.
    // Method: poll through a wait that fails with invalid data.
    let mut polled = Polled::watching_this_process(LOOK_INTERVAL);

    let failed = polled.poll_through(|_tracker| Err(io::ErrorKind::InvalidData.into()));

    assert_eq!(io::ErrorKind::InvalidData, failed.unwrap_err().kind());
}
