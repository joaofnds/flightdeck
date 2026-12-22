use gpui::{AnyElement, Context, IntoElement, div, prelude::*, rgb};
use num_traits::ToPrimitive;

use crate::charts::MUTED;
use crate::live_dashboard::LiveDashboard;

#[derive(Debug, PartialEq)]
pub struct Executable {
    pub key: String,
    pub name: String,
    /// The group's processes, none where macOS refused each and gave their coalition's totals.
    pub instances: Option<u32>,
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
    pub evidence: recording_files::read::Evidence,
}

impl Subtotal {
    pub fn value(&self) -> Option<u64> {
        if self.evidence.measured == 0 {
            return None;
        }
        Some(self.known)
    }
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
/// What stands for a row of the table whose group the shown second does not hold.
pub(crate) const ROW_UNAVAILABLE: &str = "Executable unavailable";
/// The reading of a cell whose reading is missing, which the prototype marks so.
const MISSING: &str = "—";
/// What a count of processes reads where macOS refused each of them.
pub(crate) const REFUSED: &str = "Refused";
/// The index of Disk I/O in `COLUMNS`.
const DISK_COLUMN: usize = 3;
const PROCESS_ROWS_MAX: usize = 512;
const PROGRAM_BYTES_MAX: usize = 4095;
const HEX_BYTES_MAX: usize = PROGRAM_BYTES_MAX * 2;
const DISPLAY_BYTES_MAX: usize = PROGRAM_BYTES_MAX * 3;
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

impl Executable {
    /// The group keyed `key` and named `name` before any of its processes, its rates over the
    /// nanoseconds `elapsed_ns`, none where they are unknown.
    pub(crate) fn new(key: String, name: String, elapsed_ns: Option<u64>) -> Self {
        Self {
            key,
            name,
            instances: None,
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
        model::rates::cpu_percent_one_core(model::rates::CpuRate {
            cpu_ns,
            elapsed_ns: self.elapsed_ns?,
        })
    }

    /// How many processes the group stands for, as its row reads it.
    pub(crate) fn instances_text(&self) -> String {
        self.instances
            .map_or_else(|| REFUSED.into(), |instances| instances.to_string())
    }

    /// Process groups use the same memory and power units as the App they belong to.
    pub(crate) fn metrics(&self) -> [String; COLUMNS.len()] {
        let power = self.energy_nj.value().and_then(|energy_nj| {
            model::rates::energy_watts(model::rates::EnergyRate {
                energy_nj,
                elapsed_ns: self.elapsed_ns?,
            })
        });
        let wakeups = self.idle_wakeups.value().and_then(|events| {
            model::rates::events_per_second(model::rates::EventRate {
                events,
                elapsed_ns: self.elapsed_ns?,
            })
        });
        let threads = self.threads.value().and_then(|value| value.to_f64());
        [
            partial(&self.cpu_ns, cpu_share(self.cpu_percent())),
            memory(&self.resident_bytes),
            memory(&self.footprint_bytes),
            self.disk_rate(),
            partial(
                &self.energy_nj,
                crate::live_app_views::event_rate(power, "W"),
            ),
            partial(&self.idle_wakeups, fixed(wakeups, 1, "")),
            partial(&self.threads, fixed(threads, 0, "")),
        ]
    }

    fn disk_rate(&self) -> String {
        let rate = self.disk_io_bytes.value().and_then(|bytes| {
            model::rates::bytes_per_second(model::rates::BytesRate {
                bytes,
                elapsed_ns: self.elapsed_ns?,
            })
        });
        partial(&self.disk_io_bytes, byte_rate(rate))
    }
}

/// Widths in points for the group's name, its instances and `COLUMNS`. Allow as much
/// room for small CPU shares as the App picker does.
const TABLE_WIDTHS: [f32; COLUMNS.len() + 2] = [
    crate::live_panel_table::NAME_WIDTH,
    79.7,
    80.0,
    77.4,
    77.4,
    82.0,
    69.2,
    86.0,
    71.8,
];

/// The process group table's headings, in the order of its columns.
pub(crate) fn table_headings() -> [String; COLUMNS.len() + 2] {
    let headings = ["Process group", "Instances"]
        .into_iter()
        .chain(COLUMNS)
        .map(String::from)
        .collect::<Vec<_>>();
    let Ok(headings) = <[String; COLUMNS.len() + 2]>::try_from(headings) else {
        unreachable!("The table has one heading for each column");
    };

    headings
}

/// The heading of the process group table, the top of the prototype's bordered panel, which it
/// closes too when `last`.
pub fn table_header(last: bool, scroll: &gpui::ScrollHandle) -> impl IntoElement {
    crate::live_panel_table::header("app-columns-executables", last, scroll).child(
        crate::live_panel_table::cells(
            table_headings(),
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
                .child(ROW_UNAVAILABLE)
                .into_any_element();
        };
        let selected = self.executable_row_selected(group);
        let key = group.key.clone();
        let metrics = group.metrics();
        let disk_selector = format!("executable-disk:{}:{}", group.key, metrics[DISK_COLUMN]);
        let selection_help =
            if crate::live_process_history::filter_reason(Some(&group.key)).is_some() {
                "Filter instances; named history unavailable"
            } else {
                "Select captured group history and matching instances"
            };
        let [cpu, resident, footprint, disk, power, wakeups, threads] = metrics;

        let row = crate::live_panel_table::row(
            format!("executable-{index}"),
            last,
            &self.app_table_scroll,
        );
        let counts = [
            group.cpu_ns.evidence,
            group.resident_bytes.evidence,
            group.footprint_bytes.evidence,
            group.disk_io_bytes.evidence,
            group.energy_nj.evidence,
            group.idle_wakeups.evidence,
            group.threads.evidence,
        ];
        crate::live_app_views::row_coverage(row, COLUMNS.into_iter().zip(counts))
            .accessibility_id(format!("flightdeck.executable.{}", group.key))
            .role(gpui::Role::Button)
            .aria_label(format!(
                "{}; {} instances; {selection_help}",
                group.name,
                group.instances_text(),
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
                    group.instances_text(),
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
    /// Whether the process histories show `group`, so its row is the pressed one.
    pub(crate) fn executable_row_selected(&self, group: &Executable) -> bool {
        self.displayed_group() == Some(&group.key)
    }

    pub(crate) fn select_executable(&mut self, executable: Option<String>) {
        self.native.cancel_open();
        // Closing the picker can uncover a plot directly under the click.
        self.pointer = crate::live_hover::controller::PointerPlace::AtPick;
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

        self.panels.retain(|panel| {
            !panel
                .id
                .starts_with(crate::live_process_history::PANEL_PREFIX)
        });
        self.chart_inspector = None;
        self.rebuild();
    }
}

/// The measured subtotal or the reason the group has no reading.
fn partial(subtotal: &Subtotal, reading: String) -> String {
    crate::live_app_views::covered_cell(reading, &subtotal.evidence)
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

/// Below one percent, keep the same significant digits as the App instead of rounding
/// a quiet process down to zero. Keep the table's tenths even above one full core.
fn cpu_share(percent: Option<f64>) -> String {
    if percent.is_some_and(|value| value > 0.0 && value < 1.0) {
        return crate::live_app_views::event_rate(percent, "%");
    }
    fixed(percent, 1, "%")
}

fn memory(subtotal: &Subtotal) -> String {
    partial(subtotal, crate::live_app_views::memory(subtotal.value()))
}
