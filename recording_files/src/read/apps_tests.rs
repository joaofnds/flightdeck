use std::ops::Range;

use model::programs::Program;

use super::{RankedApps, Reader};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::second::{Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Usage};

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// The measure of CPU time, `crate::summary::MEASURES`'s first.
const CPU: usize = 0;
const USER_NS: usize = 0;
const STEADY: &str = "/Applications/Steady.app";
const SPIKE: &str = "/Applications/Spike.app";

#[test]
fn a_range_ranks_its_apps_by_their_mean_over_its_seconds() {
    // Goal: a chart by App over a range of sixteen minutes or less ranks its Apps by their mean
    // over the range's seconds, so an App that spiked within the range ranks above one that
    // used more over the whole recording (decision 9).
    // Method: record two Apps for 130 seconds, Steady at 0.3 s of CPU each second and Spike at
    // a second of CPU for five seconds only, seal the ended minutes, and rank the ten seconds
    // around the spike.
    let scratch = Scratch::new("read-apps-rank");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, 0..130, |tick| {
        let spike_ns = if (75..80).contains(&tick) {
            SECOND_NS
        } else {
            0
        };
        [Some(300_000_000), Some(spike_ns)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut apps = RankedApps::new(CPU);

    Reader::new()
        .read_apps(&path, first + 70..first + 80, Level::Second, &mut apps)
        .unwrap();

    assert_eq!(keys(&apps), [SPIKE, STEADY]);
}

#[test]
fn an_app_that_ran_only_outside_the_range_is_not_ranked() {
    // Goal: a chart by App lists only the Apps that ran within its range.
    // Method: record Steady for 130 seconds and Spike for five of them, seal the ended
    // minutes, and rank ten seconds after Spike stopped.
    let scratch = Scratch::new("read-apps-absent");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, 0..130, |tick| {
        let spike_ns = (75..80).contains(&tick).then_some(SECOND_NS);
        [Some(300_000_000), spike_ns]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut apps = RankedApps::new(CPU);

    Reader::new()
        .read_apps(&path, first + 100..first + 110, Level::Second, &mut apps)
        .unwrap();

    assert_eq!(keys(&apps), [STEADY]);
}

/// Records ticks `ticks`, each second of Steady's process and Spike's, whose CPU time changes
/// by what `cpu_ns` gives for the tick, Steady's first, and leaves out a process it gives none.
fn record_apps(
    process: &mut Process,
    mac: &mut Mac,
    ticks: Range<u64>,
    cpu_ns: impl Fn(u64) -> [Option<u64>; 2],
) {
    let mut second = Second::new();
    for tick in ticks {
        second_at(&mut second, mac, tick, 0);
        for (program, cpu_ns) in (0_u32..).zip(cpu_ns(tick)) {
            let Some(cpu_ns) = cpu_ns else { continue };
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = i64::try_from(cpu_ns).unwrap();
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 100 + i32::try_from(program).unwrap(),
                    unique_id: 100 + u64::from(program),
                    pid_version: 0,
                    start_awake_ns: 0,
                },
                program,
                usage: Usage::read(values),
                attribution: Attribution::App,
            });
        }
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
        mac.wait(1);
    }
}

/// Program 0 runs from Steady's bundle and program 1 from Spike's.
fn two_apps(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        _ => (b"spike".as_slice(), SPIKE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The keys of the ranked Apps, highest first.
fn keys(apps: &RankedApps) -> Vec<&str> {
    apps.ranked()
        .iter()
        .map(|app| std::str::from_utf8(&app.key).unwrap())
        .collect()
}
