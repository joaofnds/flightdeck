//! Questions about what each App started. No file keeps sums of it, so what the runs wrote says
//! what each App must read.
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use super::super::question::Question;
use super::super::{By, OwnerStarted, Points};
use super::answer::{Answer, Key, asking, read};
use super::processes::{every_measure, spans_of};
use super::recording::{
    PROGRAMS, STEADY_MAIN, SURGE_MAIN, WINDOW_SERVER, programs, sealed, starter_of,
};
use super::written::{Total, coalitions_written, name_of, processes_written, started_written};
use super::{ACROSS_MIDNIGHT, CUT, MIDNIGHT, MINUTE_SECONDS, minute_file_of, steady};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::minute::{MINUTE_MAGIC, ids};
use crate::second::PROGRAM_UNREAD;
use crate::summary::measure;
use crate::test_files::{columns_of, columns_written};

level_cases! {
    an_app_reads_what_it_started_at_seconds: starters_match at Second over ACROSS_MIDNIGHT;
    an_app_reads_what_it_started_at_minutes: starters_match at Minute over ACROSS_MIDNIGHT;
    an_app_reads_what_it_started_in_a_cut_range: starters_match at Second over CUT;
}

/// Goal: the work of a program counts for the App that started it, whichever App the program is
/// of and across its execs, what macOS gives of the programs it refuses counts for them, and a
/// process nothing says the starter of counts for nobody.
/// Method: rank the starters under every measure, and compare each with the rows the runs wrote
/// of the processes it started.
fn starters_match(path: &Path, level: Level, seconds: Range<u64>) {
    let question = Question::new(By::Starter, &every_measure());

    let points = read(path, seconds.clone(), level, asking(&question));

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let mut expected = BTreeMap::<Vec<u8>, Total>::new();
        for app in [STEADY_MAIN, SURGE_MAIN, WINDOW_SERVER] {
            let processes = started_written(index, &seconds, app);
            let coalitions = coalitions_written(index, &seconds, |program| program == app);
            let program = programs(app);
            let key = program.app_path.unwrap_or(program.executable_name);
            let totals = coalitions.into_values().chain(processes);
            for (sum, measured) in totals {
                let total = expected.entry(key.to_vec()).or_default();
                total.0 += sum;
                total.1 += measured;
            }
        }
        assert_eq!(
            totals(&points, &question, index),
            expected,
            "{}",
            measure(index).name
        );
    }
}

level_cases! {
    the_programs_an_app_started_at_seconds: started_match at Second over CUT;
    the_programs_an_app_started_at_minutes: started_match at Minute over ACROSS_MIDNIGHT;
}

/// Goal: an App opens into the programs it started, its own among them, and none that another
/// App started.
/// Method: ask for the programs of the App that started a shell, and compare each with the rows
/// the runs wrote of it.
fn started_match(path: &Path, level: Level, seconds: Range<u64>) {
    let question = Question::new(By::Executable, &every_measure()).started_by(steady());
    let started = |pid| starter_of(pid) == STEADY_MAIN;

    let points = read(path, seconds.clone(), level, asking(&question));

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let mut expected = BTreeMap::<Vec<u8>, Total>::new();
        for name in ["steady", "Steady Helper", "zsh", "tool"] {
            let of_name = |program| program != PROGRAM_UNREAD && name_of(program) == name;
            let processes = processes_written(index, &seconds, |pid, program| {
                started(pid) && of_name(program)
            });
            let coalitions = coalitions_written(index, &seconds, |program| program == STEADY_MAIN);
            let refused = (coalitions.into_values()).filter(|_| name == "steady");
            for (sum, measured) in processes.into_values().chain(refused) {
                let total = expected.entry(name.into()).or_default();
                total.0 += sum;
                total.1 += measured;
            }
        }
        assert_eq!(
            totals(&points, &question, index),
            expected,
            "{}",
            measure(index).name
        );
    }
}

level_cases! {
    what_an_app_started_by_app_at_seconds: started_apps_match at Second over CUT;
    what_an_app_started_by_app_at_minutes: started_apps_match at Minute over ACROSS_MIDNIGHT;
}

/// Goal: one question tells what each App started and which Apps that was, so nobody has to ask
/// again for the App that started most, and what nobody is known to have started is left out.
/// Method: rank the Apps apart by what started them under every measure, and compare each with the
/// rows the runs wrote.
fn started_apps_match(path: &Path, level: Level, seconds: Range<u64>) {
    let question = Question::new(By::Started, &every_measure());

    let points = read(path, seconds.clone(), level, asking(&question));

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let mut expected = BTreeMap::<(Key, Key), Total>::new();
        for starter in [STEADY_MAIN, SURGE_MAIN, WINDOW_SERVER] {
            for ran in (0..PROGRAMS).chain([PROGRAM_UNREAD]) {
                let processes = processes_written(index, &seconds, |pid, program| {
                    starter_of(pid) == starter && program == ran
                });
                let coalitions =
                    coalitions_written(index, &seconds, |program| program == ran && ran == starter);
                for (sum, measured) in processes.into_values().chain(coalitions.into_values()) {
                    let pair = (app_of(starter), app_of(ran));
                    let total = expected.entry(pair).or_default();
                    total.0 += sum;
                    total.1 += measured;
                }
            }
        }
        let answered = Answer::to(&points, &question, index).owners.into_iter();
        let answered: BTreeMap<_, _> = answered
            .map(|((kind, key), reading)| {
                let started = OwnerStarted::of(kind, &key).unwrap();
                let owned = |(kind, key): (KeyKind, &[u8])| (kind, key.to_vec());
                let pair = (owned(started.starter), owned(started.app));
                (pair, (reading.sum, reading.evidence.measured))
            })
            .collect();
        assert_eq!(answered, expected, "{}", measure(index).name);
    }
}

/// The key of the App that program `program` of the runs counts for.
fn app_of(program: u32) -> Key {
    if program == PROGRAM_UNREAD {
        return (KeyKind::Ungrouped, Vec::new());
    }
    let program = programs(program);
    match program.app_path {
        Some(path) => (KeyKind::Bundle, path.to_vec()),
        None => (KeyKind::Executable, program.executable_name.to_vec()),
    }
}

#[test]
fn a_minute_that_says_no_starter_ranks_only_what_macos_refused() {
    // Goal: of a minute an earlier Flightdeck sealed, nobody is said to have started a program,
    // and the Apps read what they did.
    // Method: take the column out of a minute file, and rank the starters beside the Apps.
    let scratch = Scratch::new("rows-starters-earlier");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let starters = Question::new(By::Starter, &[cpu]);
    let apps = Question::new(By::App, &[cpu]);
    let minute = MIDNIGHT - 2 * MINUTE_SECONDS..MIDNIGHT - MINUTE_SECONDS;
    let asked = || asking(&starters).asking(apps.clone());
    let before = read(&path, minute.clone(), Level::Second, asked());
    let file = minute_file_of(&path, minute.start / MINUTE_SECONDS);
    let (mut columns, fields) = columns_of(&std::fs::read(&file).unwrap(), MINUTE_MAGIC);
    let held = columns.len();
    columns.retain(|column| column.id != ids::STARTERS);
    assert_eq!(columns.len(), held - 1);
    let earlier = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    std::fs::write(file, earlier).unwrap();

    let points = read(&path, minute.clone(), Level::Second, asked());

    assert_eq!(totals(&before, &starters, cpu).len(), 3);
    let refused = coalitions_written(cpu, &minute, |_| true).into_values();
    let mut refused: Vec<Total> = refused.collect();
    refused.sort_unstable();
    let mut named: Vec<Total> = totals(&points, &starters, cpu).into_values().collect();
    named.sort_unstable();
    assert_eq!(named, refused);
    assert_eq!(totals(&points, &apps, cpu), totals(&before, &apps, cpu));
}

/// Each owner's total of what `points` answer to `question` under measure `index`.
fn totals(points: &Points, question: &Question, index: usize) -> BTreeMap<Vec<u8>, Total> {
    (Answer::to(points, question, index).owners.into_iter())
        .map(|((_, key), reading)| (key, (reading.sum, reading.evidence.measured)))
        .collect()
}
