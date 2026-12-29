//! Questions asked of minute files no writer makes.
use std::sync::Arc;

use super::super::decoder::FileDecoder;
use super::super::question::Asked;
use super::super::{By, Question};
use crate::level::Level;
use crate::minute::ids::{self, Column};
use crate::minute::{MINUTE_MAGIC, MinuteFile, RowKind};
use crate::names::FileName;
use crate::property_tests::{
    Random, column_file_mutated, column_files_swept, damaged, minute_file, survives,
};
use crate::summary::MEASURES_ALL;
use crate::test_files::{columns_of, columns_written};

const CASES: u64 = 400;

#[test]
fn a_question_survives_any_minute_file() {
    // Goal: a recording someone crafted answers a question about its rows with valid readings or
    // a loss, never a panic.
    // Method: ask for every reading by App, executable, starter and process of a minute file whose
    // every column was swept through edge values, and of files cut, flipped and mutated at random,
    // through one decoder, as a read takes a recording's minutes.
    let valid = minute_file();
    let mut random = Random(0x6A09);
    let random_files = (0..CASES).map(|_| {
        if random.below(2) == 0 {
            damaged(&valid, &mut random)
        } else {
            column_file_mutated(&valid, MINUTE_MAGIC, &mut random)
        }
    });
    let swept = column_files_swept(&valid, MINUTE_MAGIC);
    let files = random_files.chain(swept.into_iter().map(|(_, bytes)| bytes));
    let questions = [By::App, By::Executable, By::Starter, By::Process].map(|by| {
        let measures: Vec<usize> = (0..MEASURES_ALL).collect();
        Arc::new(Question::new(by, &measures))
    });
    let mut decoder = FileDecoder::new();
    let mut read = 0;

    for (case, bytes) in (0_u64..).zip(files) {
        survives(case, &bytes, |bytes| {
            let Ok(minute) = MinuteFile::read(bytes) else {
                return;
            };
            let asked = Asked {
                lines: &[],
                questions: &questions,
            };
            let name = name_of(&minute);
            let rows = decoder.read_rows_spans(bytes, &name, asked, Level::TenSeconds);
            read += usize::from(rows.is_ok());
        });
    }

    assert!(read > 0);
}

#[test]
fn a_minute_that_never_ran_a_process_answers_for_it_without_its_rows() {
    // Goal: following one process over a day reads no rows of the minutes it did not run in, and
    // a minute that cannot say who ran in it never passes for one of those.
    // Method: ask a minute file for a pid it ran and for one it did not, while the values of its
    // processes are damaged and while the list of its processes is.
    let minute = minute_file();
    let (ran, never_ran) = (1, 2);
    let values =
        |column: Option<Column>| matches!(column, Some(Column::RowValues(RowKind::Process, _)));
    let processes = |column: Option<Column>| column == Some(Column::Processes);

    assert_eq!(owners_read(&damaged_where(&minute, values), ran), None);
    assert_eq!(
        owners_read(&damaged_where(&minute, values), never_ran),
        Some(0)
    );
    assert_eq!(
        owners_read(&damaged_where(&minute, processes), never_ran),
        None
    );
}

/// `minute` with a byte past the end of each column `wanted` takes.
fn damaged_where(minute: &[u8], wanted: impl Fn(Option<Column>) -> bool) -> Vec<u8> {
    let mut columns = columns_of(minute, MINUTE_MAGIC);
    for column in &mut columns.0 {
        if wanted(ids::column_of(column.id)) {
            column.bytes.push(0);
        }
    }
    columns_written(&columns, MINUTE_MAGIC).unwrap()
}

/// How many owners the minute file `bytes` names for the CPU time of pid `pid`, none where it
/// refuses to say.
fn owners_read(bytes: &[u8], pid: i32) -> Option<usize> {
    let cpu = 0;
    let questions = [Arc::new(Question::new(By::Process, &[cpu]).of_process(pid))];
    let asked = Asked {
        lines: &[],
        questions: &questions,
    };
    let name = name_of(&MinuteFile::read(bytes).unwrap());
    let read = FileDecoder::new().read_rows_spans(bytes, &name, asked, Level::Minute);
    let read = read.unwrap_or_else(|error| panic!("{error:?}"));
    read.questions[0].rankings[0].as_ref()?;
    Some(read.questions[0].keys.len())
}

fn name_of(minute: &MinuteFile) -> FileName {
    let header = minute.header();
    FileName::Minute {
        wall_minute: header.wall_minute,
        run: header.run,
        part: header.part,
        stamp: header.stamp,
    }
}
