//! What a read of a part of an hour takes of the hour's file, which holds the owners of all of it.
use std::ops::Range;

use super::super::apps_tests::{CPU, MORNING};
use super::super::hours_tests::{hour_built, twenty_minutes_recorded};
use super::super::{By, Question};
use super::answer::{Answer, asking, read};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::recording_path;

const fn part(first: u64, end: u64) -> Range<u64> {
    MORNING + first..MORNING + end
}

#[test]
fn a_gap_in_an_hour_reads_no_process() {
    // Goal: a range the Mac slept through, within an hour it recorded, lists nothing rather than
    // stop the app.
    // Method: read the processes of the hour's last minutes, which nothing recorded.
    let scratch = Scratch::new("parts-gap");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    hour_built(&path);
    let processes = Question::new(By::Process, &[CPU]);

    let points = read(
        &path,
        part(3_000, 3_300),
        Level::TenSeconds,
        asking(&processes),
    );

    assert_eq!(points.count(), 0);
    assert_eq!(Answer::to(&points, &processes, CPU).owners, []);
}
