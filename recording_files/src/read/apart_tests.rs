//! What a read takes from the files of the last one where a graph names other owners than it did.
use std::ops::Range;
use std::path::Path;

use super::apps_tests::{CPU, MEMORY, MINUTE, MORNING, Ran, STEADY, SURGE, record_apps};
use super::hours_tests::hour_built;
use super::{By, Evidence, OwnerHigh, OwnerLine, OwnerReading, Points, Question, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path};
use crate::lifecycle::no_steps;
use crate::second::USER_NS;

/// The hour the tests record.
const HOUR: Range<u64> = MORNING..MORNING + 60 * MINUTE;
/// That hour and the next, a read of which adds up the hour's minutes where it has no file.
const HOURS: Range<u64> = MORNING..MORNING + 120 * MINUTE;
/// The minutes recorded, each of which has a file, and those of them Surge runs in.
const MINUTES: u64 = 20;
const SURGE_MINUTES: Range<u64> = 11..14;

/// Records twenty minutes at `path`, in three of which Surge runs beside Steady, and seals them.
fn recorded(path: &Path) {
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(
        &mut process,
        &mut mac,
        (USER_NS, 0..MINUTES * MINUTE),
        |tick| {
            let surge = if SURGE_MINUTES.contains(&(tick / MINUTE)) {
                Ran::Using(tick * 1_000_000)
            } else {
                Ran::Not
            };
            [Ran::Using(300_000_000), surge]
        },
    );
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
}

/// The bundles of Steady and Surge.
fn bundles() -> [(KeyKind, Vec<u8>); 2] {
    [STEADY, SURGE].map(|path| (KeyKind::Bundle, path.as_bytes().to_vec()))
}

/// What a graph of the Apps draws and ranks by one measure: each App that has a rank with what it
/// read, the highest second of each, and each line at each point.
type Told = (
    Vec<(Vec<u8>, OwnerReading)>,
    Vec<Option<OwnerHigh>>,
    Vec<(Option<f64>, Evidence)>,
);

/// A question about wall seconds at a level.
type Asked<'a> = (&'a Question, Level, Range<u64>);

/// All that the recording at `path` answers, and how many files `reader` opened for it.
fn told(reader: &mut Reader, path: &Path, (question, level, range): Asked<'_>) -> (Vec<Told>, u64) {
    let before = reader.files_read();
    let mut points = Points::new(&[]).asking(question.clone());
    reader
        .read_at(path, range.clone(), level, &mut points)
        .unwrap();
    let told = question.measures().iter().map(|&measure| {
        let ranked = (points.ranked_in(question, measure, range.clone())).unwrap();
        let owners = ranked.ranked().iter();
        let ranks = owners.map(|owner| (owner.key.clone(), ranked.reading(owner)));
        let drawn = points.owner_points(question, measure, &bundles()).unwrap();
        let lines = [
            OwnerLine::Drawn(0),
            OwnerLine::Drawn(1),
            OwnerLine::Other,
            OwnerLine::Everyone,
        ];
        let lines = (0..drawn.count()).flat_map(|index| {
            lines.map(|line| (drawn.value(index, line), drawn.evidence(index, line)))
        });
        let highs = points.highs_in(question, measure, &bundles(), range.clone());
        (ranks.collect(), highs.unwrap(), lines.collect())
    });
    (told.collect(), reader.files_read() - before)
}

/// The Apps' processor and memory, with the owners `apart` apart.
fn apps_apart(apart: &[(KeyKind, Vec<u8>)]) -> Question {
    Question::new(By::App, &[CPU, MEMORY]).apart(apart)
}

#[test]
fn an_app_that_joins_a_graph_costs_a_read_only_the_files_it_ran_in() {
    // Goal: a graph of a busy hour takes in each program a build starts without reading the hour
    // again, and draws what a new page draws.
    // Method: record twenty minutes in three of which Surge runs, draw Steady apart, then both,
    // and compare the answer with a new reader's and the files opened with those three.
    let scratch = Scratch::new("apart-joins");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let (one, both) = (apps_apart(&bundles()[..1]), apps_apart(&bundles()));
    for level in [Level::TenSeconds, Level::Minute, Level::TenMinutes] {
        let mut reader = Reader::new();
        let (_, first) = told(&mut reader, &path, (&one, level, HOUR));

        let (after, opened) = told(&mut reader, &path, (&both, level, HOUR));

        let (new, _) = told(&mut Reader::new(), &path, (&both, level, HOUR));
        assert_eq!(after, new, "{level:?}");
        assert_eq!((first, opened), (MINUTES, 3), "{level:?}");
    }
}

#[test]
fn an_app_a_file_has_no_row_of_joins_and_leaves_without_a_read() {
    // Goal: neither an App that stops standing out nor one that never ran in an hour has the page
    // read the hour's files again, whether the hour has its file or its minutes alone.
    // Method: draw both Apps, then Steady beside an App nobody ran, count the files opened, and
    // compare the answer with a new reader's.
    let scratch = Scratch::new("apart-leaves");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let [steady, _] = bundles();
    let absent = (KeyKind::Bundle, b"/Applications/Absent.app".to_vec());
    let (both, other) = (apps_apart(&bundles()), apps_apart(&[steady, absent]));
    for built in [false, true] {
        if built {
            hour_built(&path);
        }
        for level in [Level::TenSeconds, Level::Minute, Level::TenMinutes] {
            let mut reader = Reader::new();
            let (before, _) = told(&mut reader, &path, (&both, level, HOURS));

            let (after, opened) = told(&mut reader, &path, (&other, level, HOURS));

            let (new, _) = told(&mut Reader::new(), &path, (&other, level, HOURS));
            assert_eq!((before[0].0.len(), new[0].0.len()), (2, 1));
            assert_eq!(after, new, "{built} {level:?}");
            assert_eq!(opened, 0, "{built} {level:?}");
        }
    }
}

#[test]
fn an_app_that_ran_in_an_hour_joins_it_whole() {
    // Goal: an hour kept as one tells all an App did in it once the App joins the graph.
    // Method: draw Steady apart over the hour's file and over its minutes added up, then both, and
    // compare with a new reader.
    let scratch = Scratch::new("apart-hour");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let (one, both) = (apps_apart(&bundles()[..1]), apps_apart(&bundles()));
    for built in [false, true] {
        if built {
            hour_built(&path);
        }
        let mut reader = Reader::new();
        told(&mut reader, &path, (&one, Level::TenMinutes, HOURS));

        let (after, _) = told(&mut reader, &path, (&both, Level::TenMinutes, HOURS));

        let (new, _) = told(&mut Reader::new(), &path, (&both, Level::TenMinutes, HOURS));
        assert_eq!(after, new, "{built}");
    }
}

/// Asserts that a reader answers `asked` as a new one does where it read `held` before.
fn answers_alike(path: &Path, held: &Question, asked: &Question) {
    let level = Level::Minute;
    let mut reader = Reader::new();
    told(&mut reader, path, (held, level, HOUR));

    let (after, _) = told(&mut reader, path, (asked, level, HOUR));

    let (new, _) = told(&mut Reader::new(), path, (asked, level, HOUR));
    assert_eq!(after, new, "{held:?} {asked:?}");
}

#[test]
fn a_question_that_asks_more_than_other_names_gets_its_own_answer() {
    // Goal: no graph draws what a file kept for another one that split something else.
    // Method: ask by one reader for each pair of questions that differ by one part and by whom
    // they keep apart, and compare the second answer with a new reader's.
    let scratch = Scratch::new("apart-others");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let [steady, surge] = bundles();
    let by = |by: By| Question::new(by, &[CPU]);
    let questions = [
        by(By::App),
        Question::new(By::App, &[CPU, MEMORY]),
        by(By::App).of_app(surge.clone()),
        by(By::App).started_by(steady.clone()),
        by(By::App).named("sur"),
        by(By::App).running(b"surge"),
        by(By::App).of_process(101),
        by(By::Executable),
        by(By::Executable).of_app(surge.clone()),
        by(By::Process),
    ];
    let steady_named = [steady, (KeyKind::Executable, b"steady".to_vec())];
    let surge_named = [surge, (KeyKind::Executable, b"surge".to_vec())];
    for held in &questions {
        for asked in &questions {
            let held = held.clone().apart(&steady_named);
            answers_alike(&path, &held, &asked.clone().apart(&surge_named));
        }
    }
}

#[test]
fn a_question_answers_alike_after_one_that_ranked_others() {
    // Goal: a page that ranks every App and one that names a few draw what a new page draws,
    // whichever the reader showed first.
    // Method: ask by one reader for each pair of ways to say who is ranked, of the Apps and of
    // the programs, and compare the second answer with a new reader's.
    let scratch = Scratch::new("apart-ranks");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let [steady, _] = bundles();
    let names = [steady, (KeyKind::Executable, b"steady".to_vec())];
    for by in [By::App, By::Executable] {
        let every = Question::new(by, &[CPU]);
        let ways = [
            every.clone(),
            every.clone().biggest(),
            every.clone().apart(&names),
        ];
        for held in &ways {
            for asked in &ways {
                answers_alike(&path, held, asked);
            }
        }
    }
}
