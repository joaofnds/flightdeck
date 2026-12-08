//! The read of one App's process groups, which the Apps page draws as the App's charts by
//! process.
use model::programs::Program;

use super::apps_tests::{
    CPU, MINUTE, MORNING, Ran, STEADY, SURGE, drawn_and_other, holds, keys, record_programs,
};
use super::{OwnerReading, Points, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path};
use crate::lifecycle::no_steps;
use crate::names::FileName;
use crate::second::USER_NS;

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
        |tick| {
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
        },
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
fn a_range_read_at_the_second_level_ranks_an_app_s_groups_from_the_minutes_process_rows() {
    // Goal: the Apps page's charts by process of a range of sixteen minutes or less rank the
    // chosen App's process groups from the sealed minutes' process rows, since a minute file
    // keeps no group's seconds.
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
    // in five seconds only, read ten seconds that hold the helper's surge, and rank the second
    // before the surge alone, where the main process ranks first.
    let scratch = Scratch::new("read-groups-second");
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
    };
    let helper = OwnerReading {
        value: Some(0.0),
        sum: 0,
        known: Some(1),
        unknown: 0,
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
        |tick| {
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
        },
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
    // Goal: the Apps page's chart by process draws each drawn process group of the chosen App at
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
        |tick| {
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
        },
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);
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
        drawn_and_other(&points.group_points(CPU, &drawn).unwrap()),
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
        |tick| {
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
        },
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
