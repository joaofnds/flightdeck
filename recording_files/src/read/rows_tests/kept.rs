//! Questions that come and go over one range, as when graphs follow one process and let go of it.
//! What a new reader says of the same questions is what each read must say.
use std::ops::Range;
use std::path::Path;

use super::super::gaps_tests::file_named;
use super::super::{Points, Reader};
use super::answer::{Answer, read};
use super::recording::{RECORDED, STEADY_PID, sealed};
use super::{ACROSS_MIDNIGHT, By, CUT, Question, column_damaged, faults, from_rows};
use super::{LAST_HOUR, MINUTE_MAGIC, MINUTE_SECONDS, RowKind, ids, minute_file_of};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::names::FileName;
use crate::second::FAULTS;

level_cases! {
    questions_come_and_go_over_seconds: come_and_go at Second over LAST_HOUR;
    questions_come_and_go_over_ten_seconds: come_and_go at TenSeconds over CUT;
    questions_come_and_go_over_minutes: come_and_go at Minute over ACROSS_MIDNIGHT;
    questions_come_and_go_over_hours: come_and_go at Hour over ACROSS_MIDNIGHT;
}

/// Goal: a question that joins or leaves the others changes no other's answer.
/// Method: have one reader read a list, the list beside one process, and the list again, and
/// compare each answer with a new reader's.
fn come_and_go(path: &Path, level: Level, seconds: Range<u64>) {
    let mut reader = Reader::new();

    for questions in reads() {
        let mut points = asking_each(&questions);
        reader
            .read_at(path, seconds.clone(), level, &mut points)
            .unwrap();

        answers_match(
            &points,
            &read(path, seconds.clone(), level, asking_each(&questions)),
        );
    }
}

#[test]
fn a_question_that_joins_or_leaves_reads_no_row_of_the_others() {
    // Goal: following one process over a day never waits for the day's process list again, and
    // letting go of it reads no process at all.
    // Method: count the files each read opens beside those a new reader opens for the question
    // that joined, and for no question.
    let scratch = Scratch::new("rows-kept-files");
    let (path, _process) = sealed(&scratch);
    let opened = |reader: &mut Reader, questions: &[Question]| {
        let before = reader.files_read();
        let mut points = asking_each(questions);
        reader
            .read_at(&path, LAST_HOUR, Level::Minute, &mut points)
            .unwrap();
        reader.files_read() - before
    };
    let [list, followed, let_go] = reads();
    let mut reader = Reader::new();
    opened(&mut reader, &list);

    let joined = opened(&mut reader, &followed);
    let left = opened(&mut reader, &let_go);

    assert!(joined <= opened(&mut Reader::new(), &followed[1..]));
    assert!(left <= opened(&mut Reader::new(), &[]));
    assert!(left < joined);
}

#[test]
fn a_loss_of_rows_stays_as_questions_come_and_go() {
    // Goal: seconds whose rows failed their checks never read as calm once a question joins.
    // Method: damage the faults of the recording's first minute, and compare each read with a new
    // reader's.
    let scratch = Scratch::new("rows-kept-damaged");
    let (path, _process) = sealed(&scratch);
    let file = minute_file_of(&path, RECORDED.start / MINUTE_SECONDS);
    column_damaged(
        &file,
        MINUTE_MAGIC,
        ids::row_values(RowKind::Process, FAULTS),
    );
    let mut reader = Reader::new();

    for questions in reads() {
        let mut points = asking_each(&questions);
        reader
            .read_at(&path, ACROSS_MIDNIGHT, Level::Minute, &mut points)
            .unwrap();

        let new = read(
            &path,
            ACROSS_MIDNIGHT,
            Level::Minute,
            asking_each(&questions),
        );
        let lost = Answer::to(&new, &questions[0], faults()).losses.refused;
        assert!(lost >= MINUTE_SECONDS);
        answers_match(&points, &new);
    }
}

#[test]
fn rows_kept_over_short_spans_answer_over_longer_ones() {
    // Goal: the processes of a day are listed after those of its last hours as they are on their
    // own.
    // Method: take the day file away, as today has none, have one reader list the hour before
    // midnight over longer and longer spans, and compare each answer with a new reader's.
    let scratch = Scratch::new("rows-kept-longer");
    let (path, _process) = sealed(&scratch);
    let day = file_named(&path, |name| matches!(name, FileName::Day { .. }));
    std::fs::remove_file(day).unwrap();
    let [list, ..] = reads();
    let mut reader = Reader::new();

    for level in [Level::Minute, Level::TenMinutes, Level::Hour] {
        let mut points = asking_each(&list);
        reader
            .read_at(&path, LAST_HOUR, level, &mut points)
            .unwrap();

        answers_match(&points, &read(&path, LAST_HOUR, level, asking_each(&list)));
    }
}

/// The questions of each read: the list, the list beside one process, and the list again.
fn reads() -> [Vec<Question>; 3] {
    let list = from_rows(By::Process);
    let process = Question::new(By::Process, &[faults()]).of_process(STEADY_PID);
    [vec![list.clone()], vec![list.clone(), process], vec![list]]
}

fn asking_each(questions: &[Question]) -> Points {
    (questions.iter().cloned()).fold(Points::new(&[]), Points::asking)
}

fn answers_match(points: &Points, new: &Points) {
    assert_eq!(points.incomplete(), new.incomplete());
    for ranking in new.asked().rankings() {
        let answer = Answer::of(new, ranking);
        assert!(!answer.owners.is_empty());
        assert_eq!(
            Answer::to(points, ranking.question, ranking.measure),
            answer
        );
    }
}
