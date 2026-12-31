//! The facts of This Mac: what it is, and every reading that is one number and says more as a
//! number than as a line. This file says each in words. It draws nothing.
use num_traits::ToPrimitive;
use serde_json::Value;

use crate::live_board_format::{Format, number, whole};
use crate::live_simple::lasted;

const GIBIBYTE: f64 = 1_073_741_824.0;
const MEBIBYTE: f64 = 1_048_576.0;
const UNREAD: &str = "No reading";

/// A fact by its name and what it is.
pub(crate) type Fact = (&'static str, String);

/// The most facts of one kind, so that each kind stands in a column of its own where all fit side
/// by side.
pub(crate) const FACTS_OF_A_KIND_MAX: usize = 9;

/// The facts of what some Macs do not have.
const NOT_IN_EVERY_MAC: [&str; 5] = [
    "Fans",
    "Power adapter",
    "Battery",
    "Battery health",
    "Charge cycles",
];

/// The facts at the second `summary` holds the readings of, the machine's own first, then its
/// memory and open files, and then its heat and power. Where the Mac was read then and had no
/// reading of a fan or a battery, it says nothing of them, since it may have none.
pub(crate) fn facts(summary: &Value) -> Vec<Fact> {
    let read = summary["memory_free_bytes"].is_number();
    let absent = |(name, reading): &Fact| reading == UNREAD && NOT_IN_EVERY_MAC.contains(name);
    let facts = facts_of_any(summary).into_iter();
    facts.filter(|fact| !(read && absent(fact))).collect()
}

/// The facts of a Mac that has everything one can have.
fn facts_of_any(summary: &Value) -> [Fact; 25] {
    let battery = &summary["battery"];
    [
        ("Model", text(&summary["machine_model"])),
        ("Chip", text(&summary["machine_chip"])),
        ("Processor", counted(&summary["machine_cpu_cores"], "cores")),
        ("Graphics", counted(&summary["machine_gpu_cores"], "cores")),
        (
            "Memory installed",
            gigabytes(&summary["machine_memory_bytes"]),
        ),
        ("Running for", running(&summary["uptime_seconds"])),
        ("Load average", loads(&summary["load_average"])),
        ("Flightdeck recorder", recorder(summary)),
        (
            "Recorder's memory",
            recorder_memory(&summary["recording_footprint_bytes"]),
        ),
        ("Free memory", gigabytes(&summary["memory_free_bytes"])),
        (
            "Cached files",
            gigabytes(&summary["memory_file_backed_bytes"]),
        ),
        (
            "Given back by apps",
            gigabytes(&summary["memory_purgeable_bytes"]),
        ),
        ("Compressed", gigabytes(&summary["memory_compressed_bytes"])),
        ("Locked by macOS", gigabytes(&summary["memory_wired_bytes"])),
        ("Swap", swap(summary)),
        (
            "Used by graphics",
            gigabytes(&summary["gpu_memory_in_use_bytes"]),
        ),
        (
            "Memory pressure",
            Format::MemoryPressure.reading(single(&summary["pressure"])),
        ),
        ("Open files", open_files(summary)),
        ("Chip temperature", degrees(&summary["soc_celsius"])),
        (
            "Thermal state",
            Format::ThermalState.reading(single(&summary["thermal_state"])),
        ),
        ("Fans", fans(&summary["fan_rpm"])),
        ("Power adapter", adapter(battery)),
        ("Battery", charge(battery)),
        (
            "Battery health",
            Format::Percent.reading(single(&battery["health_percent"])),
        ),
        ("Charge cycles", counted(&battery["cycle_count"], "")),
    ]
}

fn single(value: &Value) -> Option<f32> {
    value.as_f64()?.to_f32()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or(UNREAD).to_owned()
}

fn counted(value: &Value, of: &str) -> String {
    single(value).map_or_else(
        || UNREAD.into(),
        |count| format!("{} {of}", whole(count)).trim_end().to_owned(),
    )
}

fn gigabytes(value: &Value) -> String {
    let gigabytes = value.as_f64().map(|bytes| bytes / GIBIBYTE);
    Format::Gigabytes.reading(gigabytes.and_then(|value| value.to_f32()))
}

fn degrees(value: &Value) -> String {
    Format::Degrees.reading(single(value))
}

fn running(value: &Value) -> String {
    value.as_u64().map_or_else(|| UNREAD.into(), lasted)
}

/// The load over 1, 5 and 15 minutes.
fn loads(value: &Value) -> String {
    let loads = value.as_array().map_or(&[][..], Vec::as_slice).iter();
    let loads: Vec<_> = loads.map(single).collect();
    if loads.iter().all(Option::is_none) {
        return UNREAD.into();
    }
    let loads = loads.into_iter().map(|load| Format::Load.short(load));
    loads.collect::<Vec<_>>().join("  ")
}

fn open_files(summary: &Value) -> String {
    let count = counted(&summary["open_files"], "");
    match single(&summary["open_files_percent"]) {
        Some(share) => format!("{count}, {}% of the limit", number(share)),
        None => count,
    }
}

/// The recorder's part of the whole processor, which the recording keeps as a part of one core.
fn recorder(summary: &Value) -> String {
    let of_core = single(&summary["recording_cpu_percent"]);
    let cores = single(&summary["machine_cpu_cores"]).filter(|cores| *cores >= 1.0);
    let percent = of_core.zip(cores).map(|(percent, cores)| percent / cores);
    match percent {
        Some(_) => format!("{} of the processor", Format::Percent.reading(percent)),
        None => UNREAD.into(),
    }
}

fn recorder_memory(value: &Value) -> String {
    let megabytes = value.as_f64().map(|bytes| bytes / MEBIBYTE);
    megabytes
        .and_then(|size| size.to_f32())
        .map_or_else(|| UNREAD.into(), |size| format!("{} MB", whole(size)))
}

/// What is in swap, and what macOS set aside on the disk for it.
fn swap(summary: &Value) -> String {
    let used = summary["swap_used_bytes"].as_f64();
    let used = used.and_then(|bytes| (bytes / GIBIBYTE).to_f32());
    match (used, summary["swap_total_bytes"].as_f64()) {
        (Some(used), Some(all)) if used > 0.0 => {
            let all = (all / GIBIBYTE).to_f32();
            let all = Format::Gigabytes.reading(all);
            format!("{} of {all}", number(used))
        }
        _ => Format::Swap.reading(used),
    }
}

/// The speed of each fan the Mac has. A channel without a fan has no reading, so one that was
/// not read is left out, and none is read where all were missed.
fn fans(value: &Value) -> String {
    let speeds = value.as_array().map_or(&[][..], Vec::as_slice).iter();
    let speeds: Vec<f32> = speeds.filter_map(single).collect();
    if speeds.is_empty() {
        return UNREAD.into();
    }
    if speeds.iter().all(|speed| *speed == 0.0) {
        return "off".into();
    }
    let speeds: Vec<_> = speeds.into_iter().map(whole).collect();
    format!("{} rpm", speeds.join(" and "))
}

/// The rating of the power adapter. macOS gives none without one, so a second that read the
/// battery and no adapter is one on battery power.
fn adapter(battery: &Value) -> String {
    match single(&battery["adapter_watts"]) {
        Some(watts) => format!("{} W", whole(watts)),
        None if battery["charge_percent"].is_number() => "not connected".into(),
        None => UNREAD.into(),
    }
}

fn charge(battery: &Value) -> String {
    let charge = Format::Percent.reading(single(&battery["charge_percent"]));
    match battery["charging"].as_bool() {
        Some(true) => format!("{charge}, charging"),
        _ => charge,
    }
}

#[cfg(test)]
#[path = "live_this_mac_tests.rs"]
mod tests;
