//! Goal: a window that shows a reading taken between two seconds shows of it what it would of a
//! second the files hold.
//! Method: the tests record Apps under one reading of the whole Mac, take the next second as one
//! read in between, and compare what the points give with a read of the files.
use super::apps_tests::{
    CPU, MORNING, Ran, STEADY, SURGE, keys, programs_run, record_apps, two_apps,
};
use super::{Points, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::Line;
use crate::machine::code;
use crate::second::{
    Absence, FOOTPRINT_BYTES, MachineValue, PROCESS_READINGS, Second, Series, USER_NS, Usage,
};
use crate::summary::measure_named;

const LINES: [Line; 1] = [Line::MemoryWired];
/// The seconds recorded before the one read in between.
const RECORDED: u64 = 3;

/// The second of `tick`, in which Steady and Surge each work `tick` times as long as in the first
/// and hold as much memory, and the Mac holds `tick` bytes wired.
fn ran(second: &mut Second, mac: &Mac, tick: u64) {
    second_at(second, mac, tick, 0);
    let apps = [tick * 1_000_000, tick * 2_000_000].map(Ran::Using);
    programs_run(second, &[USER_NS, FOOTPRINT_BYTES], apps);
    second.machine.push(MachineValue {
        series: Series {
            reading: code("memory_wired_bytes"),
            instance: 0,
        },
        value: i64::try_from(tick).unwrap(),
    });
    second.machine.sort_by_key(|value| value.series);
}

fn footprint() -> usize {
    measure_named("footprint_bytes").unwrap()
}

fn points() -> Points {
    Points::with_apps(&LINES, &[CPU, footprint()])
}

/// The points of the seconds recorded, the second after them, and a read of the files that holds
/// it.
fn recorded(name: &str) -> (Points, Second, Points) {
    recorded_as(name, ran)
}

/// As `recorded`, of the seconds `ran` fills.
fn recorded_as(name: &str, ran: impl Fn(&mut Second, &Mac, u64)) -> (Points, Second, Points) {
    let scratch = Scratch::new(name);
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let first = mac.wall_ns / SECOND_NS;
    let mut second = Second::new();
    for tick in 1..=RECORDED + 1 {
        ran(&mut second, &mac, tick);
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
        mac.wait(1);
    }
    let read = |seconds| {
        let mut points = points();
        let mut reader = Reader::new();
        reader.read_seconds(&path, seconds, &mut points).unwrap();
        points
    };
    let after = first + RECORDED;
    (read(first..after), second, read(after..after + 1))
}

/// The newest second of `points` as `second` says it since.
fn since(points: &Points, second: &Second) -> Points {
    let newest = points.newest().unwrap().unwrap();
    newest.between(second, &two_apps).unwrap()
}

/// All a page draws of the newest second of `points`.
fn drawn(points: &Points) -> String {
    let newest = points.count() - 1;
    let values = LINES.map(|line| points.value(newest, line));
    let ranked = [CPU, footprint()].map(|measure| {
        let ranked = points.ranked_apps(measure).unwrap();
        let owners = ranked.ranked().iter();
        let read: Vec<_> = owners.map(|owner| ranked.reading(owner)).collect();
        format!("{:?} {read:#?} {}", keys(&ranked), ranked.elapsed_ns())
    });
    format!("{values:?} {}", ranked.join("\n"))
}

#[test]
fn a_reading_between_two_seconds_shows_as_the_second_would() {
    let (points, second, read) = recorded("between-second");

    let between = since(&points, &second);

    assert_eq!(drawn(&between), drawn(&read));
    assert_eq!(between.count(), 1);
    assert_eq!(
        between.place(0).name(),
        points.place(points.count() - 1).name()
    );
}

#[test]
fn what_was_not_read_in_between_stays_as_the_newest_second_has_it() {
    // Goal: an App macOS gives only once a second and a sensor read as seldom never vanish or
    // fall to zero in between. Method: leave Surge and the wired memory out of a reading of half
    // a second, over which Surge at its last pace works half as long.
    let (points, mut second, _) = recorded("between-kept");
    second.tick.elapsed_ns = Some(SECOND_NS / 2);
    second.machine.clear();
    second.processes.retain(|process| process.program == 0);

    let between = since(&points, &second);

    assert_eq!(between.value(0, Line::MemoryWired), Some(3.0));
    let sum = |measure, app: &str| {
        let ranked = between.ranked_apps(measure).unwrap();
        let key = (KeyKind::Bundle, app.as_bytes());
        let mut owners = ranked.ranked().iter();
        let owner = owners.find(|owner| (owner.kind, owner.key.as_slice()) == key);
        ranked.reading(owner.unwrap()).sum
    };
    assert_eq!([sum(CPU, STEADY), sum(CPU, SURGE)], [4_000_000, 3_000_000]);
    let held = [STEADY, SURGE].map(|app| sum(footprint(), app));
    assert_eq!(held, [4_000_000, 6_000_000]);
}

#[test]
fn an_app_with_a_process_just_taken_up_goes_on_at_the_pace_it_had() {
    // Goal: an App never seems to slow down because a reading knows only some of its processes.
    // Method: give Steady a second process whose work since the last reading is not known, and
    // compare its work with what the newest second had of it, and its memory with that of both.
    let (points, mut second, _) = recorded("between-taken-up");
    let mut taken_up = second.processes[0];
    taken_up.usage.withhold(USER_NS, Absence::NoBaseline);
    second.processes.push(taken_up);

    let between = since(&points, &second);

    let sum = |measure| {
        let ranked = between.ranked_apps(measure).unwrap();
        let mut owners = ranked.ranked().iter();
        let owner = owners.find(|owner| owner.key == STEADY.as_bytes());
        ranked.reading(owner.unwrap()).sum
    };
    assert_eq!([sum(CPU), sum(footprint())], [3_000_000, 8_000_000]);
}

#[test]
fn an_app_that_rested_stays_as_it_was_whichever_of_its_processes_were_read() {
    // Goal: an App at rest, few of whose processes a reading takes, never seems to give up its
    // memory. Method: let Surge rest in the newest second, and read in between a process of it that
    // started since and holds more memory than Surge did.
    let (points, second, _) = recorded_as("between-rested", |second, mac, tick| {
        ran(second, mac, tick);
        if tick == RECORDED {
            let mut values = [0; PROCESS_READINGS];
            values[FOOTPRINT_BYTES] = 6_000_000;
            second.processes[1].usage = Usage::read(values);
        }
    });

    let between = since(&points, &second);

    let sum = |measure| {
        let ranked = between.ranked_apps(measure).unwrap();
        let mut owners = ranked.ranked().iter();
        let owner = owners.find(|owner| owner.key == SURGE.as_bytes());
        ranked.reading(owner.unwrap()).sum
    };
    assert_eq!([sum(CPU), sum(footprint())], [0, 6_000_000]);
}

#[test]
fn the_apps_that_worked_in_the_newest_second_are_known() {
    // Goal: a reading between two seconds can leave out the Apps that rest, and only where the
    // points say which do. Method: let Steady work in every second and Surge in all but the last,
    // and ask points that rank Apps by CPU and points that rank them by memory alone.
    let scratch = Scratch::new("between-worked");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let first = mac.wall_ns / SECOND_NS;
    record_apps(&mut process, &mut mac, (USER_NS, 1..4), |tick| {
        [1, u64::from(tick < 3)].map(Ran::Using)
    });

    let worked = |measure| {
        let mut points = Points::with_apps(&LINES, &[measure]);
        let mut reader = Reader::new();
        reader
            .read_seconds(&path, first..first + 3, &mut points)
            .unwrap();
        let newest = points.newest().unwrap().unwrap();
        [0, 1].map(|program| newest.worked(two_apps(program)))
    };

    assert_eq!(worked(CPU), [true, false]);
    assert_eq!(worked(footprint()), [true, true]);
}

#[test]
fn points_without_a_second_have_nothing_to_show_in_between() {
    // Goal: a page still waiting for its first second, or over spans, shows no reading of an
    // unknown second. Method: ask points nobody read, and points of spans.
    let unread = points();
    let mut spans = points();
    spans.clear(Level::TenSeconds, &(0..10));

    for points in [unread, spans] {
        assert!(points.newest().unwrap().is_none());
    }
}

#[test]
fn points_that_let_their_owners_go_have_nothing_to_show_in_between() {
    // Goal: a reading that comes while a page reads another range, whose rows were let go before,
    // finds no second to go on from, where it ended the app. Method: let the owners of recorded
    // seconds go and ask for the newest.
    let (mut points, ..) = recorded("between-let-go");
    points.let_owners_go();

    assert!(points.newest().unwrap().is_none());
}
