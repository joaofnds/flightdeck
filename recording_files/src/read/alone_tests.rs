//! The read of one App alone, which the Apps page's totals charts draw of the chosen App, so the
//! page reads no other App over its range.
use model::programs::Program;

use super::apps_tests::{
    CPU, MINUTE, MORNING, Ran, STEADY, SURGE, drawn_and_other, keys, record_programs,
};
use super::{Points, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path};
use crate::lifecycle::no_steps;
use crate::second::USER_NS;

macro_rules! alone_cases {
    ($($name:ident: $start:expr, $ticks:expr, $sealed:expr, $read:expr, $level:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: the chosen App read alone draws what it draws read among every App, its
                // withheld seconds included, and the read ranks no other App.
                // Method: record Steady's main process at 0.05 s of CPU each second and its
                // helper at 0.9 s for five seconds, its change withheld in the second before
                // them, and Surge at 0.01 s each second, seal where the case seals, and read the
                // case's seconds at its level for Steady alone and for every App.
                let scratch = Scratch::new("read-app-alone");
                let path = recording_path(&scratch.0);
                let mut mac = Mac::booted_at($start);
                let first = mac.wall_ns / SECOND_NS;
                let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
                record_programs(
                    &mut process,
                    &mut mac,
                    (&[USER_NS], 0..$ticks, two_groups),
                    helper_withheld_surge,
                );
                if $sealed {
                    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
                }
                let steady = (KeyKind::Bundle, STEADY.as_bytes().to_vec());
                let read: fn(u64) -> std::ops::Range<u64> = $read;
                let mut every = Points::with_apps(&[], &[CPU]);
                Reader::new()
                    .read_at(&path, read(first), $level, &mut every)
                    .unwrap();
                let mut alone = Points::with_app_alone(&[], steady.clone(), &[CPU]);

                Reader::new()
                    .read_at(&path, read(first), $level, &mut alone)
                    .unwrap();

                let drawn = std::slice::from_ref(&steady);
                let drawn_of = |points: &Points| {
                    let points = drawn_and_other(&points.app_points(CPU, drawn).unwrap());
                    points
                        .into_iter()
                        .map(|(second, drawn, _)| (second, drawn))
                        .collect::<Vec<_>>()
                };
                assert_eq!(drawn_of(&alone), drawn_of(&every));
                assert_eq!(keys(&alone.ranked_apps(CPU).unwrap()), [STEADY]);
            }
        )*
    };
}

alone_cases! {
    an_app_alone_reads_a_sealed_minute_s_seconds_as_among_every_app:
        MORNING, 130, true, |first| first + 70..first + 80, Level::Second;
    an_app_alone_reads_the_open_minute_s_seconds_as_among_every_app:
        MORNING, 90, false, |first| first + 70..first + 80, Level::Second;
    an_app_alone_reads_a_minute_s_ten_second_spans_as_among_every_app:
        MORNING, 130, true, |first| first + 60..first + 90, Level::TenSeconds;
    an_app_alone_reads_an_ended_hour_s_minutes_as_among_every_app:
        MORNING + 56 * MINUTE, 200, true,
        |_| MORNING + 57 * MINUTE..MORNING + 60 * MINUTE, Level::Minute;
}

#[test]
fn an_app_of_two_groups_draws_the_seconds_of_a_sealed_minute_its_open_minute_drew() {
    // Goal: a sealed minute draws an App of two process groups as the open minute that held the
    // same seconds drew it, each second the sum of its groups' sums, known members and unknown
    // members, since the open minute sums the App's processes without the groups' seconds.
    // Method: record Steady's main process at 0.05 s of CPU each second and its helper at 0.9 s
    // for five seconds, its change withheld in the second before them, read Steady over ten of
    // those seconds from the open minute, seal it, and read them again.
    let scratch = Scratch::new("read-app-groups-summed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS], 0..130, two_groups),
        helper_withheld_surge,
    );
    let steady = (KeyKind::Bundle, STEADY.as_bytes().to_vec());
    let seconds = first + 70..first + 80;
    let drawn = |path: &std::path::Path| {
        let mut points = Points::with_app_alone(&[], steady.clone(), &[CPU]);
        Reader::new()
            .read_at(path, seconds.clone(), Level::Second, &mut points)
            .unwrap();
        let drawn = drawn_and_other(
            &points
                .app_points(CPU, std::slice::from_ref(&steady))
                .unwrap(),
        );
        drawn
            .into_iter()
            .map(|(second, drawn, _)| (second, drawn))
            .collect::<Vec<_>>()
    };
    let open = drawn(&path);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(drawn(&path), open);
}

/// What Steady's main process, its helper and Surge read in tick `tick`: the main process 0.05 s
/// of CPU, the helper 0.9 s in ticks 75 to 79, its change withheld in tick 74 and none in the
/// others, and Surge 0.01 s.
fn helper_withheld_surge(tick: u64) -> [Ran; 3] {
    let helper = match tick {
        74 => Ran::Withheld,
        75..80 => Ran::Using(900_000_000),
        _ => Ran::Using(0),
    };
    [Ran::Using(50_000_000), helper, Ran::Using(10_000_000)]
}

/// Programs 0 and 1 run from Steady's bundle, as its main executable and its helper, and
/// program 2 from Surge's.
fn two_groups(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        1 => (b"steady helper".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}
