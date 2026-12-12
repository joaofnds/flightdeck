use std::collections::BTreeMap;

use gpui::{AnyElement, Context, IntoElement, div, prelude::*, rgb};
use num_traits::ToPrimitive;
use serde_json::Value;

use crate::charts::MUTED;
use crate::live_dashboard::LiveDashboard;

#[derive(Debug, PartialEq)]
pub struct Executable {
    pub key: String,
    pub name: String,
    pub instances: u32,
    pub cpu_ns: Subtotal,
    pub energy_nj: Subtotal,
    pub resident_bytes: Subtotal,
    pub footprint_bytes: Subtotal,
    pub disk_read_bytes: Subtotal,
    pub disk_written_bytes: Subtotal,
    pub disk_io_bytes: Subtotal,
    pub idle_wakeups: Subtotal,
    pub pageins: Subtotal,
    pub threads: Subtotal,
    elapsed_ns: Option<u64>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Subtotal {
    pub known: u64,
    pub measured: u32,
    pub unavailable: u32,
    pub overflowed: bool,
}

/// The process group table's metric columns, as the prototype orders them, without the
/// prototype's network, GPU time, open files and sockets, which Flightdeck does not record per
/// process and the Apps page names as not recorded.
pub const COLUMNS: [&str; 7] = [
    "CPU",
    "Resident",
    "Footprint",
    "Disk I/O",
    "Power",
    "Wakeups/s",
    "Threads",
];
/// The reading of a cell whose reading is missing, which the prototype marks so.
const MISSING: &str = "—";
/// The index of Disk I/O in `COLUMNS`.
const DISK_COLUMN: usize = 3;
const PROCESS_ROWS_MAX: usize = 512;
const PROGRAM_BYTES_MAX: usize = 4095;
const HEX_BYTES_MAX: usize = PROGRAM_BYTES_MAX * 2;
const DISPLAY_BYTES_MAX: usize = PROGRAM_BYTES_MAX * 3;
const UNAVAILABLE: &str = "unavailable";
const _: () = {
    assert!(PROCESS_ROWS_MAX <= 4_294_967_295);
    assert!(DISK_COLUMN < COLUMNS.len());
    assert!(same_text(COLUMNS[DISK_COLUMN], "Disk I/O"));
    assert!(HEX_BYTES_MAX >= PROGRAM_BYTES_MAX);
    assert!(DISPLAY_BYTES_MAX >= PROGRAM_BYTES_MAX);
};

/// Whether `left` and `right` hold the same text, which a `const` block cannot ask with `==`.
const fn same_text(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }

    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index += 1;
    }
    true
}

pub fn groups(detail: Option<&Value>) -> Result<Vec<Executable>, String> {
    let Some(detail) = detail.filter(|detail| !detail.is_null()) else {
        return Ok(Vec::new());
    };
    let processes = detail["processes"]
        .as_array()
        .ok_or("Missing executable process rows")?;
    if processes.len() > PROCESS_ROWS_MAX {
        return Err("Executable process page exceeds 512 rows".to_owned());
    }
    let elapsed_ns = counter_optional(&detail["elapsed_ns"])?;
    let mut groups = BTreeMap::<String, Executable>::new();
    for process in processes {
        let (key, name) = groups_identity(process);
        let group = groups
            .entry(key.clone())
            .or_insert_with(|| Executable::new(key, name, elapsed_ns));
        groups_add(group, process)?;
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|first, second| {
        let cpu = |group: &Executable| group.cpu_percent().unwrap_or(f64::NEG_INFINITY);
        cpu(second)
            .total_cmp(&cpu(first))
            .then(first.name.cmp(&second.name))
            .then(first.key.cmp(&second.key))
    });
    assert!(groups.len() <= PROCESS_ROWS_MAX);
    Ok(groups)
}

impl Subtotal {
    fn add(&mut self, value: Option<u64>) {
        match value {
            Some(value) => {
                if let Some(known) = self.known.checked_add(value) {
                    self.known = known;
                    self.measured += 1;
                } else {
                    self.unavailable += 1;
                    self.overflowed = true;
                }
            }
            None => self.unavailable += 1,
        }
        assert!(self.measured + self.unavailable <= 512);
    }

    pub fn value(&self) -> Option<u64> {
        if self.overflowed {
            return None;
        }
        if self.measured == 0 {
            return None;
        }
        Some(self.known)
    }

    #[cfg(test)]
    fn json(&self) -> Value {
        serde_json::json!({"known":self.known, "measured_members":self.measured,
            "unavailable_members":self.unavailable, "overflowed":self.overflowed})
    }
}

impl Executable {
    /// The group keyed `key` and named `name` before any of its processes, its rates over the
    /// nanoseconds `elapsed_ns`, none where they are unknown.
    pub(crate) fn new(key: String, name: String, elapsed_ns: Option<u64>) -> Self {
        Self {
            key,
            name,
            instances: 0,
            cpu_ns: Subtotal::default(),
            energy_nj: Subtotal::default(),
            resident_bytes: Subtotal::default(),
            footprint_bytes: Subtotal::default(),
            disk_read_bytes: Subtotal::default(),
            disk_written_bytes: Subtotal::default(),
            disk_io_bytes: Subtotal::default(),
            idle_wakeups: Subtotal::default(),
            pageins: Subtotal::default(),
            threads: Subtotal::default(),
            elapsed_ns,
        }
    }

    /// The group's share of one core, from the CPU time its processes used in the interval.
    fn cpu_percent(&self) -> Option<f64> {
        let cpu_ns = self.cpu_ns.value()?;
        viewer::apps::cpu_percent_one_core(viewer::apps::CpuRate {
            cpu_ns,
            elapsed_ns: self.elapsed_ns?,
        })
    }

    /// The cells of the prototype's table: CPU to one decimal, memory in GiB to two, power as the
    /// Process power card writes it, wakeups to one, and a dash for a reading that is missing.
    pub(crate) fn metrics(&self) -> [String; COLUMNS.len()] {
        let power = self.energy_nj.value().and_then(|energy_nj| {
            viewer::apps::energy_watts(viewer::apps::EnergyRate {
                energy_nj,
                elapsed_ns: self.elapsed_ns?,
            })
        });
        let wakeups = self.idle_wakeups.value().and_then(|events| {
            viewer::apps::events_per_second(viewer::apps::EventRate {
                events,
                elapsed_ns: self.elapsed_ns?,
            })
        });
        let threads = self.threads.value().and_then(|value| value.to_f64());
        [
            partial(&self.cpu_ns, fixed(self.cpu_percent(), 1, "%")),
            partial(
                &self.resident_bytes,
                fixed(gibibytes(&self.resident_bytes), 2, " GiB"),
            ),
            partial(
                &self.footprint_bytes,
                fixed(gibibytes(&self.footprint_bytes), 2, " GiB"),
            ),
            self.disk_rate(),
            partial(&self.energy_nj, watts(power)),
            partial(&self.idle_wakeups, fixed(wakeups, 1, "")),
            partial(&self.threads, fixed(threads, 0, "")),
        ]
    }

    fn disk_rate(&self) -> String {
        let rate = self.disk_io_bytes.value().and_then(|bytes| {
            viewer::apps::bytes_per_second(viewer::apps::BytesRate {
                bytes,
                elapsed_ns: self.elapsed_ns?,
            })
        });
        partial(&self.disk_io_bytes, byte_rate(rate))
    }

    #[cfg(test)]
    pub(crate) fn json(&self) -> Value {
        serde_json::json!({"executable_bytes":self.key, "instances":self.instances,
            "scope":"loaded process page only", "cpu_ns":self.cpu_ns.json(),
            "energy_nj":self.energy_nj.json(), "resident_bytes":self.resident_bytes.json(),
            "footprint_bytes":self.footprint_bytes.json(),
            "disk_read_bytes":self.disk_read_bytes.json(),
            "disk_written_bytes":self.disk_written_bytes.json(),
            "disk_io_bytes":self.disk_io_bytes.json(),
            "idle_wakeups":self.idle_wakeups.json(), "pageins":self.pageins.json(),
            "threads":self.threads.json()})
    }
}

/// The prototype's column widths, in points, for the process group table: the group's name,
/// its instances and `COLUMNS`. The table is wider than the page and scrolls sideways.
const TABLE_WIDTHS: [f32; COLUMNS.len() + 2] = [
    crate::live_panel_table::NAME_WIDTH,
    79.7,
    57.8,
    77.4,
    77.4,
    82.0,
    69.2,
    86.0,
    71.8,
];

/// The heading of the process group table, the top of the prototype's bordered panel, which it
/// closes too when `last`.
pub fn table_header(last: bool, scroll: &gpui::ScrollHandle) -> impl IntoElement {
    let headings = ["Process group", "Instances"]
        .into_iter()
        .chain(COLUMNS)
        .map(String::from)
        .collect::<Vec<_>>();
    let Ok(headings) = <[String; COLUMNS.len() + 2]>::try_from(headings) else {
        unreachable!("The table has one heading for each column");
    };

    crate::live_panel_table::header("app-columns-executables", last, scroll).child(
        crate::live_panel_table::cells(
            headings,
            &TABLE_WIDTHS,
            |_, text| format!("app-column:executables:{text}"),
            crate::live_panel_table::NameCell::Text,
        ),
    )
}

impl LiveDashboard {
    /// The process group table's row of the group at `index`, which closes the table's panel
    /// when `last`.
    pub fn executable_row(&self, index: usize, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(group) = self.reading_executables().get(index) else {
            return div()
                .text_color(rgb(MUTED))
                .child("Executable unavailable")
                .into_any_element();
        };
        let selected = self.request.executable.as_ref() == Some(&group.key);
        let key = group.key.clone();
        let metrics = group.metrics();
        let disk_selector = format!("executable-disk:{}:{}", group.key, metrics[DISK_COLUMN]);
        let selection_help =
            if crate::live_process_history::ProcessHistory::filter_reason(Some(&group.key))
                .is_some()
            {
                "Filter instances; named history unavailable"
            } else {
                "Select captured group history and matching instances"
            };
        let [cpu, resident, footprint, disk, power, wakeups, threads] = metrics;

        crate::live_panel_table::row(format!("executable-{index}"), last, &self.app_table_scroll)
            .accessibility_id(format!("flightdeck.executable.{}", group.key))
            .role(gpui::Role::Button)
            .aria_label(format!(
                "{}; {} instances; loaded process page subtotal; {selection_help}",
                group.name, group.instances,
            ))
            .aria_selected(selected)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_executable(if selected { None } else { Some(key.clone()) });
                this.rebuild();
                cx.notify();
            }))
            .child(crate::live_panel_table::cells(
                [
                    group.name.clone(),
                    group.instances.to_string(),
                    cpu,
                    resident,
                    footprint,
                    disk,
                    power,
                    wakeups,
                    threads,
                ],
                &TABLE_WIDTHS,
                crate::live_app_views::reading_selector(DISK_COLUMN, &disk_selector),
                crate::live_panel_table::NameCell::Button { pressed: selected },
            ))
            .into_any_element()
    }
}

impl LiveDashboard {
    pub(crate) fn select_executable(&mut self, executable: Option<String>) {
        self.request.executable = executable;
        if let Some(preview) = &self.preview {
            let target = preview.target.clone();
            self.link_target(&target);
            // While a second is held, the page keeps its readings and charts and reads the
            // executable's processes as a pick with no hover shown does.
            if !self.holds_second() {
                self.submit();
                return;
            }
        }

        if let Some(snapshot) = &mut self.snapshot {
            snapshot.process_history = None;
        }
        self.panels.retain(|panel| {
            !panel
                .id
                .starts_with(crate::live_process_history::PANEL_PREFIX)
        });
        self.chart_inspector = None;
        self.error = None;
        self.request_reading();
        self.rebuild();
    }
}

fn groups_add(group: &mut Executable, process: &Value) -> Result<(), String> {
    group.instances += 1;
    if process["app_attribution"].is_null() {
        group.cpu_ns.add(amount(&process["cpu_ns"])?);
        group.energy_nj.add(amount(&process["energy_nj"])?);
        group
            .disk_read_bytes
            .add(amount(&process["disk_read_bytes"])?);
        group
            .disk_written_bytes
            .add(amount(&process["disk_written_bytes"])?);
        group.disk_io_bytes.add(amount(&process["disk_io_bytes"])?);
        group.idle_wakeups.add(amount(&process["idle_wakeups"])?);
        group.pageins.add(amount(&process["pageins"])?);
    } else {
        group.cpu_ns.add(None);
        group.energy_nj.add(None);
        group.disk_read_bytes.add(None);
        group.disk_written_bytes.add(None);
        group.disk_io_bytes.add(None);
        group.idle_wakeups.add(None);
        group.pageins.add(None);
    }
    match process["state"].as_str() {
        Some("live") => {
            group
                .resident_bytes
                .add(amount(&process["resident_bytes"])?);
            group
                .footprint_bytes
                .add(amount(&process["footprint_bytes"])?);
            group.threads.add(amount(&process["threads"])?);
        }
        Some("exited_verified" | "exited_unverified") => {}
        _ => return Err("Missing or invalid executable process state".to_owned()),
    }
    assert!(group.instances <= 512);
    Ok(())
}

fn amount(value: &Value) -> Result<Option<u64>, String> {
    if !value.is_object() {
        return Err("Missing executable member amount".to_owned());
    }
    let known = counter_optional(&value["known"])?;
    if known.is_some() {
        if !value["unavailable"].is_null() {
            return Err("Executable member amount is both known and unavailable".to_owned());
        }
    } else {
        if value["unavailable"].as_str().is_none() {
            return Err("Executable member amount has no availability reason".to_owned());
        }
    }
    Ok(known)
}

fn counter_optional(value: &Value) -> Result<Option<u64>, String> {
    if value.is_null() {
        return Ok(None);
    }

    value
        .as_u64()
        .map(Some)
        .ok_or_else(|| "Executable counter is not an exact integer".to_owned())
}

/// A reading marked with `*` when some of the group's processes lack it.
fn partial(subtotal: &Subtotal, reading: String) -> String {
    if subtotal.unavailable > 0 {
        return format!("{reading} *");
    }

    reading
}

/// The prototype's `fmt`: grouped thousands, a fixed number of decimals, and a dash for a
/// missing reading.
fn fixed(value: Option<f64>, decimals: usize, unit: &str) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return MISSING.into();
    };
    let text = format!("{value:.decimals$}");
    let (sign, digits) = match text.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", text.as_str()),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let mut grouped = String::with_capacity(text.len() + whole.len() / 3);
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if fraction.is_empty() {
        return format!("{sign}{grouped}{unit}");
    }

    format!("{sign}{grouped}.{fraction}{unit}")
}

/// The prototype's `byteRate`: the largest of B, kB, MB and GB per second that keeps the
/// reading at or above one, to one decimal.
fn byte_rate(rate: Option<f64>) -> String {
    let Some(rate) = rate.filter(|rate| rate.is_finite()) else {
        return MISSING.into();
    };
    let magnitude = rate.abs();
    let (scale, unit) = if magnitude >= 1e9 {
        (1e9, " GB/s")
    } else if magnitude >= 1e6 {
        (1e6, " MB/s")
    } else if magnitude >= 1e3 {
        (1e3, " kB/s")
    } else {
        (1.0, " B/s")
    };

    fixed(Some(rate / scale), 1, unit)
}

/// Power as the App's Process power card writes it, so a group under a watt reads in milliwatts.
fn watts(power: Option<f64>) -> String {
    match power.and_then(|power| power.to_f32()) {
        Some(power) if power.is_finite() => crate::live_projection::quantity_text(power, "W"),
        _ => MISSING.into(),
    }
}

fn gibibytes(subtotal: &Subtotal) -> Option<f64> {
    subtotal
        .value()?
        .to_f64()
        .map(|bytes| bytes / 1_073_741_824.0)
}

fn groups_identity(process: &Value) -> (String, String) {
    let Some(bytes) = groups_bytes(process) else {
        return (UNAVAILABLE.into(), "Executable unavailable".into());
    };
    let name = match process["executable_name"]["display"].as_str() {
        Some(name) if name.len() <= DISPLAY_BYTES_MAX => name.to_owned(),
        _ => "Executable · recorded bytes".into(),
    };
    (format!("hex:{}", bytes.to_ascii_lowercase()), name)
}

fn groups_bytes(process: &Value) -> Option<&str> {
    let bytes = process["executable_name"]["bytes_hex"].as_str()?;
    if bytes.len() > HEX_BYTES_MAX {
        return None;
    }
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    if !bytes.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn refuses_a_counter_written_as_text() {
        // Goal: an executable's counter is the integer the reader sent or a refusal, never a
        // number parsed from text. Method: read a counter holding its digits in a string.
        assert!(counter_optional(&json!("5")).is_err());
    }

    fn process(bytes: &str) -> Value {
        json!({"executable_name":{"bytes_hex":bytes,"display":"Program"}, "state":"live",
            "app_attribution":null, "cpu_ns":{"known":4,"unavailable":null},
            "energy_nj":{"known":8,"unavailable":null},
            "resident_bytes":{"known":16,"unavailable":null},
            "footprint_bytes":{"known":32,"unavailable":null},
            "disk_read_bytes":{"known":null,"unavailable":"interval"},
            "disk_written_bytes":{"known":null,"unavailable":"interval"},
            "disk_io_bytes":{"known":null,"unavailable":"interval"},
            "idle_wakeups":{"known":6,"unavailable":null},
            "pageins":{"known":4,"unavailable":null},
            "threads":{"known":8,"unavailable":null}})
    }

    macro_rules! missing_captured_amount {
        ($name:ident, $field:literal) => {
            #[test]
            fn $name() {
                // A missing owned field must fail grouping rather than look like refused data.
                let mut row = process("61");
                assert!(row.as_object_mut().unwrap().remove($field).is_some());
                let detail = json!({"processes":[row]});

                assert!(groups(Some(&detail)).is_err());
            }
        };
    }

    macro_rules! null_captured_amount {
        ($name:ident, $field:literal) => {
            #[test]
            fn $name() {
                // A whole-field null is malformed; actual unavailability is an Amount object.
                let mut row = process("61");
                row[$field] = Value::Null;
                let detail = json!({"processes":[row]});

                assert!(groups(Some(&detail)).is_err());
            }
        };
    }

    missing_captured_amount!(rejects_missing_wakeups_amount, "idle_wakeups");
    missing_captured_amount!(rejects_missing_pageins_amount, "pageins");
    missing_captured_amount!(rejects_missing_threads_amount, "threads");
    null_captured_amount!(rejects_null_wakeups_amount, "idle_wakeups");
    null_captured_amount!(rejects_null_pageins_amount, "pageins");
    null_captured_amount!(rejects_null_threads_amount, "threads");

    macro_rules! power_cell_case {
        ($name:ident, $energy_nj:expr, $expected:literal) => {
            #[test]
            fn $name() {
                // Goal: a group's power cell writes power as the App's Process power card does,
                // so a group under a watt reads in milliwatts instead of 0.00 W, and a group
                // whose energy is missing reads as a gap. Method: group one process with the
                // given energy over one second and read the row's power cell.
                let power_column = COLUMNS
                    .iter()
                    .position(|column| *column == "Power")
                    .unwrap();
                let mut row = process("61");
                row["energy_nj"] = $energy_nj;
                let detail = json!({"processes":[row],"elapsed_ns":1_000_000_000});

                let groups = groups(Some(&detail)).unwrap();

                assert_eq!(groups[0].metrics()[power_column], $expected);
            }
        };
    }

    power_cell_case!(
        writes_a_groups_power_under_a_watt_in_milliwatts,
        json!({"known":380_000,"unavailable":null}),
        "0.38 mW"
    );
    power_cell_case!(
        writes_a_groups_power_from_a_watt_in_watts,
        json!({"known":2_500_000_000_u64,"unavailable":null}),
        "2.5 W"
    );
    power_cell_case!(
        writes_a_group_that_spent_nothing_as_zero_watts,
        json!({"known":0,"unavailable":null}),
        "0 W"
    );
    power_cell_case!(
        writes_a_group_whose_energy_is_missing_as_a_marked_gap,
        json!({"known":null,"unavailable":"interval"}),
        "— *"
    );

    #[test]
    fn keeps_exact_known_subtotals_beside_unavailable_members() {
        // Goal: partial totals preserve exact integers and report the missing member.
        // Method: group one known interval above f64 precision with one refused interval.
        let mut known = process("61");
        known["cpu_ns"]["known"] = json!(9_007_199_254_740_993_u64);
        let mut refused = process("61");
        refused["cpu_ns"] = json!({"known":null,"unavailable":"refused"});
        let detail = json!({"processes":[known,refused],"elapsed_ns":1_000_000_000});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(
            groups[0].cpu_ns,
            Subtotal {
                known: 9_007_199_254_740_993,
                measured: 1,
                unavailable: 1,
                overflowed: false
            }
        );
    }

    #[test]
    fn leaves_fully_unavailable_metrics_absent() {
        // Goal: no known members cannot be presented as a zero usage reading.
        // Method: group a refused CPU amount and inspect its missing value and coverage.
        let mut refused = process("61");
        refused["cpu_ns"] = json!({"known":null,"unavailable":"refused"});
        let detail = json!({"processes":[refused]});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups[0].cpu_ns.value(), None);
        assert_eq!(groups[0].cpu_ns.unavailable, 1);
    }

    #[test]
    fn suppresses_overflowed_subtotals_without_wrapping() {
        // Goal: overflow retains the valid known subtotal but suppresses derived readings.
        // Method: add one to a maximum u64 CPU interval in the same executable group.
        let mut maximum = process("61");
        maximum["cpu_ns"]["known"] = json!(u64::MAX);
        let mut extra = process("61");
        extra["cpu_ns"]["known"] = json!(1);
        let detail = json!({"processes":[maximum,extra]});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(
            groups[0].cpu_ns,
            Subtotal {
                known: u64::MAX,
                measured: 1,
                unavailable: 1,
                overflowed: true
            }
        );
        assert_eq!(groups[0].cpu_ns.value(), None);
    }

    #[test]
    fn excludes_cpu_and_energy_crossing_an_exec_boundary() {
        // Goal: an exec boundary cannot attribute the whole interval to its final executable.
        // Method: group one ordinary interval and one exec-crossing live process.
        let ordinary = process("61");
        let mut crossing = process("61");
        crossing["app_attribution"] = json!("exec");
        let detail = json!({"processes":[ordinary,crossing]});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(
            groups[0].cpu_ns,
            Subtotal {
                known: 4,
                measured: 1,
                unavailable: 1,
                overflowed: false
            }
        );
        assert_eq!(groups[0].energy_nj.known, 8);
        assert_eq!(groups[0].energy_nj.unavailable, 1);
        assert_eq!(groups[0].resident_bytes.known, 32);
    }

    #[test]
    fn excludes_exited_processes_from_memory_subtotals() {
        // Goal: historical process memory cannot inflate current executable memory.
        // Method: group one live and one verified-exited process with identical amounts.
        let mut exited = process("61");
        exited["state"] = json!("exited_verified");
        let detail = json!({"processes":[process("61"),exited]});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups[0].resident_bytes.known, 16);
        assert_eq!(groups[0].footprint_bytes.known, 32);
        assert_eq!(groups[0].cpu_ns.known, 8);
    }

    #[test]
    fn keeps_disk_directions_separate_from_the_jointly_measured_population() {
        // Group disjoint read/write populations and retain an unavailable combined interval.
        let mut read = process("61");
        read["disk_read_bytes"] = json!({"known":5,"unavailable":null});
        let mut written = process("61");
        written["disk_written_bytes"] = json!({"known":7,"unavailable":null});
        let detail = json!({"processes":[read,written],"elapsed_ns":1_000_000_000});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups[0].disk_read_bytes.value(), Some(5));
        assert_eq!(groups[0].disk_written_bytes.value(), Some(7));
        assert_eq!(groups[0].disk_io_bytes.value(), None);
        assert_eq!(groups[0].disk_io_bytes.unavailable, 2);
        assert_eq!(groups[0].disk_rate(), "— *");
    }

    #[test]
    fn suppresses_an_overflowed_disk_total_without_losing_valid_directions() {
        // Overflow only the combined subtotal while preserving exact independent directions.
        let mut maximum = process("61");
        maximum["disk_read_bytes"] = json!({"known":u64::MAX,"unavailable":null});
        maximum["disk_written_bytes"] = json!({"known":0,"unavailable":null});
        maximum["disk_io_bytes"] = maximum["disk_read_bytes"].clone();
        let mut extra = process("61");
        extra["disk_read_bytes"] = json!({"known":0,"unavailable":null});
        extra["disk_written_bytes"] = json!({"known":1,"unavailable":null});
        extra["disk_io_bytes"] = extra["disk_written_bytes"].clone();
        let detail = json!({"processes":[maximum,extra],"elapsed_ns":1_000_000_000});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups[0].disk_read_bytes.value(), Some(u64::MAX));
        assert_eq!(groups[0].disk_written_bytes.value(), Some(1));
        assert!(groups[0].disk_io_bytes.overflowed);
        assert_eq!(groups[0].disk_io_bytes.value(), None);
        assert_eq!(groups[0].disk_rate(), "— *");
    }

    #[test]
    fn retains_a_verified_exit_disk_interval_without_adding_its_memory() {
        // A final verified interval remains attributable after its memory gauge expires.
        let mut exited = process("61");
        exited["state"] = json!("exited_verified");
        exited["disk_read_bytes"] = json!({"known":3000,"unavailable":null});
        exited["disk_written_bytes"] = json!({"known":1000,"unavailable":null});
        exited["disk_io_bytes"] = json!({"known":4000,"unavailable":null});
        let detail = json!({"processes":[exited],"elapsed_ns":2_000_000_000});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups[0].resident_bytes.value(), None);
        assert_eq!(groups[0].disk_io_bytes.value(), Some(4000));
        assert_eq!(groups[0].disk_rate(), "2.0 kB/s");
    }

    #[test]
    fn groups_captured_bytes_instead_of_matching_display_names() {
        // Goal: byte-distinct programs stay separate despite identical display names.
        // Method: group two distinct bytes and one case-variant encoding of the first byte.
        let detail = json!({"processes":[process("ff"),process("fe"),process("FF")]});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups
                .iter()
                .find(|group| group.key == "hex:ff")
                .unwrap()
                .instances,
            2
        );
    }

    #[test]
    fn rejects_malformed_exact_counters() {
        // Goal: corrupt decimal text surfaces as an error rather than fabricated zero usage.
        // Method: group a member whose CPU counter contains non-decimal text.
        let mut invalid = process("61");
        invalid["cpu_ns"]["known"] = json!("invalid");
        let detail = json!({"processes":[invalid]});

        assert!(groups(Some(&detail)).is_err());
    }

    #[test]
    fn rejects_pages_larger_than_the_loaded_page_bound() {
        // Goal: oversized payloads cannot create unbounded grouping work.
        // Method: provide one more than the 512 permitted process rows.
        let detail = json!({"processes":vec![process("61"); PROCESS_ROWS_MAX + 1]});

        assert!(groups(Some(&detail)).is_err());
    }

    #[test]
    fn unavailable_names_have_a_distinct_filter() {
        // Goal: unavailable identity stays separate from an observed empty executable name.
        // Method: compare an absent name with an actual empty captured byte sequence.
        let mut unknown = process("61");
        unknown["executable_name"] = Value::Null;
        let empty = process("");
        let detail = json!({"processes":[unknown,empty]});

        let groups = groups(Some(&detail)).unwrap();

        assert_eq!(groups.len(), 2);
        assert!(groups.iter().any(|group| group.key == UNAVAILABLE));
        assert!(groups.iter().any(|group| group.key == "hex:"));
    }

    #[test]
    fn incomplete_hex_bytes_are_unavailable() {
        // Goal: truncated bytes cannot become a valid executable identity.
        // Method: group a captured name containing an incomplete hexadecimal byte.
        assert_eq!(groups_identity(&process("f")).0, UNAVAILABLE);
    }

    #[test]
    fn non_hex_bytes_are_unavailable() {
        // Goal: malformed names cannot become a captured executable byte key.
        // Method: group a captured name containing non-hexadecimal text.
        assert_eq!(groups_identity(&process("zz")).0, UNAVAILABLE);
    }

    #[test]
    fn oversized_executable_bytes_are_unavailable() {
        // Goal: an executable identity cannot exceed the recording's captured byte bound.
        // Method: exceed the maximum program path size by one byte.
        let oversized = process(&"00".repeat(PROGRAM_BYTES_MAX + 1));

        assert_eq!(groups_identity(&oversized).0, UNAVAILABLE);
    }
}
