//! A recording whose processes, coalitions, losses and clock change as a busy Mac's do, so two
//! ways of reading it agree only where both follow every rule.
use std::ops::Range;
use std::path::PathBuf;

use model::programs::Program;

use super::super::apps_tests::{STEADY, SURGE, holds};
use super::super::coalitions_tests::MIDNIGHT;
use crate::convert::{u64_from_usize, usize_from_u64};
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::machine::code;
use crate::names::FileName;
use crate::second::{
    Absence, Attribution, COALITION_FOOTPRINT_BYTES, COALITION_GAUGE_FIRST, COALITION_IDLE_WAKEUPS,
    COALITION_READINGS, FAULTS, FOOTPRINT_BYTES, MachineValue, PROCESS_READINGS, PROGRAM_UNREAD,
    ProcessIdentity, ProgramUnavailable, RESIDENT_BYTES, Second, SecondCoalition, SecondProcess,
    Series, Usage,
};
use crate::steps::{COALITION_STEPS, MEMORY_STEP_BYTES, PROCESS_STEPS};

/// The seconds each of the recording's two runs reads.
const RUN_SECONDS: u64 = 140;
/// The processes `sealed_crowded` starts every second.
pub(super) const CROWD: u32 = 20;
/// The seconds of the recording, enough of them after midnight for a seal to end the day.
pub(super) const RECORDED: Range<u64> = MIDNIGHT - 180..MIDNIGHT + 100;
const _: () = assert!(RECORDED.end - RECORDED.start == 2 * RUN_SECONDS);
/// The tick each run misses, so the tick after it has no change to give.
const TICK_MISSED: u64 = 70;
/// The tick at which the shell of each run starts another program in its process.
const TICK_EXEC: u64 = 50;

const ABSENCES: [Absence; 7] = [
    Absence::Refused,
    Absence::Gone,
    Absence::OtherCreation,
    Absence::NoBaseline,
    Absence::WentBack,
    Absence::Overflow,
    Absence::ExitUnknown,
];

/// The programs of the runs' dictionary, each by its entry.
pub(super) const STEADY_MAIN: u32 = 0;
const STEADY_HELPER: u32 = 1;
pub(super) const SURGE_MAIN: u32 = 2;
const SURGE_NAMED_AS_STEADY: u32 = 3;
const SHELL: u32 = 4;
const TOOL: u32 = 5;
pub(super) const WINDOW_SERVER: u32 = 6;
const SPECK: u32 = 7;
/// How many entries the dictionary has.
pub(super) const PROGRAMS: u32 = 8;

/// The process that starts another program, one that never does, and one whose program is never
/// read.
pub(super) const SHELL_PID: i32 = 600;
pub(super) const STEADY_PID: i32 = 100;
pub(super) const UNREAD_PID: i32 = 400;

/// Values that look random and come out the same on every run.
struct Chance(u64);

impl Chance {
    fn first() -> Self {
        Self(0x9E37_79B9_7F4A_7C15)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }

    fn index(&mut self, count: usize) -> usize {
        usize_from_u64(self.below(u64_from_usize(count)))
    }

    fn one_in(&mut self, count: u64) -> bool {
        self.below(count) == 0
    }

    /// Readings in the steps `steps` a collector keeps them to, of which about one row in six
    /// lacks some.
    fn usage<const READINGS: usize>(&mut self, steps: &[i64; READINGS]) -> Usage<READINGS> {
        let mut usage = Usage::read(std::array::from_fn(|reading| {
            if self.one_in(3) {
                0
            } else {
                i64::try_from(self.below(1_000_000)).unwrap() * steps[reading]
            }
        }));
        if self.one_in(6) {
            for _ in 0..3 {
                let reading = self.index(READINGS);
                let absence = self.index(ABSENCES.len());
                usage.withhold(reading, ABSENCES[absence]);
            }
        }
        usage
    }

    /// A coalition's readings, its counters drawn as a process's are. Its memory comes and goes
    /// with them, and lacks a reading for the one reason a collector gives.
    fn coalition_usage(&mut self) -> Usage<COALITION_READINGS> {
        let steps = std::array::from_fn(|reading| COALITION_STEPS[reading]);
        let counters = self.usage::<COALITION_GAUGE_FIRST>(&steps);
        let mut usage = Usage::read([0; COALITION_READINGS]);
        usage.values[..COALITION_GAUGE_FIRST].copy_from_slice(&counters.values);
        for (reading, absence) in counters.absences.iter().enumerate() {
            if let Some(absence) = absence {
                usage.withhold(reading, *absence);
            }
        }
        let wakeups = counters.values[COALITION_IDLE_WAKEUPS];
        if wakeups == 0 {
            usage.withhold(COALITION_FOOTPRINT_BYTES, Absence::Refused);
        } else {
            usage.values[COALITION_FOOTPRINT_BYTES] = wakeups * MEMORY_STEP_BYTES;
        }
        usage
    }
}

/// The recording at `scratch`, its files still open.
pub(super) fn recorded(scratch: &Scratch) -> (PathBuf, (Process, Mac)) {
    recorded_beside(scratch, |_, _| {})
}

/// That recording, whose seconds also hold what `add` adds at each tick of a run.
fn recorded_beside(
    scratch: &Scratch,
    add: impl Fn(&mut Second, (u8, u64)),
) -> (PathBuf, (Process, Mac)) {
    let path = recording_path(&scratch.0);
    let mut mac = mac_started();
    let mut chance = Chance::first();
    let first = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    run_record(first, &mut mac, &mut chance, |second, tick| {
        add(second, (0, tick));
    });
    // The second run's identity sorts before the first's, as a restart's may.
    let second = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let process = run_record(second, &mut mac, &mut chance, |second, tick| {
        add(second, (1, tick));
    });
    (path, (process, mac))
}

/// Every second the recording holds, as its runs wrote it, handed to `each`.
pub(super) fn written(mut each: impl FnMut(&Second)) {
    let mut mac = mac_started();
    let mut chance = Chance::first();
    let mut second = Second::new();
    for tick in (1..=RUN_SECONDS).chain(1..=RUN_SECONDS) {
        if second_fill(&mut second, &mac, tick, &mut chance) {
            each(&second);
        }
        mac.wait(1);
    }
}

/// The Mac before the first run, a minute after its boot.
fn mac_started() -> Mac {
    Mac::booted_at(RECORDED.start - 60)
}

/// The recording `recorded` makes, sealed until midnight's day has its day file.
pub(super) fn sealed(scratch: &Scratch) -> (PathBuf, (Process, Mac)) {
    seal(recorded(scratch))
}

/// The sealed recording of a Mac that also starts `CROWD` processes every second, each of which
/// exits before the next and holds a page. One of two faulted a page, and macOS gives no faults of
/// the other.
pub(super) fn sealed_crowded(scratch: &Scratch) -> (PathBuf, (Process, Mac)) {
    seal(recorded_beside(scratch, |second, (run, tick)| {
        let before = (u64::from(run) * RUN_SECONDS + tick) * u64::from(CROWD);
        for number in before..before + u64::from(CROWD) {
            let mut readings = [0; PROCESS_READINGS];
            readings[FAULTS] = 1;
            readings[RESIDENT_BYTES] = MEMORY_STEP_BYTES;
            readings[FOOTPRINT_BYTES] = MEMORY_STEP_BYTES;
            let mut usage = Usage::read(readings);
            if number % 2 == 0 {
                usage.withhold(FAULTS, Absence::Gone);
            }
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 10_000 + i32::try_from(number).unwrap(),
                    unique_id: 10_000 + number,
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program: TOOL,
                usage,
                attribution: Attribution::App,
            });
        }
    }))
}

/// The sealed recording of a Mac that also runs a program that does next to nothing.
pub(super) fn sealed_beside_a_speck(scratch: &Scratch) -> (PathBuf, (Process, Mac)) {
    seal(recorded_beside(scratch, |second, _| {
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 700,
                unique_id: 700,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: SPECK,
            usage: Usage::read(PROCESS_STEPS),
            attribution: Attribution::App,
        });
    }))
}

fn seal((path, (mut process, mac)): (PathBuf, (Process, Mac))) -> (PathBuf, (Process, Mac)) {
    for _ in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    assert!(holds(&path, |name| matches!(name, FileName::Day { .. })));
    (path, (process, mac))
}

fn run_record(
    mut process: Process,
    mac: &mut Mac,
    chance: &mut Chance,
    add: impl Fn(&mut Second, u64),
) -> Process {
    let mut second = Second::new();
    for tick in 1..=RUN_SECONDS {
        if second_fill(&mut second, mac, tick, chance) {
            add(&mut second, tick);
            (second.starters).resize(second.processes.len(), PROGRAM_UNREAD);
            assert_eq!(process.appender.append(&second, programs), Outcome::Written);
        }
        mac.wait(1);
    }
    process
}

/// Fills `second` with what tick `tick` of a run reads. False for the tick the run misses.
fn second_fill(second: &mut Second, mac: &Mac, tick: u64, chance: &mut Chance) -> bool {
    if tick == TICK_MISSED {
        return false;
    }
    second_at(second, mac, tick, 0);
    if tick == 1 || tick == TICK_MISSED + 1 {
        second.tick.elapsed_ns = None;
    }
    processes_add(second, tick, chance);
    coalitions_add(second, chance);
    losses_add(second, chance);
    true
}

fn processes_add(second: &mut Second, tick: u64, chance: &mut Chance) {
    let shell = if tick < TICK_EXEC { SHELL } else { TOOL };
    for (pid, program, one_in) in [
        (STEADY_PID, Some(STEADY_MAIN), 1),
        (101, Some(STEADY_HELPER), 1),
        (102, Some(STEADY_HELPER), 3),
        (200, Some(SURGE_MAIN), 4),
        (201, Some(SURGE_NAMED_AS_STEADY), 2),
        (UNREAD_PID, None, 1),
        (401, None, 5),
        (SHELL_PID, Some(shell), 1),
    ] {
        if !chance.one_in(one_in) {
            continue;
        }
        let exec = pid == SHELL_PID && tick == TICK_EXEC;
        second.starters.push(starter_of(pid));
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid,
                unique_id: u64::from(pid.unsigned_abs()),
                pid_version: i32::from(pid == SHELL_PID && tick >= TICK_EXEC),
                start_awake_ns: 0,
            },
            program: program.unwrap_or(PROGRAM_UNREAD),
            usage: chance.usage(&PROCESS_STEPS),
            attribution: match program {
                None => Attribution::ProgramUnread(ProgramUnavailable::Refused),
                Some(_) if exec => Attribution::WithheldAcrossExec,
                Some(_) => Attribution::App,
            },
        });
    }
}

/// The program that started the process of pid `pid`. One App started the shell and what the shell
/// ran, and nothing says who started the processes whose program was not read.
pub(super) fn starter_of(pid: i32) -> u32 {
    match pid {
        STEADY_PID..=102 | SHELL_PID => STEADY_MAIN,
        200 | 201 => SURGE_MAIN,
        _ => PROGRAM_UNREAD,
    }
}

fn coalitions_add(second: &mut Second, chance: &mut Chance) {
    for (coalition, program, one_in) in [
        (395, WINDOW_SERVER, 1),
        (396, PROGRAM_UNREAD, 1),
        (397, STEADY_MAIN, 4),
    ] {
        if chance.one_in(one_in) {
            second.coalitions.push(SecondCoalition {
                coalition,
                program,
                usage: chance.coalition_usage(),
            });
        }
    }
}

fn losses_add(second: &mut Second, chance: &mut Chance) {
    for (reading, one_in) in [
        ("process_rows_left_out", 20),
        ("processes_refused", 1),
        ("processes_gone", 10),
    ] {
        if chance.one_in(one_in) {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(reading),
                    instance: 0,
                },
                value: 2,
            });
        }
    }
    second.machine.sort_by_key(|value| value.series);
}

pub(super) fn programs(program: u32) -> Program<'static> {
    let steady = Some(STEADY.as_bytes());
    let surge = Some(SURGE.as_bytes());
    let (executable_name, app_path): (&[u8], _) = match program {
        STEADY_MAIN => (b"steady", steady),
        STEADY_HELPER => (b"Steady Helper", steady),
        SURGE_MAIN => (b"surge", surge),
        SURGE_NAMED_AS_STEADY => (b"steady", surge),
        SHELL => (b"zsh", None),
        TOOL => (b"tool", None),
        WINDOW_SERVER => (b"WindowServer", None),
        SPECK => (b"speck", None),
        _ => panic!("the recording runs no program {program}"),
    };
    Program {
        executable_name,
        app_path,
    }
}
