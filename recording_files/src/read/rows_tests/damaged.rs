//! Questions asked of minute files no writer makes.
use std::sync::Arc;

use super::super::decoder::FileDecoder;
use super::super::question::Asked;
use super::super::{By, Question};
use crate::level::Level;
use crate::minute::{MINUTE_MAGIC, MinuteFile};
use crate::names::FileName;
use crate::property_tests::{
    Random, column_file_mutated, column_files_swept, damaged, minute_file, survives,
};
use crate::summary::MEASURES_ALL;

const CASES: u64 = 400;

#[test]
fn a_question_survives_any_minute_file() {
    // Goal: a recording someone crafted answers a question about its rows with valid readings or
    // a loss, never a panic.
    // Method: ask for every reading by App, executable and process of a minute file whose every
    // column was swept through edge values, and of files cut, flipped and mutated at random,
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
    let questions = [By::App, By::Executable, By::Process].map(|by| {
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
            let header = minute.header();
            let name = FileName::Minute {
                wall_minute: header.wall_minute,
                run: header.run,
                part: header.part,
                stamp: header.stamp,
            };
            let asked = Asked {
                lines: &[],
                questions: &questions,
            };
            let rows = decoder.read_rows_spans(bytes, &name, asked, Level::TenSeconds);
            read += usize::from(rows.is_ok());
        });
    }

    assert!(read > 0);
}
