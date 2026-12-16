use serde_json::json;

use super::*;

#[test]
fn quantities_follow_binary_memory_and_adaptive_power_units() {
    // Goal: scalar readouts use the recorded source units and preserve missing data.
    // Method: format numeric, zero and unavailable values.
    let values = json!({"memory": 536_870_912, "power": 0.25, "zero": 0, "missing": null});
    assert_eq!(quantity(&values, "memory", "GiB", GIBIBYTE), "512 MiB");
    assert_eq!(quantity(&values, "power", "W", 1.0), "250 mW");
    assert_eq!(quantity(&values, "zero", "W", 1.0), "0 W");
    assert_eq!(quantity(&values, "missing", "%", 1.0), "Unavailable");
    assert_eq!(quantity(&values, "absent", "%", 1.0), "Unavailable");
    assert_eq!(quantity(&values, "power", "W", 0.0), "Unavailable");
}

#[test]
fn quantity_text_writes_numbers_as_the_prototype_does() {
    // Goal: every reading reads as the prototype's axisValue writes it, with no decimals at
    // zero or from 100, one from 1, two significant digits below 1, and thousands grouped.
    // Method: format a reading of each unit and magnitude the prototype's rules separate.
    let cases = [
        (0.0, "W", "0 W"),
        (0.233, "W", "233 mW"),
        (0.0032, "W", "3.2 mW"),
        (-0.5, "W", "-500 mW"),
        (11.3, "W", "11.3 W"),
        (12.0, "W", "12 W"),
        (5.6, "%", "5.6%"),
        (48.0, "% of one core", "48%"),
        (0.976, "work items", "0.98 work items"),
        (1.0, "work items", "1 work item"),
        (1.0, "files", "1 file"),
        (1000.0, "files", "1 k files"),
        (0.0, "MB/s", "0 B/s"),
        (0.0031, "MB/s", "3.1 kB/s"),
        (1500.0, "MB/s", "1,500 MB/s"),
        (0.2154, "GiB", "221 MiB"),
        (0.0, "GiB", "0 B"),
        (544.8, "ops/s", "545 ops/s"),
        (1400.0, "rpm", "1.4 k rpm"),
        (2_000_000.0, "pages/s", "2,000,000 pages/s"),
        (0.0256, "", "0.026"),
        (0.0, "", "0"),
        (0.5, "GHz", "500 MHz"),
        (f32::NAN, "W", "Unavailable"),
    ];

    let texts = cases.map(|(value, unit, _)| quantity_text(value, unit));

    assert_eq!(texts, cases.map(|(_, _, text)| text.to_owned()));
}

#[test]
fn a_chart_by_app_reads_nothing_of_the_macs_reading() {
    // Goal: a chart by App and the Mac's reading name the same number, so a readout where the App
    // has no point stays unavailable rather than showing the whole Mac.
    // Method: read the App's CPU line from a reading of the Mac.
    let reading = serde_json::json!({"cpu_percent_one_core": 742.0});

    let read = super::reading_value("apps", "live-app-cpu", 0, &reading);

    assert_eq!(read, Ok(None));
}

#[test]
fn a_reading_no_point_holds_reads_on_its_charts_scale() {
    // Goal: a held maximum on a chart in GiB reads GiB, as the chart's points do.
    // Method: read a point's memory in bytes through the Memory chart's wired line.
    let point = serde_json::json!({"memory_wired_bytes": 2_147_483_648_u64});

    let read = super::reading_value("memory", "live-memory", 1, &point).unwrap();

    assert_eq!(read, Some(2.0));
}
