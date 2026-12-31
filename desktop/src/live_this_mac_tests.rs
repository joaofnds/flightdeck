use serde_json::{Value, json};

use super::facts;

/// The reading of the fact `name` at a second that read `summary`.
fn fact(summary: &Value, name: &str) -> String {
    let mut facts = facts(summary).into_iter();
    let (_, reading) = facts.find(|(of, _)| *of == name).unwrap();
    reading
}

#[test]
fn a_second_without_readings_says_so_in_every_fact() {
    // Goal: a missed second never reads as a Mac at rest. Method: give no reading at all.
    for (name, reading) in facts(&Value::Null) {
        assert_eq!(reading, "No reading", "{name}");
    }
}

#[test]
fn each_fact_reads_in_the_unit_a_person_gives_it() {
    // Goal: the facts say what the Mac is and does without a unit to work out. Method: read those
    // that take more than one reading, as a Mac under load gives them.
    let summary = json!({
        "machine_cpu_cores": 18,
        "machine_memory_bytes": 48_u64 << 30,
        "uptime_seconds": 700_000,
        "load_average": [3.62, 15.1, 17.44],
        "open_files": 21_000,
        "open_files_percent": 8.5,
        "recording_cpu_percent": 4.7,
        "recording_footprint_bytes": 38 << 20,
        "swap_used_bytes": 3_u64 << 29,
        "swap_total_bytes": 2_u64 << 30,
        "fan_rpm": [1356.4, 1340.2, null, null],
        "thermal_state": 1,
        "battery": {
            "charge_percent": 51.0,
            "charging": true,
            "adapter_watts": 140,
            "cycle_count": 14,
        },
    });

    let read = [
        ("Processor", "18 cores"),
        ("Memory installed", "48 GB"),
        ("Running for", "8.1 days"),
        ("Load average", "3.6  15.1  17.4"),
        ("Open files", "21,000, 8.5% of the limit"),
        ("Flightdeck recorder", "0.26% of the processor"),
        ("Recorder's memory", "38 MB"),
        ("Swap", "1.5 of 2.0 GB"),
        ("Fans", "1,356 and 1,340 rpm"),
        ("Thermal state", "fair"),
        ("Power adapter", "140 W"),
        ("Battery", "51%, charging"),
        ("Charge cycles", "14"),
    ];
    for (name, reading) in read {
        assert_eq!(fact(&summary, name), reading, "{name}");
    }
}

#[test]
fn what_is_off_is_told_from_what_was_not_read() {
    // Goal: fans at rest, an empty swap and a Mac on battery each say so. Method: read zeros, and a
    // battery without an adapter.
    let summary = json!({
        "fan_rpm": [0.0, 0.0],
        "swap_used_bytes": 0,
        "swap_total_bytes": 0,
        "battery": {"charge_percent": 80.0, "charging": false, "adapter_watts": null},
    });

    assert_eq!(fact(&summary, "Fans"), "off");
    assert_eq!(fact(&summary, "Swap"), "None used");
    assert_eq!(fact(&summary, "Power adapter"), "not connected");
    assert_eq!(fact(&summary, "Battery"), "80%");
}

#[test]
fn a_mac_without_fans_or_a_battery_says_nothing_of_them() {
    // Goal: a laptop without fans, or a Mac on a desk, does not list what looks like a fault.
    // Method: read a second that has the memory and no reading of a fan or a battery.
    let summary = json!({
        "memory_free_bytes": 1_u64 << 30,
        "fan_rpm": [null, null],
        "battery": {"charge_percent": null, "charging": null, "adapter_watts": null},
    });

    let names: Vec<_> = facts(&summary).into_iter().map(|(name, _)| name).collect();

    assert_eq!(names.len(), 20);
    assert_eq!(names.last(), Some(&"Thermal state"));
}
