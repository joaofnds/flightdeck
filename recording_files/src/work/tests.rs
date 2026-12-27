use std::sync::LazyLock;

use model::programs::Program;

use super::{APP_NS_MIN, APPS_MAX, AppHash, WORK_MEASURE, WorkSum};
use crate::Refusal;
use crate::allocator_count::allocator_calls_in;
use crate::apps::KeyKind;
use crate::second::{
    Absence, Attribution, COALITION_CPU_NS, COALITION_READINGS, PROCESS_READINGS, PROGRAM_UNREAD,
    ProcessIdentity, SYSTEM_NS, Second, SecondCoalition, SecondProcess, USER_NS, Usage,
};
use crate::summary::measure;

const BROWSER: &[u8] = b"/Applications/Browser.app";
const MS: i64 = 1_000_000;

/// Two programs of one bundle, then programs outside any, each named for its number.
fn program(number: u32) -> Program<'static> {
    static NAMES: LazyLock<[u8; 128]> =
        LazyLock::new(|| std::array::from_fn(|number| u8::try_from(number).unwrap()));
    let number_at = usize::try_from(number).unwrap();
    Program {
        executable_name: &NAMES[number_at..=number_at],
        app_path: (number < 2).then_some(BROWSER),
    }
}

fn executable(number: u32) -> AppHash {
    AppHash::of(KeyKind::Executable, program(number).executable_name)
}

fn browser() -> AppHash {
    AppHash::of(KeyKind::Bundle, BROWSER)
}

/// A process of `program` that worked for `user_ms` itself and had macOS work for as long.
fn process(program: u32, user_ms: i64) -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = user_ms * MS;
    values[SYSTEM_NS] = user_ms * MS;
    SecondProcess {
        identity: ProcessIdentity {
            pid: 100,
            unique_id: 100,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

fn coalition(program: u32, cpu_ms: i64) -> SecondCoalition {
    let mut values = [0; COALITION_READINGS];
    values[COALITION_CPU_NS] = cpu_ms * MS;
    SecondCoalition {
        coalition: 7,
        program,
        usage: Usage::read(values),
    }
}

/// The Apps told apart and what they did, and what the others did, in nanoseconds.
fn worked(
    processes: &[SecondProcess],
    coalitions: &[SecondCoalition],
) -> Result<(Vec<(AppHash, i64)>, i64), Refusal> {
    let mut second = Second::new();
    second.processes.extend_from_slice(processes);
    second.coalitions.extend_from_slice(coalitions);
    let mut sum = WorkSum::new();
    let work = sum.of(&second, &program)?;
    Ok((work.apps.to_vec(), work.others_ns))
}

#[test]
fn work_is_processor_time() {
    // Goal: the number of the measure names what the files keep under that number.
    // Method: look it up by its name.
    assert_eq!(measure(WORK_MEASURE).name, "cpu_ns");
}

#[test]
fn an_app_has_the_work_of_all_its_processes() {
    // Goal: an App is one entry, whichever of its programs worked.
    // Method: have two programs of one bundle work beside a program of its own.
    let work = worked(&[process(0, 10), process(2, 15), process(1, 20)], &[]).unwrap();

    let apps = vec![(browser(), 60 * MS), (executable(2), 30 * MS)];
    assert_eq!(work, (apps, 0));
}

#[test]
fn a_coalition_works_for_the_app_that_its_totals_count_for() {
    // Goal: an App whose processes macOS refuses is not left out.
    // Method: have a coalition stand for a program, and another whose processes were read, whose
    // work would count twice.
    let coalitions = [coalition(2, 50), coalition(PROGRAM_UNREAD, 1_000)];

    let work = worked(&[process(2, 10)], &coalitions).unwrap();

    assert_eq!(work, (vec![(executable(2), 70 * MS)], 0));
}

#[test]
fn an_app_that_did_nothing_has_no_entry() {
    // Goal: the hundreds of Apps at rest take no room.
    // Method: have one App work beside one that does not.
    let work = worked(&[process(2, 0), process(3, 5)], &[]).unwrap();

    assert_eq!(work, (vec![(executable(3), 10 * MS)], 0));
}

#[test]
fn a_change_the_app_does_not_take_is_no_work_of_it() {
    // Goal: the work before a process became another program counts for neither.
    // Method: withhold the change of one process across its exec.
    let across = SecondProcess {
        attribution: Attribution::WithheldAcrossExec,
        ..process(2, 1_000)
    };

    let work = worked(&[across, process(2, 5)], &[]).unwrap();

    assert_eq!(work, (vec![(executable(2), 10 * MS)], 0));
}

#[test]
fn a_process_whose_work_is_unknown_adds_none() {
    // Goal: half of a process's work never passes for all of it.
    // Method: take one of the two readings that work adds up from a process.
    let mut half = process(2, 1_000);
    half.usage.present &= !(1 << SYSTEM_NS);
    half.usage.absences[SYSTEM_NS] = Some(Absence::Refused);

    let work = worked(&[half, process(3, 5)], &[]).unwrap();

    assert_eq!(work, (vec![(executable(3), 10 * MS)], 0));
}

#[test]
fn the_apps_that_did_too_little_to_see_count_together() {
    // Goal: the tools a Mac runs all the time take no room, and no work is lost.
    // Method: have one App do the least that is told apart and two do a little less.
    let little = SecondProcess {
        usage: Usage::read({
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = APP_NS_MIN - 1;
            values
        }),
        ..process(3, 0)
    };
    let least = process(2, APP_NS_MIN / MS / 2);

    let work = worked(&[little, least, process(4, 1)], &[]).unwrap();

    let apps = vec![(executable(2), APP_NS_MIN)];
    assert_eq!(work, (apps, APP_NS_MIN - 1 + 2 * MS));
}

#[test]
fn the_apps_past_the_busiest_count_together() {
    // Goal: no work is lost where more Apps work than are told apart.
    // Method: have two Apps more than that work, each more than the one before.
    let busy = i64::try_from(APPS_MAX).unwrap() + 2;
    let processes: Vec<_> = (2..)
        .zip(1..=busy)
        .map(|(app, more)| process(app, 10 + more))
        .collect();

    let (apps, others_ns) = worked(&processes, &[]).unwrap();

    assert_eq!(apps.len(), APPS_MAX);
    assert_eq!(apps[0].1, 2 * (10 + busy) * MS);
    assert_eq!(apps.last().unwrap().1, 2 * 13 * MS);
    assert_eq!(others_ns, 2 * (11 + 12) * MS);
}

#[test]
fn work_past_what_a_file_can_sum_is_refused() {
    // Goal: a reading gone wrong never wraps into a small one.
    // Method: have two processes of one App each work for the most a reading holds.
    let mut most = process(2, 0);
    most.usage.values[USER_NS] = i64::MAX;

    assert_eq!(worked(&[most, most], &[]), Err(Refusal));
}

#[test]
fn work_of_all_apps_past_what_a_file_can_sum_is_refused() {
    // Goal: what the others did never wraps either.
    // Method: have one App work for the most a reading holds beside another.
    let mut most = process(2, 0);
    most.usage.values[USER_NS] = i64::MAX;

    assert_eq!(worked(&[most, process(3, 1)], &[]), Err(Refusal));
}

#[test]
fn adding_up_a_second_allocates_nothing() {
    // Goal: the recorder's memory stays as large as it was at its start.
    // Method: count the allocator's calls while a second is added up.
    let mut second = Second::new();
    second.processes.extend((0..16).map(|app| process(app, 5)));
    let mut sum = WorkSum::new();

    let calls = allocator_calls_in(|| {
        sum.of(&second, &program).unwrap();
    });

    assert_eq!(calls, 0);
}
