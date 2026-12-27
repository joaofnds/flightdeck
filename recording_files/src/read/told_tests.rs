//! Goal: a graph that goes on from the seconds it holds draws the same of what the recorder told
//! the app as of the files.
//! Method: the test records Apps that come and go, adds up each second as the recorder does, reads
//! a minute of the files, goes on over what was told, and compares that with a read of the files.
use super::apps_tests::{
    CPU, MORNING, Ran, STEADY, SURGE, drawn_and_other, keys, programs_run, two_apps,
};
use super::{Points, Reader, ToldSecond};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::{Line, SecondReadings, line_value};
use crate::machine::code;
use crate::second::{MachineValue, Second, Series, USER_NS};
use crate::work::{APP_NS_MIN, AppHash, WorkSum};

const SPAN: u64 = 60;
/// The seconds told after that, all of what is drawn in the end.
const TOLD: usize = 70;
/// The seconds told between two draws, of which some lie in two wall minutes.
const STEP: usize = 7;
const LINES: [Line; 1] = [Line::MemoryWired];

/// Steady works in all but each fourth second and Surge in every seventh, and each ninth has no
/// reading of the wired memory.
fn ran(second: &mut Second, tick: u64) {
    let unit = APP_NS_MIN.unsigned_abs();
    let steady = Ran::Using(if tick.is_multiple_of(4) {
        0
    } else {
        tick * unit
    });
    let surge = Ran::Using(if tick.is_multiple_of(7) {
        900 * unit
    } else {
        0
    });
    programs_run(second, &[USER_NS], [steady, surge]);
    let wired = (!tick.is_multiple_of(9)).then_some(tick);
    second.machine.extend(wired.map(|value| MachineValue {
        series: Series {
            reading: code("memory_wired_bytes"),
            instance: 0,
        },
        value: i64::try_from(value).unwrap(),
    }));
    second.machine.sort_by_key(|value| value.series);
}

/// `second` as the recorder tells it, with the Apps in the order of `apps`.
fn tell(second: &Second, work: &mut WorkSum) -> ToldSecond {
    let readings = SecondReadings::new(&second.tick, &second.machine, None, &[]);
    let work = work.of(second, &two_apps).unwrap();
    let did = |(kind, key): &(KeyKind, Vec<u8>)| {
        let app = AppHash::of(*kind, key);
        let mut worked = work.apps.iter().filter(|(worked, _)| *worked == app);
        worked.next().map_or(0, |(_, ns)| *ns)
    };
    ToldSecond {
        wall_second: second.tick.wall_ns / SECOND_NS,
        tick: second.tick.tick,
        elapsed_ns: second.tick.elapsed_ns.unwrap(),
        values: LINES.map(|line| line_value(line, &readings)).to_vec(),
        owners: apps().iter().map(did).collect(),
    }
}

fn apps() -> Vec<(KeyKind, Vec<u8>)> {
    [STEADY, SURGE]
        .map(|app| (KeyKind::Bundle, app.into()))
        .to_vec()
}

fn points() -> Points {
    Points::with_apps(&LINES, &[CPU])
}

/// All a graph draws of `points`.
fn drawn(points: &Points) -> String {
    let lines: Vec<_> = (0..points.count())
        .map(|index| {
            let values =
                LINES.map(|line| (points.value(index, line), points.evidence(index, line)));
            (points.wall_second(index), points.place(index).run, values)
        })
        .collect();
    let first = lines[0].0;
    let newest = points.place(points.count() - 1).name();
    let ranked = [
        points.ranked_apps(CPU).unwrap(),
        points.ranked_apps_in(CPU, first + 17..first + 43).unwrap(),
        points.ranked_apps_of(CPU, newest).unwrap(),
    ];
    let ranked = ranked.each_ref().map(|ranked| {
        let owners = ranked.ranked().iter();
        let read = owners.map(|owner| (ranked.reading(owner), ranked.highest(owner)));
        let took = (ranked.seconds(), ranked.elapsed_ns());
        (keys(ranked), read.collect::<Vec<_>>(), took)
    });
    let apps = points.app_points(CPU, &apps()).unwrap();
    format!("{lines:#?} {ranked:#?} {:#?}", drawn_and_other(&apps))
}

#[test]
fn a_minute_that_goes_on_over_what_was_told_is_the_minute_read() {
    let scratch = Scratch::new("told-minute");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let first = mac.wall_ns / SECOND_NS;
    let (mut second, mut work) = (Second::new(), WorkSum::new());
    let mut told = Vec::new();
    for tick in 1..=SPAN + u64::try_from(TOLD).unwrap() {
        second_at(&mut second, &mac, tick, 0);
        ran(&mut second, tick);
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
        told.push(tell(&second, &mut work));
        mac.wait(1);
    }
    let read = |seconds| {
        let mut points = points();
        let mut reader = Reader::new();
        reader.read_seconds(&path, seconds, &mut points).unwrap();
        points
    };

    let mut points = read(first..first + SPAN);
    for told in told[told.len() - TOLD..].chunks(STEP) {
        let end = told.last().unwrap().wall_second + 1;
        points.take_told(end - SPAN, &apps(), told).unwrap();
    }

    let end = mac.wall_ns / SECOND_NS;
    assert_eq!(drawn(&points), drawn(&read(end - SPAN..end)));
}

#[test]
fn nothing_goes_on_from_points_that_hold_no_reading() {
    assert_eq!(points().goes_on_from(), None);
}
