//! The processes macOS refused in a tick. The recording counts them and names an App for none of
//! them, so they shorten the total over all Apps and no App's own reading.
use super::apps_tests::{CPU, STEADY};
use super::coalitions_tests::{
    HOUR, MIDNIGHT, PROCESSES_REFUSED, RESIDENT, SECONDS_BEFORE, WINDOW_SERVER_PROGRAM, apps_of,
    reading_of, recorded, sealed,
};
use super::gaps_tests::{column_damaged, minute_file_of};
use super::{By, Evidence, OwnerLine, Points, Question, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, ids};
use crate::second::Series;

const WHOLE: Evidence = Evidence {
    measured: SECONDS_BEFORE,
    missing: 0,
    refused: 0,
    dropped: 0,
};

#[test]
fn an_app_read_whole_is_whole_in_an_open_minute() {
    // Goal: the newest seconds mark Steady for no process of another App.
    // Method: record 190 seconds, seal none, and read the open files.
    let scratch = Scratch::new("refusals-open");
    let (path, _process) = recorded(&scratch, WINDOW_SERVER_PROGRAM, |_| {});

    let apps = apps_of(&path, Level::Second, CPU);

    assert_eq!(reading_of(&apps, STEADY).evidence, WHOLE);
}

#[test]
fn an_app_read_whole_is_whole_in_a_sealed_minute_s_seconds() {
    // Goal: sealing a minute marks Steady for no process of another App.
    // Method: read the sealed minute at one second a reading.
    check_whole("refusals-seconds", Level::Second, CPU);
}

#[test]
fn an_app_read_whole_is_whole_over_ten_seconds() {
    // Goal: the older readings of a chart mark Steady for no process of another App.
    // Method: read the sealed files at ten seconds a reading.
    check_whole("refusals-ten", Level::TenSeconds, CPU);
}

#[test]
fn an_app_read_whole_is_whole_over_an_hour() {
    // Goal: the widest readings mark Steady for no process of another App.
    // Method: read the sealed files at one hour a reading.
    check_whole("refusals-hour", Level::Hour, CPU);
}

#[test]
fn an_app_read_whole_has_all_its_memory() {
    // Goal: memory macOS gives of each process alone marks no App for another's process either.
    // Method: read the resident memory of the sealed files at one hour a reading.
    check_whole("refusals-memory", Level::Hour, RESIDENT);
}

#[test]
fn a_chart_marks_the_other_apps_and_not_the_one_it_draws() {
    // Goal: the line of an App read whole is whole, and the line of all the others together says
    // that it misses the refused processes.
    // Method: draw Steady over the sealed files at one hour a reading.
    let points = points_of("refusals-lines", Points::with_apps(&[], &[CPU]));

    let lines = points
        .app_points(CPU, &[(KeyKind::Bundle, STEADY.into())])
        .unwrap();

    assert_eq!(lines.evidence(0, OwnerLine::Drawn(0)), WHOLE);
    let others = Evidence {
        refused: PROCESSES_REFUSED * SECONDS_BEFORE,
        ..WHOLE
    };
    assert_eq!(lines.evidence(0, OwnerLine::Other), others);
}

#[test]
fn a_chart_marks_no_app_for_a_time_it_did_not_run() {
    // Goal: an App with no process in a point has no reading there, and none is missing.
    // Method: draw an App the recording never held beside Steady.
    let points = points_of("refusals-absent", Points::with_apps(&[], &[CPU]));

    let lines = points
        .app_points(CPU, &[(KeyKind::Bundle, "/Applications/Absent.app".into())])
        .unwrap();

    assert_eq!(lines.evidence(0, OwnerLine::Drawn(0)), Evidence::default());
}

#[test]
fn the_process_groups_of_an_app_read_whole_are_whole_together() {
    // Goal: the groups of one App add up to that App, so their total misses no refused process.
    // Method: read Steady's groups over the sealed files at one hour a reading.
    let steady = (KeyKind::Bundle, STEADY.into());
    let question = Question::new(By::Executable, &[CPU]).of_app(steady);
    let points = points_of("refusals-groups", Points::new(&[]).asking(question.clone()));

    let groups = points.ranked_groups(CPU).unwrap();

    assert_eq!(groups.evidence(), WHOLE);
    let lines = points.owner_points(&question, CPU, &[]).unwrap();
    assert_eq!(lines.evidence(0, OwnerLine::Other), WHOLE);
}

#[test]
fn a_damaged_count_of_refused_processes_marks_all_apps_together_and_no_app() {
    // Goal: a total whose count of refused processes is lost never looks complete.
    // Method: damage the count's column in the last minute before midnight and read its seconds.
    let scratch = Scratch::new("refusals-damaged");
    let (path, _process) = sealed(&scratch, WINDOW_SERVER_PROGRAM, |_| {});
    let refused = Series {
        reading: code("processes_refused"),
        instance: 0,
    };
    let minute = minute_file_of(&path, MIDNIGHT / 60 - 1);
    column_damaged(&minute, MINUTE_MAGIC, ids::machine(refused.reading));

    let mut points = Points::with_apps(&[], &[CPU]);
    Reader::new()
        .read_at(&path, MIDNIGHT - 60..MIDNIGHT, Level::Second, &mut points)
        .unwrap();

    let apps = points.ranked_apps(CPU).unwrap();
    let steady = Evidence {
        measured: 60,
        ..Evidence::default()
    };
    assert_eq!(reading_of(&apps, STEADY).evidence, steady);
    let together = Evidence {
        measured: 2 * 60,
        refused: 60,
        ..Evidence::default()
    };
    assert_eq!(apps.evidence(), together);
}

/// Checks that Steady reads whole under `measure` at `level` in a recording a seal built into a
/// minute, an hour and a day file.
fn check_whole(name: &str, level: Level, measure: usize) {
    let scratch = Scratch::new(name);
    let (path, _process) = sealed(&scratch, WINDOW_SERVER_PROGRAM, |_| {});

    let apps = apps_of(&path, level, measure);

    assert_eq!(reading_of(&apps, STEADY).evidence, WHOLE);
}

/// `points` of the sealed hour before midnight, read at one hour a reading.
fn points_of(name: &str, mut points: Points) -> Points {
    let scratch = Scratch::new(name);
    let (path, _process) = sealed(&scratch, WINDOW_SERVER_PROGRAM, |_| {});
    Reader::new()
        .read_at(&path, MIDNIGHT - HOUR..MIDNIGHT, Level::Hour, &mut points)
        .unwrap();
    points
}
