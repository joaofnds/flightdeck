use std::ops::Range;

use super::{Points, Reader};
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, files, recording_path, second_at};
use crate::lifecycle::{Crash, Outcome, Step, no_steps};
use crate::lines::{Line, SecondReadings, line_value};
use crate::machine::code;
use crate::second::{MachineValue, Second, Series};

/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;

#[test]
fn the_newest_sixteen_minutes_read_each_second_each_run_held_and_break_at_a_restart() {
    // Goal: a chart of the newest sixteen minutes draws every second each run held, from its
    // minute files and its open files, and breaks its line at a restart (doc-154, First test).
    // Method: record 150 seconds through the appender, seal the ended minutes, stop, start a
    // second run five seconds later and record 30 seconds across a minute's end, then read the
    // newest sixteen minutes' CPU busy share and compare it with the share of each second written.
    let scratch = Scratch::new("read-restart");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut first = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..150, &mut written);
    first.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    drop(first);
    mac.wait(5);
    let mut second = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..30, &mut written);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    assert!(
        files(&path)
            .iter()
            .any(|(_, name)| name.ends_with(".minute"))
    );
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read(&path, newest - 960..newest, &mut points)
        .unwrap();

    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_minute_file_and_the_open_file_it_replaces_give_each_second_once() {
    // Goal: a seal that renamed its minute file in but stopped before it deleted the open file
    // leaves both listed, and the chart still draws each second once (docs/recording-format.md,
    // Which file a reader takes).
    // Method: record 90 seconds, crash the pass right after it renames the first minute's file
    // in, and read the range.
    let scratch = Scratch::new("read-both");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..90, &mut written);
    let mut crashing = |step: Step| {
        if step == Step::MinuteRenamed {
            Err(Crash)
        } else {
            Ok(())
        }
    };
    let crashed = process.sealer.pass(&mac.reading(), &mut crashing);
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read(&path, newest - 960..newest, &mut points)
        .unwrap();

    assert_eq!(crashed, Err(Crash));
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

#[test]
fn a_second_read_of_the_range_reads_only_the_open_files_again() {
    // Goal: a chart that follows the newest second reads again only what can still change,
    // since a sealed minute file never does, so a read each second costs one open file
    // (TASK-224 AC #5).
    // Method: record 150 seconds and seal the two ended minutes, read the range twice, and count
    // the files the second read opens.
    let scratch = Scratch::new("read-again");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..150, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let newest = written.last().unwrap().0 / SECOND_NS + 1;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader
        .read(&path, newest - 960..newest, &mut points)
        .unwrap();
    let before = reader.files_read();

    reader
        .read(&path, newest - 960..newest, &mut points)
        .unwrap();

    assert_eq!(before, 3);
    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(drawn(&points, Line::CpuBusy), written);
}

/// Appends a second of each tick of `ticks` to `process`, a second apart, and adds each one's
/// wall clock and CPU busy share to `written`.
fn record(
    process: &mut Process,
    mac: &mut Mac,
    ticks: Range<u64>,
    written: &mut Vec<(u64, Option<f64>)>,
) {
    let mut second = Second::new();
    for tick in ticks {
        cpu_second_at(&mut second, mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        let readings = SecondReadings {
            tick: &second.tick,
            machine: &second.machine,
            levels: None,
        };
        written.push((second.tick.wall_ns, line_value(Line::CpuBusy, &readings)));
        mac.wait(1);
    }
}

/// The second of tick `tick` read at the Mac's clocks: three CPUs whose ticks change with the
/// tick, so each second's busy share differs from the one before.
fn cpu_second_at(second: &mut Second, mac: &Mac, tick: u64) {
    second_at(second, mac, tick, 0);
    second.machine.clear();
    let readings = [
        "cpu_user_ticks",
        "cpu_system_ticks",
        "cpu_nice_ticks",
        "cpu_idle_ticks",
    ];
    for (index, reading) in readings.into_iter().enumerate() {
        for cpu in 0..3_u64 {
            let user = (tick * 7 + cpu * 13) % 60;
            let system = cpu + 1;
            let nice = tick % 2;
            let ticks = [user, system, nice, 100 - user - system - nice];
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(reading),
                    instance: u32::try_from(cpu).unwrap(),
                },
                value: i64::try_from(ticks[index]).unwrap(),
            });
        }
    }
}

/// Each point's wall clock and what `line` reads there.
fn drawn(points: &Points, line: Line) -> Vec<(u64, Option<f64>)> {
    (0..points.count())
        .map(|index| (points.wall_ns(index), points.value(index, line)))
        .collect()
}
