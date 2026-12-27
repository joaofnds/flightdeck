//! What a read of a part of an hour takes of the hour's file, which holds the owners of all of it.
use std::ops::Range;
use std::path::Path;

use super::super::apps_tests::{CPU, MEMORY, MORNING};
use super::super::hours_tests::{busy_hour_recorded, hour_built, twenty_minutes_recorded};
use super::super::open_cache::POINT_BYTES_MAX;
use super::super::plan::Plan;
use super::super::{By, Question, Reader};
use super::answer::{Answer, asking, read};
use crate::directory::Directory;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::recording_path;

/// Parts of the twenty minutes the hour records from its third on, in the order one reader reads
/// them: two within ten minutes, one that reaches into the next ten, one after them all, one before
/// them all, and two by longer spans, the last of which starts within the one before it and ends
/// past it.
const PARTS: [(Range<u64>, Level); 7] = [
    (part(300, 360), Level::TenSeconds),
    (part(540, 575), Level::TenSeconds),
    (part(590, 620), Level::TenSeconds),
    (part(1_210, 1_270), Level::TenSeconds),
    (part(240, 260), Level::TenSeconds),
    (part(420, 840), Level::Minute),
    (part(600, 1_800), Level::TenMinutes),
];

const fn part(first: u64, end: u64) -> Range<u64> {
    MORNING + first..MORNING + end
}

/// What the recording at `path` answers of `question` in `part`, under each of its measures.
fn answers(
    reader: &mut Reader,
    path: &Path,
    question: &Question,
    (seconds, level): &(Range<u64>, Level),
) -> [Answer; 2] {
    let mut points = asking(question);
    reader
        .read_at(path, seconds.clone(), *level, &mut points)
        .unwrap();
    [CPU, MEMORY].map(|measure| Answer::to(&points, question, measure))
}

/// Goal: a part of an hour says the same of its owners whatever part of it was read before.
/// Method: read each part from the hour's minutes with a reader of its own, write the hour's file,
/// and move one reader over the parts.
fn parts_match(label: &str, question: &Question) {
    let scratch = Scratch::new(label);
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    let minutes = PARTS.map(|part| answers(&mut Reader::new(), &path, question, &part));
    hour_built(&path);

    let mut reader = Reader::new();
    let hour = PARTS.map(|part| answers(&mut reader, &path, question, &part));

    for (part, (hour, minutes)) in PARTS.iter().zip(hour.iter().zip(&minutes)) {
        assert_eq!(hour, minutes, "{part:?}");
    }
}

#[test]
fn a_part_of_an_hour_reads_the_apps_its_minutes_do() {
    parts_match("parts-apps", &Question::new(By::App, &[CPU, MEMORY]));
}

#[test]
fn a_part_of_an_hour_reads_the_programs_its_minutes_do() {
    let programs = Question::new(By::Executable, &[CPU, MEMORY]);
    parts_match("parts-programs", &programs.biggest());
}

#[test]
fn a_span_that_steps_on_within_ten_minutes_opens_no_file() {
    // Goal: stepping through a held stretch of an averaged hour waits for the disk once in ten
    // minutes at most.
    // Method: read ten seconds of an hour's file, later ones, those before them all, and those
    // ten minutes later, and count the files opened.
    let scratch = Scratch::new("parts-steps");
    let path = recording_path(&scratch.0);
    twenty_minutes_recorded(&path, MORNING);
    hour_built(&path);
    let apps = Question::new(By::App, &[CPU, MEMORY]);
    let mut reader = Reader::new();

    let opened = [310, 520, 300, 910].map(|first| {
        let ten = (part(first, first + 10), Level::TenSeconds);
        answers(&mut reader, &path, &apps, &ten);
        reader.files_read()
    });

    assert_eq!(opened, [1, 1, 1, 2]);
}

#[test]
fn a_part_of_a_busy_hour_takes_a_part_of_its_room() {
    // Goal: a short range of an hour in which hundreds of Apps ran fits the memory of a read
    // however many the rest of the hour ran.
    // Method: read the hour and a minute of it, and compare what the two charge.
    let scratch = Scratch::new("parts-room");
    let path = recording_path(&scratch.0);
    busy_hour_recorded(&path);
    hour_built(&path);
    let root = Directory::open(&path).unwrap();

    let [hour, minute] = [part(0, 3_600), part(1_800, 1_860)].map(|seconds| {
        let plan = Plan::new(&seconds, Level::TenSeconds, 0);
        let mut points = asking(&Question::new(By::App, &[CPU, MEMORY]));
        points.clear(Level::TenSeconds, &seconds);
        let mut left = POINT_BYTES_MAX;
        Reader::new()
            .read_summaries(&root, &plan, &mut points, &mut left)
            .unwrap();
        POINT_BYTES_MAX - left
    });

    assert!(minute * 3 < hour, "{minute} of {hour} bytes");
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
