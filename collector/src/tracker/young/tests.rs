use super::*;
use crate::identity::ProcessCreation;
use crate::tracker::{EventIdentity, Noticed};

const MILLISECOND_NS: u64 = 1_000_000;

#[test]
fn reads_a_working_process_on_the_next_beat() {
    // Goal: what a compiler's process uses after its last reading stays small.
    // Method: a process four beats old that used 4 of the 25 ms since it was read, over an eighth.
    assert_eq!(Some(1), beats_to_next(4, 1, 4 * MILLISECOND_NS, 1));
}

#[test]
fn counts_the_cpu_time_of_every_core_as_work() {
    // Goal: a process on several cores uses more than the time that passed, and still works.
    // Method: 400 ms of CPU time in a beat.
    assert_eq!(Some(1), beats_to_next(4, 1, 400 * MILLISECOND_NS, 1));
}

#[test]
fn reads_a_resting_process_half_as_often_each_time() {
    // Goal: a process that waits costs few reads.
    // Method: one that used 2 of 25 ms, under an eighth, and then nothing of 50.
    assert_eq!(Some(2), beats_to_next(1, 1, 2 * MILLISECOND_NS, 1));
    assert_eq!(Some(4), beats_to_next(3, 2, 0, 1));
}

#[test]
fn reads_a_process_at_rest_for_a_second_no_more() {
    // Goal: the ticks' own readings do once they come as often.
    // Method: a process that rested through 20 beats, half a second.
    assert_eq!(None, beats_to_next(39, 20, 0, 1));
}

#[test]
fn reads_an_old_working_process_less_often() {
    // Goal: the reads of a process fall with its age, since the last part of a long life is a
    // small part of it.
    // Method: one at work for 10 s, and one for 50 s, a fiftieth of which is a tick.
    assert_eq!(Some(8), beats_to_next(400, 1, 25 * MILLISECOND_NS, 1));
    assert_eq!(None, beats_to_next(2_000, 36, 900 * MILLISECOND_NS, 1));
}

#[test]
fn reads_each_of_many_working_processes_less_often() {
    // Goal: a build with a hundred compilers costs the recorder no more than one with thirty.
    // Method: as many as one beat reads, one more, and the most there can be.
    let next = |count| beats_to_next(4, 1, 25 * MILLISECOND_NS, count);

    assert_eq!(Some(1), next(READS_PER_BEAT));
    assert_eq!(Some(2), next(READS_PER_BEAT + 1));
    assert_eq!(Some(32), next(YOUNG_MAX));
}

#[test]
fn an_exit_whose_usage_is_gone_takes_the_last_reading() {
    // Goal: a process its parent reaped at once still says what it used.
    // Method: read this test's own process early, then give it an exit macOS no longer answers for.
    let (mut young, own) = young_with(own_id());

    let exit = exit_from(&mut young, gone_exit(own));

    assert!(exit.0.unwrap().user_ns > 0);
    assert_eq!(exit.1.identity().unwrap().unique_id, own);
    assert_eq!(None, young.due());
}

#[test]
fn an_exit_reaped_during_its_final_reading_takes_the_last_reading() {
    // Goal: a final usage that no creation vouches for loses nothing the process was seen to use.
    // Method: let a final usage of no CPU time be read and the creation after it be gone.
    let (mut young, own) = young_with(own_id());
    let read = young.usage_of(own_pid()).unwrap();
    let mut exit = gone_exit(own);
    let Event::Exit { last, .. } = &mut exit.event else {
        unreachable!();
    };
    *last = Ok(Usage { user_ns: 0, ..read });

    let (last, source) = exit_from(&mut young, exit);

    assert!(read.user_ns > 0);
    assert_eq!(last, Ok(read));
    assert_eq!(source.identity().unwrap().unique_id, own);
}

#[test]
fn another_process_at_the_pid_lends_no_reading() {
    // Goal: an exit never counts what a process that has its pid now used.
    // Method: start a process at this test's pid under a creation it does not have.
    let other = own_id() + 1;
    let (mut young, _) = young_with(other);

    let (last, _) = exit_from(&mut young, gone_exit(other));

    assert_eq!(last, Err(Unreadable::Gone));
}

#[test]
fn an_exit_of_another_watch_leaves_the_readings_alone() {
    // Goal: a late exit of a pid's former process takes nothing from the one that has it now.
    // Method: end this test's pid under another watch, then under its own.
    let (mut young, own) = young_with(own_id());

    let (former, _) = exit_from(&mut young, gone_exit(own + 1));
    let (last, _) = exit_from(&mut young, gone_exit(own));

    assert_eq!(former, Err(Unreadable::Gone));
    assert!(last.is_ok());
}

#[test]
fn an_exec_drops_the_reading_before_it() {
    // Goal: what the program before used is never counted for the one an exec started.
    // Method: read a process, let it run another program and end it before the next reading.
    let (mut young, own) = young_with(own_id());

    young.exec(own_pid(), 0);
    let (last, _) = exit_from(&mut young, gone_exit(own));

    assert_eq!(last, Err(Unreadable::Gone));
}

#[test]
fn an_exec_reads_a_process_that_rested_as_a_new_one() {
    // Goal: a compiler that a shell becomes after it waited is read as soon as one just started.
    // Method: let a process wait for its reading on beat 63, and run another program on beat 32.
    let (mut young, _) = young_with(own_id());
    young.due[0] = 63;

    young.exec(own_pid(), 32 * young.beat_ticks);

    assert_eq!(young.due, [33]);
    assert_eq!(young.processes[0].found, 32);
}

#[test]
fn an_exec_of_a_process_read_no_more_starts_its_readings() {
    // Goal: a compiler that a shell becomes after it waited for seconds is read early too.
    // Method: give one process an exec while it is not read, and another while it is.
    let mut young = Young::new(Timebase::read().unwrap()).unwrap();
    let start = start_of(own_id());
    let exec = EventObservation {
        event: Event::Exec { pid: own_pid() },
        ..start
    };

    young.start(&exec, 0);
    young.start(&exec, 0);

    assert_eq!(young.pids, [own_pid()]);
}

#[test]
fn an_exec_during_a_reading_leaves_the_process_to_the_next_beat() {
    // Goal: a shell that becomes a compiler in the middle of a reading is still read after it.
    // Method: give a process a reading whose creation changed, then a whole one.
    let mut process = Process {
        unique_id: own_id(),
        found: 0,
        read: 0,
        used_ns: 0,
        reading: None,
        gone: false,
    };
    let (usage, source) = read_own();
    let changed = ExitSource {
        creation: Err(IdentityUnavailable::Changed),
        ..source
    };

    assert_eq!(Some(1), process.keep((usage, changed), 1, 1));
    assert!(process.reading.is_none());
    assert!(process.keep((usage, source), 2, 1).is_some());
    assert!(process.reading.is_some());
}

#[test]
fn a_process_past_the_most_is_left_to_the_ticks() {
    // Goal: a burst of starts neither grows the list nor ends the recorder.
    // Method: start one more process than it holds.
    let mut young = Young::new(Timebase::read().unwrap()).unwrap();

    for unique_id in 0..=u64::try_from(YOUNG_MAX).unwrap() {
        young.start(&start_of(unique_id), 0);
    }

    assert_eq!(YOUNG_MAX, young.processes.len());
}

#[test]
fn a_burst_of_starts_is_read_over_many_beats() {
    // Goal: a build that starts hundreds of processes at once never has them all read in one wake.
    // Method: start as many as can be read, and count those due on each beat. The first beat has
    // one more, which came while none was read.
    let mut young = Young::new(Timebase::read().unwrap()).unwrap();
    for unique_id in 0..u64::try_from(YOUNG_MAX).unwrap() {
        young.start(&start_of(unique_id), 0);
    }

    for beat in 1..=LAST_BEATS {
        let due = young.due.iter().filter(|due| **due == beat).count();
        assert!(due <= READS_PER_BEAT + 1, "{due} on beat {beat}");
    }
}

#[test]
fn a_process_read_no_more_leaves_the_others_their_own_readings() {
    // Goal: no process ever takes the place, and with it the usage, of one that leaves.
    // Method: read launchd, which macOS refuses, before this test's process, with a third one that
    // is due later.
    let own = own_id();
    let mut young = Young::new(Timebase::read().unwrap()).unwrap();
    for (pid, unique_id) in [(1, 1), (own_pid(), own), (2, own + 1)] {
        let mut start = start_of(unique_id);
        start.identity.pid = pid;
        young.start(&start, 0);
    }
    young.due[2] = 30;

    young.read(young.beat_ticks).unwrap();

    assert_eq!(young.pids, [2, own_pid()]);
    let ids: Vec<_> = young.processes.iter().map(|it| it.unique_id).collect();
    assert_eq!(ids, [own + 1, own]);
    assert_eq!(young.due[0], 30);
    assert!(young.due[1] < 30);
    assert_eq!(young.usage_of(2), None);
    assert!(young.usage_of(own_pid()).is_some());
}

/// This test's process, started as the creation `unique_id` and read on its first beat.
fn young_with(unique_id: u64) -> (Young, u64) {
    let mut young = Young::new(Timebase::read().unwrap()).unwrap();
    young.start(&start_of(unique_id), 0);
    let due = young.due().unwrap();
    young.read(due).unwrap();
    (young, unique_id)
}

fn own_pid() -> i32 {
    std::process::id().cast_signed()
}

fn own_id() -> u64 {
    read_own().1.creation.unwrap().unique_id
}

fn read_own() -> SourcedUsage {
    acquire_usage(Timebase::read().unwrap(), own_pid(), None)
        .unwrap()
        .0
}

fn start_of(unique_id: u64) -> EventObservation {
    let creation = ProcessCreation {
        unique_id,
        pid_version: 1,
    };
    EventObservation {
        event: Event::Start {
            pid: own_pid(),
            coalition: None,
        },
        identity: EventIdentity {
            pid: own_pid(),
            creation: EventCreation::Program(
                ProcessIdentity::Unavailable {
                    creation: Some(creation),
                    reason: IdentityUnavailable::Refused,
                },
                None,
            ),
        },
    }
}

/// An exit of this test's pid watched as `watched`, which macOS no longer answered for.
fn gone_exit(watched: u64) -> EventObservation {
    EventObservation {
        event: Event::Exit {
            pid: own_pid(),
            last: Err(Unreadable::Gone),
            noticed: Noticed::OnExit,
        },
        identity: EventIdentity {
            pid: own_pid(),
            creation: EventCreation::Exit(ExitSource {
                watched_unique_id: Some(watched),
                ..ExitSource::unwatched(Err(IdentityUnavailable::Gone))
            }),
        },
    }
}

/// What the exit `observation` holds once `young` has seen it.
fn exit_from(young: &mut Young, mut observation: EventObservation) -> SourcedUsage {
    young.exit(&mut observation);
    let Event::Exit { last, .. } = observation.event else {
        unreachable!();
    };
    let EventCreation::Exit(source) = observation.identity.creation else {
        unreachable!();
    };
    (last, source)
}
