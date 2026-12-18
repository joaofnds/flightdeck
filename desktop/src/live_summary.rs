use serde_json::Value;

use crate::charts::{BLUE, GREEN, MUTED, ORANGE, PURPLE, RED, TEXT, YELLOW};
use crate::live_projection::APPS_POWER_KEY;

pub struct Card {
    pub label: String,
    pub reading: String,
    pub note: String,
    pub color: u32,
    pub source: Source,
}

/// Who gives a card its reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The card read it where it was built.
    Built,
    /// The files' summary keeps the power the Apps spent, so until the files first read for the
    /// page the card says it is loading.
    AppsPower,
}

impl Source {
    /// Who gives a card whose reading comes from `reading` its reading.
    fn of(reading: Reading) -> Self {
        match reading {
            Reading::AppsPower => Self::AppsPower,
            _ => Self::Built,
        }
    }
}

#[derive(Clone, Copy)]
enum Reading {
    /// The busy share of every core, noted with the count of cores macOS reports.
    AllCores,
    Quantity(&'static str, &'static str, f32),
    /// A quantity of one resource's readings, such as the battery's.
    Resource(&'static str, &'static str, &'static str, f32),
    Charging,
    /// The temperature of one die, noted with the share of its time spent busy.
    DieTemperature(&'static str, &'static str),
    Health,
    /// The busy share of one performance level, by its index fastest first.
    Level(usize),
    /// The one-minute load average of the selected second.
    LoadAverage,
    MemoryInUse,
    /// The power the Apps spent.
    AppsPower,
    Pressure,
    /// macOS's thermal pressure level at the selected second.
    Thermal,
}

type Specification = (&'static str, Reading, &'static str, u32);

const CPU: Specification = ("CPU", Reading::AllCores, "All captured cores", BLUE);
const GPU: Specification = (
    "GPU",
    Reading::Quantity("gpu_active_percent", "%", 1.0),
    "Active time",
    PURPLE,
);
const OVERVIEW_CPU: Specification = (
    "CPU",
    Reading::DieTemperature(crate::live_projection::CPU_TEMPERATURE_KEY, "cpu_percent"),
    "",
    BLUE,
);
const OVERVIEW_GPU: Specification = (
    "GPU",
    Reading::DieTemperature(
        crate::live_projection::GPU_TEMPERATURE_KEY,
        "gpu_active_percent",
    ),
    "",
    PURPLE,
);
const PRESSURE: Specification = ("Memory pressure", Reading::Pressure, "macOS verdict", GREEN);
const POWER: Specification = (
    "System power",
    Reading::Quantity("power_watts", "W", 1.0),
    "Whole-machine sensor",
    ORANGE,
);
const DISK_READ: Specification = (
    "Disk read",
    Reading::Resource("storage", "read_bps", "MB/s", 1_000_000.0),
    "Machine device I/O",
    YELLOW,
);
const RECEIVE: Specification = (
    "Receive",
    Reading::Quantity("network_rx_bps", "MB/s", 1_000_000.0),
    "External interfaces",
    BLUE,
);
const SEND: Specification = (
    "Send",
    Reading::Quantity("network_tx_bps", "MB/s", 1_000_000.0),
    "External interfaces",
    GREEN,
);
const PERFORMANCE: Specification = (
    "Core level 1",
    Reading::Level(1),
    "Core levels unreadable",
    GREEN,
);
const SUPER: Specification = (
    "Core level 0",
    Reading::Level(0),
    "Core levels unreadable",
    PURPLE,
);
const LOAD: Specification = (
    "Load average",
    Reading::LoadAverage,
    "1 minute · running or waiting",
    TEXT,
);
const GPU_MEMORY: Specification = (
    "Memory in use",
    Reading::Quantity("gpu_memory_in_use_bytes", "GiB", 1_073_741_824.0),
    "Unified-memory allocation",
    PURPLE,
);
const GPU_POWER: Specification = (
    "GPU power",
    Reading::Quantity("gpu_watts", "W", 1.0),
    "Recorded energy / second",
    PURPLE,
);
const GPU_PAGE_POWER: Specification = (
    "GPU power",
    Reading::Quantity("gpu_watts", "W", 1.0),
    "Recorded energy / second",
    ORANGE,
);
const IN_USE: Specification = ("Memory in use", Reading::MemoryInUse, "", GREEN);
const COMPRESSED: Specification = (
    "Compressed",
    Reading::Quantity("memory_compressed_bytes", "GiB", 1_073_741_824.0),
    "Included in memory in use",
    PURPLE,
);
const SWAP: Specification = (
    "Swap used",
    Reading::Quantity("swap_used_bytes", "GiB", 1_073_741_824.0),
    "On the startup disk",
    TEXT,
);
const RECORDING_CPU: Specification = (
    "Recording CPU",
    Reading::Quantity("recording_cpu_percent", "%", 1.0),
    "100% is one CPU core",
    BLUE,
);
const RECORDING_FOOTPRINT: Specification = (
    "Recording memory footprint",
    Reading::Quantity("recording_footprint_bytes", "MiB", 1_048_576.0),
    "What macOS charges the recording process",
    ORANGE,
);
const PROCESS_POWER: Specification = (
    "Process power",
    Reading::AppsPower,
    "Attributed processes; separate scope",
    YELLOW,
);
const THERMAL: Specification = ("Thermal state", Reading::Thermal, "macOS verdict", MUTED);
const RECEIVED_PACKETS: Specification = (
    "Received packets",
    Reading::Quantity("network_rx_packets_per_second", "pps", 1.0),
    "Packet count / second",
    BLUE,
);
const SENT_PACKETS: Specification = (
    "Sent packets",
    Reading::Quantity("network_tx_packets_per_second", "pps", 1.0),
    "Packet count / second",
    GREEN,
);

const DISK_WRITE: Specification = (
    "Disk write",
    Reading::Resource("storage", "write_bps", "MB/s", 1_000_000.0),
    "Machine device I/O",
    ORANGE,
);
const READ_OPERATIONS: Specification = (
    "Read operations",
    Reading::Resource("storage", "read_ops_per_second", "ops/s", 1.0),
    "Completed requests",
    YELLOW,
);
const WRITE_OPERATIONS: Specification = (
    "Write operations",
    Reading::Resource("storage", "write_ops_per_second", "ops/s", 1.0),
    "Completed requests",
    ORANGE,
);
const CHARGE: Specification = (
    "Charge",
    Reading::Resource("battery", "charge_percent", "%", 1.0),
    "Reported full capacity",
    GREEN,
);
const CHARGING: Specification = (
    "Charging",
    Reading::Charging,
    "Battery-controller state",
    TEXT,
);
const FLOW: Specification = (
    "Battery flow",
    Reading::Resource("battery", "power_watts", "W", 1.0),
    "Positive in · negative out",
    ORANGE,
);
const HEALTH: Specification = ("Health", Reading::Health, "", GREEN);

/// The cards of `route` reading `summary`, the readings of one second keyed as the summary of a
/// second keys them.
pub fn cards_of_summary(route: &str, summary: &Value) -> Vec<Card> {
    cards_definitions(route)
        .iter()
        .map(|definition| card(summary, definition))
        .collect()
}

/// Whether page `route` shows summary cards.
pub(crate) fn route_has_cards(route: &str) -> bool {
    !cards_definitions(route).is_empty()
}

/// Makes `card` say its reading is still being read.
pub fn loading(card: &mut Card) {
    crate::live_dashboard::LOADING.clone_into(&mut card.reading);
    card.color = MUTED;
}

fn cards_definitions(route: &str) -> &'static [Specification] {
    let definitions = match route {
        "overview" => &[
            OVERVIEW_CPU,
            OVERVIEW_GPU,
            PRESSURE,
            POWER,
            DISK_READ,
            RECEIVE,
        ][..],
        "cpu" => &[CPU, PERFORMANCE, SUPER, LOAD][..],
        "gpu" => &[GPU, GPU_MEMORY, GPU_PAGE_POWER][..],
        "memory" => &[PRESSURE, IN_USE, COMPRESSED, SWAP][..],
        "storage" => &[DISK_READ, DISK_WRITE, READ_OPERATIONS, WRITE_OPERATIONS][..],
        "battery" => &[CHARGE, CHARGING, FLOW, HEALTH][..],
        "energy" => &[POWER, GPU_POWER, PROCESS_POWER, THERMAL][..],
        "network" => &[RECEIVE, SEND, RECEIVED_PACKETS, SENT_PACKETS][..],
        "self" => &[RECORDING_CPU, RECORDING_FOOTPRINT][..],
        _ => &[],
    };
    assert!(definitions.len() <= 6);
    definitions
}

fn card(summary: &Value, definition: &Specification) -> Card {
    let (label, source, note, color) = *definition;
    let mut label = label.to_owned();
    let mut color = color;
    let mut note = note.to_owned();
    let reading = match source {
        Reading::AllCores => {
            card_cores(summary, &mut note);
            crate::live_projection::quantity(summary, "cpu_percent", "%", 1.0)
        }
        Reading::Quantity(key, unit, divisor) => {
            crate::live_projection::quantity(summary, key, unit, divisor)
        }
        Reading::Resource(resource, key, unit, divisor) => {
            crate::live_projection::quantity(&summary[resource], key, unit, divisor)
        }
        Reading::Charging => card_charging(summary).into(),
        Reading::DieTemperature(temperature, utilization) => {
            note = card_utilization(summary, utilization);
            crate::live_projection::hardware_reading(summary, temperature, " °C", 1)
        }
        Reading::Health => {
            note = match summary["battery"]["cycle_count"].as_u64() {
                Some(cycles) => format!("{cycles} cycles"),
                None => "Cycles unavailable".into(),
            };
            crate::live_projection::quantity(&summary["battery"], "health_percent", "%", 1.0)
        }
        Reading::Level(index) => match crate::live_inventory::performance_levels(summary) {
            Some(levels) => {
                let level = &levels[index];
                label.clone_from(&level.cores);
                note = format!("{} cores · cluster capacity", level.logical_cpus);
                card_level(summary, index)
            }
            None => "Unavailable".into(),
        },
        Reading::MemoryInUse => {
            note = card_memory_installed(summary);
            card_memory_in_use(summary)
        }
        Reading::Pressure => {
            color = pressure_color(summary);
            crate::live_views::pressure(&summary["pressure"]).into()
        }
        Reading::LoadAverage => {
            let load = serde_json::json!({ "load": summary["load_average"][0] });
            crate::live_projection::quantity(&load, "load", "work items", 1.0)
        }
        Reading::Thermal => {
            color = thermal_color(summary);
            crate::live_thermal_pressure::thermal_pressure_text(summary).into()
        }
        Reading::AppsPower => crate::live_projection::quantity(summary, APPS_POWER_KEY, "W", 1.0),
    };
    card_losses(summary, source, &reading, &mut note);
    if reading == "Unavailable" || reading == crate::live_dashboard::LOADING {
        color = MUTED;
    }

    Card {
        label,
        reading,
        note,
        color,
        source: Source::of(source),
    }
}

fn card_losses(summary: &Value, source: Reading, reading: &str, note: &mut String) {
    let counts = card_counts(summary, source);
    if let Reading::Resource("storage", ..) = source
        && reading == "Unavailable"
        && let Some(reason) = summary["storage"]["scan_note"].as_str()
        && counts["dropped"].as_u64() == Some(0)
    {
        reason.clone_into(note);
    } else {
        card_evidence(counts, note);
    }
}

fn card_cores(summary: &Value, note: &mut String) {
    if let Some(cores) = summary["logical_cpu_count"].as_u64() {
        *note = format!("All {cores} cores");
    } else if let Some(levels) = crate::live_inventory::performance_levels(summary) {
        let cores = levels[0].logical_cpus + levels[1].logical_cpus;
        *note = format!("All {cores} cores");
    }
}

/// Match a readout with the same resource and channel as its value.
fn card_counts(summary: &Value, source: Reading) -> &Value {
    let counts = &summary["evidence"];
    match source {
        Reading::AllCores => &counts["cpu_percent"],
        Reading::Quantity(key, ..) | Reading::DieTemperature(key, _) => &counts[key],
        Reading::Resource(resource, key, ..) => &counts[resource][key],
        Reading::Charging => &counts["battery"]["charging"],
        Reading::Health => &counts["battery"]["health_percent"],
        Reading::Level(index) => &counts["cpu_level_percent"][index],
        Reading::LoadAverage => &counts["load_average"][0],
        Reading::Pressure => &counts["pressure"],
        Reading::Thermal => &counts["thermal_pressure"],
        Reading::AppsPower => &summary["apps_power_evidence"],
        Reading::MemoryInUse => {
            // Each component sees the same overflow report. Show that loss once.
            [
                "memory_app_bytes",
                "memory_wired_bytes",
                "memory_compressed_bytes",
            ]
            .into_iter()
            .find(|key| summary[*key].is_null())
            .map_or(&counts["memory_app_bytes"], |key| &counts[key])
        }
    }
}

/// Keep the usual note for a complete reading and explain losses at the point of use.
pub(crate) fn card_evidence(evidence: &Value, note: &mut String) {
    let mut losses = Vec::new();
    for cause in ["missing", "refused", "dropped"] {
        if let Some(count @ 1..) = evidence[cause].as_u64() {
            losses.push(format!("{count} {cause}"));
        }
    }
    if losses.is_empty() {
        return;
    }
    if evidence["measured"].as_u64().is_some_and(|count| count > 0) {
        losses.insert(0, "Subtotal".to_owned());
    }
    *note = losses.join(" · ");
}

/// The note under a temperature card: how busy the same die is.
fn card_utilization(summary: &Value, key: &str) -> String {
    let load = crate::live_projection::quantity(summary, key, "%", 1.0);
    format!("Utilization {load}")
}

fn card_charging(summary: &Value) -> &'static str {
    match summary["battery"]["charging"].as_bool() {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unavailable",
    }
}

/// Green at normal memory pressure, yellow at warning and red at critical.
fn pressure_color(summary: &Value) -> u32 {
    match summary["pressure"].as_u64() {
        Some(0) => GREEN,
        Some(1) => YELLOW,
        Some(2) => RED,
        _ => MUTED,
    }
}

/// Green at nominal pressure, then yellow, orange and red as macOS asks for less heat.
fn thermal_color(summary: &Value) -> u32 {
    match summary["thermal_pressure"].as_u64() {
        Some(0) => GREEN,
        Some(1) => YELLOW,
        Some(2) => ORANGE,
        Some(3 | 4) => RED,
        _ => MUTED,
    }
}

/// The busy share of the performance level at `index`, fastest first.
fn card_level(summary: &Value, index: usize) -> String {
    let percent = serde_json::json!({ "percent": summary["cpu_level_percent"][index] });
    crate::live_projection::quantity(&percent, "percent", "%", 1.0)
}

fn card_memory_installed(summary: &Value) -> String {
    let installed =
        crate::live_projection::quantity(summary, "memory_total_bytes", "GiB", 1_073_741_824.0);
    format!("Of {installed} installed")
}

/// Memory in use as the prototype and Activity Monitor count it: app memory, wired and
/// compressed. Any one of them missing leaves the total unavailable.
fn card_memory_in_use(summary: &Value) -> String {
    match memory_in_use_bytes(summary) {
        Some(bytes) => crate::live_projection::quantity(
            &serde_json::json!({ "bytes": bytes }),
            "bytes",
            "GiB",
            1_073_741_824.0,
        ),
        None => "Unavailable".into(),
    }
}

/// App memory, wired and compressed memory together, or none where any one is missing.
pub(crate) fn memory_in_use_bytes(summary: &Value) -> Option<u64> {
    let app = summary["memory_app_bytes"].as_u64();
    let wired = summary["memory_wired_bytes"].as_u64();
    let compressed = summary["memory_compressed_bytes"].as_u64();

    memory_in_use_bytes_of(app?, wired?, compressed?)
}

/// App, wired and compressed memory added together, so the arguments may come in any order.
pub(crate) fn memory_in_use_bytes_of(app: u64, wired: u64, compressed: u64) -> Option<u64> {
    app.checked_add(wired)?.checked_add(compressed)
}

impl crate::live_dashboard::LiveDashboard {
    /// The readings of the second the page shows, which every readout reads, as the files read
    /// them: null before they read one.
    pub(crate) fn shown_summary(&self) -> &Value {
        self.files_summary().unwrap_or(&Value::Null)
    }
}

#[cfg(test)]
#[path = "live_summary_tests.rs"]
mod tests;
