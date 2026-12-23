//! The read of one App's process groups, which the Apps page draws as the App's charts by
//! process.
use model::programs::Program;

use super::apps_tests::{
    CPU, MINUTE, MORNING, Ran, STEADY, SURGE, drawn_and_other, holds, keys, record_programs,
};
use super::gaps_tests::minute_file_of;
use super::{By, OwnerReading, Points, Question, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::minute::{MINUTE_MAGIC, ids};
use crate::names::FileName;
use crate::second::{Second, USER_NS};

/// The executable names of Steady's two process groups.
const STEADY_MAIN: &str = "steady";
const STEADY_HELPER: &str = "steady helper";

#[test]
fn a_range_read_at_ten_seconds_ranks_an_app_s_groups_from_the_minute_summaries() {
    // Goal: the Apps page's charts by process of a range longer than sixteen minutes rank the
    // chosen App's process groups from the minute files' ten-second summaries of its groups,
    // and no group of another App.
    // Method: record Steady's main process at 0.05 s of CPU each second and its helper at 0.9 s
    // for five seconds only, and Surge at 0.01 s each second, seal the ended minutes, and rank
    // Steady's groups over ten seconds that hold the helper's surge at the ten-second level.
    let scratch = Scratch::new("read-groups-spans");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..130, two_groups),
        helper_surge,
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);

    Reader::new()
        .read_at(
            &path,
            first + 70..first + 80,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();

    let groups = points.ranked_groups(CPU).unwrap();
    assert_eq!(keys(&groups), [STEADY_HELPER, STEADY_MAIN]);
}

#[test]
fn a_range_read_at_the_second_level_ranks_an_app_s_groups_over_sealed_minutes() {
    // Goal: the Apps page's charts by process of a range of sixteen minutes or less rank the
    // chosen App's process groups over sealed minutes, from each group's seconds.
    // Method: record Steady's main process at 0.05 s of CPU each second and its helper at 0.9 s
    // for five seconds only, and Surge at 0.01 s each second, seal the ended minutes, and rank
    // Steady's groups over ten sealed seconds that hold the helper's surge at the second level.
    let scratch = Scratch::new("read-groups-seconds");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..130, two_groups),
        helper_surge,
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);

    Reader::new()
        .read_at(&path, first + 70..first + 80, Level::Second, &mut points)
        .unwrap();

    let groups = points.ranked_groups(CPU).unwrap();
    assert_eq!(keys(&groups), [STEADY_HELPER, STEADY_MAIN]);
}

#[test]
fn the_open_minute_s_seconds_rank_an_app_s_groups_as_the_sealed_ones_do() {
    // Goal: the charts by process rank the chosen App's process groups over the minute still
    // being recorded, from its open file's process rows, as they do over a sealed minute.
    // Method: record Steady's main process, its helper with its surge, and Surge for 90 seconds
    // without sealing, so the second minute is an open file, and rank Steady's groups over ten
    // seconds of it that hold the helper's surge at the second level.
    let scratch = Scratch::new("read-groups-open");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..90, two_groups),
        helper_surge,
    );
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);

    Reader::new()
        .read_at(&path, first + 70..first + 80, Level::Second, &mut points)
        .unwrap();

    let groups = points.ranked_groups(CPU).unwrap();
    assert_eq!(keys(&groups), [STEADY_HELPER, STEADY_MAIN]);
}

#[test]
fn the_groups_of_one_second_read_with_their_known_and_unknown_members() {
    // Goal: the Apps page's process group table ranks the chosen App's groups at one second of
    // the read of the page's range, each with what it read and how many of its processes the
    // reading knew and did not.
    // Method: record Steady's main process at 0.05 s of CPU each second and its helper at 0.9 s
    // in five seconds only, the helper's change withheld in the second before them, as across
    // an exec. Read ten seconds that hold the helper's surge, and rank that second alone.
    let scratch = Scratch::new("read-groups-second");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..90, two_groups),
        |tick| {
            let mut ran = helper_surge(tick);
            if tick == 74 {
                ran[1] = Ran::Withheld;
            }
            ran
        },
    );
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);
    Reader::new()
        .read_at(&path, first + 70..first + 80, Level::Second, &mut points)
        .unwrap();

    let groups = points
        .ranked_groups_in(CPU, first + 74..first + 75)
        .unwrap();

    let readings: Vec<(&str, OwnerReading)> = groups
        .ranked()
        .iter()
        .map(|group| {
            (
                std::str::from_utf8(&group.key).unwrap(),
                groups.reading(group),
            )
        })
        .collect();
    let main = OwnerReading {
        value: Some(50_000_000.0),
        sum: 50_000_000,
        known: Some(1),
        unknown: 0,
        evidence: super::Evidence {
            measured: 1,
            missing: 0,
            ..super::Evidence::default()
        },
    };
    let helper = OwnerReading {
        value: None,
        sum: 0,
        known: Some(0),
        unknown: 1,
        evidence: super::Evidence {
            measured: 0,
            missing: 1,
            ..super::Evidence::default()
        },
    };
    assert_eq!(readings, [(STEADY_MAIN, main), (STEADY_HELPER, helper)]);
}

#[test]
fn an_ended_hour_s_groups_rank_from_its_hour_file() {
    // Goal: the charts by process of a range at the minute level rank an ended hour's process
    // groups from its hour file, which replaces the hour's minute files (docs/recording-format.md,
    // Which file a reader takes).
    // Method: record from 10:57 to past 11:00, Steady's main process at 0.05 s of CPU each second
    // and its helper at 0.9 s for five seconds of 10:58 only, and Surge at 0.01 s each second,
    // seal, which builds hour 10's file, and rank Steady's groups over 10:58 at the minute level.
    let scratch = Scratch::new("read-groups-hour");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING + 56 * MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..200, two_groups),
        helper_surge,
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);
    let surge_minute = MORNING + 58 * MINUTE..MORNING + 59 * MINUTE;

    Reader::new()
        .read_at(&path, surge_minute, Level::Minute, &mut points)
        .unwrap();

    let groups = points.ranked_groups(CPU).unwrap();
    assert_eq!(keys(&groups), [STEADY_HELPER, STEADY_MAIN]);
}

#[test]
fn a_chart_by_process_draws_its_drawn_groups_and_the_app_s_others_together() {
    // Goal: a chart of an App by process draws each drawn process group of the chosen App at
    // its mean over each span, and the App's other groups together as its Other line, which
    // leaves out every other App.
    // Method: record Steady's main process at 0.05 s of CPU each second and its helper at 0.9 s
    // for five seconds only, and Surge at 0.01 s each second, seal the ended minutes, and read
    // three ten-second spans of Steady's groups at the ten-second level with the helper drawn.
    let scratch = Scratch::new("read-group-points");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..130, two_groups),
        helper_surge,
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let question = Question::new(By::Executable, &[CPU]).of_app((KeyKind::Bundle, STEADY.into()));
    let mut points = Points::new(&[]).asking(question.clone());
    let drawn = [(KeyKind::Executable, STEADY_HELPER.as_bytes().to_vec())];

    Reader::new()
        .read_at(
            &path,
            first + 60..first + 90,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();

    assert_eq!(
        drawn_and_other(&points.owner_points(&question, CPU, &drawn).unwrap()),
        [
            (first + 60, Some(0.0), Some(5e7)),
            (first + 70, Some(4.5e8), Some(5e7)),
            (first + 80, Some(0.0), Some(5e7)),
        ]
    );
}

macro_rules! groups_kept_cases {
    ($($name:ident: $level:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a reader that keeps a sealed file's points or spans for the next read
                // keeps them by the App whose groups it read, so choosing another App on the
                // Apps page draws that App's groups, at the second level and at a level of spans.
                // Method: record Steady's two processes and Surge's for 130 seconds, seal the
                // ended minutes, read Steady's groups over a sealed minute at the level, then
                // Surge's through the same reader, and rank Surge's.
                let scratch = Scratch::new("read-groups-kept");
                let path = recording_path(&scratch.0);
                let mut mac = Mac::booted_at(MORNING);
                let first = mac.wall_ns / SECOND_NS;
                let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
                record_programs(
                    &mut process,
                    &mut mac,
                    (&[USER_NS], 0..130, two_groups),
                    |_| [Ran::Using(50_000_000); 3],
                );
                process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
                let mut reader = Reader::new();
                let minute = first + 60..first + 120;
                let mut steady =
                    Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);
                reader
                    .read_at(&path, minute.clone(), $level, &mut steady)
                    .unwrap();
                let mut surge =
                    Points::new(&[]).with_groups((KeyKind::Bundle, SURGE.into()), &[CPU]);

                reader.read_at(&path, minute, $level, &mut surge).unwrap();

                assert_eq!(keys(&surge.ranked_groups(CPU).unwrap()), ["surge"]);
            }
        )*
    };
}

groups_kept_cases! {
    a_read_of_another_app_s_groups_takes_none_of_the_groups_kept_from_the_last:
        Level::TenSeconds;
    a_second_level_read_of_another_app_s_groups_takes_none_of_the_points_kept_from_the_last:
        Level::Second;
}

macro_rules! absent_app_cases {
    ($($name:ident: $level:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: the chosen App's process groups over a range that takes a file where the
                // App ran no process hold only the App's own groups, and none of another App's.
                // Method: record Steady's main process at 0.05 s of CPU and its helper at 0.1 s
                // for the first minute only, and Surge at 0.01 s for 130 seconds, seal the ended
                // minutes, and rank Steady's groups over the ten seconds either side of the
                // second minute's start at the level.
                let scratch = Scratch::new("read-groups-absent");
                let path = recording_path(&scratch.0);
                let mut mac = Mac::booted_at(MORNING);
                let first = mac.wall_ns / SECOND_NS;
                let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
                record_programs(
                    &mut process,
                    &mut mac,
                    (&[USER_NS], 0..130, two_groups),
                    |tick| {
                        let surge = Ran::Using(10_000_000);
                        if tick < MINUTE {
                            [Ran::Using(50_000_000), Ran::Using(100_000_000), surge]
                        } else {
                            [Ran::Not, Ran::Not, surge]
                        }
                    },
                );
                process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
                let mut points =
                    Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);

                Reader::new()
                    .read_at(&path, first + 50..first + 70, $level, &mut points)
                    .unwrap();

                assert_eq!(
                    keys(&points.ranked_groups(CPU).unwrap()),
                    [STEADY_HELPER, STEADY_MAIN]
                );
            }
        )*
    };
}

absent_app_cases! {
    an_app_s_groups_read_at_the_second_level_take_no_group_of_a_file_it_ran_none_in:
        Level::Second;
    an_app_s_groups_read_at_ten_seconds_take_no_group_of_a_file_it_ran_none_in:
        Level::TenSeconds;
}

#[test]
fn points_that_rank_apps_and_groups_under_one_measure_rank_the_apps_apart() {
    // Goal: the Apps page's one read ranks the Apps for its list and the chosen App's process
    // groups for its charts by process under the same measures, and its list holds no group.
    // Method: record Steady's main process at 0.05 s of CPU each second and its helper at 0.9 s
    // for five seconds only, and Surge at 0.01 s each second, seal the ended minutes, read ten
    // seconds that hold the surge at the ten-second level for the Apps and Steady's groups under
    // CPU, and rank the Apps.
    let scratch = Scratch::new("read-groups-apart");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..130, two_groups),
        helper_surge,
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points =
        Points::with_apps(&[], &[CPU]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);

    Reader::new()
        .read_at(
            &path,
            first + 70..first + 80,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();

    assert_eq!(keys(&points.ranked_apps(CPU).unwrap()), [STEADY, SURGE]);
}

/// What Steady's main process, its helper and Surge read in tick `tick`: the main process 0.05 s
/// of CPU, the helper 0.9 s in ticks 75 to 79 and none in the others, and Surge 0.01 s.
fn helper_surge(tick: u64) -> [Ran; 3] {
    let helper_ns = if (75..80).contains(&tick) {
        900_000_000
    } else {
        0
    };
    [
        Ran::Using(50_000_000),
        Ran::Using(helper_ns),
        Ran::Using(10_000_000),
    ]
}

/// Programs 0 and 1 run from Steady's bundle, as its main executable and its helper, and
/// program 2 from Surge's.
fn two_groups(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (STEADY_MAIN.as_bytes(), STEADY.as_bytes()),
        1 => (STEADY_HELPER.as_bytes(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The measures of `crate::summary::MEASURES` the Apps page reads an App's groups under, in the
/// order of its charts, each a different reading of a process.
const DESKTOP_MEASURES: [usize; 7] = [
    CPU,
    RESIDENT,
    FOOTPRINT,
    DISK,
    ENERGY,
    IDLE_WAKEUPS,
    THREADS,
];
const RESIDENT: usize = 1;
const DISK: usize = 2;
const ENERGY: usize = 3;
const IDLE_WAKEUPS: usize = 6;
const FOOTPRINT: usize = 8;
const THREADS: usize = 9;

#[test]
fn an_app_s_groups_read_under_many_measures_read_as_under_each_measure_alone() {
    // Goal: one read of a sealed minute's process groups under every measure the Apps page asks
    // gives each measure what a read under that measure alone gives, though the measures'
    // members differ second by second.
    // Method: read the recording of `record_statuses` under every measure at once and compare
    // each measure, second by second and over the range, with a read of it alone.
    let (_scratch, path, first) = statuses_sealed("read-groups-many-measures");

    let together = groups_read(&path, first..first + 2 * MINUTE, &DESKTOP_MEASURES);

    assert_read_as_alone(&together, &path, first..first + 2 * MINUTE);
}

#[test]
fn a_day_counts_the_app_and_each_group_under_their_own_measures() {
    // Read two sealed minutes in a day with different absences across the minute boundary.
    // Compare each span with independent reads. Remove the exact CPU column so
    // falling back to individual seconds cannot pass for a successful summary.
    let (_scratch, path, first) = statuses_sealed("read-selected-day");
    for minute in [first, first + MINUTE] {
        columns_edited(&path, minute, |columns| {
            columns.retain(|column| column.id != ids::group_seconds(CPU));
        });
    }
    let read = |measures: &[usize]| {
        let app = (KeyKind::Bundle, STEADY.as_bytes().to_vec());
        let mut points =
            Points::with_app_alone(&[], app.clone(), measures).with_groups(app, measures);
        Reader::new()
            .read_at(&path, first..first + 86_400, Level::TenSeconds, &mut points)
            .unwrap();
        assert!(!points.incomplete());
        points
    };
    let together = read(&DESKTOP_MEASURES);
    for measure in DESKTOP_MEASURES {
        let alone = read(&[measure]);
        for start in (first..first + 2 * MINUTE).step_by(10) {
            let apps = |points: &Points| points.ranked_apps_in(measure, start..start + 10).unwrap();
            let groups =
                |points: &Points| points.ranked_groups_in(measure, start..start + 10).unwrap();
            let totals = apps(&together);
            let ranked = groups(&together);
            assert_eq!(totals.ranked().len(), 1);
            assert_eq!(ranked.ranked().len(), 2);
            for (combined, single) in [(totals, apps(&alone)), (ranked, groups(&alone))] {
                assert_eq!(combined.evidence(), single.evidence());
                assert_eq!(group_readings(&combined), group_readings(&single));
            }
        }
    }
}

#[test]
fn an_app_s_groups_read_under_many_measures_keep_each_measure_s_own_evidence() {
    // Goal: one read of an App's groups under many measures counts each member under each
    // measure by that measure's own status, so one measure's loss leaves the others measured.
    // Method: read the recording of `record_statuses` under every measure at once and take the
    // helper group's evidence in seconds where a measure's status is not measured.
    let (_scratch, path, first) = statuses_sealed("read-groups-many-evidence");

    let points = groups_read(&path, first..first + 2 * MINUTE, &DESKTOP_MEASURES);

    let helper = |tick, measure| group_evidence(&points, measure, first + tick, STEADY_HELPER);
    let counted = |measured, missing, refused, dropped| super::Evidence {
        measured,
        missing,
        refused,
        dropped,
    };
    // The run's first tick gives a counter no change and a gauge its reading.
    assert_eq!(helper(0, CPU), counted(0, 1, 0, 0));
    assert_eq!(helper(0, RESIDENT), counted(1, 0, 0, 0));
    assert_eq!(helper(64, RESIDENT), counted(0, 0, 1, 0));
    assert_eq!(helper(64, CPU), counted(1, 0, 0, 0));
    assert_eq!(helper(67, ENERGY), counted(0, 0, 0, 1));
    // Two helper processes, one across an exec, in one group and one tick.
    assert_eq!(helper(71, CPU), counted(1, 1, 0, 0));
    assert_eq!(helper(71, THREADS), counted(2, 0, 0, 0));
}

#[test]
fn a_conflicting_later_measure_refuses_only_its_own_groups_in_a_read_of_many_measures() {
    // Goal: where a minute's seconds of one measure disagree with its members, one read of an
    // App's groups under many measures refuses that measure alone and reads the others.
    // Method: seal one second of Steady's process with its energy gone back, rewrite its group's
    // energy seconds as a measured zero, and read every measure at once and each alone.
    use crate::second::{Absence, ENERGY_NJ};
    let scratch = Scratch::new("read-groups-many-conflicting");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    second.processes[0]
        .usage
        .withhold(ENERGY_NJ, Absence::WentBack);
    assert_eq!(process.appender.append(&second, one_app), Outcome::Written);
    mac.wait(MINUTE);
    second_at(&mut second, &mac, 2, 0);
    assert_eq!(process.appender.append(&second, one_app), Outcome::Written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    columns_edited(&path, first, |columns| {
        let energy = column_of(columns, ids::group_seconds(ENERGY));
        assert_eq!(energy.bytes, [1, 0, 0, 1]);
        energy.bytes = vec![1, 0, 1, 0, 0];
        energy.count = 5;
    });

    let together = groups_read(&path, first..first + 1, &DESKTOP_MEASURES);

    let energy = together.ranked_groups(ENERGY).unwrap();
    assert_eq!(energy.evidence().refused, 1);
    assert!(energy.ranked().is_empty());
    assert_eq!(together.ranked_groups(CPU).unwrap().evidence().measured, 1);
    assert_read_as_alone(&together, &path, first..first + 1);
}

#[test]
fn a_members_column_with_a_byte_past_its_members_refuses_every_measure() {
    // Goal: a members column that holds every member whole and then a stray byte refuses its
    // minute under each measure of one read of many, a loss in each second and no reading.
    // Method: append a byte to the first minute's members column of the recording of
    // `record_statuses` and read Steady's groups over that minute under every measure at once.
    let (_scratch, path, first) = statuses_sealed("read-groups-members-malformed");
    columns_edited(&path, first, |columns| {
        column_of(columns, ids::MEMBERS).bytes.push(0);
    });

    let points = groups_read(&path, first..first + MINUTE, &DESKTOP_MEASURES);

    let app = (KeyKind::Bundle, STEADY.as_bytes().to_vec());
    let mut spans = Points::new(&[]).with_groups(app, &DESKTOP_MEASURES);
    Reader::new()
        .read_at(&path, first..first + MINUTE, Level::Minute, &mut spans)
        .unwrap();
    for read in [points, spans] {
        assert!(read.incomplete());
        for measure in DESKTOP_MEASURES {
            let groups = read.ranked_groups(measure).unwrap();
            assert_eq!(groups.evidence().refused, MINUTE, "measure {measure}");
            assert_eq!(groups.evidence().measured, 0, "measure {measure}");
            assert!(groups.ranked().is_empty(), "measure {measure}");
        }
    }
}

#[test]
fn refuses_group_readings_without_members_under_each_measure() {
    // Goal: a missing members column costs each requested measure the minute's readings.
    // Method: remove the first minute's members column from the recording of `record_statuses`
    // and read Steady's groups over that minute under every measure at once and each alone.
    let (_scratch, path, first) = statuses_sealed("read-groups-members-absent");
    columns_edited(&path, first, |columns| {
        columns.retain(|column| column.id != ids::MEMBERS);
    });

    let together = groups_read(&path, first..first + MINUTE, &DESKTOP_MEASURES);

    assert!(together.incomplete());
    let groups = together.ranked_groups(CPU).unwrap();
    assert_eq!(groups.evidence().refused, MINUTE);
    assert!(groups.ranked().is_empty());
    assert_read_as_alone(&together, &path, first..first + MINUTE);
}

/// A recording in a new scratch directory named `name` of `record_statuses` over ticks 0 to
/// 130, its ended minutes sealed, with its path and first wall second.
fn statuses_sealed(name: &str) -> (Scratch, std::path::PathBuf, u64) {
    let scratch = Scratch::new(name);
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_statuses(&mut process, &mut mac, 0..130);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    (scratch, path, first)
}

/// Records ticks `ticks` of Steady's main process, its helper and Surge, as `two_groups` names
/// them, each with every reading, all measured but in these ticks: in the run's first tick no
/// counter has a change; in tick 64 the helper's resident memory and Surge's threads are
/// refused, in 65 the helper's footprint is gone, in 66 the helper crosses an exec, in 67 its
/// energy overflows, in 68 the main process's disk writes are refused, in 69 the helper does
/// not run, in 70 the main process's idle wakeups have no baseline, and in 71 a second helper
/// process runs beside the first and crosses an exec.
fn record_statuses(process: &mut Process, mac: &mut Mac, ticks: std::ops::Range<u64>) {
    use crate::second::{
        Absence, Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, FOOTPRINT_BYTES,
        IDLE_WAKEUPS as IDLE_WAKEUPS_READING, PROCESS_READINGS, ProcessIdentity, RESIDENT_BYTES,
        SYSTEM_NS, SecondProcess, THREADS as THREADS_READING, Usage,
    };
    let mut second = Second::new();
    for tick in ticks {
        second_at(&mut second, mac, tick, 0);
        // The fourth process is the second helper.
        for (index, program) in (0_u32..).zip([0, 1, 2, 1]) {
            if tick == 69 && index == 1 || tick != 71 && index == 3 {
                continue;
            }
            let scale = i64::from(program) + 1;
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = 50_000_000 * scale;
            values[SYSTEM_NS] = 10_000_000 * scale;
            values[ENERGY_NJ] = 1_000_000 * scale;
            values[IDLE_WAKEUPS_READING] = 5 * scale;
            values[DISK_READ_BYTES] = 4_096 * scale;
            values[DISK_WRITTEN_BYTES] = 8_192 * scale;
            values[RESIDENT_BYTES] = (4 << 20) * scale;
            values[FOOTPRINT_BYTES] = (3 << 20) * scale;
            values[THREADS_READING] = 3 * scale;
            let mut usage = Usage::read(values);
            let mut attribution = Attribution::App;
            match (tick, index) {
                (64, 1) => usage.withhold(RESIDENT_BYTES, Absence::Refused),
                (64, 2) => usage.withhold(THREADS_READING, Absence::Refused),
                (65, 1) => usage.withhold(FOOTPRINT_BYTES, Absence::Gone),
                (66, 1) | (71, 3) => attribution = Attribution::WithheldAcrossExec,
                (67, 1) => usage.withhold(ENERGY_NJ, Absence::Overflow),
                (68, 0) => usage.withhold(DISK_WRITTEN_BYTES, Absence::Refused),
                (70, 0) => usage.withhold(IDLE_WAKEUPS_READING, Absence::NoBaseline),
                _ => {}
            }
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 100 + i32::try_from(index).unwrap(),
                    unique_id: 100 + u64::from(index),
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program,
                usage,
                attribution,
            });
        }
        assert_eq!(
            process.appender.append(&second, two_groups),
            Outcome::Written
        );
        mac.wait(1);
    }
}

/// Rewrites the columns of the minute file holding wall second `second` of the recording at
/// `path` as `edit` changes them, every checksum made to match.
fn columns_edited(
    path: &std::path::Path,
    second: u64,
    edit: impl FnOnce(&mut Vec<crate::test_files::Column>),
) {
    use crate::test_files::{columns_of, columns_written};
    let minute = minute_file_of(path, second / MINUTE);
    let (mut columns, fields) = columns_of(&std::fs::read(&minute).unwrap(), MINUTE_MAGIC);
    edit(&mut columns);
    let bytes = columns_written(&(columns, fields), MINUTE_MAGIC).unwrap();
    std::fs::write(&minute, bytes).unwrap();
}

/// The column of `columns` whose id is `id`.
fn column_of(columns: &mut [crate::test_files::Column], id: u64) -> &mut crate::test_files::Column {
    columns.iter_mut().find(|column| column.id == id).unwrap()
}

/// The points of a read at the second level of wall seconds `seconds` of the recording at
/// `path`, ranking Steady's groups under `measures`.
fn groups_read(
    path: &std::path::Path,
    seconds: std::ops::Range<u64>,
    measures: &[usize],
) -> Points {
    let app = (KeyKind::Bundle, STEADY.as_bytes().to_vec());
    let mut points = Points::new(&[]).with_groups(app, measures);
    Reader::new()
        .read_at(path, seconds, Level::Second, &mut points)
        .unwrap();
    points
}

/// Asserts that `together`, a read of `seconds` of the recording at `path` under
/// `DESKTOP_MEASURES`, ranks Steady's groups under each measure as a read of it alone does,
/// over the range with its evidence and in each second.
fn assert_read_as_alone(together: &Points, path: &std::path::Path, seconds: std::ops::Range<u64>) {
    for measure in DESKTOP_MEASURES {
        let alone = groups_read(path, seconds.clone(), &[measure]);
        let ranked = |points: &Points| {
            let groups = points.ranked_groups(measure).unwrap();
            (groups.evidence(), group_readings(&groups))
        };
        assert_eq!(ranked(together), ranked(&alone), "measure {measure}");
        for second in seconds.clone() {
            let ranked_in = |points: &Points| {
                group_readings(
                    &points
                        .ranked_groups_in(measure, second..second + 1)
                        .unwrap(),
                )
            };
            assert_eq!(
                ranked_in(together),
                ranked_in(&alone),
                "measure {measure}, second {second}"
            );
        }
    }
}

/// The key and reading of each ranked process group, highest first.
fn group_readings(groups: &super::RankedOwners) -> Vec<(Vec<u8>, OwnerReading)> {
    groups
        .ranked()
        .iter()
        .map(|group| (group.key.clone(), groups.reading(group)))
        .collect()
}

/// The evidence of Steady's group `group` under `measure` in wall second `second`, none counted
/// where the group has no reading there.
fn group_evidence(points: &Points, measure: usize, second: u64, group: &str) -> super::Evidence {
    let groups = points
        .ranked_groups_in(measure, second..second + 1)
        .unwrap();
    groups
        .ranked()
        .iter()
        .find(|owner| owner.key == group.as_bytes())
        .map_or_else(super::Evidence::default, |owner| {
            groups.reading(owner).evidence
        })
}

/// Every program runs Steady's main executable from Steady's bundle.
fn one_app(_: u32) -> Program<'static> {
    Program {
        executable_name: STEADY_MAIN.as_bytes(),
        app_path: Some(STEADY.as_bytes()),
    }
}
