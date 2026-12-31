//! Goal: a graph whose range slides draws the same whether its reader reads on from the seconds it
//! holds or reads every second afresh.
//! Method: each test records Apps that come and go, reads a minute on every few seconds while the
//! recording grows, and compares each read with one that a new reader makes of the same files.
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::apps_tests::{
    CPU, MORNING, Ran, STEADY, SURGE, drawn_and_other, keys, programs_run, readings, two_apps,
};
use super::gaps_tests::minute_file_of;
use super::retention_tests::retention_saved;
use super::tests::levels_facts;
use super::{By, OwnerLine, Points, Question, Reader};
use crate::allocator_count::bytes_kept_by;
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::Line;
use crate::machine::{code, detail};
use crate::second::{MachineValue, Second, Series, USER_NS};

/// The step the recorder keeps an App's CPU time to.
const TIME_STEP: u64 = crate::steps::TIME_STEP_NS.cast_unsigned();

const SPAN: u64 = 60;
const STEP: u64 = 5;
/// The most bytes a second of the two Apps takes decoded.
const SECOND_BYTES_MAX: i64 = 2 * 1_024;
/// The first second a Mac booted at `MORNING` records.
const FIRST: u64 = MORNING + 60;

/// A recording that grows, and the minute one reader reads on over it.
struct Watched {
    path: PathBuf,
    mac: Mac,
    process: Option<Process>,
    tick: u64,
    reader: Reader,
    points: Points,
    _scratch: Scratch,
}

impl Watched {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let path = recording_path(&scratch.0);
        let mac = Mac::booted_at(MORNING);
        let facts = levels_facts(b"Super", b"Performance");
        let process = Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps);
        let process = process.unwrap();
        Self {
            path,
            mac,
            process: Some(process),
            tick: 1,
            reader: Reader::new(),
            points: points(),
            _scratch: scratch,
        }
    }

    /// Records `seconds` more, in which Steady runs in all but each fourth and Surge in every
    /// seventh. Each ninth has no reading of the wired memory, and macOS refuses a process in
    /// every fifth.
    fn record(&mut self, seconds: u64) {
        let process = self.process.as_mut().unwrap();
        let mut second = Second::new();
        for tick in self.tick..self.tick + seconds {
            second_at(&mut second, &self.mac, tick, 0);
            let steady = if tick % 4 == 0 {
                Ran::Not
            } else {
                Ran::Using(tick * TIME_STEP)
            };
            let surge = if tick % 7 == 0 {
                Ran::Using(9 * TIME_STEP)
            } else {
                Ran::Not
            };
            programs_run(&mut second, &[USER_NS], [steady, surge]);
            let wired = (tick % 9 > 0).then_some(tick);
            let machine = [
                (code("memory_wired_bytes"), wired),
                (code("processes_refused"), Some(u64::from(tick % 5 == 0))),
                (code("thermal_state"), Some(tick % 4)),
                (detail::TEMPERATURE_COUNT, Some(0)),
                (detail::TEMPERATURE_AGE_NS, Some(tick)),
            ];
            for (reading, value) in machine {
                let series = Series {
                    reading,
                    instance: 0,
                };
                let value = value.map(|value| i64::try_from(value).unwrap());
                second
                    .machine
                    .extend(value.map(|value| MachineValue { series, value }));
            }
            assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
            self.mac.wait(1);
        }
        self.tick += seconds;
    }

    fn seal(&mut self) {
        let reading = self.mac.reading();
        let process = self.process.as_mut().unwrap();
        process.sealer.pass(&reading, &mut no_steps).unwrap();
    }

    /// Ends the run and starts run `run`, on a Mac whose fastest cores have the name `fastest`.
    fn restart(&mut self, run: u8, fastest: &[u8]) {
        // Only one process may hold the recording.
        self.process = None;
        let facts = levels_facts(fastest, b"Performance");
        let steps = &mut no_steps;
        let again = Process::start_with_facts(&self.path, &self.mac, [run; 16], &facts, steps);
        self.process = Some(again.unwrap());
        self.tick = 0;
    }

    /// The minute up to the newest second.
    fn range(&self) -> Range<u64> {
        let end = self.mac.wall_ns / SECOND_NS;
        end - SPAN..end
    }

    fn read_on(&mut self) {
        self.read_on_over(self.range());
    }

    fn read_on_over(&mut self, range: Range<u64>) {
        self.reader
            .read_seconds_onward(&self.path, range, &mut self.points)
            .unwrap();
    }

    fn assert_as_afresh(&self) {
        self.assert_as_afresh_over(self.range());
    }

    fn assert_as_afresh_over(&self, range: Range<u64>) {
        assert_eq!(told(&self.points), told(&afresh(&self.path, range)));
    }
}

#[test]
fn a_minute_read_on_is_the_minute_read_afresh() {
    let mut watched = Watched::new("onward-slides");
    watched.record(SPAN);
    watched.read_on();
    for _ in 0..30 {
        watched.record(STEP);
        watched.seal();
        watched.read_on();
        watched.assert_as_afresh();
        let first = watched.range().start;
        assert!(watched.points.owners.iter().all(|file| file.reaches(first)));
    }
}

#[test]
fn reading_on_ranks_only_the_new_seconds_and_opens_no_file_of_those_held() {
    let mut watched = Watched::new("onward-costs");
    watched.record(SPAN);
    watched.read_on();
    watched.record(STEP);
    // The minute held is a minute file from here on, which the reader has not opened yet.
    watched.seal();
    let opened = watched.reader.files_read();
    super::apps::OPEN_ROWS.set(0);

    watched.read_on();

    let steady_ran = 4;
    let surge_ran = 1;
    assert_eq!(super::apps::OPEN_ROWS.get(), steady_ran + surge_ran);
    assert_eq!(watched.reader.files_read(), opened + 1);
}

#[test]
fn a_second_that_two_runs_read_is_whole() {
    // The recorder starts again within a second it had already read, once after a long run and
    // once after a run of that second alone, whose next tick would have the second run's number.
    let mut watched = Watched::new("onward-restart");
    watched.record(SPAN);
    for run in [2, 3] {
        watched.read_on();
        watched.mac.step_wall(-1);
        watched.restart(run, b"Super");
        watched.record(1);
    }
    watched.record(STEP);

    watched.read_on();

    watched.assert_as_afresh();
}

#[test]
fn a_second_the_clock_names_again_is_whole() {
    let mut watched = Watched::new("onward-again");
    watched.record(SPAN);
    watched.read_on();
    watched.mac.step_wall(-1);
    watched.record(STEP);

    watched.read_on();

    watched.assert_as_afresh();
}

#[test]
fn points_that_ask_about_some_of_their_seconds_are_read_afresh() {
    let mut watched = Watched::new("onward-within");
    watched.record(STEP);
    let within = Question::new(By::App, &[CPU]).within(FIRST..FIRST + 1);
    let mut points = Points::new(&[Line::MemoryWired]).asking(within);
    let seconds = FIRST..FIRST + STEP;
    let read = watched
        .reader
        .read_seconds(&watched.path, seconds, &mut points);
    read.unwrap();

    assert_eq!(points.goes_on_from(), None);
}

#[test]
fn a_run_is_told_apart_from_another_mac_only_while_the_minute_holds_both() {
    let mut watched = Watched::new("onward-macs");
    watched.record(STEP);
    watched.restart(2, b"Efficiency");
    watched.record(SPAN - 2 * STEP);
    watched.restart(3, b"Efficiency");
    watched.record(STEP);
    for _ in 0..3 {
        watched.read_on();
        watched.assert_as_afresh();
        watched.record(STEP);
    }
}

#[test]
fn a_longer_minute_takes_the_seconds_before_those_held() {
    let mut watched = Watched::new("onward-longer");
    watched.record(2 * SPAN);
    watched.read_on();
    watched.record(STEP);
    let longer = watched.range().start - SPAN / 2..watched.range().end;

    watched.read_on_over(longer.clone());

    watched.assert_as_afresh_over(longer);
}

#[test]
fn a_minute_hours_after_the_one_held_is_read_alone() {
    let mut watched = Watched::new("onward-hours");
    watched.record(SPAN);
    watched.read_on();
    watched.mac.wait(2 * 60 * SPAN);
    watched.record(SPAN);

    watched.read_on();

    watched.assert_as_afresh();
}

#[test]
fn a_missed_tick_stays_missing() {
    let mut watched = Watched::new("onward-missed");
    watched.record(SPAN);
    watched.read_on();
    watched.mac.wait(2);
    watched.tick += 2;
    watched.record(STEP);

    watched.read_on();

    watched.assert_as_afresh();
}

#[test]
fn a_clock_set_back_reads_the_minute_it_names() {
    let mut watched = Watched::new("onward-back");
    watched.record(2 * SPAN);
    watched.read_on();
    watched.mac.step_wall(-90);
    watched.record(STEP);

    watched.read_on();

    watched.assert_as_afresh();
}

#[test]
fn a_shorter_retention_period_lets_go_of_seconds_held() {
    let mut watched = Watched::new("onward-expired");
    watched.record(2 * SPAN);
    watched.read_on();
    watched.record(STEP);
    let kept_from = watched.range().end - 30;
    retention_saved(&watched.path, b"60", kept_from + 60);

    watched.read_on();

    assert_eq!(watched.points.count(), 30);
    watched.assert_as_afresh();

    // The seconds held from then on are all kept.
    watched.record(STEP);
    super::apps::OPEN_ROWS.set(0);
    watched.read_on();

    assert!(super::apps::OPEN_ROWS.get() <= 2 * usize::try_from(STEP).unwrap());
}

#[test]
fn reading_each_second_of_the_open_minute_keeps_only_those_held() {
    // Goal: a page left open holds the Apps of the seconds it shows, and not those of every second
    // it read before them. Method: read the last few seconds on every second, for half of the open
    // minute, and count the bytes kept, which leaves the rows of the open file themselves.
    let mut watched = Watched::new("onward-each");
    watched.record(2 * STEP);
    let read_on = |watched: &mut Watched| {
        let end = watched.range().end;
        watched.read_on_over(end - STEP..end);
    };
    read_on(&mut watched);

    let kept = bytes_kept_by(|| {
        for _ in 0..SPAN / 2 {
            watched.record(1);
            read_on(&mut watched);
        }
    });

    let rows = i64::try_from(SPAN / 2).unwrap() * SECOND_BYTES_MAX;
    assert!(kept < rows, "{kept} bytes kept");
}

#[test]
fn a_recording_younger_than_its_minute_ranks_the_seconds_it_keeps() {
    let mut watched = Watched::new("onward-young");
    watched.record(SPAN / 2);
    watched.read_on();
    watched.record(STEP);
    retention_saved(&watched.path, b"60", FIRST - STEP + 60);

    watched.read_on();

    watched.assert_as_afresh();
}

#[test]
fn a_new_file_that_fails_its_checks_leaves_a_gap_until_it_reads_whole() {
    let mut watched = Watched::new("onward-new-damaged");
    watched.record(2 * SPAN + STEP);
    watched.seal();
    let minute = watched.range().end / 60 - 1;
    let end = minute * 60;
    let sealed = minute_file_of(&watched.path, minute);
    let intact = watched.path.join("intact");
    std::fs::rename(&sealed, &intact).unwrap();
    let bytes = std::fs::read(&intact).unwrap();
    std::fs::write(&sealed, &bytes[..bytes.len() / 2]).unwrap();
    watched.read_on_over(end - SPAN..end);

    let lost = end - SPAN + STEP..end + STEP;
    watched.read_on_over(lost.clone());
    watched.assert_as_afresh_over(lost.clone());
    assert!(watched.points.incomplete());

    std::fs::rename(&intact, &sealed).unwrap();
    watched.read_on_over(lost.clone());
    watched.assert_as_afresh_over(lost);
    assert!(!watched.points.incomplete());
}

#[test]
fn a_file_that_failed_its_checks_is_read_again() {
    let mut watched = Watched::new("onward-damaged");
    watched.record(SPAN + STEP);
    watched.seal();
    let sealed = minute_file_of(&watched.path, FIRST / 60);
    let intact = watched.path.join("intact");
    std::fs::rename(&sealed, &intact).unwrap();
    let bytes = std::fs::read(&intact).unwrap();
    std::fs::write(&sealed, &bytes[..bytes.len() / 2]).unwrap();
    watched.read_on();
    std::fs::rename(&intact, &sealed).unwrap();
    watched.record(STEP);

    watched.read_on();

    assert_eq!(watched.points.gaps(), []);
    watched.assert_as_afresh();
}

fn points() -> Points {
    Points::with_apps(&[Line::MemoryWired, Line::ThermalState], &[CPU]).with_temperatures()
}

fn afresh(path: &Path, range: Range<u64>) -> Points {
    let mut points = points();
    Reader::new()
        .read_seconds(path, range, &mut points)
        .unwrap();
    points
}

/// All a page draws of `points`.
fn told(points: &Points) -> String {
    let seconds: Vec<_> = (0..points.count())
        .map(|index| {
            let name = points.place(index).name();
            let readings = [Line::MemoryWired, Line::ThermalState]
                .map(|line| (points.value(index, line), points.evidence(index, line)));
            let temperatures = points.temperatures(index);
            (name, readings, temperatures, points.facts_apply_to(&name))
        })
        .collect();
    let first = seconds.first().map_or(FIRST, |(name, ..)| name.wall_second);
    let ranked = [
        points.ranked_apps(CPU).unwrap(),
        points.ranked_apps_in(CPU, first + 7..first + 23).unwrap(),
    ];
    let ranked = ranked.each_ref().map(|ranked| {
        let apps = ranked.ranked().iter();
        let highest: Vec<_> = apps.map(|app| ranked.highest(app)).collect();
        let took = (ranked.seconds(), ranked.elapsed_ns(), ranked.evidence());
        (keys(ranked), readings(ranked), highest, took)
    });
    let drawn = [STEADY, SURGE].map(|app| (KeyKind::Bundle, app.into()));
    let drawn = points.app_points(CPU, &drawn).unwrap();
    let other = (0..drawn.count()).map(|index| drawn.evidence(index, OwnerLine::Other));
    let apps = (drawn_and_other(&drawn), other.collect::<Vec<_>>());
    format!("{seconds:#?} {ranked:#?} {apps:#?} {:#?}", points.gaps())
}
