use std::sync::Arc;

use recording_files::lifecycle::{Outcome, Recording};
use recording_files::read::ReadingName;
use recording_files::second::Second;

use crate::live_projection::files_projection::tests::{
    append_every_reading, append_run, appender_start, files_value, recording_path, tick_at,
};

const START: u64 = 1_796_119_200;

fn read(
    path: &std::path::Path,
    first: (u64, Option<ReadingName>),
    last: (u64, Option<ReadingName>),
) -> Result<super::Pair, String> {
    let owner = Arc::new(());
    super::read(path, first, last, Arc::downgrade(&owner))
}

#[test]
fn reports_the_change_in_cpu_busy_share_in_percentage_points() {
    // Compare the second and third ticks of a recording with 15% then 30% busy.
    let path = recording_path("change-cpu");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], START);

    let pair = read(&path, (START + 1, None), (START + 2, None)).unwrap();

    let cpu = pair.rows.iter().find(|row| row.label == "CPU").unwrap();
    assert_eq!(cpu.before, "15%");
    assert_eq!(cpu.after, "30%");
    assert_eq!(cpu.change, "+15 pp");
}

#[test]
fn displays_the_machine_readings_in_chart_units() {
    // Read a fixture with two fans, three temperatures and measured disk traffic.
    let path = recording_path("change-all");
    let recording = Recording::open(&path).unwrap();
    append_every_reading(&recording, [1; 16], START);

    let pair = read(&path, (START + 1, None), (START + 2, None)).unwrap();

    let readings: Vec<_> = pair
        .rows
        .iter()
        .map(|row| (row.label.as_str(), row.after.as_str()))
        .collect();
    assert_eq!(
        readings,
        [
            ("CPU", "40%"),
            ("GPU", "12.5%"),
            ("Power", "17.5 W"),
            ("CPU temperature", "61.5 °C"),
            ("GPU temperature", "52.2 °C"),
            ("SoC temperature", "44.2 °C"),
            ("Fan 0", "1 k rpm"),
            ("Fan 1", "1.4 k rpm"),
            ("Memory used", "11.6 GiB"),
            ("Disk writes", "2.3 MB/s"),
        ]
    );
    assert!(!pair.process_rows_incomplete);
}

#[test]
fn distinguishes_named_and_latest_ticks_in_one_second() {
    // Drop a process row only at the named tick. The later tick records a stopped fan.
    let path = recording_path("change-twins");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    let mut second = Second::new();
    tick_at(&mut second, START, 0);
    second.machine.push(files_value("cpu_celsius", 0, 90.0));
    second
        .machine
        .push(files_value("process_rows_left_out", 0, 1.0));
    assert_eq!(
        appender.append(&second, |_| unreachable!()),
        Outcome::Written
    );
    tick_at(&mut second, START, 1);
    second.machine.push(files_value("gpu_celsius", 0, 50.0));
    second.machine.push(files_value("fan_rpm", 1, 0.0));
    assert_eq!(
        appender.append(&second, |_| unreachable!()),
        Outcome::Written
    );
    appender.close();
    let first = ReadingName {
        wall_second: START,
        run: [1; 16],
        part: 0,
        tick: 0,
    };

    let pair = read(&path, (START, Some(first)), (START, None)).unwrap();

    assert_eq!(pair.first.name(), first);
    assert_eq!(pair.last.tick, 1);
    assert!(pair.process_rows_incomplete);
    let cpu = pair
        .rows
        .iter()
        .find(|row| row.label == "CPU temperature")
        .unwrap();
    assert_eq!(cpu.before, "90 °C");
    assert_eq!(cpu.after, "Unavailable");
    assert_eq!(cpu.change, "Unavailable");
    let fan = pair.rows.iter().find(|row| row.label == "Fan 1").unwrap();
    assert_eq!(fan.before, "Unavailable");
    assert_eq!(fan.after, "0 rpm");
    assert_eq!(fan.change, "Unavailable");
}

#[test]
fn refuses_two_selections_of_the_same_tick() {
    // Give both ends the same second in a recording with only one tick per second.
    let path = recording_path("change-same-tick");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], START);

    assert!(read(&path, (START, None), (START, None)).is_err());
}

#[test]
fn refuses_a_missing_named_tick_even_if_the_second_exists() {
    // Ask for tick 2 in tick 1's second.
    let path = recording_path("change-stale");
    let recording = Recording::open(&path).unwrap();
    append_run(&recording, [1; 16], START);
    let stale = ReadingName {
        wall_second: START + 1,
        run: [1; 16],
        part: 0,
        tick: 2,
    };

    assert!(read(&path, (START, None), (START + 1, Some(stale))).is_err());
}

#[test]
fn the_smallest_cpu_increase_does_not_read_as_a_measured_zero() {
    // One nanosecond of extra CPU over one second is 0.0000001 percentage points.
    let row = super::Row::new("Worker", "%", Some(0.0), Some(0.000_000_1));
    assert_eq!(row.before, "0%");
    assert_eq!(row.change, "+1.00e-7 pp");
}

#[test]
fn app_and_process_bars_share_a_scale_before_rounding() {
    // At 100 pp and above labels round to integers, but the bars must stay distinct.
    let apps = [super::Row::new("Editor", "%", Some(0.0), Some(100.25))];
    let processes = [
        super::Row::new("Renderer", "%", Some(100.0), Some(0.0)),
        super::Row::new("Worker", "%", Some(0.0), Some(50.125)),
    ];

    let scale = super::BarScale::new(&apps, &processes);

    assert_eq!(apps[0].change, "+100 pp");
    assert_eq!(processes[0].change, "-100 pp");
    assert_eq!(scale.share(&apps[0]), Some(1.0));
    assert_eq!(scale.share(&processes[0]), Some(-100.0 / 100.25));
    assert_eq!(scale.share(&processes[1]), Some(0.5));
}
