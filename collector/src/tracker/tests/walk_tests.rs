use super as tests;
use super::super::walk::{newest_after, pid_after};
use super::super::*;
use crate::identity::{IdentityAvailability, ProgramBytes, ProgramReference};
use crate::programs::{sweep::Sweep, test_dictionary::TestDictionary};

#[test]
fn a_fork_already_waiting_before_a_fallback_shares_its_listing() {
    // Goal: a notice queued behind an empty walk needs no second full listing.
    // Method: deliver a fork with another real fork pending on the parent's private queue.
    let parent = std::process::id().cast_signed();
    let mut tracker = watching_only(parent);
    let mut meter = Meter::default();
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();

    tracker
        .poll_inner(&mut meter, None, |tracker| {
            let index = known_index(parent, tracker.known.len())?;
            tracker.eventlist[0] = tests::process_event(index, NOTE_FORK);
            Ok(1)
        })
        .unwrap();
    let counts = tracker.counts();
    let starts = starts_of(&mut tracker);
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert_eq!(2, counts.forks);
    assert_eq!(1, counts.short_walk_rescans);
    assert_eq!(1, starts.iter().filter(|&&start| start == pid).count());
}

#[test]
fn a_fallback_at_the_deadline_leaves_a_later_fork_for_the_next_tick() {
    // Serve a deadline and fork together with another real fork already on the queue.
    let mut tracker = watching_only(std::process::id().cast_signed());
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let parent = known_index(std::process::id().cast_signed(), tracker.known.len()).unwrap();

    let wake = tracker
        .follow_until_wake(&mut Meter::default(), None, |tracker| {
            tracker.eventlist[0] = tests::process_event(parent, NOTE_FORK);
            tracker.eventlist[1] = tests::timer_event(DEADLINE_TIMER);
            Ok(2)
        })
        .unwrap()
        .unwrap();
    let pending = tracker.poll_wait().unwrap();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert!(wake.due);
    assert_eq!(1, tracker.counts().forks);
    assert!(tracker.eventlist[..pending].iter().any(|notice| {
        notice.filter == EVFILT_PROC && notice.ident == parent && notice.fflags & NOTE_FORK != 0
    }));
}

fn watching_only(pid: i32) -> Tracker {
    let mut tracker = tests::tracker_alone(Duration::ZERO, EVENTS_PER_TICK_MAX);
    let mut meter = Meter::default();
    tracker.changes.clear();
    tracker
        .changes
        .push(watch(known_index(pid, tracker.known.len()).unwrap()));
    tracker.submit_watches(&mut meter).unwrap();
    tracker.newest = empty_run_start(&tracker);
    tracker
}

#[test]
fn a_queued_exit_keeps_its_pid_after_an_exec_in_the_first_batch() {
    // Reap a watched child before serving a fork and exec. The exit occupies
    // the next slot, so reading its index relative to the second read is wrong.
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let parent = std::process::id().cast_signed();
    let mut tracker = watching_only(pid);
    let mut meter = Meter::default();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        tracker
            .poll_inner(&mut meter, None, |tracker| {
                let index = known_index(parent, tracker.known.len())?;
                tracker.eventlist[0] = tests::process_event(index, NOTE_FORK | NOTE_EXEC);
                Ok(1)
            })
            .unwrap();
    });
    let mut events = tracker.drain_events();

    assert_eq!(0, allocations);
    assert_eq!(Some(Event::Exec { pid: parent }), events.next());
    assert!(matches!(
        events.next(),
        Some(Event::Exit { pid: found, noticed: Noticed::OnExit, .. }) if found == pid
    ));
}

#[test]
fn a_deadline_taken_before_the_fallback_still_ends_the_wait() {
    // Queue an already due one-shot timer behind the first fork notice.
    let mut tracker = tests::tracker_alone(Duration::ZERO, EVENTS_PER_TICK_MAX);
    tracker.newest = empty_run_start(&tracker);
    let mut timer = follow_until_timer(DEADLINE_TIMER, 1).unwrap();
    timer.flags |= EV_RECEIPT;
    let count = take_events(
        tracker.queue.as_raw_fd(),
        &[timer],
        &mut tracker.eventlist[..1],
        Some(&Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        }),
    )
    .unwrap();
    assert_eq!(1, count);
    assert_eq!(0, tracker.eventlist[0].data);

    let wake = tracker
        .follow_until_wake(&mut Meter::default(), None, |tracker| {
            tracker.eventlist[0] = tests::process_event(1, NOTE_FORK);
            Ok(1)
        })
        .unwrap()
        .unwrap();

    assert!(wake.due);
    assert_eq!(1, tracker.counts().short_walk_rescans);
}

#[test]
fn a_child_reaped_while_reading_an_exec_still_has_one_start() {
    // Goal: a child present at the fork wake can disappear during the same batch's exec read.
    // Method: reap it when the dictionary receives the exec's program, before reading starts.
    start_during_exec(Path::Walk, Owner::New);
}

#[test]
fn a_short_walk_lists_the_child_before_reading_an_exec() {
    // Goal: the fallback listing observes the same boundary as the walk.
    // Method: put the cursor before a gap longer than the walk and reap during the exec read.
    start_during_exec(Path::Listing, Owner::New);
}

#[test]
fn the_walk_does_not_restart_a_watched_child_omitted_from_a_listing() {
    // Omit a watched PID once, then reap it during exec processing.
    start_during_exec(Path::Walk, Owner::Omitted);
}

#[test]
fn the_fallback_does_not_restart_a_watched_child_omitted_from_a_listing() {
    // Force a full listing to rediscover the omitted child before reap.
    start_during_exec(Path::Listing, Owner::Omitted);
}

#[test]
fn the_fallback_recognizes_a_replacement_before_the_exec_read_reaps_it() {
    // Present the old watch's exit together with the fork, beyond the walk's reach.
    start_during_exec(Path::Listing, Owner::Replacement);
}

#[test]
fn the_walk_reports_a_replacement_after_the_old_owners_exit() {
    // Match the exit to the old watch, leaving a live replacement at the PID.
    start_during_exec(Path::Walk, Owner::Replacement);
}

#[test]
fn a_stale_exit_cannot_restart_a_live_process_at_the_same_pid() {
    // The older token cannot release the current watch, even with a fork pending.
    start_during_exec(Path::Walk, Owner::StaleExit);
}

#[derive(Clone, Copy)]
enum Path {
    Walk,
    Listing,
}

#[derive(Clone, Copy)]
enum Owner {
    New,
    Omitted,
    Replacement,
    StaleExit,
}

struct ReapOnExec {
    child: tests::ExitChild,
    programs: TestDictionary,
}

impl ProgramDictionary for ReapOnExec {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        if self.child.0.stdin.is_some() {
            tests::release(&mut self.child.0);
            assert!(self.child.0.wait().unwrap().success());
        }
        self.programs.intern_program(bytes, program)
    }
}

fn start_during_exec(path: Path, owner: Owner) {
    let mut tracker = tests::tracker(Duration::ZERO);
    tracker.drain_observations().for_each(drop);
    let mut dictionary = ReapOnExec {
        child: tests::ExitChild(tests::spawn_held("/bin/cat", &[])),
        programs: TestDictionary::new(8),
    };
    let pid = dictionary.child.0.id().cast_signed();
    let parent = std::process::id().cast_signed();
    let listing = matches!(path, Path::Listing);
    let newest = if listing {
        empty_run_start(&tracker)
    } else {
        pid_before(pid)
    };
    start_during_exec_prepare(&mut tracker, owner, pid, parent);
    tracker.newest = newest;
    let (capture, mut blocks) = stream::channel(1).unwrap();
    tracker.attach(capture).unwrap();
    let index = known_index(parent, tracker.known.len()).unwrap();

    tracker
        .poll_inner(
            &mut Meter::default(),
            Some(&mut ProgramCapture {
                identities: &mut Sweep::new(4),
                dictionary: &mut dictionary,
            }),
            |tracker| {
                let mut notice = tests::process_event(index, NOTE_FORK | NOTE_EXEC);
                notice.udata = tracker.known[index].watch.token();
                tracker.eventlist[0] = notice;
                if matches!(owner, Owner::Replacement | Owner::StaleExit) {
                    let child = known_index(pid, tracker.known.len())?;
                    let mut exit = tests::process_event(child, NOTE_EXIT);
                    exit.udata = tracker.known[child].watch.token()
                        - usize::from(matches!(owner, Owner::StaleExit));
                    tracker.eventlist[1] = exit;
                    return Ok(2);
                }
                Ok(1)
            },
        )
        .unwrap();

    assert!(dictionary.child.0.stdin.is_none());
    if listing {
        assert_eq!(1, tracker.counts.short_walk_rescans);
    }
    let drained = start_during_exec_drain(&mut tracker, &mut blocks);
    start_during_exec_check(drained, owner, pid, parent);
}

fn start_during_exec_prepare(tracker: &mut Tracker, owner: Owner, pid: i32, parent: i32) {
    if matches!(owner, Owner::Replacement) {
        // Model the previous owner's slot without installing a real watch on
        // the replacement. Its own watch belongs after the simulated exit.
        let previous = tracker.known[known_index(parent, tracker.known.len()).unwrap()];
        let index = known_index(pid, tracker.known.len()).unwrap();
        tracker.known[index] = previous;
    } else if !matches!(owner, Owner::New) {
        tracker
            .observe(&[parent, pid], &mut Meter::default())
            .unwrap();
        if matches!(owner, Owner::Omitted) {
            tracker.observe(&[parent], &mut Meter::default()).unwrap();
        }
        tracker.drain_observations().for_each(drop);
    }
}

fn start_during_exec_drain(
    tracker: &mut Tracker,
    blocks: &mut stream::Blocks,
) -> Vec<EventObservation> {
    tracker.end_interval().unwrap();
    let drained: Vec<_> = tracker.drain_observations().collect();
    let mut events = drained.iter();
    blocks
        .try_read(|_, records| {
            records
                .visit(|item| assert_eq!(events.next(), Some(item)))
                .unwrap();
        })
        .unwrap()
        .unwrap();
    assert!(events.next().is_none());
    drained
}

fn start_during_exec_check(drained: Vec<EventObservation>, owner: Owner, pid: i32, parent: i32) {
    let mut events = drained.into_iter();
    assert_eq!(Event::Exec { pid: parent }, events.next().unwrap().event);
    let mut child = events.filter(|event| event.identity.pid == pid);
    match owner {
        Owner::StaleExit => {
            assert!(matches!(child.next().unwrap().event, Event::Exit { .. }));
            assert!(child.next().is_none());
            return;
        }
        Owner::Omitted => {
            assert!(child.next().is_none());
            return;
        }
        Owner::Replacement => assert!(matches!(child.next().unwrap().event, Event::Exit { .. })),
        Owner::New => {}
    }
    let start = child
        .next()
        .expect("the fork wake saw the child before reap");
    assert!(matches!(start.event, Event::Start { .. }));
    assert!(matches!(
        start.identity.creation,
        EventCreation::Program(
            ProcessIdentity::Unavailable {
                creation: None,
                reason: IdentityUnavailable::Gone
            },
            None
        )
    ));
    assert!(matches!(child.next().unwrap().event, Event::Exit { .. }));
    assert!(child.next().is_none());
}

#[test]
fn the_walk_and_listing_can_fill_two_registrations_without_allocating() {
    // Limit registrations to one slot and queue one distinct owner from each search.
    let mut tracker = tests::tracker_with_event_capacity(2);
    let child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let owners = [std::process::id().cast_signed(), child.0.id().cast_signed()];
    tracker.changes = Vec::with_capacity(1);
    for pid in owners {
        tracker.discoveries.push(Discovery {
            pid,
            report: true,
            seen: None,
        });
    }

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        tracker.look_end(&mut Meter::default(), None).unwrap();
    });

    assert_eq!(0, allocations);
    assert_eq!(owners.as_slice(), starts_of(&mut tracker));
    for pid in owners {
        let index = known_index(pid, tracker.known.len()).unwrap();
        assert!(tracker.known[index].watch.active);
    }
}

#[test]
fn an_exit_after_a_listing_omission_cannot_restart_the_zombie() {
    // Deliver the exit alongside a fork while the child remains unreaped.
    omitted_zombie(true);
}

#[test]
fn a_listing_after_an_exit_only_wake_cannot_restart_the_zombie() {
    // Let a new listing see the omitted child after the watch has been retired.
    omitted_zombie(false);
}

fn omitted_zombie(with_fork: bool) {
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut child = tests::ExitChild(processes::child_that_has_exited());
    let pid = child.0.id().cast_signed();
    let index = known_index(pid, tracker.known.len()).unwrap();
    let parent = known_index(std::process::id().cast_signed(), tracker.known.len()).unwrap();
    tracker.known[index].watch = tracker.known[parent].watch;
    tracker.newest = pid_before(pid);
    tracker.drain_observations().for_each(drop);

    tracker
        .poll_inner(&mut Meter::default(), None, |tracker| {
            let mut exit = tests::process_event(index, NOTE_EXIT);
            exit.udata = tracker.known[index].watch.token();
            tracker.eventlist[0] = exit;
            if with_fork {
                tracker.eventlist[1] = tests::process_event(parent, NOTE_FORK);
                return Ok(2);
            }
            Ok(1)
        })
        .unwrap();
    if !with_fork {
        tracker.observe(&[pid], &mut Meter::default()).unwrap();
    }
    child.0.wait().unwrap();

    assert!(!starts_of(&mut tracker).contains(&pid));
}

#[test]
fn a_fork_notice_alone_never_creates_a_start_for_a_reaped_child() {
    // Goal: a parent's fork is no evidence of which PID the child held.
    // Method: reap before the poll, so neither the walk nor a listing can see the child.
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut child = processes::child_that_has_exited();
    let pid = child.id().cast_signed();
    child.wait().unwrap();
    tracker.newest = pid_before(pid);
    tracker.drain_observations().for_each(drop);

    tracker
        .poll_inner(&mut Meter::default(), None, |tracker| {
            let parent = known_index(std::process::id().cast_signed(), tracker.known.len())?;
            tracker.eventlist[0] = tests::process_event(parent, NOTE_FORK);
            Ok(1)
        })
        .unwrap();

    assert!(!starts_of(&mut tracker).contains(&pid));
}

#[test]
fn the_pid_after_the_last_one_macos_hands_out_is_the_first_after_a_wrap() {
    // Goal: a walk follows the order macOS hands pids out in, which wraps from 99,998 to 100.
    // Method: step from a pid in the middle, from the last before the wrap and from the first
    // after it.
    assert_eq!(1_235, pid_after(1_234));
    assert_eq!(100, pid_after(99_998));
    assert_eq!(101, pid_after(100));
}

#[test]
fn a_pid_macos_does_not_hand_out_in_a_lap_is_followed_by_the_next_one_it_does() {
    // Goal: the newest pid known comes from a listing, so a pid macOS has never handed out in a
    // lap, such as the highest the known table holds, moves a walk on rather than stopping the
    // collector.
    // Method: step from the highest pid the known table holds and from the kernel's own.
    assert_eq!(100, pid_after(processes::PID_MAX));
    assert_eq!(1, pid_after(0));
}

#[test]
fn the_newest_pid_moves_to_the_furthest_new_pid_ahead_of_it() {
    // Goal: the newest pid known moves to the new pid handed out last, counting across a wrap,
    // and never back to a pid handed out before it.
    // Method: give new pids ahead of it, across a wrap, and behind it.
    assert_eq!(
        1_003,
        newest_after(1_000, [1_001, 1_003, 1_002].into_iter())
    );
    assert_eq!(150, newest_after(99_990, [99_995, 150].into_iter()));
    assert_eq!(1_000, newest_after(1_000, [999, 400].into_iter()));
    assert_eq!(1_000, newest_after(1_000, [].into_iter()));
}

#[test]
fn a_tracker_starts_from_the_newest_process_it_lists() {
    // Goal: the first walk starts at the process macOS started last, so it finds what starts
    // after the tracker does.
    // Method: start a child, then a tracker, and check its newest pid is the child's or one
    // handed out after it.
    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();

    let tracker = tests::tracker(Duration::ZERO);

    child.wait().unwrap();
    assert_eq!(
        tracker.newest,
        newest_after(child_pid, [tracker.newest].into_iter())
    );
}

#[test]
fn a_look_finds_a_new_process_by_walking_without_listing_every_pid() {
    // Goal: a look finds a process started past the newest pid the tracker knows by walking the
    // pids past it, rather than by listing every pid.
    // Method: start a child, put the newest pid known just before the child's, look with no
    // fork counted, so no shortfall can list, and read the starts and the listings.
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut meter = Meter::default();
    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();
    tracker.newest = pid_before(child_pid);
    tracker.drain_observations().for_each(drop);
    let scans_before = tracker.scans;

    assert!(!tracker.walk_fell_short(&mut meter).unwrap());
    tracker.look_end(&mut meter, None).unwrap();
    let starts = starts_of(&mut tracker);
    child.wait().unwrap();

    assert!(starts.contains(&child_pid), "{starts:?}");
    assert_eq!(scans_before, tracker.scans);
}

#[test]
fn a_walk_that_falls_short_of_the_forks_lists_every_pid() {
    // Goal: a walk that accounts for fewer pids than the wake's forks has lost its place, so the
    // tracker lists every pid and finds the new process that way.
    // Method: put the newest pid known behind a run of pids no process holds, so a walk from it
    // ends before it reaches the pids handed out since, start a child, and follow until its
    // start is reported.
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut meter = Meter::default();
    tracker.newest = empty_run_start(&tracker);
    let before = tracker.counts();

    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();
    follow_until_started(&mut tracker, &mut meter, child_pid);
    child.wait().unwrap();

    let since = tracker.counts().since(&before);
    assert!(since.short_walk_rescans > 0, "{since:?}");
}

#[test]
fn a_walk_takes_no_exited_process_s_unreaped_pid_for_a_new_one() {
    // Goal: a pid that a process the tracker saw exit still holds, until its parent reaps it,
    // is that old process and not a new one.
    // Method: hold an exited, unreaped child that the tracker lists and marks exited, put the
    // newest pid known just before it, start a second child, follow until its start is
    // reported, and look for a start of the first.
    let mut exited = processes::child_that_has_exited();
    let exited_pid = i32::try_from(exited.id()).unwrap();
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut meter = Meter::default();
    let index = known_index(exited_pid, tracker.known.len()).unwrap();
    assert_eq!(tracker.scans, tracker.known[index].found_in);
    tracker.known[index].watch.exited = true;
    tracker.newest = exited_pid - 1;
    tracker.drain_observations().for_each(drop);

    let mut child = tests::spawn_sleeper();
    let child_pid = i32::try_from(child.id()).unwrap();
    let starts = follow_until_started(&mut tracker, &mut meter, child_pid);
    child.wait().unwrap();
    exited.wait().unwrap();

    assert!(!starts.contains(&exited_pid), "{starts:?}");
}

/// Follows `tracker` a step at a time until it reports the start of `pid`, and gives every
/// start it reported on the way. Fails after `STEPS_MAX` steps.
fn follow_until_started(tracker: &mut Tracker, meter: &mut Meter, pid: i32) -> Vec<i32> {
    let mut starts = Vec::new();
    for _ in 0..tests::STEPS_MAX {
        tests::follow_for(tracker, meter, tests::STEP_MS);
        starts.extend(starts_of(tracker));
        if starts.contains(&pid) {
            return starts;
        }
    }
    panic!("no start of {pid} after {} steps", tests::STEPS_MAX);
}

/// The pids of the starts `tracker` reported since they were last drained.
fn starts_of(tracker: &mut Tracker) -> Vec<i32> {
    tracker
        .drain_events()
        .filter_map(|event| match event {
            Event::Start { pid, .. } => Some(pid),
            Event::Exec { .. } | Event::Exit { .. } => None,
        })
        .collect()
}

/// The pid macOS hands out before `pid`, counting across a wrap.
fn pid_before(pid: i32) -> i32 {
    pid_back(pid, 1)
}

/// The pid macOS handed out `back` pids before `pid`, counting across a wrap.
fn pid_back(pid: i32, back: i32) -> i32 {
    let lap = walk::PID_LAST_BEFORE_WRAP - walk::PID_FIRST_AFTER_WRAP + 1;
    (pid - walk::PID_FIRST_AFTER_WRAP - back).rem_euclid(lap) + walk::PID_FIRST_AFTER_WRAP
}

/// A pid behind the newest one `tracker` knows, after which at least the pids a walk stops at
/// hold no process the tracker lists, counting across a wrap.
fn empty_run_start(tracker: &Tracker) -> i32 {
    let empty_max = walk::WALK_EMPTY_PIDS_MAX + 4;
    let known = |pid: i32| {
        let index = known_index(pid, tracker.known.len()).unwrap();
        tracker.known[index].found_in == tracker.scans
    };
    let empty_after = |start: i32| {
        let mut pid = start;
        (0..empty_max).all(|_| {
            pid = pid_after(pid);
            !known(pid)
        })
    };
    (1_000..90_000)
        .map(|back| pid_back(tracker.newest, back))
        .find(|&start| empty_after(start))
        .expect("a run of pids no listed process holds")
}
