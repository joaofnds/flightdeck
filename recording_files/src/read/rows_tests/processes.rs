//! Single processes, and questions about some of the processes only. No file keeps sums of
//! either, so what the runs wrote says what each must read.
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use super::super::apps_tests::{STEADY, SURGE};
use super::super::question::Question;
use super::super::{By, Points, RankedOwner, RankedOwners};
use super::answer::{Answer, asking, read};
use super::recording::{SHELL_PID, STEADY_PID, UNREAD_PID, programs, sealed};
use super::written::{Owner, Total, coalitions_written, name_of, processes_written};
use super::{ACROSS_MIDNIGHT, CUT, saved_measures, steady};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::second::PROGRAM_UNREAD;
use crate::summary::{MEASURES_ALL, measure};

level_cases! {
    each_process_reads_its_own_seconds: processes_match at Second over ACROSS_MIDNIGHT;
    each_process_reads_its_own_ten_seconds: processes_match at TenSeconds over ACROSS_MIDNIGHT;
    each_process_reads_its_own_minutes: processes_match at Minute over ACROSS_MIDNIGHT;
    each_process_reads_its_own_hours: processes_match at Hour over ACROSS_MIDNIGHT;
    each_process_reads_its_own_seconds_of_a_cut_range: processes_match at Second over CUT;
}

/// Goal: a chart by process gives each process what it read itself, a line for each program it
/// ran, and beside them what macOS gives of the processes it refuses.
/// Method: rank the processes under every measure, and compare each with the rows the runs wrote.
fn processes_match(path: &Path, level: Level, seconds: Range<u64>) {
    let question = Question::new(By::Process, &every_measure());

    let points = read(path, seconds.clone(), level, asking(&question));

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let mut expected = processes_written(index, &seconds, |_, _| true);
        expected.extend(coalitions_written(index, &seconds, |_| true));
        assert_eq!(
            totals(&points, &question, index),
            expected,
            "{}",
            measure(index).name
        );
    }
}

#[test]
fn a_process_whose_program_was_not_read_keeps_its_readings() {
    // Goal: a process with no known program belongs to no App, so its App's rates miss it, but its
    // own line reads what it did.
    // Method: ask the App rates and the process's of a pid the runs never read the program of.
    let scratch = Scratch::new("rows-process-unread");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let of = |by| Question::new(by, &[cpu]).of_process(UNREAD_PID);
    let points = Points::new(&[]).asking(of(By::App)).asking(of(By::Process));

    let points = read(&path, ACROSS_MIDNIGHT, Level::Minute, points);

    let app = Answer::to(&points, &of(By::App), cpu).owners;
    assert_eq!(app[0].0, (KeyKind::Ungrouped, Vec::new()));
    assert_eq!(app[0].1.evidence.measured, 0);
    assert_eq!(
        totals(&points, &of(By::Process), cpu),
        processes_written(cpu, &spans_of(Level::Minute, ACROSS_MIDNIGHT), |pid, _| pid
            == UNREAD_PID)
    );
}

level_cases! {
    a_pid_leaves_out_other_processes_at_seconds: pid_matches at Second over CUT;
    a_pid_leaves_out_other_processes_at_minutes: pid_matches at Minute over ACROSS_MIDNIGHT;
}

/// Goal: a question about one pid counts only its processes, however it groups them, and nothing
/// macOS gives of a whole group.
/// Method: ask for the pid that runs two programs one after the other, by process and by App.
fn pid_matches(path: &Path, level: Level, seconds: Range<u64>) {
    let of = |by| Question::new(by, &every_measure()).of_process(SHELL_PID);
    let points = Points::new(&[]).asking(of(By::Process)).asking(of(By::App));

    let points = read(path, seconds.clone(), level, points);

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let written = processes_written(index, &seconds, |pid, _| pid == SHELL_PID);
        assert_eq!(totals(&points, &of(By::Process), index), written);
        let apps: Vec<Total> = totals(&points, &of(By::App), index).into_values().collect();
        assert_eq!(apps, written.into_values().collect::<Vec<Total>>());
    }
}

level_cases! {
    a_name_keeps_what_shows_it_at_seconds: name_matches at Second over CUT;
    a_name_keeps_what_shows_it_at_minutes: name_matches at Minute over ACROSS_MIDNIGHT;
}

/// Goal: a name keeps the processes a person finds by it, those whose executable or App shows it
/// in any case.
/// Method: ask by process for a name that one App and an executable of the other App hold.
fn name_matches(path: &Path, level: Level, seconds: Range<u64>) {
    let question = Question::new(By::Process, &every_measure()).named("STEADY");
    let holds = |program: u32| {
        program != PROGRAM_UNREAD
            && (name_of(program).to_lowercase().contains("steady")
                || programs(program).app_path == Some(STEADY.as_bytes()))
    };

    let points = read(path, seconds.clone(), level, asking(&question));

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let mut expected = processes_written(index, &seconds, |_, program| holds(program));
        expected.extend(coalitions_written(index, &seconds, holds));
        assert!(!expected.is_empty());
        assert_eq!(totals(&points, &question, index), expected);
    }
}

level_cases! {
    an_executable_leaves_out_other_programs_at_seconds: executable_matches at Second over CUT;
    an_executable_leaves_out_other_programs_at_minutes:
        executable_matches at Minute over ACROSS_MIDNIGHT;
}

/// Goal: a question about one program counts every process that ran it, in whichever App, and none
/// of a program whose name only holds its own.
/// Method: ask by process for the executable both Apps run, whose name a helper's holds.
fn executable_matches(path: &Path, level: Level, seconds: Range<u64>) {
    let question = Question::new(By::Process, &every_measure()).running(b"steady");
    let ran = |program: u32| name_of(program) == "steady";

    let points = read(path, seconds.clone(), level, asking(&question));

    let seconds = spans_of(level, seconds);
    for index in every_measure() {
        let mut expected = processes_written(index, &seconds, |_, program| ran(program));
        expected.extend(coalitions_written(index, &seconds, ran));
        assert!(!expected.is_empty());
        assert_eq!(totals(&points, &question, index), expected);
    }
}

#[test]
fn a_name_finds_an_app_by_the_name_it_shows() {
    // Goal: an App is found by its name as the app shows it, with every process it runs, and not
    // by the parts of its path or its suffix.
    // Method: group by App the processes of an App's own name, then ask for its suffix and its
    // directory.
    let scratch = Scratch::new("rows-name-app");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let named = |text| Question::new(By::App, &saved_measures()).named(text);
    let points = Points::with_apps(&[], &saved_measures())
        .asking(named("surge"))
        .asking(named(".app"))
        .asking(named("Applications"));

    let points = read(&path, ACROSS_MIDNIGHT, Level::Minute, points);

    let surge = (KeyKind::Bundle, SURGE.into());
    let apps = Answer::of(&points, points.apps_ranking(cpu)).owners;
    let saved = apps.into_iter().find(|(key, _)| *key == surge).unwrap();
    let found = Answer::to(&points, &named("surge"), cpu).owners;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, surge);
    assert_eq!(found[0].1.sum, saved.1.sum);
    assert_eq!(found[0].1.evidence.measured, saved.1.evidence.measured);
    assert_eq!(Answer::to(&points, &named(".app"), cpu).owners, []);
    assert_eq!(Answer::to(&points, &named("Applications"), cpu).owners, []);
}

#[test]
fn filters_narrow_one_another() {
    // Goal: an App, a name and a pid asked together keep only the processes that pass all three.
    // Method: ask the App for a pid it runs with the name and with a name it lacks.
    let scratch = Scratch::new("rows-filters");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let of = |name| {
        Question::new(By::Process, &[cpu])
            .of_app(steady())
            .named(name)
            .of_process(STEADY_PID)
    };
    let points = Points::new(&[]).asking(of("steady")).asking(of("helper"));

    let points = read(&path, ACROSS_MIDNIGHT, Level::Minute, points);

    assert_eq!(
        totals(&points, &of("steady"), cpu),
        processes_written(cpu, &spans_of(Level::Minute, ACROSS_MIDNIGHT), |pid, _| pid
            == STEADY_PID)
    );
    assert_eq!(totals(&points, &of("helper"), cpu), BTreeMap::new());
}

#[test]
fn a_filter_leaves_out_refused_processes_that_have_no_name() {
    // Goal: the processes macOS refused have no name, so a question about some processes cannot
    // count them, or a chart of one quiet App would read as missing.
    // Method: count the refusals no owner has under every App, under one App alone, which leaves
    // them out already, and under a name and a pid.
    let scratch = Scratch::new("rows-filter-losses");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let plain = Question::new(By::App, &[cpu]);
    let refused = |points: Points, question: &Question| {
        let points = read(&path, ACROSS_MIDNIGHT, Level::Minute, points);
        let owners = points.ranked(question, cpu).unwrap();
        let owned = (owners.ranked().iter())
            .map(|owner| owners.reading(owner).evidence.refused)
            .sum::<u64>();
        owners.evidence().refused - owned
    };

    let alone = plain.clone().of_app(steady());
    let named = plain.clone().named("steady");
    let of_process = plain.clone().of_process(STEADY_PID);

    assert!(refused(Points::with_apps(&[], &[cpu]), &plain) > 0);
    assert_eq!(refused(asking(&alone), &alone), 0);
    assert_eq!(refused(asking(&named), &named), 0);
    assert_eq!(refused(asking(&of_process), &of_process), 0);
}

#[test]
fn the_apps_a_chart_draws_are_never_a_filtered_question_s() {
    // Goal: a page that charts its Apps beside a question about some of them reads every App.
    // Method: ask the filtered question first and take the Apps' own accessor after.
    let scratch = Scratch::new("rows-filter-beside-apps");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let points = asking(&Question::new(By::App, &[cpu]).named("surge"))
        .asking(Question::new(By::App, &[cpu]));

    let points = read(&path, ACROSS_MIDNIGHT, Level::Minute, points);

    let apps = points.ranked_apps(cpu).unwrap();
    assert!(apps.ranked().iter().any(|app| app.key == STEADY.as_bytes()));
}

/// The seconds a read of `seconds` at `level` takes, whole spans.
pub(super) fn spans_of(level: Level, seconds: Range<u64>) -> Range<u64> {
    let span = level.span_seconds();
    seconds.start / span * span..seconds.end.next_multiple_of(span)
}

/// Each owner's total of what `points` answer to `question` under measure `index`.
fn totals(points: &Points, question: &Question, index: usize) -> BTreeMap<Owner, Total> {
    let owners = points.ranked(question, index).unwrap();
    let totals: BTreeMap<Owner, Total> = (owners.ranked().iter())
        .map(|owner| (owner_of(owner), total_of(&owners, owner)))
        .collect();
    assert_eq!(totals.len(), owners.ranked().len());
    totals
}

fn owner_of(owner: &RankedOwner) -> Owner {
    match owner.process() {
        Some(process) => Owner::Process(process.pid, text(process.executable_name)),
        None => Owner::Refused(text(&owner.key)),
    }
}

fn total_of(owners: &RankedOwners, owner: &RankedOwner) -> Total {
    let reading = owners.reading(owner);
    (reading.sum, reading.evidence.measured)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

pub(super) fn every_measure() -> Vec<usize> {
    (0..MEASURES_ALL).collect()
}
