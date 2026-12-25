use std::collections::BTreeMap;
use std::path::Path;

use model::programs::Program;

use super::super::tests::{START, start};
use super::super::{Matches, search};
use super::{FILE_PROCESSES_MAX, MEMBERS_MAX};
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{Process, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::second::{Absence, Attribution, FOOTPRINT_BYTES, SYSTEM_NS, Second, USER_NS};

#[test]
fn the_busiest_processes_come_first_with_what_they_used() {
    // Goal: the list is of what kept the Mac busy, each with its CPU time and highest memory.
    // Method: give each of more processes than the list holds more CPU time than the one before,
    // over two ticks of which the first read the most memory.
    let scratch = Scratch::new("ranking-busiest");
    let (path, mut mac, mut process) = start(&scratch);
    let mut second = Second::new();
    for (tick, megabytes) in [(1, 9), (2, 5)] {
        second_at(&mut second, &mac, tick, 130);
        for row in &mut second.processes {
            row.usage.values[USER_NS] = i64::from(row.identity.pid);
            row.usage.values[SYSTEM_NS] = 1_000;
            row.usage.values[FOOTPRINT_BYTES] = megabytes << 20;
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }

    let found = searched(&path, START + 60, "");

    let pids: Vec<_> = found.members.iter().map(|one| one.identity.pid).collect();
    assert_eq!(pids, (3..=130).rev().collect::<Vec<_>>());
    assert!(found.truncated);
    assert_eq!(found.members[0].cpu_ns, Some(2 * (130 + 1_000)));
    assert_eq!(found.members[0].memory_bytes, Some(9 << 20));
}

#[test]
fn a_process_counts_the_cpu_time_of_every_file_that_names_it() {
    // Goal: the list is exact, whatever ended meanwhile and however the files are named.
    // Method: record processes of many lifetimes over ten minutes and a restart of the collector,
    // whose second run's name sorts before the first's, and rank them again from what was written.
    const PROCESSES: u64 = 700;
    let scratch = Scratch::new("ranking-files");
    let (path, mut mac, first) = start(&scratch);
    let mut first = Some(first);
    let mut process = None;
    let mut written = BTreeMap::<u64, u64>::new();
    let mut second = Second::new();
    for tick in 1..=40 {
        if tick == 21 {
            drop(first.take());
            process = Some(Process::start(&path, &mac, [0; 16], &mut no_steps).unwrap());
        }
        second_at(&mut second, &mac, tick, i32::try_from(PROCESSES).unwrap());
        second.processes.retain(|row| {
            let id = row.identity.unique_id;
            let starts = id * 7 % 40;
            (starts..=starts + id % 11).contains(&tick)
        });
        for row in &mut second.processes {
            let id = row.identity.unique_id;
            let used = id * 7_919 % 1_009 * tick;
            row.usage.values[USER_NS] = i64::try_from(used).unwrap();
            row.usage.values[SYSTEM_NS] = 0;
            *written.entry(id).or_default() += used;
        }
        let run = process.as_mut().or(first.as_mut()).unwrap();
        assert_eq!(run.append(&second), Outcome::Written);
        mac.wait(15);
    }

    let found = searched(&path, START + 600, "tool");

    let mut expected: Vec<_> = written.into_iter().collect();
    expected.sort_by_key(|&(id, used)| (std::cmp::Reverse(used), id));
    assert!(expected.len() > 2 * MEMBERS_MAX);
    expected.truncate(MEMBERS_MAX);
    let ranked = found.members.iter();
    let ranked: Vec<_> = ranked
        .map(|one| (one.identity.unique_id, one.cpu_ns.unwrap()))
        .collect();
    assert_eq!(ranked, expected);
    assert!(found.truncated);
}

#[test]
fn a_process_no_reading_gave_a_cpu_time_comes_last_and_never_reads_zero() {
    // Goal: a missing reading never looks like a zero.
    // Method: read one process that did nothing and whose memory macOS gave only after it had
    // exited, one macOS refused, and one whose change was withheld because an exec came between
    // its readings.
    let scratch = Scratch::new("ranking-missing");
    let (path, mac, mut process) = start(&scratch);
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 3);
    second.processes[0]
        .usage
        .withhold(USER_NS, Absence::Refused);
    let memory = &mut second.processes[0].usage;
    memory.withhold(FOOTPRINT_BYTES, Absence::Refused);
    second.processes[1].attribution = Attribution::WithheldAcrossExec;
    second.processes[2].usage.values[USER_NS] = 0;
    second.processes[2].usage.values[SYSTEM_NS] = 0;
    second.processes[2].usage.values[FOOTPRINT_BYTES] = 0;
    assert_eq!(process.append(&second), Outcome::Written);

    let found = searched(&path, START + 60, "");

    let used = found.members.iter();
    let used: Vec<_> = used.map(|one| (one.identity.pid, one.cpu_ns)).collect();
    assert_eq!(used, [(3, Some(0)), (1, None), (2, None)]);
    assert_eq!(found.members[1].memory_bytes, None);
    assert_eq!(found.members[2].memory_bytes, None);
}

#[test]
fn the_first_tick_of_a_run_adds_no_cpu_time() {
    // Goal: the list counts the CPU time the Data table and the process's card count.
    // Method: read a process at the first tick of a run, whose change has no tick before it to
    // count from, and at the next.
    let scratch = Scratch::new("ranking-first");
    let (path, mut mac, mut process) = start(&scratch);
    let mut second = Second::new();
    let mut read = |tick, used| {
        second_at(&mut second, &mac, tick, 1);
        second.processes[0].usage.values[USER_NS] = used;
        second.processes[0].usage.values[SYSTEM_NS] = 0;
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    };

    read(0, 7);
    let first = searched(&path, START + 60, "");
    read(1, 5);
    let both = searched(&path, START + 60, "");

    assert_eq!(first.members[0].cpu_ns, None);
    assert_eq!(both.members[0].cpu_ns, Some(5));
}

#[test]
fn a_file_of_more_processes_than_the_ranking_holds_still_gives_the_pid_searched_for() {
    // Goal: a storm of new processes can neither grow the ranking nor hide a PID.
    // Method: record one tick of more processes than the bound, every one named by digits that are
    // the last one's PID, and search for those digits.
    let scratch = Scratch::new("ranking-bound");
    let (path, mac, mut process) = start(&scratch);
    let last = i32::try_from(FILE_PROCESSES_MAX + 1).unwrap();
    let name = last.to_string();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, last);
    let written = process.appender.append(&second, |_| Program {
        executable_name: name.as_bytes(),
        app_path: None,
    });
    assert_eq!(written, Outcome::Written);

    let found = searched(&path, START + 60, &name);

    assert_eq!(found.members.len(), MEMBERS_MAX);
    assert_eq!(found.members[0].identity.pid, last);
    assert!(found.truncated);
}

fn searched(path: &Path, end: u64, text: &str) -> Matches {
    search(path, START..end, None, None, text, || false)
        .unwrap()
        .unwrap()
}
