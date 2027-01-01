//! Questions about readings and owners the files keep no sums of, answered from the rows of each
//! second. The sums the files do keep say what the rows must add up to.
use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::path::Path;

use super::apps::row_owners_bytes;
use super::apps_tests::{STEADY, SURGE};
use super::coalitions_tests::{HOUR, MIDNIGHT};
use super::gaps_tests::{column_damaged, minute_file_of, read_with_file_gone, truncated};
use super::open_cache::POINT_BYTES_MAX;
use super::plan::Plan;
use super::{By, DAY_LISTINGS, MINUTE_SECONDS, Points, Question, ReadError, Reader};
use crate::apps::KeyKind;
use crate::directory::Directory;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lines::Line;
use crate::minute::{MINUTE_MAGIC, RowKind, ids};
use crate::second::FAULTS;
use crate::summary::{MEASURES, measure_named};

/// A name, a check, and the level and seconds the check reads.
macro_rules! level_cases {
    ($($name:ident: $check:ident at $level:ident over $seconds:ident;)*) => {
        $(
            #[test]
            fn $name() {
                let scratch = Scratch::new(stringify!($name));
                let (path, _process) = sealed(&scratch);
                $check(&path, Level::$level, $seconds);
            }
        )*
    };
}

mod answer;
mod apart;
mod biggest;
mod damaged;
mod kept;
mod parts;
mod processes;
mod recording;
mod starters;
mod written;
use answer::{Answer, Key, asking, read};
use recording::{RECORDED, sealed};

/// The hour before midnight, which a day file holds, and the seconds after it, which minute files
/// and an open file hold, but for the newest.
const ACROSS_MIDNIGHT: Range<u64> = MIDNIGHT - HOUR..RECORDED.end - 7;
/// The hour before midnight, all of it sealed.
const LAST_HOUR: Range<u64> = MIDNIGHT - HOUR..MIDNIGHT;
/// Seconds that start and end within a minute.
const CUT: Range<u64> = RECORDED.start + 37..RECORDED.end - 7;

const OUT_OF_MEMORY: ReadError = ReadError::Unreadable(io::ErrorKind::OutOfMemory);

level_cases! {
    apps_from_rows_match_the_saved_seconds: apps_match at Second over ACROSS_MIDNIGHT;
    apps_from_rows_match_the_saved_ten_seconds: apps_match at TenSeconds over ACROSS_MIDNIGHT;
    apps_from_rows_match_the_saved_minutes: apps_match at Minute over ACROSS_MIDNIGHT;
    apps_from_rows_match_the_saved_ten_minutes: apps_match at TenMinutes over ACROSS_MIDNIGHT;
    apps_from_rows_match_the_saved_hours: apps_match at Hour over ACROSS_MIDNIGHT;
    apps_from_rows_match_in_a_range_that_cuts_seconds: apps_match at Second over CUT;
    apps_from_rows_match_in_a_range_that_cuts_ten_seconds: apps_match at TenSeconds over CUT;
    apps_from_rows_match_in_a_range_that_cuts_minutes: apps_match at Minute over CUT;

    groups_from_rows_match_the_saved_seconds: groups_match at Second over ACROSS_MIDNIGHT;
    groups_from_rows_match_the_saved_ten_seconds: groups_match at TenSeconds over ACROSS_MIDNIGHT;
    groups_from_rows_match_the_saved_minutes: groups_match at Minute over ACROSS_MIDNIGHT;
    groups_from_rows_match_the_saved_ten_minutes: groups_match at TenMinutes over ACROSS_MIDNIGHT;
    groups_from_rows_match_the_saved_hours: groups_match at Hour over ACROSS_MIDNIGHT;

    an_app_alone_from_rows_matches_its_saved_seconds: app_alone_matches at Second over CUT;
    an_app_alone_from_rows_matches_its_saved_ten_seconds: app_alone_matches at TenSeconds over CUT;

    executables_add_up_the_seconds_of_every_app: executables_add_up at Second over ACROSS_MIDNIGHT;
    executables_add_up_the_spans_of_every_app: executables_add_up at Minute over ACROSS_MIDNIGHT;
}

/// Goal: a reading summed from the rows gives each App what its saved sum gives, in the same
/// order and with the same losses, so a dashboard may take either.
/// Method: ask the mixed recording for the saved measures beside one no file keeps sums of, which
/// has all of them read from the rows, and compare every App and every point.
fn apps_match(path: &Path, level: Level, seconds: Range<u64>) {
    let saved = Points::with_apps(&[Line::CpuBusy], &saved_measures());

    questions_match(path, level, seconds, (&from_rows(By::App), saved));
}

/// Goal: the executables of one App read from the rows as its saved groups do.
/// Method: as `apps_match`, for the App whose helpers have another name.
fn groups_match(path: &Path, level: Level, seconds: Range<u64>) {
    let question = from_rows(By::Executable).of_app(steady());
    let saved = Points::new(&[Line::CpuBusy]).with_groups(steady(), &saved_measures());

    questions_match(path, level, seconds, (&question, saved));
}

/// Goal: a page of one App reads the same App from the rows, with no other App's losses.
/// Method: as `apps_match`, for one App alone.
fn app_alone_matches(path: &Path, level: Level, seconds: Range<u64>) {
    let question = from_rows(By::App).of_app(steady());
    let saved = Points::with_app_alone(&[Line::CpuBusy], steady(), &saved_measures());

    questions_match(path, level, seconds, (&question, saved));
}

/// Compares the rows' answer to `question` with the only other question `saved` asks, under every
/// measure the files keep sums of.
fn questions_match(
    path: &Path,
    level: Level,
    seconds: Range<u64>,
    (question, saved): (&Question, Points),
) {
    let rows = read(path, seconds.clone(), level, asking(question));
    let saved = read(path, seconds, level, saved);

    for ranking in saved.asked().rankings() {
        let answer = Answer::of(&saved, ranking);
        assert!(!answer.owners.is_empty());
        assert_eq!(
            Answer::to(&rows, question, ranking.measure),
            answer,
            "{}",
            MEASURES[ranking.measure].name
        );
    }
}

/// Goal: an executable that runs in several Apps is one owner with the readings of all of them.
/// Method: the recording runs an executable named steady in two Apps, so add up each App's saved
/// groups by name and compare the sums, the order aside. A reading lost with no owner counts
/// against every group, so only the measured readings add up.
fn executables_add_up(path: &Path, level: Level, seconds: Range<u64>) {
    let question = from_rows(By::Executable);
    let apps = [
        steady(),
        (KeyKind::Bundle, SURGE.into()),
        (KeyKind::Executable, b"zsh".to_vec()),
        (KeyKind::Executable, b"tool".to_vec()),
        (KeyKind::Executable, b"WindowServer".to_vec()),
        (KeyKind::Ungrouped, Vec::new()),
    ];
    let groups = apps.iter().fold(Points::new(&[]), |points, app| {
        points.with_groups(app.clone(), &saved_measures())
    });

    let rows = read(path, seconds.clone(), level, asking(&question));
    let groups = read(path, seconds, level, groups);

    for measure in saved_measures() {
        let mut added = BTreeMap::<Key, (i64, u64)>::new();
        for app in &apps {
            let group = Question::new(By::Executable, &saved_measures()).of_app(app.clone());
            for (key, reading) in Answer::to(&groups, &group, measure).owners {
                let (sum, measured) = added.entry(key).or_default();
                *sum += reading.sum;
                *measured += reading.evidence.measured;
            }
        }
        let answered = Answer::to(&rows, &question, measure).owners;
        let answered = answered
            .into_iter()
            .map(|(key, reading)| (key, (reading.sum, reading.evidence.measured)))
            .collect();
        assert_eq!(added, answered, "{}", MEASURES[measure].name);
    }
}

#[test]
fn a_damaged_reading_of_one_minute_is_lost_only_from_that_reading() {
    // Goal: a reading whose column fails its checks in one minute is a loss of that minute's
    // seconds, told apart from no activity, and the minute's other readings stay.
    // Method: damage the page faults of the recording's first minute, and ask for the faults
    // beside the CPU time.
    let scratch = Scratch::new("rows-column-damaged");
    let (path, _process) = sealed(&scratch);
    let cpu = 0;
    let question = Question::new(By::App, &[cpu, faults()]);
    let whole = read(&path, ACROSS_MIDNIGHT, Level::TenSeconds, asking(&question));

    let minute = minute_file_of(&path, RECORDED.start / MINUTE_SECONDS);
    column_damaged(
        &minute,
        MINUTE_MAGIC,
        ids::row_values(RowKind::Process, FAULTS),
    );
    let damaged = read(&path, ACROSS_MIDNIGHT, Level::TenSeconds, asking(&question));

    let losses = |points: &Points, measure| Answer::to(points, &question, measure).losses.refused;
    assert_eq!(
        Answer::to(&damaged, &question, cpu),
        Answer::to(&whole, &question, cpu)
    );
    assert_eq!(
        losses(&damaged, faults()) - losses(&whole, faults()),
        MINUTE_SECONDS
    );
    assert!(damaged.incomplete());
}

#[test]
fn a_minute_that_fails_its_checks_is_a_loss_of_every_reading() {
    // Goal: a minute file nothing can be read from leaves a loss where its seconds were, rather
    // than a lower reading, though the day's sums still hold the minute.
    // Method: cut the recording's first minute file in half and ask for the faults by minute of the
    // same Apps, since the minute can hold what ranks one before another.
    let scratch = Scratch::new("rows-minute-damaged");
    let (path, _process) = sealed(&scratch);
    let question = Question::new(By::App, &[faults()]);
    let whole = read(&path, ACROSS_MIDNIGHT, Level::Minute, asking(&question));

    truncated(&minute_file_of(&path, RECORDED.start / MINUTE_SECONDS));
    let damaged = read(&path, ACROSS_MIDNIGHT, Level::Minute, asking(&question));

    let whole = Answer::to(&whole, &question, faults());
    let damaged_answer = Answer::drawing(&damaged, damaged.ranking(&question, faults()), &whole);
    assert_eq!(damaged_answer.losses.refused, whole.losses.refused + 1);
    assert_eq!(damaged_answer.points[1..], whole.points[1..]);
    assert_eq!(damaged_answer.points[0].wall_second, RECORDED.start);
    assert!(damaged_answer.points[0].measures_nothing());
    assert!(damaged.incomplete());
}

#[test]
fn a_minute_moved_after_the_listing_is_listed_again() {
    // Goal: a minute file that leaves its place between the listing and its opening, as a seal
    // may replace it, costs no reading.
    // Method: hide the recording's first minute file once the day is listed, put it back once the
    // reader misses it, and compare with an undisturbed read.
    let scratch = Scratch::new("rows-minute-moved");
    let (path, _process) = sealed(&scratch);
    let question = from_rows(By::App);
    let file = minute_file_of(&path, RECORDED.start / MINUTE_SECONDS);
    let (seconds, level) = (LAST_HOUR, Level::Minute);

    let (points, steps) =
        read_with_file_gone(&path, &file, 1, level, seconds.clone(), asking(&question));

    let whole = read(&path, seconds, level, asking(&question));
    assert_eq!(steps.len(), 3);
    assert_eq!(
        Answer::to(&points, &question, faults()),
        Answer::to(&whole, &question, faults())
    );
}

#[test]
fn a_minute_gone_at_every_listing_is_a_loss() {
    // Goal: a minute file that never opens leaves a loss, so its seconds do not read as calm.
    // Method: hide the recording's first minute file after each listing the reader makes.
    let scratch = Scratch::new("rows-minute-gone");
    let (path, _process) = sealed(&scratch);
    let question = from_rows(By::App);
    let file = minute_file_of(&path, RECORDED.start / MINUTE_SECONDS);
    let (seconds, level) = (LAST_HOUR, Level::Minute);
    let whole = read(&path, seconds.clone(), level, asking(&question));

    let (points, _) = read_with_file_gone(
        &path,
        &file,
        DAY_LISTINGS,
        level,
        seconds,
        asking(&question),
    );

    let losses = |points: &Points| Answer::to(points, &question, faults()).losses.refused;
    assert_eq!((losses(&whole), losses(&points)), (0, 1));
    assert!(!whole.incomplete());
    assert!(points.incomplete());
}

#[test]
fn a_reader_answers_from_what_it_kept_as_a_new_reader_does() {
    // Goal: a chart that zooms and moves reads the same numbers from the answers the reader kept
    // as from the files.
    // Method: read one range after another at changing levels through one reader, a saved question
    // between two the rows answer, and compare each with a new reader's.
    let scratch = Scratch::new("rows-kept");
    let (path, _process) = sealed(&scratch);
    let questions = [
        from_rows(By::App),
        Question::new(By::App, &saved_measures()),
        Question::new(By::Executable, &[faults()]),
    ];
    let points = || (questions.iter().cloned()).fold(Points::new(&[]), Points::asking);
    let mut kept = Reader::new();

    for (seconds, level) in [
        (CUT, Level::TenSeconds),
        (ACROSS_MIDNIGHT, Level::TenSeconds),
        (ACROSS_MIDNIGHT, Level::Minute),
        (CUT, Level::Second),
        (CUT, Level::Minute),
        (ACROSS_MIDNIGHT, Level::Hour),
        (ACROSS_MIDNIGHT, Level::TenMinutes),
        (CUT, Level::TenSeconds),
    ] {
        let new = read(&path, seconds.clone(), level, points());
        let mut moved = points();
        kept.read_at(&path, seconds.clone(), level, &mut moved)
            .unwrap();
        for ranking in new.asked().rankings() {
            let (question, measure) = (ranking.question, ranking.measure);
            assert_eq!(
                Answer::to(&moved, question, measure),
                Answer::of(&new, ranking),
                "{question:?} at {level:?} over {seconds:?}"
            );
        }
    }
}

#[test]
fn a_repeated_read_opens_no_sealed_file() {
    // Goal: a chart that stays on a range reads the rows under it once.
    // Method: read the hour before midnight, which no open file reaches, twice.
    let scratch = Scratch::new("rows-repeated");
    let (path, _process) = sealed(&scratch);
    let mut reader = Reader::new();
    let mut points = asking(&from_rows(By::App));
    reader
        .read_at(&path, LAST_HOUR, Level::TenSeconds, &mut points)
        .unwrap();
    let opened = reader.files_read();

    reader
        .read_at(&path, LAST_HOUR, Level::TenSeconds, &mut points)
        .unwrap();

    assert_eq!(reader.files_read(), opened);
}

#[test]
fn an_answer_of_seconds_past_its_bound_is_refused() {
    // Goal: a question whose answer takes more memory than a read may keep is refused with an
    // error that says so, never answered in part.
    // Method: read with a bound of exactly what the answer keeps, then with a byte less, and then
    // ask the saved sums, which the bound leaves alone.
    let scratch = Scratch::new("rows-bound-seconds");
    let (path, _process) = sealed(&scratch);
    let question = from_rows(By::App);
    let read_within = |bytes| {
        let mut points = asking(&question);
        Reader::with_row_bytes(bytes)
            .read_at(&path, LAST_HOUR, Level::Second, &mut points)
            .map(|()| points)
    };
    let bytes = row_owners_bytes(&read(&path, LAST_HOUR, Level::Second, asking(&question)).owners);

    let within = read_within(bytes).unwrap();
    let past = read_within(bytes - 1);

    assert_eq!(row_owners_bytes(&within.owners), bytes);
    assert_eq!(past.err(), Some(OUT_OF_MEMORY));
}

#[test]
fn a_question_within_one_second_keeps_no_other() {
    // Goal: a table of one second holds a busy minute's every process without keeping what each
    // did in the rest of it.
    // Method: move one reader over seconds of sealed minutes and of an open file, and compare each
    // with what a question of the whole file answers there, and what the two keep.
    let scratch = Scratch::new("rows-within-second");
    let (path, _process) = sealed(&scratch);
    let whole = Question::new(By::Process, &saved_measures());
    let mut kept = Reader::new();

    for second in [MIDNIGHT - 100, MIDNIGHT - 99, CUT.end - 2, CUT.end - 1] {
        let seconds = second..second + 1;
        let one = whole.clone().within(seconds.clone());
        let mut points = asking(&one);
        kept.read_at(&path, seconds.clone(), Level::Second, &mut points)
            .unwrap();

        let all = read(&path, seconds, Level::Second, asking(&whole));
        for measure in saved_measures() {
            let answer = Answer::to(&points, &one, measure);
            assert!(!answer.owners.is_empty());
            assert_eq!(answer, Answer::to(&all, &whole, measure), "{second}");
        }
        assert!(row_owners_bytes(&points.owners) < row_owners_bytes(&all.owners));
    }
}

level_cases! {
    an_answer_of_ten_seconds_past_its_bound_is_refused: spans_bound at TenSeconds over LAST_HOUR;
    an_answer_of_minutes_past_its_bound_is_refused: spans_bound at Minute over LAST_HOUR;
    an_answer_of_hours_past_its_bound_is_refused: spans_bound at Hour over LAST_HOUR;
}

#[test]
fn an_answer_of_seconds_that_replaces_another_has_its_bound_to_itself() {
    // Goal: a page that lets go of one answer for another never says the range needs more memory
    // than it does.
    // Method: read who faulted by App, then by program in its place, with a bound of what the
    // larger of the two answers keeps.
    let scratch = Scratch::new("rows-bound-replaced");
    let (path, _process) = sealed(&scratch);
    let questions = [By::App, By::Executable].map(from_rows);
    let keeps = |question| {
        let points = read(&path, LAST_HOUR, Level::Second, asking(question));
        row_owners_bytes(&points.owners)
    };
    let bytes = keeps(&questions[0]).max(keeps(&questions[1]));
    let mut reader = Reader::with_row_bytes(bytes);

    let read = questions
        .map(|question| reader.read_at(&path, LAST_HOUR, Level::Second, &mut asking(&question)));

    assert_eq!(read, [Ok(()), Ok(())]);
}

/// Goal: a question whose answer over spans takes more memory than a read may keep is refused
/// with an error that says so, whether the memory holds the answer or the minutes it adds up.
/// Method: find what the read charges its bound, then read with exactly that, with a byte less,
/// and with too little for the minutes on the way. The read that repeats the first fits as well,
/// so a chart that opened stays open.
fn spans_bound(path: &Path, level: Level, seconds: Range<u64>) {
    let root = Directory::open(path).unwrap();
    let plan = Plan::new(&seconds, level, 0);
    let question = from_rows(By::App);
    let read_within = |reader: &mut Reader, bytes: usize| {
        let mut points = asking(&question);
        points.clear(level, &seconds);
        let mut left = bytes;
        reader
            .read_summaries(&root, &plan, &mut points, &mut left)
            .map(|()| bytes - left)
    };
    let mut reader = Reader::new();
    let charged = read_within(&mut reader, POINT_BYTES_MAX).unwrap();

    assert!(read_within(&mut reader, charged).is_ok());
    assert_eq!(read_within(&mut Reader::new(), charged), Ok(charged));
    assert_eq!(
        read_within(&mut Reader::new(), charged - 1),
        Err(OUT_OF_MEMORY)
    );
    let mut adding = Reader::with_row_bytes(1_000);
    assert_eq!(
        read_within(&mut adding, POINT_BYTES_MAX),
        Err(OUT_OF_MEMORY)
    );
}

fn steady() -> Key {
    (KeyKind::Bundle, STEADY.into())
}

fn saved_measures() -> Vec<usize> {
    (0..MEASURES.len()).collect()
}

/// The question about the saved measures that the rows answer, since it asks one more no file
/// keeps sums of.
fn from_rows(by: By) -> Question {
    let mut measures = saved_measures();
    measures.push(faults());
    Question::new(by, &measures)
}

fn faults() -> usize {
    measure_named("faults").unwrap()
}
