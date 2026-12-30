use recording_files::lines::{CpuLevel, LINE_CODES_COUNT, Line, LoadWindow};
use recording_files::summary::{MEASURES_ALL, measure, measure_named};

use super::{CoreCounts, MacReading, measure_units, processor_units};
use crate::live_board_format::Format;

/// Those of an M5 Pro.
const CORES: CoreCounts = CoreCounts {
    all: Some(18),
    levels: Some([6, 12]),
};

/// What a reading of each number would be called where only the files name it.
fn named(name: &str) -> Option<Line> {
    MacReading::named(name).map(|reading| reading.line)
}

#[test]
fn a_reading_is_named_by_its_key() {
    // Goal: a description reaches a whole-Mac reading by its key alone.
    // Method: name one no device holds.
    assert_eq!(named("network_rx_bps"), Some(Line::NetworkReceived));
}

#[test]
fn a_reading_of_a_device_is_named_after_it() {
    // Goal: two devices can each have a reading of one key.
    // Method: name one of the disks and one of the battery.
    assert_eq!(named("storage.read_bps"), Some(Line::DiskRead));
    assert_eq!(named("battery.power_watts"), Some(Line::BatteryPower));
}

#[test]
fn one_of_several_readings_is_named_by_its_number() {
    // Goal: a description picks one load average, level or fan.
    // Method: name one of each.
    assert_eq!(
        named("load_average.1"),
        Some(Line::LoadAverage(LoadWindow::Five))
    );
    assert_eq!(
        named("cpu_level_ghz.0"),
        Some(Line::CpuLevelFrequency(CpuLevel::Fastest))
    );
    assert_eq!(named("fan_rpm.3"), Some(Line::FanSpeed(3)));
}

#[test]
fn a_name_that_only_looks_like_one_names_nothing() {
    // Goal: a wrong name is never taken for another reading.
    // Method: name a reading with no key, no such number, a number too many, and a wrong device.
    for name in [
        "",
        "storage",
        "load_average",
        "load_average.3",
        "network_rx_bps.0",
        "battery.read_bps",
        "storage.read_bps.0",
    ] {
        assert_eq!(named(name), None, "{name}");
    }
}

#[test]
fn every_reading_has_a_unit_a_graph_can_give() {
    // Goal: no reading a description can name stops the app for want of a unit.
    // Method: ask for the unit of every whole-Mac line and every process reading.
    let codes = 0..=u16::MAX;
    let lines: Vec<_> = codes.filter_map(|code| Line::of(code, 0)).collect();
    assert_eq!(lines.len(), LINE_CODES_COUNT);

    for line in lines {
        assert!(super::line_units(line).divisor > 0.0, "{line:?}");
    }
    for index in 0..MEASURES_ALL {
        let units = measure_units(index).on(CORES).unwrap();
        assert!(units.divisor > 0.0, "{}", measure(index).name);
        assert!(!units.format.names_states(), "{}", measure(index).name);
    }
}

#[test]
fn compressed_memory_reads_as_bytes_beside_swapped_memory() {
    // Goal: the graph of compression says how much memory it was, as the graph of swap does.
    // Method: read 1,000 pages a second compressed and the same memory swapped.
    let said = |line, rate: f32| {
        let units = super::line_units(line);
        units.format.reading(Some(rate / units.divisor))
    };

    assert_eq!(said(Line::Compressions, 1_000.0), "16 MB/s");
    assert_eq!(said(Line::Decompressions, 1_000.0), "16 MB/s");
    assert_eq!(said(Line::SwapIn, 16_384_000.0), "16 MB/s");
}

#[test]
fn a_part_of_the_processor_is_known_only_beside_its_cores() {
    // Goal: an App that keeps nine of eighteen cores busy reads half of the processor, and none
    // where the recording doesn't say how many there are.
    // Method: read the nanoseconds of nine cores on Macs of which one counted its cores.
    let nine_cores = 9e9;
    let read = |cores| Some((nine_cores / processor_units(cores)?.divisor).round());

    assert_eq!(read(Some(18)), Some(50.0));
    assert_eq!(read(Some(0)), None);
    assert_eq!(read(None), None);
}

#[test]
fn a_part_of_one_kind_of_core_is_a_part_of_those_cores_alone() {
    // Goal: an App that fills three of six super cores reads half of them, which the graph of
    // those cores then shows as half of its height, and never as a part of the whole processor.
    // Method: read the nanoseconds of three cores as time on each kind of 6 and 12 cores, and on
    // a Mac whose recording doesn't say how many of each it has.
    let three_cores = 3e9;
    let read = |name, cores| {
        let units = measure_units(measure_named(name).unwrap()).on(cores)?;
        Some((three_cores / units.divisor).round())
    };
    let unnamed = CoreCounts {
        levels: None,
        ..CORES
    };

    assert_eq!(read("fastest_ns", CORES), Some(50.0));
    assert_eq!(read("slower_ns", CORES), Some(25.0));
    assert_eq!(read("fastest_ns", unnamed), None);
}

#[test]
fn a_battery_reads_against_a_full_one() {
    // Goal: a battery at 9% never fills its graph.
    // Method: compare where the axis of its charge may end with that of any other share.
    let charge = MacReading::named("battery.charge_percent").unwrap();

    assert!((charge.units.top_min - 100.0).abs() < f32::EPSILON);
    assert_eq!(charge.units.format, Format::Percent);
}
