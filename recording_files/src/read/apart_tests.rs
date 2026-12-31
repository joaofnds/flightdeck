//! What a read takes from the files of the last one where a graph names other owners than it did.
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::apps_tests::{CPU, MEMORY, MINUTE, MORNING, Ran, STEADY, SURGE, two_apps};
use super::gaps_tests::{column_damaged, minute_file_of};
use super::hours_tests::{hour_built, hour_file, many_apps, record};
use super::{By, Evidence, OwnerHigh, OwnerLine, OwnerReading, Points, Question, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path};
use crate::lifecycle::no_steps;
use crate::lines::{Line, LineCode};
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, ids};
use crate::period::{Period, ids as period_ids};

/// The hour the tests record.
pub(super) const HOUR: Range<u64> = MORNING..MORNING + 60 * MINUTE;
/// That hour and the next, a read of which adds up the hour's minutes where it has no file.
pub(super) const HOURS: Range<u64> = MORNING..MORNING + 120 * MINUTE;
/// What a page draws of the Mac beside its Apps.
const LINE: Line = Line::MemoryWired;
/// The minutes recorded, each of which has a file, and those of them Surge runs in.
const MINUTES: u64 = 20;
pub(super) const SURGE_MINUTES: Range<u64> = 11..14;

/// Records twenty minutes at `path`, in three of which Surge runs beside Steady, and seals them.
fn recorded(path: &Path) {
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    record(
        &mut process,
        &mut mac,
        (0..MINUTES * MINUTE, two_apps),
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

/// The files of the minutes Surge runs in, the first of the recording a minute into the hour.
pub(super) fn surge_files(path: &Path) -> Vec<PathBuf> {
    let file = |minute| minute_file_of(path, MORNING / MINUTE + 1 + minute);
    SURGE_MINUTES.map(file).collect()
}

/// The bundles of Steady and Surge.
pub(super) fn bundles() -> [(KeyKind, Vec<u8>); 2] {
    [STEADY, SURGE].map(|path| (KeyKind::Bundle, path.as_bytes().to_vec()))
}

/// What a page draws of the recording: its lines at each point, and its Apps by each measure of
/// each question.
#[derive(Debug, PartialEq)]
pub(super) struct Told {
    /// Each point's wall second and what each line reads in it.
    lines: Vec<(u64, Vec<Drawn>)>,
    apps: Vec<Ranked>,
    /// Whether a file it reads lost some of what it asks.
    incomplete: bool,
}

/// What a line reads at a point, and out of how many ticks.
type Drawn = (Option<f64>, Evidence);

/// What a graph of the Apps draws and ranks by one measure: each App that has a rank with what it
/// read, the highest second of each, and each line at each point.
type Ranked = (
    Vec<(Vec<u8>, OwnerReading)>,
    Vec<Option<OwnerHigh>>,
    Vec<Drawn>,
);

/// A question about wall seconds at a level.
type Asked<'a> = (&'a Question, Level, Range<u64>);

/// What a page asks of the recording: its lines, and its questions about owners.
pub(super) type Page<'a> = (&'a [Line], &'a [Question]);

/// All that the recording at `path` answers, and how many files `reader` opened for it.
fn told(reader: &mut Reader, path: &Path, (question, level, range): Asked<'_>) -> (Told, u64) {
    let page = (&[LINE][..], std::slice::from_ref(question));
    told_page(reader, path, page, (level, range))
}

/// All that the recording at `path` answers `page` over wall seconds at a level, and how many files
/// `reader` opened for it.
pub(super) fn told_page(
    reader: &mut Reader,
    path: &Path,
    (lines, questions): Page<'_>,
    (level, range): (Level, Range<u64>),
) -> (Told, u64) {
    let before = reader.files_read();
    let mut points = (questions.iter().cloned()).fold(Points::new(lines), Points::asking);
    reader
        .read_at(path, range.clone(), level, &mut points)
        .unwrap();
    let line = |index| {
        let drawn = lines.iter().map(|&line| {
            let (value, evidence) = (points.value(index, line), points.evidence(index, line));
            (value, evidence)
        });
        (points.wall_second(index), drawn.collect())
    };
    let rankings = (questions.iter())
        .flat_map(|question| (question.measures().iter()).map(move |&measure| (question, measure)));
    let apps = rankings.map(|(question, measure)| {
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
    let told = Told {
        lines: (0..points.count()).map(line).collect(),
        apps: apps.collect(),
        incomplete: points.incomplete(),
    };
    (told, reader.files_read() - before)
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
    // and compare the answer with a new reader's and the files opened with those three, or with the
    // ten minutes a read adds up where one of them is among those.
    let scratch = Scratch::new("apart-joins");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let (one, both) = (apps_apart(&bundles()[..1]), apps_apart(&bundles()));
    for (level, ran_in) in [
        (Level::TenSeconds, 3),
        (Level::Minute, 3),
        (Level::TenMinutes, 10),
    ] {
        let mut reader = Reader::new();
        let (_, first) = told(&mut reader, &path, (&one, level, HOUR));

        let (after, opened) = told(&mut reader, &path, (&both, level, HOUR));

        let (new, _) = told(&mut Reader::new(), &path, (&both, level, HOUR));
        assert_eq!(after, new, "{level:?}");
        assert_eq!((first, opened), (MINUTES, ran_in), "{level:?}");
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
            assert_eq!((before.apps[0].0.len(), new.apps[0].0.len()), (2, 1));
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

/// Damages the column of the wired memory in every file a read of `path` takes at a level of ten
/// seconds or a minute: the hour's where it is `built`, else those of the minutes Surge runs in.
fn line_damaged(path: &Path, built: bool) {
    if built {
        let line = period_ids::line(Level::Minute, LineCode::of(LINE.code()).unwrap(), 0);
        column_damaged(&hour_file(path), Period::Hour.magic(), line);
    } else {
        for file in surge_files(path) {
            minute_line_damaged(&file);
        }
    }
}

/// Damages the column of the wired memory in the minute file `file`.
fn minute_line_damaged(file: &Path) {
    let line = ids::machine(code("memory_wired_bytes"));
    column_damaged(file, MINUTE_MAGIC, line);
}

#[test]
fn apps_that_join_a_graph_have_a_file_read_for_their_own_rows_alone() {
    // Goal: an App that ran all hour joins a page without the hour being read whole again, also
    // as the page's range grows, so what the page keeps of the hour's other readings stays.
    // Method: draw the wired memory and Steady apart, or no App, damage that line in every file
    // Surge has rows in, then draw both Apps, and compare with what a new reader drew of them
    // before the damage.
    let (ten, minute) = (Level::TenSeconds, Level::Minute);
    for (built, held, level) in [
        (false, ten, ten),
        (false, ten, minute),
        (true, minute, minute),
    ] {
        for apart in [&bundles()[..0], &bundles()[..1]] {
            let scratch = Scratch::new("apart-alone");
            let path = recording_path(&scratch.0);
            recorded(&path);
            if built {
                hour_built(&path);
            }
            let both = apps_apart(&bundles());
            let mut reader = Reader::new();
            told(&mut reader, &path, (&apps_apart(apart), held, HOURS));
            let (before, _) = told(&mut Reader::new(), &path, (&both, level, HOURS));
            line_damaged(&path, built);

            let (after, _) = told(&mut reader, &path, (&both, level, HOURS));

            assert_eq!(after, before, "{built} {held:?} {level:?} {}", apart.len());
        }
    }
}

#[test]
fn a_few_apps_join_the_many_a_file_has() {
    // Goal: however many Apps a page keeps apart, up to eight more have a file read for their own
    // rows alone, and more than that have it read whole, which then costs less.
    // Method: record two minutes of nine Apps, draw some of them apart beside the wired memory,
    // damage that line in the first minute's file, draw more of them, and look for the line.
    for (kept, drawn, alone) in [(3, 6, true), (0, 8, true), (0, 9, false)] {
        let scratch = Scratch::new("apart-many");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING);
        let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        record(&mut process, &mut mac, (0..2 * MINUTE, many_apps), |_| {
            [Ran::Using(1_000_000); 9]
        });
        process.appender.close();
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        let key = |app| (KeyKind::Executable, format!("many-{app}").into_bytes());
        let apps: Vec<_> = (0..9).map(key).collect();
        let mut reader = Reader::new();
        let (few, more) = (apps_apart(&apps[..kept]), apps_apart(&apps[..drawn]));
        let (before, _) = told(&mut reader, &path, (&few, Level::TenSeconds, HOUR));
        minute_line_damaged(&minute_file_of(&path, MORNING / MINUTE + 1));

        let (after, _) = told(&mut reader, &path, (&more, Level::TenSeconds, HOUR));

        let owners = (before.apps[0].0.len(), after.apps[0].0.len());
        assert_eq!(owners, (kept, drawn));
        assert_eq!(after.lines == before.lines, alone, "{kept} {drawn}");
    }
}

#[test]
fn an_app_that_joins_as_a_range_grows_is_drawn_over_the_longer_spans() {
    // Goal: an hour a page kept for a shorter range tells an App that joins with a longer one
    // apart over that one's spans.
    // Method: draw Steady apart from an hour's file by ten seconds and by minutes, then both Apps
    // by each longer span, and compare with a new reader.
    let scratch = Scratch::new("apart-grows");
    let path = recording_path(&scratch.0);
    recorded(&path);
    hour_built(&path);
    let (one, both) = (apps_apart(&bundles()[..1]), apps_apart(&bundles()));
    let (ten, minute, longer) = (Level::TenSeconds, Level::Minute, Level::TenMinutes);
    for (held, level) in [(ten, minute), (ten, longer), (minute, longer)] {
        let mut reader = Reader::new();
        told(&mut reader, &path, (&one, held, HOURS));

        let (after, _) = told(&mut reader, &path, (&both, level, HOURS));

        let (new, _) = told(&mut Reader::new(), &path, (&both, level, HOURS));
        assert_eq!(after, new, "{held:?} {level:?}");
    }
}

#[test]
fn an_app_that_joins_a_graph_tells_what_a_file_damaged_since_lost() {
    // Goal: an App joins a graph with what its file can still say of it, and a gap where the file
    // lost it, as on a page opened after the damage.
    // Method: draw Steady apart, damage the processor time of a minute Surge ran in, draw both, and
    // compare with a new reader.
    let scratch = Scratch::new("apart-damaged");
    let path = recording_path(&scratch.0);
    recorded(&path);
    let (one, both) = (apps_apart(&bundles()[..1]), apps_apart(&bundles()));
    let mut reader = Reader::new();
    let (before, _) = told(&mut reader, &path, (&one, Level::TenSeconds, HOUR));
    column_damaged(&surge_files(&path)[0], MINUTE_MAGIC, ids::group_sums(CPU));

    let (after, _) = told(&mut reader, &path, (&both, Level::TenSeconds, HOUR));

    let (new, _) = told(&mut Reader::new(), &path, (&both, Level::TenSeconds, HOUR));
    assert_eq!(after, new);
    assert_ne!(after.apps[0].2, before.apps[0].2);
}

#[test]
fn an_app_that_joined_over_ten_minutes_of_an_hour_is_whole_over_the_hour() {
    // Goal: a page that zooms into ten minutes, takes in an App there and goes back shows all the
    // App did in the hour.
    // Method: draw Steady apart over an hour's file, both over the ten minutes before Surge runs,
    // then both over the hour, and compare with a new reader.
    let scratch = Scratch::new("apart-part");
    let path = recording_path(&scratch.0);
    recorded(&path);
    hour_built(&path);
    let (one, both) = (apps_apart(&bundles()[..1]), apps_apart(&bundles()));
    let mut reader = Reader::new();
    told(&mut reader, &path, (&one, Level::TenSeconds, HOURS));
    let part = HOUR.start..HOUR.start + 10 * MINUTE;
    told(&mut reader, &path, (&both, Level::TenSeconds, part));

    let (after, _) = told(&mut reader, &path, (&both, Level::TenSeconds, HOURS));

    let (new, _) = told(&mut Reader::new(), &path, (&both, Level::TenSeconds, HOURS));
    assert_eq!(after, new);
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
