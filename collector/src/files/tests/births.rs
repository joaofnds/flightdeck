use std::process::Command;
use std::time::Duration;

use super::*;
use crate::test_process::OwnedChild;
use crate::tracker::EVENTS_PER_TICK_MAX;

/// The awake clock at the start of the tick before, and a start after it.
const BEFORE_AWAKE_NS: u64 = 900;
const START_AWAKE_NS: u64 = 1_000;

/// The read of process 42, started at `start`, that has spent `user_ns` on the CPU.
fn started(start: u64, user_ns: u64) -> Process {
    let mut read = process(42, user_ns);
    read.usage.awake_ns_at_start = start;
    read
}

#[test]
fn a_new_process_s_first_reading_is_what_it_used_since_it_started() {
    // Goal: a process that started after the tick before used everything its first reading
    // holds since then, so its App takes it.
    // Method: read for the first time a process started on the very clock of the tick before,
    // the earliest start that counts.
    let mut fill = fill();
    let read = TickRead::after(BEFORE_AWAKE_NS)
        .live(started(BEFORE_AWAKE_NS, 70), measured(creation(7, 0), 1));

    let second = second_of(&mut fill, &read, 2);

    let row = &second.processes[0];
    assert_eq!(user_time(row), Ok(70));
    assert_eq!(row.attribution, Attribution::App);
}

#[test]
fn a_process_that_exits_between_two_ticks_gives_its_app_what_it_used() {
    // Goal: a process no tick read alive still counts, since its final reading holds what it
    // used since it started.
    // Method: start, name and exit a process after the tick before, with no live reading.
    let mut fill = fill();
    let id = creation(7, 1);
    let read = TickRead::after(BEFORE_AWAKE_NS)
        .exec(42, measured(id, 2))
        .exit(42, id, started(START_AWAKE_NS, 70).usage);

    let second = second_of(&mut fill, &read, 2);

    let row = &second.processes[0];
    assert_eq!(user_time(row), Ok(70));
    assert_eq!(row.program, 2);
    assert_eq!(row.attribution, Attribution::App);
}

#[test]
fn a_counted_process_changes_from_its_last_reading_at_the_next_tick() {
    // Goal: what a first reading counted is never counted again.
    // Method: read a new process at 70 ns, then at 100 ns at the next tick, whose clock before
    // is still earlier than the process's start.
    let mut fill = fill();
    let identity = measured(creation(7, 0), 1);
    let first = TickRead::after(BEFORE_AWAKE_NS).live(started(START_AWAKE_NS, 70), identity);
    let next = TickRead::after(START_AWAKE_NS).live(started(START_AWAKE_NS, 100), identity);
    second_of(&mut fill, &first, 2);

    let second = second_of(&mut fill, &next, 3);

    assert_eq!(user_time(&second.processes[0]), Ok(30));
}

#[test]
fn the_collector_s_own_ticks_count_a_process_started_between_them() {
    // Goal: the clock a run gives each tick is the one that tells a new process from an old one.
    // Method: read this Mac, start a child, read again, and compare the child's row with the
    // user time that second tick read of it.
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut collector = crate::collector::Collector::new(timebase, Duration::ZERO).unwrap();
    let mut meter = crate::cost::Meter::default();
    let mut dictionary = FilesDictionary::new();
    let mut fill = SecondFill::new(&collector, crate::processes::own_pid().unwrap());
    let mut second = Second::new();
    let mut tick_of = |tick| {
        let times = crate::recording::observation_times(timebase).unwrap();
        collector
            .read_with_identity(&mut meter, &mut dictionary)
            .unwrap();
        fill.fill(&mut second, &collector, tick, &times, |reference| {
            reference.number()
        });
    };
    tick_of(1);
    let child = OwnedChild::spawn(Command::new("/bin/sleep").arg("60"));
    let pid = child.child.id().cast_signed();

    tick_of(2);

    let mut processes = collector.processes.readings.iter();
    let read = processes.find(|process| process.pid == pid).unwrap();
    let mut rows = second.processes.iter();
    let row = rows.find(|row| row.identity.pid == pid).unwrap();
    let steps = read.usage.user_ns.cast_signed() / TIME_STEP_NS;
    assert_eq!(user_time(row), Ok(steps));
}

mod when_its_start_does_not_say_what_the_tick_added {
    use super::*;

    #[test]
    fn a_process_older_than_the_tick_before_has_no_change() {
        // Goal: a process met late keeps its earlier use out of this second.
        // Method: read for the first time a process started a nanosecond before that tick.
        let mut fill = fill();
        let read = TickRead::after(BEFORE_AWAKE_NS).live(
            started(BEFORE_AWAKE_NS - 1, 70),
            measured(creation(7, 0), 1),
        );

        let second = second_of(&mut fill, &read, 2);

        assert_eq!(
            user_time(&second.processes[0]),
            Err(Some(Absence::NoBaseline))
        );
    }

    #[test]
    fn an_exited_process_older_than_the_tick_before_has_no_change() {
        // Goal: an exit no tick had read keeps its earlier use out of this second.
        // Method: exit a process started a nanosecond before the tick before.
        let mut fill = fill();
        let id = creation(7, 1);
        let read =
            TickRead::after(BEFORE_AWAKE_NS).exit(42, id, started(BEFORE_AWAKE_NS - 1, 70).usage);

        let second = second_of(&mut fill, &read, 2);

        assert_eq!(
            user_time(&second.processes[0]),
            Err(Some(Absence::NoBaseline))
        );
    }

    #[test]
    fn a_tick_that_follows_none_has_no_change() {
        // Goal: a run's first tick and one after a missed tick have no time to divide by.
        // Method: read a process with no tick before.
        let mut fill = fill();
        let read =
            TickRead::default().live(started(START_AWAKE_NS, 70), measured(creation(7, 0), 1));

        let second = second_of(&mut fill, &read, 2);

        assert_eq!(
            user_time(&second.processes[0]),
            Err(Some(Absence::NoBaseline))
        );
    }

    #[test]
    fn a_process_whose_creation_is_unread_waits_for_the_tick_that_reads_it() {
        // Goal: a reading that names no creation counts nothing, since the next tick could not
        // tell, and the next tick then counts it whole.
        // Method: fail the creation at the first tick and read it at the second, both ticks
        // starting before the process.
        let mut fill = fill();
        let unread = ProcessIdentity::Unavailable {
            creation: None,
            reason: IdentityUnavailable::Gone,
        };
        let first = TickRead::after(BEFORE_AWAKE_NS - 1).live(started(START_AWAKE_NS, 70), unread);
        let next = TickRead::after(BEFORE_AWAKE_NS)
            .live(started(START_AWAKE_NS, 100), measured(creation(7, 0), 1));

        let first = second_of(&mut fill, &first, 2);
        let next = second_of(&mut fill, &next, 3);

        assert_eq!(
            user_time(&first.processes[0]),
            Err(Some(Absence::NoBaseline))
        );
        assert_eq!(user_time(&next.processes[0]), Ok(100));
    }

    #[test]
    fn an_exit_after_an_exec_in_the_tick_that_read_it_alive_has_no_change() {
        // Goal: the live row already holds part of what the process used, so the exit's own
        // row, under the image it ended with, counts none of it again.
        // Method: read a new process alive, then exit it in the same tick after an exec.
        let mut fill = fill();
        let read = TickRead::after(BEFORE_AWAKE_NS)
            .live(started(START_AWAKE_NS, 70), measured(creation(7, 1), 2))
            .exit(42, creation(7, 2), started(START_AWAKE_NS, 90).usage);

        let second = second_of(&mut fill, &read, 2);

        assert_eq!(second.processes.len(), 2);
        assert_eq!(user_time(&second.processes[0]), Ok(70));
        assert_eq!(
            user_time(&second.processes[1]),
            Err(Some(Absence::NoBaseline))
        );
    }

    #[test]
    fn an_exit_with_no_start_clock_has_no_change() {
        // Goal: a start past the nanoseconds a `u64` holds is no evidence of a new process.
        // Method: overflow the start of an exit, which then reads as the largest `u64`.
        let mut fill = fill();
        let mut read =
            TickRead::after(BEFORE_AWAKE_NS).exit(42, creation(7, 1), started(u64::MAX, 70).usage);
        let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
            unreachable!();
        };
        source.overflow.start = true;

        let second = second_of(&mut fill, &read, 2);

        assert_eq!(
            user_time(&second.processes[0]),
            Err(Some(Absence::NoBaseline))
        );
    }

    #[test]
    fn displaced_readings_beyond_one_event_block_still_count_only_the_change() {
        // Goal: keep every swept baseline so an exit cannot count its earlier CPU twice.
        // Method: replace one PID more than an event block holds, then exit the old
        // owner of the last PID with 90 units of CPU, 70 already counted.
        let last = i32::try_from(EVENTS_PER_TICK_MAX).unwrap() + 1;
        let pids = || (1..=last).zip(1_u64..);
        let read_of = |pid, start| {
            let mut read = started(start, 70);
            read.pid = pid;
            read
        };
        let first = pids().fold(TickRead::after(BEFORE_AWAKE_NS - 1), |read, (pid, id)| {
            read.live(read_of(pid, BEFORE_AWAKE_NS), measured(creation(id, 0), 1))
        });
        let replaced = pids().fold(TickRead::after(BEFORE_AWAKE_NS), |read, (pid, id)| {
            let other = creation(id + 1_000_000, 0);
            read.live(read_of(pid, START_AWAKE_NS), measured(other, 1))
        });
        let ended = creation(u64::from(last.cast_unsigned()), 0);
        let next = replaced.exit(last, ended, started(BEFORE_AWAKE_NS, 90).usage);
        let mut fill = fill();
        let earlier = second_of(&mut fill, &first, 2);

        let second = second_of(&mut fill, &next, 3);

        assert_eq!(user_time(earlier.processes.last().unwrap()), Ok(70));
        let row = second.processes.last().unwrap();
        assert_eq!(row.identity.unique_id, ended.unique_id);
        assert_eq!(user_time(row), Ok(20));
    }
}
