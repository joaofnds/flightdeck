use std::time::{Duration, Instant};

use recording_files::second::{
    Absence, Attribution, COALITION_NETWORK_RECEIVED_BYTES, COALITION_NETWORK_SENT_BYTES,
    COALITION_READINGS, EventKind, ExitNoticed, NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES,
    PROCESS_READINGS, ProcessIdentity, Second, SecondCoalition, SecondEvent, SecondProcess, Usage,
};

use super::reports::LINE_BYTES_MAX;
use super::*;
use crate::allocator_count::allocator_calls_in;
use crate::child_program::Error as Failure;
use crate::child_program::fake::{FakeProgram, RUN_CPU_NS};
use crate::child_program::tests::{ENDED_BY_SIGPIPE, status_once_unread};

const ROWS_MAX: usize = 8;
const SECOND_NS: u64 = 1_000_000_000;
/// The program says its times to the microsecond.
const MICROSECOND_NS: u64 = 1_000;
/// The wall clock at second zero of a test, three seconds before a quarter of an hour ends.
const START_WALL_NS: u64 = 1_767_294_897_020_000_000;
/// A second later than the tick that finds it, a report is that of the tick before.
const LATE_NS: i64 = REPORTED_NS - 1_000_000_000;
/// When after a tick its exits are drained.
const DRAINED_NS: i64 = 20_000_000;
/// When after a tick its report comes, where it is to.
const REPORTED_NS: i64 = 35_000_000;
/// When after a tick it reads the reports, too late to wait for one.
const READ_NS: u64 = (DRAINED_NS + *REACH_NS.end()).cast_unsigned();

/// What the program prints above each report.
const HEADING: &str = "time,,bytes_in,bytes_out,\n";

/// What a tick gave of a process or a coalition, the bytes it received and sent or why it has none.
type Bytes = Result<(i64, i64), Absence>;

/// A recorder whose program prints what a test gives it, and a Mac of the processes it names.
struct Recorder {
    program: FakeProgram,
    traffic: ExternalTraffic,
    second: u64,
    processes: Vec<(i32, u64)>,
    /// The processes that exited in the second.
    exits: Vec<i32>,
    /// The processes macOS refuses, each with its coalition.
    refused: Vec<(u64, i32)>,
    missed: bool,
    /// When after a tick it reads the reports.
    read_ns: u64,
    /// What the sweep read of the program, its cycles and its footprint.
    used: Option<(u64, u64)>,
}

impl Recorder {
    /// A recorder whose program runs and has printed its first report, which says what each
    /// process did since it started.
    fn reporting() -> Self {
        let mut recorder = Self::idle();
        recorder.program.add_run("", None);
        recorder.start();
        recorder.print(&[(9, 5_000, 6_000)]);
        assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
        recorder
    }

    fn idle() -> Self {
        let program = FakeProgram::default();
        Self {
            traffic: ExternalTraffic::from_program(Box::new(program.clone()), ROWS_MAX),
            program,
            second: 0,
            processes: vec![(9, 90)],
            exits: Vec::new(),
            refused: Vec::new(),
            missed: false,
            read_ns: READ_NS,
            used: None,
        }
    }

    fn start(&mut self) {
        self.traffic.start().unwrap();
    }

    fn wall_ns(&self) -> u64 {
        START_WALL_NS + self.second * SECOND_NS
    }

    /// Prints a report of `rows`, pid, bytes received and bytes sent, where the tick to come is to
    /// find it.
    fn print(&self, rows: &[(i32, u64, u64)]) {
        self.print_at(REPORTED_NS, rows);
    }

    /// Prints a report `after_ns` after the tick to come.
    fn print_at(&self, after_ns: i64, rows: &[(i32, u64, u64)]) {
        self.program.print(HEADING);
        for row in rows {
            self.print_row(after_ns, *row);
        }
    }

    fn print_row(&self, after_ns: i64, (pid, received, sent): (i32, u64, u64)) {
        let time = self.time(after_ns);
        let row = format!("{time},curl.{pid},{received},{sent},\n");
        self.program.print(&row);
    }

    /// The time the program says `after_ns` after the tick to come.
    fn time(&self, after_ns: i64) -> String {
        let micros = self.wall_ns().checked_add_signed(after_ns).unwrap() / MICROSECOND_NS;
        let seconds = micros / 1_000_000;
        let [hour, minute, second] = [seconds / 3_600 % 24, seconds / 60 % 60, seconds % 60];
        format!(
            "{hour:02}:{minute:02}:{second:02}.{:06}",
            micros % 1_000_000
        )
    }

    /// Takes the tick and gives what it read of each process.
    fn tick(&mut self) -> Result<Vec<Bytes>, Error> {
        Ok(self.record()?.processes.iter().map(bytes_of).collect())
    }

    fn record(&mut self) -> Result<Second, Error> {
        let read = self.traffic.read(&ReadAt {
            wall_ns: self.wall_ns(),
            drained_ns: DRAINED_NS.cast_unsigned(),
            read_ns: self.read_ns,
            used: self.used.map(used_of),
        });
        let mut second = Second::new();
        second.tick.elapsed_ns = (!self.missed).then_some(SECOND_NS);
        let processes = self
            .processes
            .iter()
            .map(|&(pid, unique_id)| process(pid, unique_id));
        second.processes.extend(processes);
        let exits = (1..)
            .zip(&self.exits)
            .map(|(number, &pid)| exit(number, pid));
        second.events.extend(exits);
        let coalitions = self
            .refused
            .iter()
            .map(|&(coalition, _)| coalition_of(coalition));
        second.coalitions.extend(coalitions);
        second.coalitions.dedup_by_key(|row| row.coalition);
        self.traffic.record(&mut second, |coalition| {
            let refused = self.refused.iter();
            refused
                .filter(move |refused| refused.0 == coalition)
                .map(|refused| refused.1)
        });
        self.second += 1;
        read.map(|()| second)
    }
}

fn used_of((cycles, footprint_bytes): (u64, u64)) -> Used {
    Used {
        awake_ns_at_start: 0,
        user_ns: 0,
        system_ns: 0,
        energy_nj: 0,
        instructions: 0,
        fastest_ns: 0,
        cycles,
        idle_wakeups: 0,
        interrupt_wakeups: 0,
        pageins: 0,
        resident_bytes: 0,
        footprint_bytes,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
    }
}

fn process(pid: i32, unique_id: u64) -> SecondProcess {
    let mut usage = Usage::read([0; PROCESS_READINGS]);
    usage.withhold(NETWORK_RECEIVED_BYTES, Absence::NoBaseline);
    usage.withhold(NETWORK_SENT_BYTES, Absence::NoBaseline);
    SecondProcess {
        identity: ProcessIdentity {
            pid,
            unique_id,
            pid_version: 1,
            start_awake_ns: 100,
        },
        usage,
        attribution: Attribution::App,
        program: 0,
    }
}

fn exit(number: u64, pid: i32) -> SecondEvent {
    SecondEvent {
        exit: None,
        number,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity: process(pid, 1).identity,
        program: 0,
    }
}

fn coalition_of(coalition: u64) -> SecondCoalition {
    let mut usage = Usage::read([0; COALITION_READINGS]);
    usage.withhold(COALITION_NETWORK_RECEIVED_BYTES, Absence::NoBaseline);
    usage.withhold(COALITION_NETWORK_SENT_BYTES, Absence::NoBaseline);
    SecondCoalition {
        coalition,
        program: 0,
        usage,
    }
}

fn bytes_of(process: &SecondProcess) -> Bytes {
    both(&process.usage, [NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES])
}

fn both<const READINGS: usize>(usage: &Usage<READINGS>, readings: [usize; 2]) -> Bytes {
    let [received, sent] = readings.map(|reading| match usage.absences[reading] {
        None => Ok(usage.values[reading]),
        Some(absence) => Err(absence),
    });
    Ok((received?, sent?))
}

#[test]
fn a_process_gets_the_bytes_its_second_s_report_gives_it() {
    // Goal: each tick gives every process what it received and sent in the second, and a process
    // that used no network nothing rather than an unknown.
    // Method: report two seconds of one of two processes.
    let mut recorder = Recorder::reporting();
    recorder.processes = vec![(9, 90), (12, 120)];

    recorder.print(&[(9, 1_500, 70)]);
    let first = recorder.tick().unwrap();
    recorder.print(&[(9, 20, 3)]);
    let second = recorder.tick().unwrap();

    assert_eq!(first, [Ok((1_500, 70)), Ok((0, 0))]);
    assert_eq!(second, [Ok((20, 3)), Ok((0, 0))]);
}

#[test]
fn a_second_nobody_used_the_network_in_reads_as_none_used() {
    // Goal: a report of no process says that each of them used none.
    // Method: print a report's heading alone.
    let mut recorder = Recorder::reporting();

    recorder.print(&[]);

    assert_eq!(recorder.tick().unwrap(), [Ok((0, 0))]);
}

#[test]
fn a_program_s_name_never_moves_its_numbers() {
    // Goal: a name can hold every character that parts the report's fields.
    // Method: report processes whose names hold dots, commas and spaces.
    let mut recorder = Recorder::reporting();
    recorder.processes = vec![(9, 90), (12, 120), (71, 710)];

    recorder.print(&[]);
    let time = recorder.time(REPORTED_NS);
    for row in [
        "python3.15.9,1,2,",
        "a, b,7,8,.12,3,4,",
        "T3 Code (Beta) .71,5,6,",
    ] {
        recorder.program.print(&format!("{time},{row}\n"));
    }

    let bytes = recorder.tick().unwrap();
    assert_eq!(bytes, [Ok((1, 2)), Ok((3, 4)), Ok((5, 6))]);
}

#[test]
fn a_process_listed_twice_gets_both_rows() {
    // Goal: no byte of a report is lost where it gives a process two rows.
    // Method: list one process before and after another.
    let mut recorder = Recorder::reporting();

    recorder.print(&[(9, 1, 2), (8, 50, 60), (9, 10, 20)]);

    assert_eq!(recorder.tick().unwrap(), [Ok((11, 22))]);
}

#[test]
fn a_second_without_its_report_is_unknown_and_so_is_the_one_that_got_two() {
    // Goal: a report that came late never counts for the second it came in.
    // Method: hold a report back for a tick, then print it with the next one.
    let mut recorder = Recorder::reporting();

    let without = recorder.tick().unwrap();
    recorder.print_at(LATE_NS, &[(9, 1, 1)]);
    recorder.print(&[(9, 2, 2)]);
    let with_two = recorder.tick().unwrap();
    recorder.print(&[(9, 4, 4)]);
    let after = recorder.tick().unwrap();

    assert_eq!(without, [Err(Absence::NoBaseline)]);
    assert_eq!(with_two, [Err(Absence::NoBaseline)]);
    assert_eq!(after, [Ok((4, 4))]);
}

#[test]
fn a_report_of_more_than_one_second_is_unknown() {
    // Goal: a report counts since the one before, so one after a second without any covers two.
    // Method: print none for a tick and one for the next.
    let mut recorder = Recorder::reporting();
    recorder.tick().unwrap();

    recorder.print(&[(9, 1, 1)]);

    assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
}

#[test]
fn a_tick_after_a_missed_one_gives_no_bytes() {
    // Goal: a tick that follows none has no changes, as for every other counter.
    // Method: take a tick that follows a missed one.
    let mut recorder = Recorder::reporting();
    recorder.missed = true;

    recorder.print(&[(9, 1, 1)]);

    assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
}

#[test]
fn what_a_tick_cut_off_a_report_counts_for_the_next() {
    // Goal: a tick that falls within a report loses none of its bytes.
    // Method: print one process's row before the tick and another's, in two pieces, after it.
    let mut recorder = Recorder::reporting();
    recorder.processes = vec![(9, 90), (12, 120)];

    recorder.print(&[(9, 1, 1)]);
    let row = format!("{},curl.12,7,7,\n", recorder.time(REPORTED_NS));
    recorder.program.print(&row[..11]);
    let cut = recorder.tick().unwrap();
    recorder.program.print(&row[11..]);
    recorder.print(&[(9, 2, 2), (12, 10, 10)]);
    let next = recorder.tick().unwrap();

    assert_eq!(cut, [Ok((1, 1)), Ok((0, 0))]);
    assert_eq!(next, [Ok((2, 2)), Ok((17, 17))]);
}

#[test]
fn a_tick_waits_for_a_report_that_is_late_and_for_its_end() {
    // Goal: a Mac whose ticks read little besides, or whose program runs late, loses no second.
    // Method: read each tick at once, and print its report after some reads found nothing, its rows
    // after one more.
    let mut recorder = Recorder::reporting();
    recorder.processes = vec![(9, 90), (12, 120)];
    recorder.read_ns = DRAINED_NS.cast_unsigned();

    for _ in 0..3 {
        recorder.program.print_later("");
        recorder.program.print_later(HEADING);
        let time = recorder.time(REPORTED_NS);
        for row in ["curl.9,1,2,", "curl.12,3,4,"] {
            recorder.program.print_later(&format!("{time},{row}\n"));
        }
        assert_eq!(recorder.tick().unwrap(), [Ok((1, 2)), Ok((3, 4))]);
    }
}

#[test]
fn a_tick_waits_no_longer_than_a_report_may_take() {
    // Goal: a program that hangs holds no tick up for longer than a report within reach takes.
    // Method: read a tick at once without a report, one that came after the last moment to ask,
    // and one of a program that never stops printing.
    let mut recorder = Recorder::reporting();
    recorder.read_ns = DRAINED_NS.cast_unsigned();
    let began = Instant::now();
    assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
    let waited_ns = began.elapsed().as_nanos();
    assert!(waited_ns >= REACH_NS.end().unsigned_abs().into());

    recorder.read_ns = READ_NS;
    recorder.program.print_later(HEADING);
    assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);

    let mut endless = Recorder::reporting();
    endless.print(&[]);
    for _ in 0..=WAITS_MAX {
        endless
            .program
            .print_later(&format!("{},curl.9,1,1,\n", endless.time(REPORTED_NS)));
    }
    assert_eq!(endless.tick(), Err(Error::TooLong));
}

#[test]
fn a_report_longer_than_the_reads_that_empty_a_pipe_is_whole() {
    // Goal: a report that is printed as slowly as it is read loses no row and fails nothing.
    // Method: print the most rows there is room for, of names so long that the reads before a wait
    // take only part of them.
    let mut recorder = Recorder::reporting();
    let time = recorder.time(REPORTED_NS);
    let name = "x".repeat(LINE_BYTES_MAX - 40);

    recorder.print(&[]);
    for _ in 0..ROWS_MAX {
        recorder.program.print(&format!("{time},{name}.9,1,2,\n"));
    }

    let rows_max = i64::try_from(ROWS_MAX).unwrap();
    assert_eq!(recorder.tick().unwrap(), [Ok((rows_max, 2 * rows_max))]);
}

#[test]
fn what_is_left_of_an_unknown_second_never_counts_for_the_next() {
    // Goal: rows that come after the tick of a second that was unknown belong to no second.
    // Method: cut the program's first report, which counts since it started, off at a tick.
    let mut recorder = Recorder::idle();
    recorder.program.add_run("", None);
    recorder.start();
    recorder.print(&[(8, 1, 1)]);
    recorder.tick().unwrap();

    recorder.print_row(REPORTED_NS, (9, 5_000, 6_000));
    recorder.print(&[(9, 2, 2)]);

    assert_eq!(recorder.tick().unwrap(), [Ok((2, 2))]);
}

#[test]
fn a_pid_two_processes_had_in_a_second_gives_neither_its_bytes() {
    // Goal: bytes never count for a process that may not have moved them.
    // Method: report a pid that two processes of the second had, beside another.
    let mut recorder = Recorder::reporting();
    recorder.processes = vec![(9, 90), (12, 120), (9, 91)];

    recorder.print(&[(9, 1, 1), (12, 2, 2)]);

    let other = Err(Absence::OtherCreation);
    assert_eq!(recorder.tick().unwrap(), [other, Ok((2, 2)), other]);
}

#[test]
fn a_coalition_gets_the_bytes_of_the_processes_macos_refuses() {
    // Goal: the network of a program macOS refuses counts for the App its coalition counts for,
    // and that of its coalition's other processes only once, for themselves.
    // Method: report two refused processes of one coalition, one of another, and one that is read.
    let mut recorder = Recorder::reporting();
    recorder.refused = vec![(400, 21), (400, 22), (500, 23), (600, 24)];

    recorder.print(&[(9, 1, 1), (21, 10, 20), (22, 30, 40), (23, 5, 6)]);
    let second = recorder.record().unwrap();

    let coalition = [
        COALITION_NETWORK_RECEIVED_BYTES,
        COALITION_NETWORK_SENT_BYTES,
    ];
    let bytes: Vec<_> = (second.coalitions.iter())
        .map(|row| both(&row.usage, coalition))
        .collect();
    assert_eq!(bytes, [Ok((40, 60)), Ok((5, 6)), Ok((0, 0))]);
}

#[test]
fn a_process_that_started_after_its_tick_s_list_gets_its_first_bytes_in_the_next() {
    // Goal: what a process moved between the tick's list and its report counts once, for the first
    // second that has a row of it, and what no row ever takes reaches no later process.
    // Method: report two processes the tick has no row of, give one a row in the next tick, where
    // it moved more, and the other one two ticks later.
    let mut recorder = Recorder::reporting();
    recorder.print(&[(9, 1, 1), (12, 300, 40), (13, 5, 5)]);
    let listed_before = recorder.tick().unwrap();

    recorder.processes = vec![(9, 90), (12, 120)];
    recorder.print(&[(9, 1, 1), (12, 7, 2)]);
    let first_row = recorder.tick().unwrap();
    recorder.processes.push((13, 130));
    recorder.print(&[(13, 1, 1)]);
    let after = recorder.tick().unwrap();

    assert_eq!(listed_before, [Ok((1, 1))]);
    assert_eq!(first_row, [Ok((1, 1)), Ok((307, 42))]);
    assert_eq!(after, [Ok((0, 0)), Ok((0, 0)), Ok((1, 1))]);
}

#[test]
fn a_process_that_started_before_an_unknown_second_gets_none_of_what_it_moved_before_it() {
    // Goal: a process's first bytes count only where the next second is known too.
    // Method: report a process the tick has no row of, leave the next tick without a report, and
    // go on.
    let mut recorder = Recorder::reporting();
    recorder.print(&[(12, 300, 40)]);
    recorder.tick().unwrap();
    recorder.processes = vec![(12, 120)];
    recorder.tick().unwrap();
    recorder.print(&[(12, 1, 1)]);
    recorder.tick().unwrap();

    recorder.print(&[(12, 2, 2)]);

    assert_eq!(recorder.tick().unwrap(), [Ok((2, 2))]);
}

#[test]
fn a_refused_process_that_exited_counts_for_its_coalition_alone() {
    // Goal: no byte counts twice for an App, whose readings are those of its processes and of its
    // coalitions, where a process of the coalition has a row for its exit.
    // Method: exit a refused process, with the report after the tick drained it and before.
    let coalition = [
        COALITION_NETWORK_RECEIVED_BYTES,
        COALITION_NETWORK_SENT_BYTES,
    ];
    let bytes = |after_ns| {
        let mut recorder = Recorder::reporting();
        recorder.processes = vec![(9, 90), (21, 210)];
        recorder.refused = vec![(400, 21), (400, 22)];
        recorder.exits = vec![21];
        recorder.print_at(after_ns, &[(9, 1, 1), (21, 10, 20), (22, 30, 40)]);
        let second = recorder.record().unwrap();
        let process = bytes_of(&second.processes[1]);
        (process, both(&second.coalitions[0].usage, coalition))
    };

    let refused = Err(Absence::Refused);
    assert_eq!(bytes(DRAINED_NS), (refused, Ok((40, 60))));
    let unknown = Err(Absence::ExitUnknown);
    assert_eq!(bytes(DRAINED_NS - 1_000), (refused, unknown));
}

#[test]
fn a_coalition_s_bytes_are_unknown_where_its_processes_are() {
    // Goal: a second without a report says nothing of a coalition either.
    // Method: take a tick without one.
    let mut recorder = Recorder::reporting();
    recorder.refused = vec![(400, 21)];

    let second = recorder.record().unwrap();

    let coalition = [
        COALITION_NETWORK_RECEIVED_BYTES,
        COALITION_NETWORK_SENT_BYTES,
    ];
    let bytes = both(&second.coalitions[0].usage, coalition);
    assert_eq!(bytes, Err(Absence::NoBaseline));
}

#[test]
fn bytes_past_what_a_second_holds_are_unknown() {
    // Goal: a count past the room of a reading is never cut to fit it.
    // Method: report the largest counts the program can print, twice, and the ones at the bound of
    // what a Mac can move.
    let most = BYTES_MAX.cast_unsigned();
    let mut recorder = Recorder::reporting();

    recorder.print(&[(9, u64::MAX, u64::MAX), (9, 1, 1)]);
    let largest = recorder.tick().unwrap();
    recorder.print(&[(9, most, most)]);
    let at_bound = recorder.tick().unwrap();
    recorder.print(&[(9, most, most), (9, 1, 1)]);
    let past_bound = recorder.tick().unwrap();

    assert_eq!(largest, [Err(Absence::Overflow)]);
    assert_eq!(at_bound, [Ok((BYTES_MAX, BYTES_MAX))]);
    assert_eq!(past_bound, [Err(Absence::Overflow)]);
}

#[test]
fn a_report_always_late_never_counts_for_the_second_it_came_in() {
    // Goal: a report the ticks always find a second later names another second than theirs.
    // Method: give each of three ticks in a row the report of the tick before.
    let mut recorder = Recorder::reporting();

    for _ in 0..3 {
        recorder.print_at(LATE_NS, &[(9, 1, 1)]);
        assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
    }
}

#[test]
fn a_report_counts_within_reach_of_its_tick_alone() {
    // Goal: a report taken elsewhere in the second says too little of the tick's.
    // Method: take the earliest and the latest that count and the ones past them, each after one at
    // the same place.
    let taken = |after_ns| {
        let mut recorder = Recorder::reporting();
        recorder.print_at(after_ns, &[(9, 1, 1)]);
        recorder.tick().unwrap();
        recorder.print_at(after_ns, &[(9, 1, 1)]);
        recorder.tick().unwrap()[0]
    };
    let near = NEAR_NS.cast_signed();
    let past = near + MICROSECOND_NS.cast_signed();

    assert_eq!([taken(near), taken(-near)], [Ok((1, 1)); 2]);
    let unknown = Err(Absence::NoBaseline);
    assert_eq!([taken(past), taken(-past)], [unknown; 2]);
}

#[test]
fn a_report_that_covers_more_or_less_than_a_second_is_unknown() {
    // Goal: a second never reads as having had the bytes of a longer or a shorter time.
    // Method: move a report from the place of the one before by as much as still counts and by
    // more.
    let moved = |by_ns| {
        let mut recorder = Recorder::reporting();
        recorder.print_at(REPORTED_NS + by_ns, &[(9, 1, 1)]);
        recorder.tick().unwrap()[0]
    };
    let most = SPAN_ERROR_NS.cast_signed();
    let past = most + MICROSECOND_NS.cast_signed();

    assert_eq!([moved(most), moved(-most)], [Ok((1, 1)); 2]);
    let unknown = Err(Absence::NoBaseline);
    assert_eq!([moved(past), moved(-past)], [unknown; 2]);
}

#[test]
fn an_exited_process_is_known_only_where_the_report_came_after_its_exit() {
    // Goal: a process that exited after the report never reads as having moved only what it had by
    // then, or nothing.
    // Method: report before and after the tick drained its exits, with a process that exited in the
    // second with traffic, one that exited without, and one that runs on.
    let bytes = |after_ns| {
        let mut recorder = Recorder::reporting();
        recorder.processes = vec![(9, 90), (12, 120), (13, 130)];
        recorder.exits = vec![12, 13];
        recorder.print_at(after_ns, &[(9, 1, 1), (12, 2, 2)]);
        recorder.tick().unwrap()
    };

    assert_eq!(bytes(DRAINED_NS), [Ok((1, 1)), Ok((2, 2)), Ok((0, 0))]);
    let unknown = Err(Absence::ExitUnknown);
    assert_eq!(bytes(DRAINED_NS - 1_000), [Ok((1, 1)), unknown, unknown]);
}

#[test]
fn a_second_with_more_exits_than_room_is_unknown() {
    // Goal: an exited process never reads as known for want of room to say it is not.
    // Method: report before the drain, with more exits than the reports have rows.
    let mut recorder = Recorder::reporting();
    recorder.exits = (20..).take(ROWS_MAX).collect();

    recorder.print_at(DRAINED_NS - 1_000, &[(9, 1, 1)]);

    assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
}

/// How many ticks of `after_ns` reports it takes until `recorder`'s program is stopped.
fn ticks_until_stopped(recorder: &mut Recorder, after_ns: i64) -> u32 {
    let stops = recorder.program.stops();
    for ticks in 1..=2 * RESTART_READS_MAX {
        recorder.print_at(after_ns, &[(9, 1, 1)]);
        recorder.tick().unwrap();
        if recorder.program.stops() > stops {
            return ticks;
        }
    }
    unreachable!("the program runs on");
}

#[test]
fn a_program_whose_reports_come_elsewhere_starts_anew_less_and_less_often() {
    // Goal: the reports find their place after the ticks moved, and a Mac on which they cannot
    // is not kept starting programs.
    // Method: print reports out of reach for three programs, then one at its place, and out of
    // reach again.
    let elsewhere = DRAINED_NS + REACH_NS.end() + 1_000;
    let mut recorder = Recorder::idle();
    let mut ticks = Vec::new();
    for _ in 0..3 {
        recorder.program.add_run("", None);
        recorder.start();
        ticks.push(ticks_until_stopped(&mut recorder, elsewhere));
        assert!(!recorder.traffic.start_due());
        recorder.tick().unwrap();
        assert!(recorder.traffic.start_due());
    }
    recorder.program.add_run("", None);
    recorder.start();
    recorder.print(&[(9, 1, 1)]);
    recorder.tick().unwrap();

    ticks.push(ticks_until_stopped(&mut recorder, elsewhere));

    assert_eq!(ticks, [3, 5, 9, 2]);
}

#[test]
fn a_program_runs_on_while_the_ticks_move_and_starts_anew_once_they_stay() {
    // Goal: a recorder that moves its ticks after its start leaves as few seconds unknown as it
    // can, which takes one new start after the last move and none before it.
    // Method: print reports a tenth of a second sooner at each tick, then two at one place.
    let mut recorder = Recorder::reporting();
    for moves in 1..=5 {
        recorder.print_at(-100_000_000 * moves, &[(9, 1, 1)]);
        recorder.tick().unwrap();
    }
    assert_eq!(recorder.program.stops(), 0);

    recorder.print_at(-530_000_000, &[(9, 1, 1)]);
    recorder.tick().unwrap();

    assert_eq!(recorder.program.stops(), 1);
}

#[test]
fn a_program_whose_reports_come_at_their_place_runs_on() {
    // Goal: a program that does what it is to is never started anew, and neither is one whose
    // first report came at the end of its place and the others later.
    // Method: print reports at each end of their reach for longer than a first program is given.
    let mut recorder = Recorder::reporting();

    for late_ns in [*REACH_NS.start(), *REACH_NS.end()] {
        for _ in 0..4 * RESTART_READS_MIN {
            recorder.print_at(DRAINED_NS + late_ns, &[(9, 1, 1)]);
            recorder.tick().unwrap();
        }
    }

    assert_eq!(recorder.program.stops(), 0);
}

#[test]
fn a_program_none_of_whose_reports_ever_counts_is_told() {
    // Goal: a Mac that can place no report says so, rather than showing none for no reason.
    // Method: print every report half a second from its tick until the recorder fails.
    let mut recorder = Recorder::idle();
    let mut failed = Ok(());
    let mut starts = 0;
    for _ in 0..4 * RESTART_READS_MAX {
        if recorder.traffic.start_due() {
            recorder.program.add_run("", None);
            recorder.start();
            starts += 1;
        }
        recorder.print_at(-500_000_000, &[(9, 1, 1)]);
        failed = recorder.tick().map(|_| ());
        if failed.is_err() {
            break;
        }
    }

    assert_eq!(failed, Err(Error::Misplaced));
    // It was given 2, 4, 8 and so on up to 160 ticks.
    assert_eq!(starts, 8);
}

#[test]
fn a_program_that_grew_is_started_anew_and_its_report_still_counts() {
    // Goal: the program keeps some of every process that used the network, and has a bound.
    // Method: read it at the bound and past it.
    let mut recorder = Recorder::reporting();
    recorder.used = Some((0, FOOTPRINT_BYTES_MAX));
    recorder.print(&[(9, 1, 1)]);
    recorder.tick().unwrap();
    assert_eq!(recorder.program.stops(), 0);

    recorder.used = Some((0, FOOTPRINT_BYTES_MAX + 1));
    recorder.print(&[(9, 2, 2)]);
    let bytes = recorder.tick().unwrap();
    recorder.used = None;
    recorder.tick().unwrap();

    assert_eq!(bytes, [Ok((2, 2))]);
    assert_eq!(recorder.program.stops(), 1);
    assert!(recorder.traffic.start_due());
    assert_eq!(recorder.traffic.failed(), None);
}

#[test]
fn a_program_that_takes_too_much_of_the_cpu_rests() {
    // Goal: a Mac that starts many programs which use the network keeps the recorder within its
    // share of the CPU, and loses only which of them moved what.
    // Method: spend all a minute may have at once, then as much over the next minute, then more.
    let mut recorder = Recorder::reporting();
    let mut cycles = WORK_CYCLES_MAX;
    for _ in 0..WORK_READS {
        recorder.used = Some((cycles, 0));
        recorder.print(&[(9, 1, 1)]);
        assert_eq!(recorder.tick().unwrap(), [Ok((1, 1))]);
    }
    cycles += WORK_CYCLES_MAX;
    recorder.used = Some((cycles, 0));
    recorder.print(&[(9, 1, 1)]);
    assert_eq!(recorder.tick().unwrap(), [Ok((1, 1))]);

    recorder.used = Some((cycles + 1, 0));
    recorder.print(&[(9, 1, 1)]);

    assert_eq!(recorder.tick(), Err(Error::Busy));
    assert_eq!(recorder.program.stops(), 1);
    assert_eq!(recorder.traffic.failed(), Some(Error::Busy));
}

#[test]
fn a_program_that_ends_gives_no_bytes_and_runs_again_after_a_rest() {
    // Goal: a failing program costs a start a minute, and its failure reaches no reading.
    // Method: end the program, and ask each tick whether to start it.
    let mut recorder = Recorder::reporting();
    recorder.print(&[(9, 1, 1)]);
    recorder.program.end(256);

    let ended = recorder.tick();
    let mut rests = 0;
    while !recorder.traffic.start_due() {
        assert!(rests < 2 * REST_READS);
        assert_eq!(recorder.tick().unwrap(), [Err(Absence::NoBaseline)]);
        rests += 1;
    }

    assert_eq!(ended, Err(Error::Ended(256)));
    assert_eq!(rests, REST_READS);
    assert_eq!(recorder.traffic.failed(), Some(Error::Ended(256)));
}

#[test]
fn a_program_that_cannot_start_rests_as_one_that_ended() {
    // Goal: a missing program is asked for once a minute, not once a second.
    // Method: start a program that has no run to give.
    let mut recorder = Recorder::idle();

    let started = recorder.traffic.start();

    assert_eq!(started, Err(Error::Program(Failure::Start(2))));
    assert!(!recorder.traffic.start_due());
}

#[test]
fn a_program_that_falls_silent_is_stopped() {
    // Goal: a program that hangs is replaced rather than waited for.
    // Method: print nothing for as long as it may be silent.
    let mut recorder = Recorder::reporting();

    for _ in 1..SILENT_READS_MAX {
        recorder.tick().unwrap();
    }
    let stops_before = recorder.program.stops();
    let silent = recorder.tick();

    assert_eq!(stops_before, 0);
    assert_eq!(silent, Err(Error::TimedOut));
    assert_eq!(recorder.program.stops(), 1);
}

#[test]
fn refuses_a_report_laid_out_another_way() {
    // Goal: a program that changed is told and stopped, since its numbers may mean others.
    // Method: print lines that differ from a row each in one way.
    for line in [
        "time,,bytes_out,bytes_in,",
        "20:15:11.920000,curl.9,1,2",
        "20:15:11.920000,curl.9,1,2,3,",
        "20:15:11.920000,curl.9,1,",
        "20:15:11.920000,curl.9,1,-2,",
        "20:15:11.920000,curl.9,1,+2,",
        "20:15:11.920000,curl.9,1,2 KiB,",
        "20:15:11.920000,curl.9,1,18446744073709551616,",
        "20:15:11.920000,curl,1,2,",
        "20:15:11.920000,curl.-9,1,2,",
        "20:15:11.920000,curl.2147483648,1,2,",
        "20:15:11.920,curl.9,1,2,",
        "20-15-11.920000,curl.9,1,2,",
        "24:15:11.920000,curl.9,1,2,",
        "20:60:11.920000,curl.9,1,2,",
        "20:15:60.920000,curl.9,1,2,",
        "20:15:11.92000x,curl.9,1,2,",
        "",
    ] {
        let mut recorder = Recorder::reporting();
        recorder.print(&[(9, 1, 1)]);
        recorder.program.print(line);
        recorder.program.print("\n");

        let refused = recorder.tick();

        assert_eq!(refused, Err(Error::Layout), "{line:?}");
        assert_eq!(recorder.program.stops(), 1, "{line:?}");
        assert_eq!(recorder.traffic.failed(), Some(Error::Layout), "{line:?}");
    }
}

#[test]
fn refuses_a_line_or_a_report_past_its_room() {
    // Goal: what the program prints never grows the collector's memory.
    // Method: print a line longer than any, then a report of more rows than there is room for.
    let mut long_line = Recorder::reporting();
    long_line.program.print(&"x".repeat(LINE_BYTES_MAX + 1));
    let mut long_report = Recorder::reporting();
    let rows: Vec<_> = (1..).map(|pid| (pid, 1, 1)).take(ROWS_MAX + 1).collect();
    long_report.print(&rows);

    assert_eq!(long_line.tick(), Err(Error::TooLong));
    assert_eq!(long_report.tick(), Err(Error::TooLong));
}

#[test]
fn what_a_stopped_program_had_printed_never_reaches_the_next() {
    // Goal: a program started anew counts from its own first report.
    // Method: stop a program with half a row in its pipe, and start the next.
    let mut recorder = Recorder::reporting();
    recorder.program.print("nonsense\n20:15:11.92");
    assert_eq!(recorder.tick(), Err(Error::Layout));
    while !recorder.traffic.start_due() {
        recorder.tick().unwrap();
    }

    recorder.program.add_run("", None);
    recorder.start();
    recorder.print(&[(9, 5_000, 6_000)]);
    let first = recorder.tick().unwrap();
    recorder.print(&[(9, 1, 2)]);
    let second = recorder.tick().unwrap();

    assert_eq!(first, [Err(Absence::NoBaseline)]);
    assert_eq!(second, [Ok((1, 2))]);
    assert_eq!(recorder.traffic.failed(), None);
}

#[test]
fn finishing_stops_the_program_and_counts_its_cpu() {
    // Goal: a run that ends knows what the program cost, and leaves none running.
    // Method: finish a run under way, and one whose program is gone.
    let mut recorder = Recorder::reporting();

    recorder.traffic.finish().unwrap();
    recorder.traffic.finish().unwrap();

    assert_eq!(recorder.program.stops(), 1);
    assert_eq!(recorder.traffic.cpu_ns(), Some(RUN_CPU_NS));
}

#[test]
fn a_lost_program_leaves_its_cpu_unknown() {
    // Goal: a program nobody could wait for never makes the others look free.
    // Method: fail a wait, then finish.
    let mut recorder = Recorder::reporting();
    recorder.program.fail_wait(Failure::Wait(Some(10)));

    let lost = recorder.tick();
    recorder.traffic.finish().unwrap();

    assert_eq!(lost, Err(Error::Program(Failure::Wait(Some(10)))));
    assert_eq!(recorder.traffic.cpu_ns(), None);
}

#[test]
fn reading_a_report_allocates_nothing() {
    // Goal: the collector's memory stays what it took at startup.
    // Method: count the allocator's calls in a tick with a report and in one that fails.
    let mut recorder = Recorder::reporting();
    let mut second = Second::new();
    second.tick.elapsed_ns = Some(SECOND_NS);
    second.processes.push(process(9, 90));
    recorder.print_at(0, &[(9, 1, 1), (12, 1, 1)]);
    second.events.push(exit(1, 12));
    let at = ReadAt {
        wall_ns: recorder.wall_ns(),
        drained_ns: 1,
        read_ns: READ_NS,
        used: Some(used_of((1, 1))),
    };

    let calls = allocator_calls_in(|| {
        recorder.traffic.read(&at).unwrap();
        recorder.traffic.record(&mut second, |_| std::iter::empty());
    });
    recorder.program.print("nonsense\n");
    let failing = allocator_calls_in(|| {
        assert_eq!(recorder.traffic.read(&at), Err(Error::Layout));
    });

    assert_eq!(bytes_of(&second.processes[0]), Ok((1, 1)));
    assert_eq!((calls, failing), (0, 0));
}

#[test]
fn the_mac_s_own_program_reports_once_a_second_in_the_layout_this_code_reads() {
    // Goal: the program this Mac has prints what this code reads, and neither its start nor its
    // reading allocates.
    // Method: tick from a tenth of a second after its start, as if each tick was due 50 ms before,
    // until two seconds in a row gave their report, and count the allocator's calls.
    const READ_AFTER_NS: u64 = 50_000_000;
    let mut traffic = ExternalTraffic::open(4_096).unwrap();
    let mut second = Second::new();
    second.tick.elapsed_ns = Some(SECOND_NS);
    second.processes.push(process(1, 1));
    let began = Instant::now();
    let wall = || {
        let since = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
        u64::try_from(since.as_nanos()).unwrap()
    };
    let mut calls = allocator_calls_in(|| traffic.start().unwrap());
    let mut due_ns = wall() + READ_AFTER_NS;
    let mut taken = 0;

    while taken < 2 {
        assert!(began.elapsed() < Duration::from_secs(30));
        let read_ns = due_ns + READ_AFTER_NS;
        std::thread::sleep(Duration::from_nanos(read_ns.saturating_sub(wall())));
        let at = ReadAt {
            wall_ns: due_ns,
            drained_ns: 0,
            read_ns: READ_AFTER_NS,
            used: None,
        };
        calls += allocator_calls_in(|| {
            traffic.read(&at).unwrap();
            traffic.record(&mut second, |_| std::iter::empty());
        });
        taken = bytes_of(&second.processes[0]).map_or(0, |_| taken + 1);
        second.processes[0] = process(1, 1);
        due_ns += SECOND_NS;
    }

    traffic.finish().unwrap();
    assert!(traffic.cpu_ns().unwrap() > 0);
    assert_eq!(calls, 0);
}

#[test]
fn a_program_nobody_reads_ends_at_its_next_report() {
    // Goal: a collector killed before it can stop the program leaves none running for good.
    // Method: close the pipe's only reader, and wait for the next report to end the program.
    let status = status_once_unread(native::open().unwrap());

    assert_eq!(status, ENDED_BY_SIGPIPE);
}
