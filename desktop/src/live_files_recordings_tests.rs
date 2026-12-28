//! The recordings the tests of the files' charts read, of Apps, their programs and their Macs.
use std::path::PathBuf;

use model::programs::Program;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Recording, Run, Shared};
use recording_files::second::{
    Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, USER_NS,
    Usage,
};

use super::tests::{MORNING, append_at};
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};

pub(super) const STEADY: &str = "/Applications/Steady.app";
pub(super) const SURGE: &str = "/Applications/Surge.app";

/// Program 0 runs from Steady's bundle and program 1 from Surge's.
pub(super) fn two_apps(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The one process of program `program`, attributed to its App, which read `values`.
pub(super) fn app_process(program: u32, values: [i64; PROCESS_READINGS]) -> SecondProcess {
    SecondProcess {
        identity: ProcessIdentity {
            pid: 100 + i32::try_from(program).unwrap(),
            unique_id: 100 + u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from `MORNING`, each reading the
/// Mac's power, two CPUs at 50% and 25% busy and one disk reading 1 MB and writing 2 MB, in which
/// Steady's process reads `steady` in process reading `reading` each tick, and Surge's reads
/// `surge` in the last two alone.
pub(super) fn recording_of_apps(
    (label, ticks): (&str, u64),
    reading: usize,
    [steady, surge]: [u64; 2],
) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..ticks {
        tick_at(&mut second, MORNING + tick, tick);
        second.machine.push(files_value("power_watts", 0, 17.5));
        second.machine.extend(whole_mac_busy_and_disk());
        let surge = (tick + 2 >= ticks).then_some(surge);
        apps_processes_push(&mut second, reading, [Some(steady), surge]);
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// Adds to `second` Steady's process reading `values[0]` in process reading `reading`, and
/// Surge's reading `values[1]`, leaving out the process of a value of none.
fn apps_processes_push(second: &mut Second, reading: usize, values: [Option<u64>; 2]) {
    for (program, value) in (0_u32..).zip(values) {
        let Some(value) = value else {
            continue;
        };
        let mut readings = [0; PROCESS_READINGS];
        readings[reading] = i64::try_from(value).unwrap();
        second.processes.push(app_process(program, readings));
    }
}

/// The readings of a second of two CPUs at 50% and 25% busy and one disk, of a complete scan,
/// reading 1 MB and writing 2 MB.
pub(super) fn whole_mac_busy_and_disk() -> Vec<MachineValue> {
    let mut machine = Vec::new();
    for (cpu, busy) in [(0, 50.0), (1, 25.0)] {
        machine.push(files_value("cpu_user_ticks", cpu, busy));
        machine.push(files_value("cpu_system_ticks", cpu, 0.0));
        machine.push(files_value("cpu_nice_ticks", cpu, 0.0));
        machine.push(files_value("cpu_idle_ticks", cpu, 100.0 - busy));
    }
    machine.extend([
        files_value("disks_scan_state", 0, 0.0),
        files_value("disk_failed", 0, 0.0),
        files_value("disk_read_bytes", 0, 1_000_000.0),
        files_value("disk_written_bytes", 0, 2_000_000.0),
    ]);
    machine
}

/// What a process read each second, in the places of a process's readings.
pub(super) type Readings = [i64; PROCESS_READINGS];

/// The readings of a process that took `user_ns` of CPU time in user mode.
pub(super) fn cpu(user_ns: i64) -> Readings {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = user_ns;
    values
}

/// Programs 0 and 1 run from Steady's bundle, as its main executable and its helper, and program
/// 2 from Surge's.
pub(super) fn steady_groups(program: u32) -> Program<'static> {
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

/// The facts of the Mac the tests' runs record, an M5 Pro Mac of 64 GiB.
pub(super) const THIS_MAC: Facts<'static> = Facts {
    model: Some(b"Mac17,8"),
    chip: Some(b"Apple M5 Pro"),
    architecture: Some(b"arm64"),
    cpu_cores: Some(18),
    gpu_cores: Some(20),
    memory_bytes: Some(64 * 1_073_741_824),
    levels: None,
    boot_wall_ns: None,
};

/// The facts of another Mac, an M4 Max Mac of 36 GiB, as an opened recording of another
/// Mac names it.
pub(super) const OTHER_MAC: Facts<'static> = Facts {
    model: Some(b"Mac16,6"),
    chip: Some(b"Apple M4 Max"),
    architecture: Some(b"arm64"),
    cpu_cores: Some(14),
    gpu_cores: Some(32),
    memory_bytes: Some(36 * 1_073_741_824),
    levels: None,
    boot_wall_ns: None,
};

/// Appends ticks 0 to 2 of run `identity`, the first at wall second `first`, through a run whose
/// facts are `facts`.
pub(super) fn append_ticks(
    recording: &Recording,
    identity: [u8; 16],
    facts: &Facts<'_>,
    first: u64,
) {
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(facts, &mut encoded).unwrap();
    let start = AppenderStart {
        retention_offset_ns: 0,
        facts: &encoded[..length],
    };
    let run = Run {
        identity,
        boot: 1,
        shared: Shared::new(),
    };
    let mut appender = Appender::new(recording, run, &start).unwrap();

    for tick in 0..3 {
        append_at(&mut appender, first + tick, tick);
    }
    appender.close();
}
