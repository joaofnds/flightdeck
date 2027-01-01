//! The minutes of a week, as a recording gives them and as the tests of what counts in them make
//! them.
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use model::programs::Program;
use recording_files::apps::KeyKind;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::read::Reader;
use recording_files::second::{
    Attribution, DISK_WRITTEN_BYTES, FOOTPRINT_BYTES, PROCESS_READINGS, ProcessIdentity, Second,
    SecondProcess, USER_NS, Usage,
};

use super::{AppMinutes, DAY, Did, HOUR, HOUR_MINUTES, Hour, MINUTE, Minutes, Week, hours_of};
use crate::charts::facts::LineStretch;
use crate::live_happened::happened;
use crate::live_projection::AppKeyed;
use crate::live_projection::files_projection::tests::{
    appender_start, cpu_second_at, files_value, recording_path,
};
use crate::live_stretches::{PRESSED, WORKED, stretches};

/// A second that starts an hour.
pub(crate) const FIRST: u64 = 1_796_126_400;

/// The App a bundle called `name` is.
pub(crate) fn app(name: &str) -> AppKeyed {
    (
        KeyKind::Bundle,
        format!("/Applications/{name}.app").into_bytes(),
    )
}

/// A week made minute by minute, each counted from `FIRST`.
pub(crate) struct Made {
    hours: BTreeMap<u64, Hour>,
    minutes: Range<u64>,
}

/// A recording of the minutes `minutes` of a Mac of 32 GB that is at rest.
pub(crate) fn rested(minutes: Range<u64>) -> Made {
    let mut made = Made {
        hours: BTreeMap::new(),
        minutes: minutes.clone(),
    };
    made.whole(|hour| &mut hour.processor, minutes.clone(), 1.0);
    made.whole(|hour| &mut hour.memory_all, minutes, 32.0);
    made
}

impl Made {
    pub(crate) fn whole(
        &mut self,
        read: impl Fn(&mut Hour) -> &mut Minutes,
        minutes: Range<u64>,
        value: f32,
    ) {
        for minute in minutes {
            let (hour, place) = self.at(minute);
            hour.recorded[place] = MINUTE;
            read(hour)[place] = Some(value);
        }
    }

    pub(crate) fn app(&mut self, did: Did, name: &str, minutes: Range<u64>, value: f32) {
        self.keyed(did, &app(name), minutes, value);
    }

    /// As `app`, of any App.
    pub(crate) fn keyed(&mut self, did: Did, key: &AppKeyed, minutes: Range<u64>, value: f32) {
        for minute in minutes {
            let (hour, place) = self.at(minute);
            let apps = match did {
                Did::Processor => &mut hour.processor_apps,
                Did::Disk => &mut hour.disk_apps,
                Did::Network => &mut hour.network_apps,
                Did::Memory => &mut hour.memory_apps,
            };
            let index = apps.iter().position(|other| other.app == *key);
            let index = index.unwrap_or_else(|| {
                apps.push(AppMinutes {
                    app: key.clone(),
                    read: [0.0; HOUR_MINUTES],
                });
                apps.len() - 1
            });
            apps[index].read[place] = value;
        }
    }

    /// Has the recording hold `seconds` seconds of each of the minutes `minutes`.
    pub(crate) fn held(&mut self, minutes: Range<u64>, seconds: u64) {
        for minute in minutes {
            let (hour, place) = self.at(minute);
            hour.recorded[place] = seconds;
        }
    }

    /// Takes the minutes `minutes` out of the recording.
    pub(crate) fn unrecorded(&mut self, minutes: Range<u64>) {
        for minute in minutes {
            let (hour, place) = self.at(minute);
            for (_, _, read) in hour.whole() {
                read[place] = None;
            }
        }
    }

    pub(crate) fn week(self) -> Week {
        let hours = self.hours.into_iter();
        Week {
            hours: hours.map(|(at, hour)| (at, Arc::new(hour))).collect(),
            seconds: minutes(self.minutes),
        }
    }

    fn at(&mut self, minute: u64) -> (&mut Hour, usize) {
        let hour = FIRST + minute / 60 * HOUR;
        let hour = self.hours.entry(hour).or_insert_with(|| Hour::empty(true));
        (hour, usize::try_from(minute % 60).unwrap())
    }
}

/// The seconds of the minutes `of`, counted from `FIRST`.
pub(crate) fn minutes(of: Range<u64>) -> Range<u64> {
    FIRST + of.start * MINUTE..FIRST + of.end * MINUTE
}

fn steady(_: u32) -> Program<'static> {
    Program {
        executable_name: b"steady",
        app_path: Some(b"/Applications/Steady.app"),
    }
}

fn process(values: [i64; PROCESS_READINGS]) -> SecondProcess {
    SecondProcess {
        identity: ProcessIdentity {
            pid: 100,
            unique_id: 100,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: 0,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// Four minutes from `FIRST`, whose second Steady spent on one of two cores and writing 200 MB/s,
/// with busy graphics and ten seconds of critical memory and heat, whose third nobody recorded and
/// whose last lacks ten seconds.
fn recorded(label: &str) -> std::path::PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in (0..230).filter(|tick| !(120..180).contains(tick)) {
        cpu_second_at(&mut second, FIRST + tick, 1);
        second.tick.tick = tick;
        second.tick.continuous_ns = (tick + 1) * 1_000_000_000;
        second.tick.awake_ns = second.tick.continuous_ns;
        let speed = if tick == 90 { 5_600.0 } else { 1_200.0 };
        let level = if (90..100).contains(&tick) { 2.0 } else { 0.0 };
        second
            .machine
            .push(files_value("memory_pressure", 0, level));
        second.machine.push(files_value("fan_rpm", 0, speed));
        second
            .machine
            .push(files_value("thermal_pressure", 0, level));
        let busy = (60..120).contains(&tick);
        let active_ns = if busy { 900_000_000.0 } else { 100_000_000.0 };
        second
            .machine
            .push(files_value("gpu_state_active_ns", 0, active_ns));
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = if busy { 1_000_000_000 } else { 1_000_000 };
        values[DISK_WRITTEN_BYTES] = if busy { 200_000_000 } else { 0 };
        values[FOOTPRINT_BYTES] = 2 << 30;
        second.processes.push(process(values));
        assert_eq!(appender.append(&second, steady), Outcome::Written);
    }
    appender.close();
    path
}

fn read(week: &mut Week, path: &std::path::Path, newest: u64) {
    let seconds = Week::seconds_of(0, newest);
    let first = newest - DAY;
    week.read((&mut Reader::new(), path), seconds, first)
        .unwrap();
}

#[test]
fn each_minute_says_what_the_mac_and_its_apps_read() {
    // Goal: what is counted later starts from the readings the graphs draw, in their units.
    // Method: record four minutes, one of them busy, and read them as a week.
    let path = recorded("week-minutes");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 250);

    let steady = app("Steady");
    let did = |did| week.did(did, &minutes(1..2));
    assert_eq!(did(Did::Processor), [(steady.clone(), 50.0)]);
    assert_eq!(did(Did::Disk), [(steady.clone(), 200.0)]);
    assert_eq!(did(Did::Memory), [(steady, 2.0)]);
    assert_eq!(week.newest(|hour| &hour.memory_held), Some(2.0));
    let held = week.line(|hour| &hour.processor).into_iter();
    let held: Vec<_> = held.map(|read| read.recorded).collect();
    assert_eq!(held, [60, 60, 50]);
}

#[test]
fn a_week_tells_of_busy_graphics() {
    // Goal: What happened says of a day what it says of an hour. Method: read the minutes of a
    // recording whose graphics were busy for one of them.
    let path = recorded("week-graphics");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 250);

    let told = happened(&week.lines(), week.seconds());
    let told = told
        .iter()
        .find(|told| told.title == "The graphics were busy");
    assert_eq!(told.map(|told| told.seconds.clone()), Some(minutes(1..2)));
}

#[test]
fn a_week_keeps_how_far_the_fans_went_within_a_minute() {
    // Goal: What happened says of a week how far a reading went, as it does of a day, and not only
    // the mean of a minute. Method: have the fans spin fast for one second of a minute.
    let path = recorded("week-highest");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 250);

    let highs = week.lines().fans.highs;
    let first = FIRST + 60;
    assert_eq!(highs[1], LineStretch::whole(first..first + 1, 5_600.0));
}

#[test]
fn a_minute_is_in_the_worst_state_of_its_seconds() {
    // Goal: ten seconds of critical pressure are told as critical, and never as the mean of the
    // minute around them, which is no state. Method: have the memory and the heat so within one
    // minute.
    let path = recorded("week-states");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 250);

    let states = |read: fn(&Hour) -> &Minutes| {
        let states = week.line_of_states(read).into_iter();
        states.map(|state| state.value).collect::<Vec<_>>()
    };
    assert_eq!(states(|hour| &hour.memory_pressure), [0.0, 2.0, 0.0]);
    assert_eq!(states(|hour| &hour.heat_pressure), [0.0, 2.0, 0.0]);
}

#[test]
fn a_minute_nobody_recorded_is_none_of_the_week() {
    // Goal: time without readings never counts as time at rest. Method: leave one minute of four
    // out of the recording.
    let path = recorded("week-gap");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 250);

    assert_eq!(week.recorded(), [minutes(0..2), minutes(3..4)]);
}

#[test]
fn a_minute_counts_once_it_is_over() {
    // Goal: no mean changes while its minute fills. Method: read while the last minute goes on.
    let path = recorded("week-whole");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 230);

    assert_eq!(week.recorded(), [minutes(0..2)]);
}

#[test]
fn a_week_asks_for_the_same_seconds_until_a_minute_is_over() {
    // Goal: the page reads its last hour once a minute, not once a second, where the recording
    // lets go of a second as it takes one in. Method: follow a recording that keeps a week, whose
    // oldest second moves with its newest, through two minutes.
    let newest = FIRST + 230..FIRST + 350;

    let asked = newest.map(|newest| Week::seconds_of(newest + 1 - 7 * DAY, newest));

    let mut asked: Vec<_> = asked.collect();
    asked.dedup();
    let week = |minute| {
        let end = FIRST + minute * MINUTE;
        end + MINUTE - 7 * DAY..end
    };
    assert_eq!(asked, [week(3), week(4), week(5)]);
}

#[test]
fn an_hour_that_is_over_is_not_read_again() {
    // Goal: the page costs one hour's read a minute. Method: read the hour after it ended, take
    // the recording away and read again.
    let path = recorded("week-settled");
    let mut week = Week::default();
    read(&mut week, &path, FIRST + HOUR + 300);
    let before = week.recorded();
    std::fs::remove_dir_all(&path).unwrap();
    Recording::open(&path).unwrap();

    read(&mut week, &path, FIRST + HOUR + 360);

    assert_eq!(week.recorded(), before);
}

#[test]
fn hours_older_than_the_week_are_let_go() {
    // Goal: memory stays flat however long the app runs. Method: read again eight days later.
    let path = recorded("week-forgets");
    let mut week = Week::default();
    read(&mut week, &path, FIRST + HOUR + 300);

    read(&mut week, &path, FIRST + 8 * DAY);

    assert!(week.recorded().is_empty());
    assert!(!week.holds(FIRST));
}

#[test]
fn a_day_is_read_before_the_days_before_it() {
    // Goal: the day shows without a wait for the week. Method: read the last day of a week.
    let path = recorded("week-day-first");
    let mut week = Week::default();

    read(&mut week, &path, FIRST + 300);

    assert!(week.reaches(FIRST + 300 - DAY));
    assert!(!week.reaches(FIRST + 300 - 2 * DAY));
    assert_eq!(hours_of(&(FIRST..FIRST)).count(), 0);
}

#[test]
fn a_minute_the_mac_slept_through_counts_for_the_seconds_it_was_awake() {
    // Goal: two busy seconds of a minute the Mac slept through are no minute of hard work, for the
    // whole Mac or for an App, and a warning in them is still told.
    // Method: record an hour of a Mac at rest but for ten such minutes, and one whole busy minute.
    let mut made = rested(0..60);
    made.whole(|hour| &mut hour.processor, 20..30, 90.0);
    made.app(Did::Processor, "Steady", 20..30, 90.0);
    made.whole(|hour| &mut hour.memory_pressure, 20..21, 2.0);
    made.held(20..30, 2);
    made.whole(|hour| &mut hour.processor, 40..41, 90.0);
    made.app(Did::Processor, "Steady", 40..41, 90.0);
    let week = made.week();

    let range = minutes(0..60);
    let worked = stretches(&week.line(|hour| &hour.processor), &range, WORKED);
    let did = week.did(Did::Processor, &range);
    let warned = stretches(
        &week.line_of_states(|hour| &hour.memory_pressure),
        &range,
        PRESSED,
    );

    assert_eq!(worked, [minutes(40..41)]);
    // Twenty seconds and a minute of 90%, over fifty minutes and those twenty seconds.
    assert_eq!(did, [(app("Steady"), 90.0 * 80.0 / 3_020.0)]);
    assert_eq!(warned, [minutes(20..21)]);
}
