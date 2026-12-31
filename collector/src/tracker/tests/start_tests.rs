use super as tests;
use super::super::*;
use crate::identity::ProcessIdentity;
use crate::programs::test_dictionary::TestDictionary;
use crate::programs::{self, ProgramDictionary, sweep::Sweep};

struct Harness {
    dictionary: TestDictionary,
}

impl Harness {
    fn new() -> Self {
        Self::with_entries(4)
    }

    fn with_entries(entries: usize) -> Self {
        Self {
            dictionary: TestDictionary::new(entries),
        }
    }
}

#[test]
fn skips_program_capture_for_a_start_that_cannot_be_retained() {
    // Goal: a dropped Start consumes no payload work or dictionary room and still installs a watch.
    // Method: fill a one-slot tracker, discover a held child, and count native-path acquisitions.
    let mut tracker = tests::tracker_with_event_capacity(1);
    let mut harness = Harness::new();
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let own = std::process::id().cast_signed();
    tracker.observe(&[], &mut meter).unwrap();
    tracker.observe(&[own], &mut meter).unwrap();
    let dictionary_before = harness.dictionary.usage();
    let watches_before = tracker.watch_diagnostics().reads;
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        tracker
            .observe_with_identity(&[pid], &mut meter, &mut sweep, &mut harness.dictionary)
            .unwrap();
    });
    let dictionary_after = harness.dictionary.usage();
    let counts = tracker.counts();
    let retained: Vec<_> = tracker.drain_observations().collect();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    eprintln!(
        "saturated Start admitted={} dropped={} measured={} dictionary={dictionary_before:?} -> \
         {dictionary_after:?} watch_reads={} rust_heap_calls={allocations}",
        retained.len(),
        counts.dropped_starts,
        sweep.diagnostics().measured,
        tracker.watch_diagnostics().reads - watches_before,
    );
    assert_eq!(1, counts.dropped_starts);
    assert_eq!(1, retained.len());
    assert!(matches!(retained[0].event, Event::Start { pid, .. } if pid == own));
    assert_eq!(2, tracker.watch_diagnostics().reads - watches_before);
    assert!(tracker.known[usize::try_from(pid).unwrap()].watch.active);
    assert_eq!(0, allocations);
    assert_eq!(0, sweep.diagnostics().measured);
    assert_eq!(dictionary_before, dictionary_after);
}

#[test]
fn captures_program_for_a_start_in_the_last_available_slot() {
    // Goal: admission keeps the Start's identity and coalition with no extra heap allocation.
    // Method: discover a held child in a one-slot tracker using the real capture and dictionary.
    let mut tracker = tests::tracker_with_event_capacity(1);
    let mut harness = Harness::new();
    let mut sweep = Sweep::new(4);
    let dictionary_before = harness.dictionary.usage();
    let watches_before = tracker.watch_diagnostics().reads;
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let coalition = coalitions::coalition_of(pid).unwrap();
    let mut creation = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut creation);

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        tracker
            .observe_with_identity(
                &[pid],
                &mut Meter::default(),
                &mut sweep,
                &mut harness.dictionary,
            )
            .unwrap();
    });
    let dictionary_after = harness.dictionary.usage();
    let counts = tracker.counts();
    let retained: Vec<_> = tracker.drain_observations().collect();
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    eprintln!(
        "unsaturated Start admitted={} dropped={} measured={} dictionary={dictionary_before:?} -> \
         {dictionary_after:?} watch_reads={} rust_heap_calls={allocations}",
        retained.len(),
        counts.dropped_starts,
        sweep.diagnostics().measured,
        tracker.watch_diagnostics().reads - watches_before,
    );
    assert_eq!(0, counts.dropped_starts);
    assert_eq!(1, retained.len());
    assert_eq!(Event::Start { pid, coalition }, retained[0].event);
    assert!(matches!(retained[0].identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { creation: found, .. }, Some(_))
        if found == creation.unwrap()));
    assert_eq!(1, sweep.diagnostics().measured);
    assert_eq!(1, dictionary_after.0);
    assert_eq!(0, allocations);
}

#[test]
fn retains_exec_and_exit_after_dropping_the_start_and_draining() {
    // Goal: rejected Start keeps a usable watch, and draining restores payload admission.
    // Method: drop an owned Bash Start, drain, then capture its native Exec and Exit in one slot.
    use std::io::Write;

    let mut tracker = tests::tracker_with_event_capacity(1);
    let before = tracker.counts();
    let mut harness = Harness::new();
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let own = std::process::id().cast_signed();
    tracker.observe(&[], &mut meter).unwrap();
    tracker.observe(&[own], &mut meter).unwrap();
    let mut child = exec_child();
    let pid = child.0.id().cast_signed();
    tracker
        .observe_with_identity(&[pid], &mut meter, &mut sweep, &mut harness.dictionary)
        .unwrap();
    assert_eq!(1, tracker.counts().dropped_starts);
    assert_eq!(0, sweep.diagnostics().measured);
    tracker.drain_observations().for_each(drop);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .unwrap();
    let mut exec = None;
    let mut exit = None;

    let exec_allocations = crate::allocator_count::allocator_calls_in(|| {
        exec = Some(wait_for_exec(
            &mut tracker,
            &mut meter,
            &mut sweep,
            &mut harness.dictionary,
            pid,
        ));
    });
    tests::release(&mut child.0);
    let exit_allocations = crate::allocator_count::allocator_calls_in(|| {
        exit = Some(tests::follow_to_exit_observation(&mut tracker, pid));
    });
    child.0.wait().unwrap();

    assert_eq!(Event::Exec { pid }, exec.as_ref().unwrap().event);
    let EventCreation::Program(ProcessIdentity::Measured { creation, .. }, Some(_)) =
        exec.unwrap().identity.creation
    else {
        panic!("missing captured program after draining");
    };
    let EventCreation::Exit(source) = exit.as_ref().unwrap().identity.creation else {
        panic!("missing exit after exec");
    };
    assert_eq!(Ok(creation), source.creation);
    assert_eq!(Some(creation.unique_id), source.watched_unique_id);
    assert!(matches!(
        exit.unwrap().event,
        Event::Exit { last: Ok(_), .. }
    ));
    assert_eq!(1, sweep.diagnostics().measured);
    assert_eq!(0, exec_allocations);
    assert_eq!(0, exit_allocations);
    assert_eq!(0, tracker.counts().since(&before).dropped_execs);
    assert_eq!(0, tracker.counts().since(&before).dropped_exits);
    assert_eq!(1, tracker.events.capacity());
}

#[test]
fn preserves_the_start_and_coalition_when_its_new_program_exhausts_the_dictionary() {
    // Goal: dictionary refusal leaves the numeric Start and independently read coalition intact.
    // Method: fill a one-entry dictionary, discover a held child, and count capture allocations.
    let mut tracker = tests::tracker(tests::INTERVAL);
    let mut harness = Harness::with_entries(1);
    let mut bytes = None;
    programs::split_program(b"/occupied", &mut bytes).unwrap();
    let mut program = None;
    harness
        .dictionary
        .intern_program(&bytes.unwrap(), &mut program)
        .unwrap();
    let mut sweep = Sweep::new(4);
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let coalition = coalitions::coalition_of(pid).unwrap();
    let mut creation = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut creation);

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        tracker
            .observe_with_identity(
                &[pid],
                &mut Meter::default(),
                &mut sweep,
                &mut harness.dictionary,
            )
            .unwrap();
    });
    tests::release(&mut child.0);
    child.0.wait().unwrap();
    let observation = tracker.drain_observations().find(|observation| {
        matches!(observation.event, Event::Start { pid: found, .. } if found == pid)
    }).unwrap();

    assert_eq!(0, allocations);
    assert_eq!(Event::Start { pid, coalition }, observation.event);
    assert_eq!(
        EventCreation::Program(
            ProcessIdentity::Unavailable {
                creation: Some(creation.unwrap()),
                reason: IdentityUnavailable::Exhausted,
            },
            Some(programs::parent_of_owned_child())
        ),
        observation.identity.creation
    );
    assert_eq!(1, sweep.diagnostics().exhausted);
    eprintln!("exhausted Start pid={pid} rust_heap_calls={allocations}");
}

#[test]
fn preserves_a_known_start_reference_after_the_dictionary_is_full() {
    // Goal: exhaustion does not remove captured program references already in the dictionary.
    // Method: fill the sole entry with cat's path, refuse a new key, and then discover cat.
    let mut tracker = tests::tracker(tests::INTERVAL);
    let mut harness = Harness::with_entries(1);
    let mut sweep = Sweep::new(4);
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let mut scratch = [0; 4096];
    let length = programs::read_path(pid, &mut scratch).unwrap();
    let mut bytes = None;
    programs::split_program(&scratch[..length], &mut bytes).unwrap();
    let mut expected = None;
    harness
        .dictionary
        .intern_program(bytes.as_ref().unwrap(), &mut expected)
        .unwrap();
    programs::split_program(b"/new", &mut bytes).unwrap();
    let mut refused = None;
    let exhaustion = harness
        .dictionary
        .intern_program(&bytes.unwrap(), &mut refused);

    tracker
        .observe_with_identity(
            &[pid],
            &mut Meter::default(),
            &mut sweep,
            &mut harness.dictionary,
        )
        .unwrap();
    tests::release(&mut child.0);
    child.0.wait().unwrap();
    let observation = tracker.drain_observations().find(|observation| {
        matches!(observation.event, Event::Start { pid: found, .. } if found == pid)
    }).unwrap();

    assert_eq!(
        Err(crate::identity::IdentityAvailability::Exhausted),
        exhaustion
    );
    let EventCreation::Program(ProcessIdentity::Measured { program, .. }, _) =
        observation.identity.creation
    else {
        panic!("missing known program");
    };
    assert_eq!(Some(program), expected);
    assert_eq!(1, sweep.diagnostics().measured);
}

#[test]
fn preserves_a_gone_discovery_reason_without_allocating() {
    // Goal: unavailable creation preserves its source reason and still runs independent reads.
    // Method: capture an impossible PID with a counted callback and native allocation guard.
    let mut harness = Harness::new();
    let mut sweep = Sweep::new(4);
    let mut observation = IdentityObservation {
        pid: i32::MAX,
        ..IdentityObservation::EMPTY
    };
    let mut reads = 0;

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        sweep.capture(&mut observation, None, &mut harness.dictionary, || {
            reads += 1;
        });
    });

    assert_eq!(0, allocations);
    assert_eq!(1, reads);
    assert_eq!(
        ProcessIdentity::Unavailable {
            creation: None,
            reason: IdentityUnavailable::Gone,
        },
        observation.identity
    );
    assert_eq!(1, sweep.diagnostics().gone);
    assert_eq!(1, sweep.diagnostics().readiness_unavailable);
    eprintln!("gone discovery rust_heap_calls={allocations}");
}

#[test]
fn retains_discovered_program_after_the_child_has_exited_without_allocating() {
    // Goal: Start retains its verified program before a short-lived process becomes unreadable.
    // Method: discover a held child, reap it before draining, and count native capture allocations.
    let mut tracker = tests::tracker(tests::INTERVAL);
    let mut harness = Harness::new();
    let mut sweep = Sweep::new(4);
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let mut expected = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut expected);
    let expected = expected.unwrap();
    let mut scratch = [0; 4096];
    let length = programs::read_path(pid, &mut scratch).unwrap();
    let mut bytes = None;
    programs::split_program(&scratch[..length], &mut bytes).unwrap();

    let allocations = crate::allocator_count::allocator_calls_in(|| {
        tracker
            .observe_with_identity(
                &[pid],
                &mut Meter::default(),
                &mut sweep,
                &mut harness.dictionary,
            )
            .unwrap();
    });
    tests::release(&mut child.0);
    child.0.wait().unwrap();
    let observation = tracker.drain_observations().find(|observation| {
        matches!(observation.event, Event::Start { pid: found, .. } if found == pid)
    }).unwrap();
    let mut program = None;
    harness
        .dictionary
        .intern_program(&bytes.unwrap(), &mut program)
        .unwrap();

    assert_eq!(0, allocations);
    assert_eq!(
        EventCreation::Program(
            ProcessIdentity::Measured {
                creation: expected,
                program: program.unwrap(),
            },
            Some(programs::parent_of_owned_child())
        ),
        observation.identity.creation
    );
    assert_eq!(1, sweep.diagnostics().measured);
    eprintln!(
        "retained start pid={pid} metadata={:?} rust_heap_calls={allocations}",
        observation.identity
    );
}

#[test]
fn captures_program_during_the_wait_that_discovers_a_start() {
    // Goal: between-tick discovery uses the supplied dictionary before the scheduled sweep.
    // Method: wait for a held child's Start and inspect its captured metadata and source charge.
    // A wait's walk captures every process the Mac started meanwhile, whose programs fill the
    // dictionary, so the child's program is its one entry before the wait and every other
    // program is refused: the child's capture finds that entry however busy the Mac is.
    let mut tracker = tests::tracker(Duration::ZERO);
    let mut harness = Harness::with_entries(1);
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let timebase = Timebase::read().unwrap();
    let start = crate::cost::Snapshot::take(&meter, timebase).unwrap();
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let mut scratch = [0; 4096];
    let length = programs::read_path(pid, &mut scratch).unwrap();
    let mut bytes = None;
    programs::split_program(&scratch[..length], &mut bytes).unwrap();
    let mut program = None;
    harness
        .dictionary
        .intern_program(&bytes.unwrap(), &mut program)
        .unwrap();

    let observation = wait_for_start(
        &mut tracker,
        &mut meter,
        &mut sweep,
        &mut harness.dictionary,
        pid,
    );
    tests::release(&mut child.0);
    child.0.wait().unwrap();
    let cost = crate::cost::Snapshot::take(&meter, timebase)
        .unwrap()
        .cost_since(&start)
        .unwrap();

    assert!(matches!(
        observation.identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { program: found, .. }, _)
            if found == program.unwrap()
    ));
    assert!(cost.ms_per_second(Source::StartReads) > 0.0);
    assert!(sweep.observations().is_empty());
    assert!(sweep.diagnostics().measured > 0);
}

fn wait_for_start(
    tracker: &mut Tracker,
    meter: &mut Meter,
    sweep: &mut Sweep,
    dictionary: &mut TestDictionary,
    pid: i32,
) -> EventObservation {
    for _attempt in 0..tests::STEPS_MAX {
        let deadline = clock::now() + tracker.timebase.ticks(tests::STEP_MS * 1_000_000).unwrap();
        tracker
            .follow_until_with_identity(deadline, meter, sweep, dictionary)
            .unwrap();
        for observation in tracker.drain_observations() {
            if matches!(observation.event, Event::Start { pid: found, .. } if found == pid) {
                return observation;
            }
        }
    }

    panic!("no Start for owned pid={pid}");
}

#[test]
fn captures_the_program_during_the_wait_that_observes_exec() {
    // Goal: a watched Exec retains readable program metadata before the process exits.
    // Method: hold Bash after startup, exec cat on demand, and inspect the real notice.
    use std::io::Write;

    let mut tracker = tests::tracker(Duration::from_hours(1));
    let mut harness = Harness::with_entries(256);
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let timebase = Timebase::read().unwrap();
    let before = crate::cost::Snapshot::take(&meter, timebase).unwrap();
    let mut child = exec_child();
    let pid = child.0.id().cast_signed();
    tracker
        .observe_with_identity(&[pid], &mut meter, &mut sweep, &mut harness.dictionary)
        .unwrap();
    tracker.drain_observations().for_each(drop);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .unwrap();
    let mut observation = None;
    let allocations = crate::allocator_count::allocator_calls_in(|| {
        observation = Some(wait_for_exec(
            &mut tracker,
            &mut meter,
            &mut sweep,
            &mut harness.dictionary,
            pid,
        ));
    });
    let observation = observation.unwrap();
    let mut expected = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut expected);
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert_eq!(Event::Exec { pid }, observation.event);
    let EventCreation::Program(ProcessIdentity::Measured { creation, program }, parent) =
        observation.identity.creation
    else {
        panic!("missing captured Exec program: {:?}", observation.identity);
    };
    assert_eq!(expected.unwrap(), creation);
    assert_eq!(Some(programs::parent_of_owned_child()), parent);
    assert_eq!(0, allocations);
    let mut bytes = None;
    programs::split_program(b"/bin/cat", &mut bytes).unwrap();
    let mut expected_program = None;
    harness
        .dictionary
        .intern_program(&bytes.unwrap(), &mut expected_program)
        .unwrap();
    assert_eq!(Some(program), expected_program);
    let cost = crate::cost::Snapshot::take(&meter, timebase)
        .unwrap()
        .cost_since(&before)
        .unwrap();
    assert!(cost.ms_per_second(Source::ExecReads) > 0.0);
    eprintln!("retained Exec pid={pid} identity={creation:?} rust_heap_calls={allocations}");
}

fn exec_child() -> tests::ExitChild {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = tests::ExitChild(
        Command::new("/bin/bash")
            .args([
                "--noprofile",
                "--norc",
                "-c",
                "printf R; read -r line; exec /bin/cat",
            ])
            .env_remove("BASH_ENV")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let mut stdout = child.0.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let ready = std::thread::spawn(move || {
        let mut bytes = [0];
        sender
            .send(stdout.read_exact(&mut bytes).map(|()| bytes))
            .unwrap();
    });
    let result = receiver.recv_timeout(Duration::from_secs(5));
    if result.is_err() {
        child.0.kill().unwrap();
    }
    ready.join().unwrap();
    assert_eq!([b'R'], result.unwrap().unwrap());

    child
}

fn wait_for_exec(
    tracker: &mut Tracker,
    meter: &mut Meter,
    sweep: &mut Sweep,
    dictionary: &mut TestDictionary,
    pid: i32,
) -> EventObservation {
    for _attempt in 0..tests::STEPS_MAX {
        let deadline = clock::now() + tracker.timebase.ticks(tests::STEP_MS * 1_000_000).unwrap();
        tracker
            .follow_until_with_identity(deadline, meter, sweep, dictionary)
            .unwrap();
        for observation in tracker.drain_observations() {
            if matches!(observation.event, Event::Exec { pid: found } if found == pid) {
                return observation;
            }
        }
    }

    panic!("no Exec for owned pid={pid}");
}

#[test]
fn preserves_a_queued_exec_registration_across_a_temporarily_missing_listing() {
    // Goal: a transient listing omission never relabels a knote's already queued Exec.
    // Method: exec an owned child, omit/reintroduce its PID before draining, and retain its token.
    use std::io::Write;

    let mut tracker = tests::tracker(Duration::from_hours(1));
    let mut harness = Harness::with_entries(256);
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let mut child = exec_child();
    let pid = child.0.id().cast_signed();
    tracker
        .observe_with_identity(&[pid], &mut meter, &mut sweep, &mut harness.dictionary)
        .unwrap();
    assert_eq!(1, tracker.changes.len());
    let registration = tracker.changes[0].udata;
    let mut before = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut before);
    tracker.drain_observations().for_each(drop);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .unwrap();
    wait_for_exec_version(pid, before.unwrap());

    // A returning PID ahead of the walk is still the watched process. Moving the
    // search past it would also skip the next new PID.
    tracker.newest = pid - 1;
    tracker.observe(&[], &mut meter).unwrap();
    tracker.observe(&[pid], &mut meter).unwrap();
    assert!(tracker.changes.is_empty());
    assert_eq!(pid - 1, tracker.newest);
    let reintroduced = starts_of(&mut tracker, pid);
    let observation = wait_for_exec(
        &mut tracker,
        &mut meter,
        &mut sweep,
        &mut harness.dictionary,
        pid,
    );
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert_ne!(0, registration);
    assert_eq!(
        0, reintroduced,
        "a second start for the process the watch follows"
    );
    assert!(matches!(
        observation.identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { .. }, _)
    ));
}

/// What relisting a held child made: its starts at the reintroduction and at the listing after
/// it, and whether a watch follows it after both.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::tracker) struct Relisted {
    pub(in crate::tracker) reintroduced: usize,
    pub(in crate::tracker) listed_again: usize,
    pub(in crate::tracker) watched: bool,
}

/// Watches a held child, lets `change` alter the tracker, omits the child's pid from one
/// listing and reintroduces it in the next, lets `between` alter the tracker, and lists it again.
pub(in crate::tracker) fn starts_after_relisting_once_changed(
    change: impl FnOnce(&mut Tracker, i32),
    between: impl FnOnce(&mut Tracker, i32),
) -> Relisted {
    let mut tracker = tests::tracker(Duration::from_hours(1));
    let mut meter = Meter::default();
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    tracker.observe(&[pid], &mut meter).unwrap();
    tracker.drain_observations().for_each(drop);
    change(&mut tracker, pid);

    tracker.observe(&[], &mut meter).unwrap();
    tracker.observe(&[pid], &mut meter).unwrap();
    let reintroduced = starts_of(&mut tracker, pid);
    between(&mut tracker, pid);
    tracker.observe(&[pid], &mut meter).unwrap();
    let listed_again = starts_of(&mut tracker, pid);
    let watched = tracker.known[usize::try_from(pid).unwrap()].watch.active;
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    Relisted {
        reintroduced,
        listed_again,
        watched,
    }
}

/// How many starts for `pid` the tracker holds, draining every observation.
fn starts_of(tracker: &mut Tracker, pid: i32) -> usize {
    tracker
        .drain_observations()
        .filter(|item| matches!(item.event, Event::Start { pid: found, .. } if found == pid))
        .count()
}

fn wait_for_exec_version(pid: i32, before: ProcessCreation) {
    for _attempt in 0..tests::STEPS_MAX {
        let mut current = Err(programs::CreationError::NotRead);
        programs::read_creation(pid, false, &mut current);
        let current = current.unwrap();
        assert_eq!(before.unique_id, current.unique_id);
        if before.pid_version != current.pid_version {
            return;
        }
        std::thread::sleep(Duration::from_millis(tests::STEP_MS));
    }

    panic!("no Exec version change for owned pid={pid}");
}

pub(in crate::tracker) fn captured_exec_after_watch_change(
    change: impl FnOnce(&mut Tracker, i32),
) -> EventObservation {
    use std::io::Write;

    let mut tracker = tests::tracker(Duration::from_hours(1));
    let mut harness = Harness::with_entries(256);
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let mut child = exec_child();
    let pid = child.0.id().cast_signed();
    tracker
        .observe_with_identity(&[pid], &mut meter, &mut sweep, &mut harness.dictionary)
        .unwrap();
    tracker.drain_observations().for_each(drop);
    change(&mut tracker, pid);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .unwrap();
    let observation = wait_for_exec(
        &mut tracker,
        &mut meter,
        &mut sweep,
        &mut harness.dictionary,
        pid,
    );
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    observation
}

#[test]
fn an_unverified_watch_keeps_the_exit_without_claiming_its_identity() {
    // Model an unreadable opening identity, then let a real registration succeed.
    let mut tracker = tests::tracker_with_event_capacity(1);
    let mut child = tests::ExitChild(tests::spawn_held("/bin/cat", &[]));
    let pid = child.0.id().cast_signed();
    let index = usize::try_from(pid).unwrap();
    tracker.changes.clear();
    tracker.changes.push(watch(index));
    tracker.submit_watches_prepare().unwrap();
    tracker.known[index].watch = watches::Watch::unverified(tracker.watch_generation);
    let reads = tracker.watch_diagnostics().reads;
    let receipts = tracker.submit_watches_register().unwrap();

    tracker.submit_watches_verify(receipts).unwrap();
    assert_eq!(reads, tracker.watch_diagnostics().reads);
    tests::release(&mut child.0);
    let exit = tests::follow_to_exit_observation(&mut tracker, pid);
    child.0.wait().unwrap();

    assert!(matches!(
        exit.event,
        Event::Exit {
            last: Ok(_),
            noticed: Noticed::OnExit,
            ..
        }
    ));
    let EventCreation::Exit(source) = exit.identity.creation else {
        panic!("missing exit evidence");
    };
    assert_eq!(None, source.watched_unique_id);
    assert_eq!(Err(FinalCPUUnavailable::UnverifiedWatch), source.verified());
    assert!(!tracker.known[index].watch.active);
}

#[test]
fn accepts_an_exec_between_watch_installation_and_identity_verification() {
    // Goal: installation verification binds the process even if its image changes meanwhile.
    // Method: install an owned Bash watch, let it exec cat, then verify and drain its notice.
    use std::io::Write;

    let mut tracker = tests::tracker(Duration::from_hours(1));
    let mut harness = Harness::with_entries(256);
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let mut child = exec_child();
    let pid = child.0.id().cast_signed();
    let mut before = Err(programs::CreationError::NotRead);
    programs::read_creation(pid, false, &mut before);
    tracker.compare(&[pid]).unwrap();
    tracker.counts.listing_rescans += 1;
    tracker.throttle.looked(clock::now());
    tracker.read_starts(&mut meter, None).unwrap();
    tracker.submit_watches_prepare().unwrap();
    let receipts = tracker.submit_watches_register().unwrap();
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .unwrap();
    wait_for_exec_version(pid, before.unwrap());
    tracker.submit_watches_verify(receipts).unwrap();
    tracker.drain_observations().for_each(drop);

    let observation = wait_for_exec(
        &mut tracker,
        &mut meter,
        &mut sweep,
        &mut harness.dictionary,
        pid,
    );
    tests::release(&mut child.0);
    child.0.wait().unwrap();

    assert!(matches!(
        observation.identity.creation,
        EventCreation::Program(ProcessIdentity::Measured { .. }, _)
    ));
}

#[test]
fn retains_numeric_exec_when_the_process_is_reaped_before_handling() {
    // Goal: a queued Exec survives a vanished process without inventing executable metadata.
    // Method: exec and reap an owned child before following the already-installed watch.
    use std::io::Write;

    let mut tracker = tests::tracker(Duration::from_hours(1));
    let mut harness = Harness::with_entries(256);
    let mut sweep = Sweep::new(4);
    let mut meter = Meter::default();
    let mut child = exec_child();
    let pid = child.0.id().cast_signed();
    tracker
        .observe_with_identity(&[pid], &mut meter, &mut sweep, &mut harness.dictionary)
        .unwrap();
    tracker.drain_observations().for_each(drop);
    child
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .unwrap();
    tests::release(&mut child.0);
    assert!(child.0.wait().unwrap().success());

    let observation = wait_for_exec(
        &mut tracker,
        &mut meter,
        &mut sweep,
        &mut harness.dictionary,
        pid,
    );

    assert_eq!(Event::Exec { pid }, observation.event);
    assert_eq!(
        EventCreation::Program(
            ProcessIdentity::Unavailable {
                creation: None,
                reason: IdentityUnavailable::Gone,
            },
            None
        ),
        observation.identity.creation
    );
}
