//! A model-based test of the recording's lifecycle (docs/recording-format.md, Sealing,
//! Recovery, Retention and Which file a reader takes): from fixed seeds it drives ticks, seal
//! passes, builds that run on over several passes, clock steps forward and back, sleeps, reboots,
//! crashes between each step of a seal or a build and in the middle of a record, changes of the
//! retention period, and readers whose listings a seal falls between, and after each it checks
//! the recording against a model of the seconds the process wrote and of the retention clock,
//! which it works out from the Mac's clocks itself:
//! - the process's retention clock is the model's;
//! - a reader takes no second twice, and none that was never written;
//! - a reader takes every second written in the newest day the period still keeps, and each older
//!   one it keeps as itself or in its hour's file, which leaves nothing out;
//! - after a pass, the oldest day directory keeps no file the period no longer keeps, and no
//!   closed open file of the run is left past the pass's bound;
//! - once the hours and days have ended, each with files has its hour or day file, which holds
//!   every minute or hour of its period that has a file, but for an hour file that is all that is
//!   left of a minute, which stays as it is.
//!
//! A crash comes at a chosen step, the steps no crash has come at yet first, and the test
//! asserts that a crash came at every step.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::harness::{
    Mac, Named, OpenListing, Process, SECOND_NS, extension, files, names, open_listing, period_set,
    read_after, read_seconds, recording_path, second_at,
};
use super::held_build::{Builds, HeldBuild, Hold};
use super::{Build, Crash, Failure, SEALS_PER_PASS_MAX, Step, no_steps};
use crate::directory::tests::Scratch;
use crate::names::{FileName, name_parse};
use crate::period::{LeftOut, Period, PeriodFile};
use crate::second::Second;

/// How long every second is kept, under any longer period.
const DAY: u64 = 86_400;
/// The longest retention period, which the settle sets so nothing expires while it waits.
const PERIOD_LONGEST: u64 = 10 * 366 * 86_400;

/// Every step a crash can come at, in the order of `step_index`.
const STEPS: [Step; 11] = [
    Step::MinuteWritten,
    Step::MinuteRenamed,
    Step::MinuteDirectorySynced,
    Step::OpenDeleted,
    Step::PeriodWritten(Period::Hour),
    Step::PeriodRenamed(Period::Hour),
    Step::PeriodReplacedDeleted(Period::Hour),
    Step::PeriodWritten(Period::Day),
    Step::PeriodRenamed(Period::Day),
    Step::PeriodReplacedDeleted(Period::Day),
    Step::RetentionDeleted,
];

/// The place of `step` in `STEPS`, through a match a new step fails to compile without.
fn step_index(step: Step) -> usize {
    let period = |period: Period| match period {
        Period::Hour => 0,
        Period::Day => 3,
    };
    match step {
        Step::MinuteWritten => 0,
        Step::MinuteRenamed => 1,
        Step::MinuteDirectorySynced => 2,
        Step::OpenDeleted => 3,
        Step::PeriodWritten(kind) => 4 + period(kind),
        Step::PeriodRenamed(kind) => 5 + period(kind),
        Step::PeriodReplacedDeleted(kind) => 6 + period(kind),
        Step::RetentionDeleted => 10,
    }
}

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

/// The retention clock counts the time observed in each boot, including sleep.
#[derive(Clone, Copy, Debug)]
struct ModelClock {
    progress_ns: u64,
    at: Mac,
}

impl ModelClock {
    fn advanced(self, now: &Mac) -> Self {
        let already_counted = if now.boot == self.at.boot {
            self.at.continuous_ns
        } else {
            0
        };
        Self {
            progress_ns: self.progress_ns + (now.continuous_ns - already_counted),
            at: *now,
        }
    }

    fn stamp(self) -> u64 {
        self.progress_ns / SECOND_NS
    }
}

/// What the model knows of the recording: every second appended, with its place on the
/// retention clock, the period, the latest place any pass may have deleted below, since a
/// period made longer brings back nothing a shorter one deleted, the last published clock,
/// and the running process's clock and retention offset.
struct Model {
    written: BTreeMap<Named, ModelClock>,
    period: u64,
    deleted_below: u64,
    saved: Option<ModelClock>,
    live: Option<ModelClock>,
    offset_ns: i64,
}

impl Model {
    /// The running process's clock, as of its last pass or its start.
    fn clock(&self) -> ModelClock {
        self.live.unwrap()
    }
}

/// The process the test drives, and what it is between two operations.
struct Driven {
    path: std::path::PathBuf,
    mac: Mac,
    process: Option<Process<HeldBuild>>,
    /// Which build runs on for now.
    hold: Hold,
    runs: u8,
    tick: u64,
    model: Model,
    choices: Choices,
    /// The steps a crash has come at, across seeds, by `step_index`.
    crashed: [bool; STEPS.len()],
    log: Vec<String>,
}

impl Driven {
    fn new(scratch: &Scratch, seed: u64, crashed: [bool; STEPS.len()]) -> Self {
        let mut mac = Mac::booted_at(START - 60);
        mac.wall_ns = START * SECOND_NS;
        Self {
            path: recording_path(&scratch.0),
            mac,
            process: None,
            hold: Hold::default(),
            runs: 0,
            tick: 0,
            model: Model {
                written: BTreeMap::new(),
                period: 86_400,
                deleted_below: 0,
                saved: None,
                live: None,
                offset_ns: 0,
            },
            choices: Choices(seed),
            crashed,
            log: vec![format!("seed {seed:#x}")],
        }
    }

    /// Starts a process where none runs, as many times as crashes during its recovery take.
    fn running(&mut self) -> &mut Process<HeldBuild> {
        for _start in 0..16 {
            if self.process.is_some() {
                break;
            }
            self.runs += 1;
            let run = [self.runs; 16];
            let target = self.crash_target();
            self.hold_choose();
            let mut crashed_at = None;
            let mut steps = |step: Step| crash_hook(step, target, &mut crashed_at);
            let builder = HeldBuild::new(&self.hold);
            let started =
                Process::start_with_builder(&self.path, &self.mac, run, builder, &mut steps);
            self.model.live = Some(self.clock_at_start());
            // Startup publishes after recovering the open parts, before building summaries.
            if started.is_ok()
                || matches!(
                    crashed_at,
                    Some(
                        Step::PeriodWritten(_)
                            | Step::PeriodRenamed(_)
                            | Step::PeriodReplacedDeleted(_)
                    )
                )
            {
                self.published();
            }
            match started {
                Ok(process) => {
                    let clock = self.model.clock();
                    self.model.offset_ns = i64::try_from(clock.progress_ns).unwrap()
                        - i64::try_from(self.mac.continuous_ns).unwrap();
                    self.tick = 0;
                    self.log.push(format!("start run {}", self.runs));
                    self.process = Some(process);
                    self.clock_check();
                }
                Err(Failure::Crash) => {
                    let step = crashed_at.unwrap();
                    self.crashed[step_index(step)] = true;
                    self.log
                        .push(format!("crash in start of run {} at {step:?}", self.runs));
                }
                Err(Failure::Io(error)) => panic!("{error}\n{}", self.log.join("\n")),
            }
        }
        self.process.as_mut().unwrap()
    }

    /// The last saved clock and the recorded seconds both establish elapsed time,
    /// even if a crash happened between the last seal and the clock write.
    fn clock_at_start(&self) -> ModelClock {
        let saved = self
            .model
            .saved
            .map(|clock| clock.advanced(&self.mac).progress_ns);
        let measured = self
            .model
            .written
            .values()
            .map(|tick| tick.advanced(&self.mac).progress_ns)
            .max();
        ModelClock {
            progress_ns: saved.max(measured).unwrap_or(self.mac.wall_ns),
            at: self.mac,
        }
    }

    fn clock_check(&self) {
        let process = self.process.as_ref().unwrap();
        assert_eq!(
            process.sealer.clock().stamp(),
            self.model.clock().stamp(),
            "the process's clock is not the model's\n{}",
            self.log.join("\n")
        );
    }

    /// A successful recovery or pass must make the model's cutoff visible to readers.
    fn published(&mut self) {
        let clock = self.model.clock();
        assert_eq!(
            crate::read::retained_window(&self.path).unwrap(),
            Some((
                self.model.period,
                clock.stamp().saturating_sub(self.model.period)
            )),
            "the reader's cutoff is not the model's\n{}",
            self.log.join("\n")
        );
        self.model.saved = Some(clock);
    }

    /// The step a crash comes at, none for most passes and starts, and a step no crash has come
    /// at yet where one is left.
    fn crash_target(&mut self) -> Option<Step> {
        if self.choices.below(3) != 0 {
            return None;
        }
        let left: Vec<Step> = STEPS
            .into_iter()
            .filter(|step| !self.crashed[step_index(*step)])
            .collect();
        let from = if left.is_empty() { &STEPS[..] } else { &left };
        let index =
            usize::try_from(self.choices.below(u64::try_from(from.len()).unwrap())).unwrap();
        Some(from[index])
    }

    /// Holds the builds of hours, of days or of neither from now on.
    fn hold_choose(&mut self) {
        let builds = [
            Builds::End,
            Builds::RunOn(Period::Hour),
            Builds::RunOn(Period::Day),
        ];
        let index = usize::try_from(self.choices.below(3)).unwrap();
        self.hold.set(builds[index]);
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
            let place = place_of(self.model.offset_ns, mac.continuous_ns);
            self.model.written.insert(
                named,
                ModelClock {
                    progress_ns: place * SECOND_NS,
                    at: mac,
                },
            );
            self.tick += 1;
            self.mac.wait(spacing);
        }
        self.log.push(format!("ticks {count}"));
    }

    /// A pass, which a crash may stop at a step, and a reader may list `open/` before one step
    /// and the day directories after it.
    fn pass(&mut self) {
        let target = self.crash_target();
        self.hold_choose();
        let read_at = self.choices.below(14) + 1;
        let mac = self.mac;
        let path = self.path.clone();
        self.model.live = Some(self.model.clock().advanced(&mac));
        let clock = self.model.clock().stamp();
        let closed_before = closed_count(self.process.as_ref().unwrap());
        let model = &self.model;
        let log = &self.log;
        let process = self.process.as_mut().unwrap();
        let mut count = 0;
        let mut listing: Option<OpenListing> = None;
        let mut crashed_at = None;
        let mut steps = |step: Step| {
            count += 1;
            if count == read_at {
                listing = Some(open_listing(&path));
            } else if let Some(opens) = listing.take() {
                let expired = |stamp: u64| stamp + model.period < clock;
                if let Some(read) = read_after(&path, &opens, &expired) {
                    let context = format!("a read across {step:?}\n{}", log.join("\n"));
                    check_read((&read, &summarized(&path)), model, clock, &context);
                }
            }
            crash_hook(step, target, &mut crashed_at)
        };
        let passed = process.sealer.pass(&mac.reading(), &mut steps);
        let cutoff = clock.saturating_sub(self.model.period);
        self.model.deleted_below = self.model.deleted_below.max(cutoff);
        if passed.is_err() {
            let step = crashed_at.unwrap();
            // A pass publishes its cutoff before it deletes or builds anything.
            if step_index(step) >= step_index(Step::PeriodWritten(Period::Hour)) {
                self.published();
            }
            self.crashed[step_index(step)] = true;
            self.log.push(format!("crash in pass at {step:?}"));
            self.process = None;
        } else {
            self.published();
            self.log.push("pass".to_owned());
            self.clock_check();
            self.passed_check(closed_before);
        }
    }

    /// Checks what a whole pass leaves: no file of the oldest day directory that the period no
    /// longer keeps, and of the run's closed open files only those past the pass's bound.
    fn passed_check(&self, closed_before: usize) {
        let context = self.log.join("\n");
        let clock = self.model.clock().stamp();
        if let Some(oldest) = day_directories(&self.path).first() {
            for name in names(&self.path.join(oldest)) {
                if let Some(stamp) = stamp_of_name(oldest, &name) {
                    assert!(
                        stamp + self.model.period >= clock,
                        "{oldest}/{name} expired at {clock} but kept\n{context}"
                    );
                }
            }
        }
        let closed = closed_count(self.process.as_ref().unwrap());
        assert_eq!(
            closed,
            closed_before.saturating_sub(usize::try_from(SEALS_PER_PASS_MAX).unwrap()),
            "closed open files of the run left after a pass\n{context}"
        );
    }

    /// Checks the recording as a reader takes it now.
    fn check(&mut self) {
        if self.process.is_none() {
            return;
        }
        let clock = self.model.clock().stamp();
        let period = self.model.period;
        let read = read_seconds(&self.path, &|stamp| stamp + period < clock);
        let read = (&read, &summarized(&self.path));
        check_read(read, &self.model, clock, &self.log.join("\n"));
    }

    /// Sets the longest period, so nothing expires on the way, and starts the process again,
    /// since a start looks for every ended hour and day the period keeps and a running process
    /// only for those that end or gain a minute file; lets the current hour and day end, passes
    /// until no build is pending, then checks the hour and day files.
    fn settle(&mut self) {
        self.model.period = PERIOD_LONGEST;
        period_set(&self.path, PERIOD_LONGEST);
        self.process = None;
        self.log
            .push("settle: the longest period, and a start".to_owned());
        self.running();
        self.process.as_mut().unwrap().appender.close();
        let wall_seconds = self.mac.wall_ns / SECOND_NS;
        self.mac.wait(86_400 - wall_seconds % 86_400 + 3_600);
        self.log.push("settle past the day's end".to_owned());
        for left in (0..120).rev() {
            self.hold_choose();
            if left < 60 {
                self.hold.set(Builds::End);
            }
            let mac = self.mac;
            self.model.live = Some(self.model.clock().advanced(&mac));
            let process = self.process.as_mut().unwrap();
            process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
            self.published();
            self.mac.wait(60);
        }
        check_periods(&self.path, &self.log.join("\n"));
    }
}

/// The crash hook of a pass or a start: stops it at the first step that is `target`.
fn crash_hook(
    step: Step,
    target: Option<Step>,
    crashed_at: &mut Option<Step>,
) -> Result<(), Crash> {
    if Some(step) == target {
        *crashed_at = Some(step);
        return Err(Crash);
    }
    Ok(())
}

/// A second's place on the retention clock, in whole seconds: its run's offset plus its
/// continuous clock.
fn place_of(offset_ns: i64, continuous_ns: u64) -> u64 {
    u64::try_from(offset_ns + i64::try_from(continuous_ns).unwrap()).unwrap() / SECOND_NS
}

/// The stamp of a minute, hour or day file's name, none for any other name.
fn stamp_of_name(date: &str, name: &str) -> Option<u64> {
    match name_parse(date, name) {
        Ok(
            FileName::Minute { stamp, .. }
            | FileName::Hour { stamp, .. }
            | FileName::Day { stamp, .. },
        ) => Some(stamp),
        _ => None,
    }
}

/// The day directories of the recording at `path`, oldest first.
fn day_directories(path: &Path) -> Vec<String> {
    let mut days: Vec<String> = names(path)
        .into_iter()
        .filter(|name| crate::names::day_of_date(name).is_ok())
        .collect();
    days.sort();
    days
}

/// The open files of `process`'s run below the one it appends to, which it has closed.
fn closed_count(process: &Process<impl Build>) -> usize {
    let parts: Vec<u32> = names(&process.recording.path().join("open"))
        .iter()
        .filter_map(|name| match name_parse("open", name) {
            Ok(FileName::Open { run, part, .. }) if run == process.run => Some(part),
            _ => None,
        })
        .collect();
    let current = parts.iter().max().copied();
    parts.iter().filter(|part| Some(**part) != current).count()
}

/// The part of the file the process appends to now, none before its first second.
fn part_of(process: &Process<impl Build>) -> Option<u32> {
    let open = names(&process.recording.path().join("open"));
    open.iter()
        .filter_map(|name| match name_parse("open", name) {
            Ok(FileName::Open { run, part, .. }) if run == process.run => Some(part),
            _ => None,
        })
        .max()
}

/// The seconds the hour files of the recording at `path` that left nothing out were made from.
fn summarized(path: &Path) -> BTreeSet<Named> {
    let mut seconds = BTreeSet::new();
    for (date, name) in files(path) {
        if !matches!(name_parse(&date, &name), Ok(FileName::Hour { .. })) {
            continue;
        }
        let file = std::fs::File::open(path.join(date).join(name)).unwrap();
        let mut hour = PeriodFile::read(&file, Period::Hour).unwrap();
        if hour.header().left_out != LeftOut::default() {
            continue;
        }
        let mut sources = Vec::new();
        hour.sources(&file, &mut sources).unwrap();
        for source in sources {
            let ticks = (0..source.count).map(|place| source.tick + place);
            seconds.extend(ticks.map(|tick| (source.run, source.part, tick)));
        }
    }
    seconds
}

/// Checks that `read` holds no second twice, none never written, and every second written whose
/// place the period keeps at clock `clock`, but for those over a day old that `summarized` holds.
fn check_read(
    (read, summarized): (&BTreeMap<Named, u32>, &BTreeSet<Named>),
    model: &Model,
    clock: u64,
    context: &str,
) {
    for (named, &count) in read {
        assert_eq!(count, 1, "{named:?} read {count} times\n{context}");
        assert!(
            model.written.contains_key(named),
            "{named:?} read but never written\n{context}"
        );
    }
    for (named, tick) in &model.written {
        let place = tick.stamp();
        if place + model.period >= clock && place >= model.deleted_below {
            let let_go = place + DAY < clock && summarized.contains(named);
            assert!(
                read.contains_key(named) || let_go,
                "{named:?} written at {place}, kept at {clock}, but not read\n{context}"
            );
        }
    }
}

/// Checks, once every hour and day with files has ended, that each has its hour or day file,
/// that each hour file holds every minute of its hour that has a minute file, unless it is all that
/// is left of another, and that each day file holds every hour of its day that has an hour file,
/// taking the newer of two.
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
    for hour in minutes.keys() {
        assert!(
            hours.contains_key(hour),
            "hour {hour} has minute files and no hour file\n{context}"
        );
    }
    for day in hours.keys().map(|hour| hour / 24) {
        assert!(
            days.contains_key(&day),
            "day {day} has hour files and no day file\n{context}"
        );
    }
    for (hour, (_, date, name)) in &hours {
        let places = places_of(path, date, name, Period::Hour);
        let present = minutes.get(hour).copied().unwrap_or(0);
        let alone = places & !present != 0;
        assert!(
            alone || present & !places == 0,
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
fn tear(path: &Path, process: &Process<impl Build>) {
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

/// Drives a recording through `operations` operations from `seed`, and gives back the steps a
/// crash has come at, `crashed` and this seed's.
fn drive(seed: u64, operations: u64, crashed: [bool; STEPS.len()]) -> [bool; STEPS.len()] {
    let scratch = Scratch::new("model");
    let mut driven = Driven::new(&scratch, seed, crashed);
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
                let day = DAY * u64::from(driven.choices.below(4) == 0);
                let seconds = day + 60 + driven.choices.below(5_400);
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
                    [600, 3_600, DAY, 3 * DAY][usize::try_from(driven.choices.below(4)).unwrap()];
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
    driven.crashed
}

#[test]
fn no_second_is_lost_duplicated_or_read_twice_through_steps_reboots_and_crashes() {
    // Goal: whatever the clocks and crashes do, the retention clock is the one the spec states,
    // a reader takes every second the period keeps once, a pass seals and deletes what it
    // should, and each ended hour and day with files has its file, holding every period of it
    // that has a file.
    // Method: drive the recording through 300 operations from each of eight fixed seeds,
    // crashing at each step in turn, checking it after many, and settle it at the end; then
    // check that a crash came at every step.
    let mut crashed = [false; STEPS.len()];
    for seed in 1..=8_u64 {
        crashed = drive(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15), 300, crashed);
    }

    let missed: Vec<Step> = STEPS
        .into_iter()
        .filter(|step| !crashed[step_index(*step)])
        .collect();
    assert!(missed.is_empty(), "no crash came at {missed:?}");
}

#[test]
fn minutes_of_one_second_parts_never_grow_the_backlog_of_closed_files() {
    // Goal: a pass seals as many parts as can close in the minute between two passes, the most
    // a part holding at least one second allows, so no load leaves the seals behind
    // (docs/recording-format.md, Which thread seals, Why 61).
    // Method: for three minutes, append sixty seconds each a second earlier on the wall than
    // the one before, so each opens a part of its own, and pass after each minute; count the
    // run's closed open files after each pass.
    let scratch = Scratch::new("one-second-parts");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let mut closed_after = Vec::new();

    for minute in 0..3_u64 {
        for offset in 0..60 {
            second_at(&mut second, &mac, minute * 60 + offset, 2);
            process.append(&second);
            mac.wait(1);
            mac.step_wall(-2);
        }
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        closed_after.push(closed_count(&process));
    }

    assert_eq!(closed_after, [0, 0, 0]);
}

#[test]
fn a_backlog_of_closed_files_drains_by_one_a_pass() {
    // Goal: a pass seals one more part than a minute can close, so a backlog, such as one a
    // full disk left, shrinks by one each pass rather than stay (docs/recording-format.md,
    // Which thread seals, Why 61).
    // Method: append two minutes of one-second parts with no pass between them, then three more
    // minutes with a pass after each, and count the run's closed open files after each pass.
    let scratch = Scratch::new("backlog-drains");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let mut closed_after = Vec::new();
    let mut one_second_parts = |process: &mut Process, mac: &mut Mac, minute: u64| {
        for offset in 0..60 {
            second_at(&mut second, mac, minute * 60 + offset, 2);
            process.append(&second);
            mac.wait(1);
            mac.step_wall(-2);
        }
    };
    one_second_parts(&mut process, &mut mac, 0);
    one_second_parts(&mut process, &mut mac, 1);

    for minute in 2..5_u64 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        closed_after.push(closed_count(&process));
        one_second_parts(&mut process, &mut mac, minute);
    }

    assert_eq!(closed_after, [58, 57, 56]);
}
