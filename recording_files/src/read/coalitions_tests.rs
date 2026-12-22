//! A coalition none of whose processes macOS let the collector read, whose totals count for the
//! App of its program.
use std::ops::Range;
use std::path::{Path, PathBuf};

use model::programs::Program;

use super::apps_tests::{CPU, MINUTE, MORNING, STEADY, holds, keys};
use super::{Evidence, OwnerReading, Points, RankedOwners, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::machine::code;
use crate::names::FileName;
use crate::second::{
    Absence, Attribution, COALITION_CPU_NS, COALITION_READINGS, MachineValue, PROCESS_READINGS,
    PROGRAM_UNREAD, ProcessIdentity, RESIDENT_BYTES, Second, SecondCoalition, SecondProcess,
    Series, USER_NS, Usage,
};

pub(super) const HOUR: u64 = 60 * MINUTE;
/// 2026-12-02 at 00:00 UTC.
pub(super) const MIDNIGHT: u64 = MORNING + 14 * HOUR;
/// The seconds of a recording before midnight, and after it.
pub(super) const SECONDS_BEFORE: u64 = 90;
const SECONDS_AFTER: u64 = 100;
/// Resident memory, as an index into `MEASURES`.
pub(super) const RESIDENT: usize = 1;
/// The program every tick reads the process of, and the one macOS lets no tick read.
const STEADY_PROGRAM: u32 = 0;
pub(super) const WINDOW_SERVER_PROGRAM: u32 = 1;
/// The processes macOS refuses each tick, those of the coalition and one more.
pub(super) const PROCESSES_REFUSED: u64 = 3;
const WINDOW_SERVER: &str = "WindowServer";
const STEADY_NS: i64 = 300_000_000;
const WINDOW_SERVER_NS: i64 = 500_000_000;

#[test]
fn its_cpu_counts_for_its_program_s_app_in_an_open_minute() {
    // Goal: the newest seconds show WindowServer with the CPU its coalition used.
    // Method: record 190 seconds, seal none, and read the open files.
    let scratch = Scratch::new("coalition-open");
    let (path, _process) = recorded(&scratch, WINDOW_SERVER_PROGRAM, |_| {});

    let apps = apps_of(&path, Level::Second, CPU);

    check_cpu(&apps);
}

#[test]
fn its_cpu_counts_for_its_program_s_app_in_a_sealed_minute_s_seconds() {
    // Goal: sealing a minute keeps the coalition's CPU in its App.
    // Method: read the sealed minute at one second a reading.
    check_cpu(&sealed_apps("coalition-seconds", Level::Second, CPU));
}

#[test]
fn its_cpu_counts_for_its_program_s_app_over_ten_seconds() {
    // Goal: the older readings of a chart keep the coalition's CPU in its App.
    // Method: read the sealed files at ten seconds a reading.
    check_cpu(&sealed_apps("coalition-ten", Level::TenSeconds, CPU));
}

#[test]
fn its_cpu_counts_for_its_program_s_app_over_a_minute() {
    // Goal: a chart of some hours keeps the coalition's CPU in its App.
    // Method: read the sealed files at one minute a reading.
    check_cpu(&sealed_apps("coalition-minute", Level::Minute, CPU));
}

#[test]
fn its_cpu_counts_for_its_program_s_app_over_ten_minutes() {
    // Goal: a chart of some days keeps the coalition's CPU in its App.
    // Method: read the sealed files at ten minutes a reading.
    check_cpu(&sealed_apps(
        "coalition-ten-minutes",
        Level::TenMinutes,
        CPU,
    ));
}

#[test]
fn its_cpu_counts_for_its_program_s_app_over_an_hour() {
    // Goal: the widest readings keep the coalition's CPU in its App.
    // Method: read the sealed files at one hour a reading.
    check_cpu(&sealed_apps("coalition-hour", Level::Hour, CPU));
}

#[test]
fn its_app_has_no_memory_reading_in_an_open_minute() {
    // Goal: macOS gives a coalition no memory total, so its App reads no memory and the memory
    // chart counts its processes as unread once.
    // Method: record 190 seconds, seal none, and read the open files.
    let scratch = Scratch::new("coalition-memory-open");
    let (path, _process) = recorded(&scratch, WINDOW_SERVER_PROGRAM, |_| {});

    check_memory(&apps_of(&path, Level::Second, RESIDENT));
}

#[test]
fn its_app_has_no_memory_reading_in_a_sealed_minute_s_seconds() {
    // Goal: sealing a minute gives the App no memory and counts its processes as unread once.
    // Method: read the sealed minute at one second a reading.
    check_memory(&sealed_apps(
        "coalition-memory-seconds",
        Level::Second,
        RESIDENT,
    ));
}

#[test]
fn its_app_has_no_memory_reading_over_ten_seconds() {
    // Goal: the older readings of a memory chart never count the App's memory as zero.
    // Method: read the sealed files at ten seconds a reading.
    check_memory(&sealed_apps(
        "coalition-memory-ten",
        Level::TenSeconds,
        RESIDENT,
    ));
}

#[test]
fn its_app_has_no_memory_reading_over_an_hour() {
    // Goal: the widest readings give the App no memory and never count it as zero.
    // Method: read the sealed files at one hour a reading.
    check_memory(&sealed_apps("coalition-memory-hour", Level::Hour, RESIDENT));
}

#[test]
fn a_coalition_with_no_program_counts_for_no_app() {
    // Goal: a coalition whose processes were read adds nothing, since they count already.
    // Method: record the coalition without a program and read the sealed day.
    let scratch = Scratch::new("coalition-unnamed");
    let (path, _process) = sealed(&scratch, PROGRAM_UNREAD, |_| {});

    let apps = apps_of(&path, Level::Second, CPU);

    assert_eq!(keys(&apps), [STEADY]);
    assert_eq!(apps.evidence().measured, SECONDS_BEFORE);
}

#[test]
fn a_coalition_adds_to_the_processes_of_its_program_s_app() {
    // Goal: an App of some processes that were read and a coalition that was not reads their sum.
    // Method: give the coalition Steady's program and read Steady's group.
    let scratch = Scratch::new("coalition-beside");
    let (path, _process) = sealed(&scratch, STEADY_PROGRAM, |_| {});
    let mut points = Points::new(&[]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);

    Reader::new()
        .read_at(&path, MIDNIGHT - HOUR..MIDNIGHT, Level::Second, &mut points)
        .unwrap();

    let groups = points.ranked_groups(CPU).unwrap();
    assert_eq!(keys(&groups), ["steady"]);
    assert_eq!(
        reading_of(&groups, "steady").sum,
        (STEADY_NS + WINDOW_SERVER_NS) * i64::try_from(SECONDS_BEFORE).unwrap()
    );
}

#[test]
fn a_refused_total_is_a_refused_member_of_its_app() {
    // Goal: an App whose coalition macOS refused reads as refused, never as idle.
    // Method: refuse the coalition's CPU total and read the sealed day at the hour level.
    let scratch = Scratch::new("coalition-refused");
    let (path, _process) = sealed(&scratch, WINDOW_SERVER_PROGRAM, |usage| {
        usage.withhold(COALITION_CPU_NS, Absence::Refused);
    });

    let apps = apps_of(&path, Level::Hour, CPU);

    assert_eq!(
        apps.evidence(),
        Evidence {
            measured: SECONDS_BEFORE,
            missing: 0,
            refused: (1 + PROCESSES_REFUSED) * SECONDS_BEFORE,
            dropped: 0,
        }
    );
}

/// The Apps under measure `measure` at level `level` of a recording whose last seconds a seal
/// left open and whose earlier ones it built into a minute, an hour and a day file.
fn sealed_apps(name: &str, level: Level, measure: usize) -> RankedOwners {
    let scratch = Scratch::new(name);
    let (path, _process) = sealed(&scratch, WINDOW_SERVER_PROGRAM, |_| {});
    apps_of(&path, level, measure)
}

/// Checks that `apps` give each second before midnight the process's CPU for Steady and the
/// coalition's for `WindowServer`.
fn check_cpu(apps: &RankedOwners) {
    let seconds = i64::try_from(SECONDS_BEFORE).unwrap();
    assert_eq!(keys(apps), [WINDOW_SERVER, STEADY]);
    assert_eq!(
        reading_of(apps, WINDOW_SERVER).sum,
        WINDOW_SERVER_NS * seconds
    );
    assert_eq!(reading_of(apps, STEADY).sum, STEADY_NS * seconds);
    assert_eq!(
        apps.evidence(),
        Evidence {
            measured: 2 * SECONDS_BEFORE,
            missing: 0,
            refused: PROCESSES_REFUSED * SECONDS_BEFORE,
            dropped: 0,
        }
    );
}

/// Checks that `apps` give memory to Steady alone and count each refused process once.
fn check_memory(apps: &RankedOwners) {
    assert_eq!(keys(apps), [STEADY]);
    assert_eq!(
        apps.evidence(),
        Evidence {
            measured: SECONDS_BEFORE,
            missing: 0,
            refused: PROCESSES_REFUSED * SECONDS_BEFORE,
            dropped: 0,
        }
    );
}

/// A recording of one process of Steady's beside coalition 395, whose totals `withhold` changes
/// and count for program `program`, each second from `SECONDS_BEFORE` before midnight.
pub(super) fn recorded(
    scratch: &Scratch,
    program: u32,
    withhold: impl Fn(&mut Usage<COALITION_READINGS>),
) -> (PathBuf, (Process, Mac)) {
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MIDNIGHT - SECONDS_BEFORE - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=SECONDS_BEFORE + SECONDS_AFTER {
        second_at(&mut second, &mac, tick, 0);
        second.processes.push(steady_process());
        second.machine.push(MachineValue {
            series: Series {
                reading: code("processes_refused"),
                instance: 0,
            },
            value: i64::try_from(PROCESSES_REFUSED).unwrap(),
        });
        let mut totals = [0; COALITION_READINGS];
        totals[COALITION_CPU_NS] = WINDOW_SERVER_NS;
        let mut usage = Usage::read(totals);
        withhold(&mut usage);
        second.coalitions.push(SecondCoalition {
            coalition: 395,
            program,
            usage,
        });
        assert_eq!(process.appender.append(&second, programs), Outcome::Written);
        mac.wait(1);
    }
    (path, (process, mac))
}

/// The recording `recorded` makes, sealed so midnight's day has its day file.
pub(super) fn sealed(
    scratch: &Scratch,
    program: u32,
    withhold: impl Fn(&mut Usage<COALITION_READINGS>),
) -> (PathBuf, (Process, Mac)) {
    let (path, (mut process, mac)) = recorded(scratch, program, withhold);
    for _ in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    assert!(holds(&path, |name| matches!(name, FileName::Day { .. })));
    (path, (process, mac))
}

fn steady_process() -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = STEADY_NS;
    values[RESIDENT_BYTES] = 4 << 20;
    SecondProcess {
        identity: ProcessIdentity {
            pid: 100,
            unique_id: 100,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: STEADY_PROGRAM,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

fn programs(program: u32) -> Program<'static> {
    match program {
        STEADY_PROGRAM => Program {
            executable_name: b"steady",
            app_path: Some(STEADY.as_bytes()),
        },
        _ => Program {
            executable_name: WINDOW_SERVER.as_bytes(),
            app_path: None,
        },
    }
}

/// The Apps under measure `measure` of the hour before midnight.
pub(super) fn apps_of(path: &Path, level: Level, measure: usize) -> RankedOwners {
    let seconds: Range<u64> = MIDNIGHT - HOUR..MIDNIGHT;
    let mut points = Points::with_apps(&[], &[measure]);
    Reader::new()
        .read_at(path, seconds, level, &mut points)
        .unwrap();
    points.ranked_apps(measure).unwrap()
}

pub(super) fn reading_of(owners: &RankedOwners, key: &str) -> OwnerReading {
    let owner = owners
        .ranked()
        .iter()
        .find(|owner| owner.key == key.as_bytes())
        .unwrap();
    owners.reading(owner)
}
