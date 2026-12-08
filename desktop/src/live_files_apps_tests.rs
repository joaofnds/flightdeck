use std::path::PathBuf;

use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, USER_NS, Usage,
};

use super::FilesChart;
use super::tests::{MORNING, SECOND_NS, wall_second};
use crate::live_projection::files_projection::tests::{
    appender_start, cpu_second_at, recording_path,
};
use crate::time_range::Range;

const STEADY: &str = "/Applications/Steady.app";
const SURGE: &str = "/Applications/Surge.app";

#[test]
fn the_cpu_page_draws_its_chart_by_app_from_the_files() {
    // Goal: the CPU page's chart by App draws from the files the Apps that led its range on lines
    // of their own, after Other and highest first, each at its CPU time per second as a share of
    // one core (TASK-224.6 scenario 7).
    // Method: append ticks 0 to 5 of one run, Steady at 0.3 s of CPU each second and Surge at a
    // second of CPU in ticks 4 and 5 alone, and read the last four seconds a second after the
    // newest. Surge's mean over them, 50%, ranks it above Steady's 30%.
    let path = recording_of_apps("files-apps-cpu", 6, |tick| {
        [Some(300_000_000), (tick >= 4).then_some(SECOND_NS)]
    });
    let mut chart = FilesChart::new(path);

    let read = chart.read("cpu", Range::Last(4), wall_second(MORNING + 6));

    assert_eq!(read, Ok(true));
    assert_eq!(
        app_lines(&chart, "live-cpu-apps"),
        Some(vec![
            ("Other".into(), vec![None; 4]),
            ("Surge".into(), vec![None, None, Some(100.0), Some(100.0)]),
            ("Steady".into(), vec![Some(30.0); 4]),
        ])
    );
}

/// A recording of ticks 0 up to `ticks` of one run, a second apart from `MORNING`, in which
/// Steady's process and Surge's spend the CPU time `used` gives each tick, in nanoseconds, where
/// it gives one, and run not at all where it gives none.
fn recording_of_apps(label: &str, ticks: u64, used: impl Fn(u64) -> [Option<u64>; 2]) -> PathBuf {
    let path = recording_path(label);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    for tick in 0..ticks {
        cpu_second_at(&mut second, MORNING + tick, tick);
        for (program, used) in (0_u32..).zip(used(tick)) {
            let Some(used) = used else {
                continue;
            };
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = i64::try_from(used).unwrap();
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
        assert_eq!(appender.append(&second, two_apps), Outcome::Written);
    }
    appender.close();
    path
}

/// Program 0 runs from Steady's bundle and program 1 from Surge's.
fn two_apps(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The name and values of each line of `chart`'s chart `id` but its dashed reference, none where
/// it drew no such chart.
fn app_lines(chart: &FilesChart, id: &str) -> Option<Vec<(String, Vec<Option<f32>>)>> {
    let panel = chart.panels.iter().find(|panel| panel.id == id)?;
    let lines = panel.lines.iter().filter(|line| line.dashed != Some(true));
    Some(
        lines
            .map(|line| (line.name.clone(), line.values.clone()))
            .collect(),
    )
}
