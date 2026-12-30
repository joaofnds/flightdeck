use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use model::programs::{AppKey, Program};
use recording_files::machine::code;
use recording_files::open_file::Programs;
use recording_files::second::{PROGRAM_UNREAD, SYSTEM_NS, SecondProcess, USER_NS};

use super::processes::NAMING_TURNS;
use super::{Between, Second, Turn};
use crate::clock::Timebase;
use crate::processes::{own_pid, read_usage};
use crate::recording::observation_times;
use crate::test_process::OwnedChild;

#[test]
fn a_reading_gives_what_a_process_did_since_the_one_before() {
    // Goal: a reading holds a process's work since the last reading, not its work since it started.
    // Method: read, work, and read again, with this process's own CPU time taken around all of it,
    // and check the second reading holds at least the work and at most what the whole of it took.
    let pid = own_pid().unwrap();
    let mut between = Between::open(1).unwrap();
    work_until(pid, cpu_ns_of(pid) + 20_000_000);
    let before_ns = cpu_ns_of(pid);
    between.read(0, |_| true).unwrap();
    work_until(pid, cpu_ns_of(pid) + 20_000_000);
    let change_ns =
        cpu_change_ns(row_of(between.read(0, |_| true).unwrap().second(), pid).unwrap());

    assert!(change_ns >= 20_000_000);
    assert!(change_ns <= cpu_ns_of(pid) - before_ns);
}

#[test]
fn a_process_started_since_the_reading_before_counts_from_its_start() {
    // Goal: a program that starts between two readings shows its work in the first of them.
    // Method: open the readings, start a program that keeps busy, and once it has worked check the
    // next reading holds all of that work under the program's own name.
    let mut between = Between::open(1).unwrap();
    let mut busy = OwnedChild::spawn(Command::new("/usr/bin/yes").stdout(Stdio::null()));
    let pid = i32::try_from(busy.child.id()).unwrap();
    wait_until(|| cpu_ns_of(pid) > 10_000_000);

    let turn = between.read(0, |_| true).unwrap();
    let row = *row_of(turn.second(), pid).unwrap();

    assert!(cpu_change_ns(&row) >= 10_000_000);
    assert_eq!(b"yes".to_vec(), name_of(turn, &row));
    busy.child.kill().unwrap();
}

#[test]
fn a_process_that_becomes_another_program_takes_its_name() {
    // Goal: the work of a process counts for the program it runs now, as a shell that execs
    // another program is that program from then on.
    // Method: read a shell that waits for a line, send the line that makes it exec another program,
    // and check that program's name within the readings that ask every process's name again.
    let mut between = Between::open(1).unwrap();
    let mut shell = OwnedChild::spawn(
        Command::new("/bin/bash")
            .args(["-c", "read line; exec /usr/bin/yes"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null()),
    );
    let pid = i32::try_from(shell.child.id()).unwrap();
    let turn = between.read(0, |_| true).unwrap();
    let row = *row_of(turn.second(), pid).unwrap();
    assert_eq!(b"bash".to_vec(), name_of(turn, &row));

    shell.child.stdin.take().unwrap().write_all(b"\n").unwrap();
    wait_until(|| cpu_ns_of(pid) > 10_000_000);
    for _turn in 0..NAMING_TURNS {
        between.read(0, |_| true).unwrap();
    }
    let turn = between.read(0, |_| true).unwrap();
    let row = *row_of(turn.second(), pid).unwrap();

    assert_eq!(b"yes".to_vec(), name_of(turn, &row));
    shell.child.kill().unwrap();
}

#[test]
fn a_process_passed_over_has_no_change_until_a_second_reading() {
    // Goal: a reading that leaves out programs at rest never gives the work one did over several
    // readings as the work of one, and shows it again once asked.
    // Method: leave this process out, which works, and count the readings that take it before
    // its turn comes again. Then ask for it twice, and check it reads without a change, and then
    // with its last work alone.
    let pid = own_pid().unwrap();
    let mut between = Between::open(1).unwrap();
    let own = std::env::current_exe().unwrap();
    let own = own.file_name().unwrap().as_encoded_bytes();
    let others = |program: Program<'_>| program.executable_name != own;
    let timebase = Timebase::read().unwrap();
    let started_ns = read_usage(timebase, pid)
        .unwrap()
        .unwrap()
        .awake_ns_at_start;
    wait_until(|| observation_times(timebase).unwrap().awake_ns > started_ns + 1_000_000_000);

    let mut held = || row_of(between.read(0, others).unwrap().second(), pid).is_some();
    let readings = (0..NAMING_TURNS).filter(|_| held()).count();
    wait_until(|| !held());
    work_until(pid, cpu_ns_of(pid) + 20_000_000);
    let asked = between.read(0, |_| true).unwrap();
    let unread = *row_of(asked.second(), pid).unwrap();
    let before_ns = cpu_ns_of(pid);
    work_until(pid, before_ns + 20_000_000);
    let read = between.read(0, |_| true).unwrap();
    let change_ns = cpu_change_ns(row_of(read.second(), pid).unwrap());

    assert_eq!(readings, 1);
    assert!(!unread.usage.has(USER_NS));
    assert!(change_ns >= 20_000_000);
}

#[test]
fn a_program_picked_or_just_started_is_read_and_the_rest_pass() {
    // Goal: a reading takes few processes, so reading a Mac at rest several times a second costs
    // little, and yet misses none that just started.
    // Method: ask for no program, start one, and count the rows two readings hold.
    let mut between = Between::open(1).unwrap();
    let all = between.read(0, |_| true).unwrap().second().processes.len();
    let mut busy = OwnedChild::spawn(Command::new("/usr/bin/yes").stdout(Stdio::null()));
    let pid = i32::try_from(busy.child.id()).unwrap();

    let turn = between.read(0, |_| false).unwrap();

    assert!(row_of(turn.second(), pid).is_some());
    assert!(turn.second().processes.len() < all / 2);
    busy.child.kill().unwrap();
}

#[test]
fn each_turn_counts_from_its_own_last_reading() {
    // Goal: every reading tells of the time since the same moment of the second before, so the
    // more readings a second there are, the shorter none of them gets.
    // Method: read two turns after a wait, and check that both reach back over it and that the
    // first turn's next reading reaches back no further than its last.
    const WAIT: Duration = Duration::from_millis(50);
    let mut between = Between::open(2).unwrap();
    std::thread::sleep(WAIT);
    let elapsed_ns = |turn: &Turn| turn.second().tick.elapsed_ns.map(Duration::from_nanos);

    let begun = Instant::now();
    let first = elapsed_ns(between.read(0, |_| true).unwrap()).unwrap();
    let second = elapsed_ns(between.read(1, |_| true).unwrap()).unwrap();
    let again = elapsed_ns(between.read(0, |_| true).unwrap()).unwrap();

    assert!(first >= WAIT);
    assert!(second >= WAIT);
    assert!(again <= begun.elapsed());
}

#[test]
fn a_reading_holds_the_whole_macs_changes_in_order() {
    // Goal: a reading gives the Mac's CPU time since the one before, in the order a second of the
    // recording has, which its reader counts on.
    // Method: open the readings, wait past a clock tick of the CPUs, read once, and check the ticks
    // are there, the time since is, and the values and labels are in order.
    let mut between = Between::open(1).unwrap();
    std::thread::sleep(Duration::from_millis(50));

    let second = between.read(0, |_| true).unwrap().second();

    assert!(second.tick.elapsed_ns.unwrap() >= 50_000_000);
    // A Mac at work has no idle ticks and one at rest has few others.
    let states = ["cpu_user_ticks", "cpu_system_ticks", "cpu_idle_ticks"].map(code);
    let ticks = second.machine.iter();
    let ticks = ticks.filter(|value| states.contains(&value.series.reading));
    assert!(ticks.map(|value| value.value).sum::<i64>() > 0);
    assert!(second.machine.is_sorted_by_key(|value| value.series));
    assert!(second.labels.is_sorted_by_key(|label| label.series));
}

fn row_of(second: &Second, pid: i32) -> Option<&SecondProcess> {
    let mut rows = second.processes.iter();
    rows.find(|row| row.identity.pid == pid)
}

fn name_of(turn: &Turn, row: &SecondProcess) -> Vec<u8> {
    assert_ne!(PROGRAM_UNREAD, row.program);
    turn.with_program(row.program, |program| match program.key() {
        AppKey::Executable(name) => name.to_vec(),
        AppKey::Bundle(path) => path.to_vec(),
    })
}

fn cpu_change_ns(row: &SecondProcess) -> i64 {
    assert!(row.usage.has(USER_NS));
    assert!(row.usage.has(SYSTEM_NS));
    row.usage.values[USER_NS] + row.usage.values[SYSTEM_NS]
}

fn cpu_ns_of(pid: i32) -> i64 {
    let usage = read_usage(Timebase::read().unwrap(), pid).unwrap().unwrap();
    i64::try_from(usage.user_ns + usage.system_ns).unwrap()
}

/// Keeps this thread busy until process `pid` has used `cpu_ns` of CPU time.
fn work_until(pid: i32, cpu_ns: i64) {
    for _turn in 0..1_000_000 {
        if cpu_ns_of(pid) >= cpu_ns {
            return;
        }
    }
    panic!("the process never got its CPU time");
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    for _attempt in 0..5_000 {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("the condition never held");
}
