//! A model-based test of the recording's lifecycle (docs/recording-format.md, Sealing,
//! Recovery, Retention and Which file a reader takes): from fixed seeds it drives ticks, seal
//! passes, clock steps forward and back, sleeps, reboots, crashes between each step of a seal or
//! a build and in the middle of a record, changes of the retention period, and readers whose
//! listings a seal falls between, and after each it checks the recording against a model of the
//! seconds the process wrote:
//! - a reader takes no second twice, and none that was never written;
//! - a reader takes every second written whose place the period still keeps;
//! - an hour or day file holds every minute or hour of its period that has a file.
use std::collections::BTreeMap;
use std::path::Path;

use super::harness::{
    Mac, Named, OpenListing, Process, SECOND_NS, extension, files, names, open_listing, period_set,
    read_after, read_seconds, recording_path, second_at,
};
use super::{Crash, Failure, Step};
use crate::directory::tests::Scratch;
use crate::names::{FileName, name_parse};
use crate::period::{Period, PeriodFile};
use crate::retention::stamp_of;
use crate::second::Second;

/// 2026-12-01 at 23:20 UTC, so the first hours of a run cross a day.
const START: u64 = 1_796_167_200;

/// A generator of the test's choices, the same for a seed on every run.
struct Choices(u64);

impl Choices {
    fn next(&mut self) -> u64 {
        // xorshift64*.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// What the model knows of the recording: every second appended, with its place on the
/// retention clock, the period, and the latest place any pass may have deleted below, since a
/// period made longer brings back nothing a shorter one deleted.
struct Model {
    written: BTreeMap<Named, u64>,
    period: u64,
    deleted_below: u64,
}

/// The process the test drives, and what it is between two operations.
struct Driven {
    path: std::path::PathBuf,
    mac: Mac,
    process: Option<Process>,
    runs: u8,
    tick: u64,
    offset_ns: i64,
    model: Model,
    choices: Choices,
    log: Vec<String>,
}

impl Driven {
    fn new(scratch: &Scratch, seed: u64) -> Self {
        let mut mac = Mac::booted_at(START - 60);
        mac.wall_ns = START * SECOND_NS;
        Self {
            path: recording_path(&scratch.0),
            mac,
            process: None,
            runs: 0,
            tick: 0,
            offset_ns: 0,
            model: Model {
                written: BTreeMap::new(),
                period: 86_400,
                deleted_below: 0,
            },
            choices: Choices(seed),
            log: Vec::new(),
        }
    }

    /// Starts a process where none runs, as many times as crashes during its recovery take.
    fn running(&mut self) -> &mut Process {
        for _start in 0..16 {
            if self.process.is_some() {
                break;
            }
            self.runs += 1;
            let run = [self.runs; 16];
            let crash_at = self.crash_at();
            let mut count = 0;
            let mut steps = |_step: Step| {
                count += 1;
                if Some(count) == crash_at {
                    return Err(Crash);
                }
                Ok(())
            };
            match Process::start(&self.path, &self.mac, run, &mut steps) {
                Ok(process) => {
                    self.offset_ns = process.sealer.clock().offset_ns();
                    self.tick = 0;
                    self.log.push(format!("start run {}", self.runs));
                    self.process = Some(process);
                }
                Err(Failure::Crash) => self
                    .log
                    .push(format!("crash in start of run {}", self.runs)),
                Err(Failure::Io(error)) => panic!("{error}"),
            }
        }
        self.process.as_mut().unwrap()
    }

    /// The step a crash comes at, none for most passes.
    fn crash_at(&mut self) -> Option<u64> {
        (self.choices.below(3) == 0).then(|| self.choices.below(12) + 1)
    }

    fn ticks(&mut self, count: u64) {
        let mut second = Second::new();
        for _ in 0..count {
            let spacing = 1 + self.choices.below(25);
            self.running();
            let mac = self.mac;
            let tick = self.tick;
            let process = self.process.as_mut().unwrap();
            second_at(&mut second, &mac, tick, 2);
            process.append(&second);
            let named = (process.run, part_of(process).unwrap(), tick);
            let place = stamp_of(self.offset_ns, mac.continuous_ns);
            self.model.written.insert(named, place);
            self.tick += 1;
            self.mac.wait(spacing);
        }
        self.log.push(format!("ticks {count}"));
    }

    /// A pass, which a crash may stop between two steps, and a reader may list `open/` before
    /// one step and the day directories after it.
    fn pass(&mut self) {
        let crash_at = self.crash_at();
        let read_at = self.choices.below(14) + 1;
        let mac = self.mac;
        let path = self.path.clone();
        let model = &self.model;
        let process = self.process.as_mut().unwrap();
        let clock = process.sealer.clock().advanced_to(&mac.reading());
        let mut count = 0;
        let mut listing: Option<OpenListing> = None;
        let mut steps = |_step: Step| {
            count += 1;
            if count == read_at {
                listing = Some(open_listing(&path));
            } else if let Some(opens) = listing.take() {
                let expired = |stamp: u64| stamp + model.period < clock.stamp();
                if let Some(read) = read_after(&path, &opens, &expired) {
                    check_read(&read, model, clock.stamp(), "a read across a seal step");
                }
            }
            if Some(count) == crash_at {
                return Err(Crash);
            }
            Ok(())
        };
        let passed = process.sealer.pass(&mac.reading(), &mut steps);
        let cutoff = clock.stamp().saturating_sub(self.model.period);
        self.model.deleted_below = self.model.deleted_below.max(cutoff);
        if passed.is_err() {
            self.log
                .push(format!("crash in pass at step {}", crash_at.unwrap()));
            self.process = None;
        } else {
            self.log.push("pass".to_owned());
        }
    }

    /// Checks the recording as a reader takes it now.
    fn check(&mut self) {
        let Some(process) = &self.process else {
            return;
        };
        let clock = process.sealer.clock().stamp();
        let period = self.model.period;
        let read = read_seconds(&self.path, &|stamp| stamp + period < clock, &mut || {});
        check_read(&read, &self.model, clock, &self.log.join("\n"));
    }

    /// Passes until no build is pending, then checks the hour and day files.
    fn settle(&mut self) {
        self.running();
        for _ in 0..40 {
            let mac = self.mac;
            let process = self.process.as_mut().unwrap();
            process
                .sealer
                .pass(&mac.reading(), &mut super::no_steps)
                .unwrap();
            let cutoff = process
                .sealer
                .clock()
                .stamp()
                .saturating_sub(self.model.period);
            self.model.deleted_below = self.model.deleted_below.max(cutoff);
        }
        check_periods(&self.path, &self.log.join("\n"));
    }
}

/// The part of the file the process appends to now, none before its first second.
fn part_of(process: &Process) -> Option<u32> {
    let open = names(&process.recording.path().join("open"));
    open.iter()
        .filter_map(|name| match name_parse("open", name) {
            Ok(FileName::Open { run, part, .. }) if run == process.run => Some(part),
            _ => None,
        })
        .max()
}

/// Checks that `read` holds no second twice, none never written, and every second written whose
/// place the period keeps at clock `clock`.
fn check_read(read: &BTreeMap<Named, u32>, model: &Model, clock: u64, context: &str) {
    for (named, &count) in read {
        assert_eq!(count, 1, "{named:?} read {count} times\n{context}");
        assert!(
            model.written.contains_key(named),
            "{named:?} read but never written\n{context}"
        );
    }
    for (named, &place) in &model.written {
        if place + model.period >= clock && place >= model.deleted_below {
            assert!(
                read.contains_key(named),
                "{named:?} written at {place}, kept at {clock}, but not read\n{context}"
            );
        }
    }
}

/// Checks that each hour file holds every minute of its hour that has a minute file, and each
/// day file every hour of its day that has an hour file, taking the newer of two.
fn check_periods(path: &Path, context: &str) {
    let mut minutes: BTreeMap<u64, u64> = BTreeMap::new();
    let mut hours: BTreeMap<u64, (u64, String, String)> = BTreeMap::new();
    let mut days: BTreeMap<u64, (u64, String, String)> = BTreeMap::new();
    for (date, name) in files(path) {
        match name_parse(&date, &name) {
            Ok(FileName::Minute { wall_minute, .. }) => {
                *minutes.entry(wall_minute / 60).or_default() |= 1 << (wall_minute % 60);
            }
            Ok(FileName::Hour { wall_hour, stamp }) => {
                let newest = hours
                    .entry(wall_hour)
                    .or_insert((stamp, date.clone(), name.clone()));
                if stamp >= newest.0 {
                    *newest = (stamp, date, name);
                }
            }
            Ok(FileName::Day { wall_day, stamp }) => {
                let newest = days
                    .entry(wall_day)
                    .or_insert((stamp, date.clone(), name.clone()));
                if stamp >= newest.0 {
                    *newest = (stamp, date, name);
                }
            }
            _ => {}
        }
    }
    for (hour, (_, date, name)) in &hours {
        let places = places_of(path, date, name, Period::Hour);
        let present = minutes.get(hour).copied().unwrap_or(0);
        assert_eq!(
            present & !places,
            0,
            "hour {hour} file {name} holds {places:#x}, minutes {present:#x}\n{context}"
        );
    }
    for (day, (_, date, name)) in &days {
        let places = places_of(path, date, name, Period::Day);
        let present = hours
            .keys()
            .filter(|hour| *hour / 24 == *day)
            .fold(0_u64, |bits, hour| bits | 1 << (hour % 24));
        assert_eq!(
            present & !places,
            0,
            "day {day} file {name} holds {places:#x}, hours {present:#x}\n{context}"
        );
    }
}

fn places_of(path: &Path, date: &str, name: &str, period: Period) -> u64 {
    let file = std::fs::File::open(path.join(date).join(name)).unwrap();
    PeriodFile::read(&file, period).unwrap().header().places
}

/// Tears a record onto the end of the run's open file, as a crash in the middle of a write
/// leaves it.
fn tear(path: &Path, process: &Process) {
    use std::io::Write;
    let Some(part) = part_of(process) else {
        return;
    };
    let name = names(&path.join("open"))
        .into_iter()
        .find(|name| {
            matches!(name_parse("open", name),
                Ok(FileName::Open { run, part: file_part, .. })
                    if run == process.run && file_part == part)
        })
        .unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path.join("open").join(name))
        .unwrap();
    file.write_all(&[0x30, 0, 0, 0, 9, 9, 9, 9, 2]).unwrap();
}

fn drive(seed: u64, operations: u64) {
    let scratch = Scratch::new("model");
    let mut driven = Driven::new(&scratch, seed);
    driven.running();
    for _operation in 0..operations {
        match driven.choices.below(20) {
            0..=6 => {
                let count = 1 + driven.choices.below(12);
                driven.ticks(count);
            }
            7..=10 => {
                driven.running();
                driven.pass();
            }
            11 => {
                let seconds = i64::try_from(driven.choices.below(7_200)).unwrap() - 3_600;
                driven.mac.step_wall(seconds);
                driven.log.push(format!("wall step {seconds} s"));
            }
            12 => {
                let seconds = 60 + driven.choices.below(5_400);
                driven.mac.wait(seconds);
                driven.log.push(format!("sleep {seconds} s"));
            }
            13 => {
                driven.process = None;
                let off = driven.choices.below(3_600);
                driven.mac.reboot(off);
                driven.log.push(format!("reboot after {off} s off"));
            }
            14 => {
                if let Some(process) = &driven.process {
                    tear(&driven.path, process);
                }
                driven.process = None;
                driven.log.push("crash mid-record".to_owned());
            }
            15 => {
                let period =
                    [600, 3_600, 86_400][usize::try_from(driven.choices.below(3)).unwrap()];
                driven.model.period = period;
                period_set(&driven.path, period);
                driven.log.push(format!("period {period} s"));
            }
            _ => {
                driven.running();
                driven.check();
            }
        }
    }
    driven.running();
    driven.check();
    driven.settle();
    let leftovers = names(&driven.path.join("open"))
        .into_iter()
        .filter(|name| extension(name) == "tmp")
        .count();
    assert_eq!(leftovers, 0, "{}", driven.log.join("\n"));
}

#[test]
fn no_second_is_lost_duplicated_or_read_twice_through_steps_reboots_and_crashes() {
    // Goal: whatever the clocks and crashes do, a reader takes every second the period keeps
    // once, and each hour and day file holds every period of it that has a file.
    // Method: drive the recording through 300 operations from each of eight fixed seeds,
    // checking it as a reader after many, and settle it at the end.
    for seed in 1..=8_u64 {
        drive(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15), 300);
    }
}
