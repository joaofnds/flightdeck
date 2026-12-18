use std::collections::BTreeMap;
use std::path::Path;

use num_traits::ToPrimitive;
use recording_files::lines::Line;
use recording_files::machine::FANS_MAX;
use recording_files::names::WALL_DAY_END;
use recording_files::period::Period;
use recording_files::read::{Place, Points, Reader, ReadingName};

use crate::live_projection::{measure_index, quantity_text};

#[cfg(test)]
#[path = "live_change_machine_tests.rs"]
mod tests;

pub(super) fn read(
    path: &Path,
    first: (u64, Option<ReadingName>),
    last: (u64, Option<ReadingName>),
    owner: std::sync::Weak<()>,
) -> Result<Pair, String> {
    let mut reader = Reader::new();
    reader.cancel_with(owner);
    let before = read_tick(&mut reader, path, &first)?;
    let after = read_tick(&mut reader, path, &last)?;
    if before.place.boot == 0 || before.place.boot != after.place.boot {
        return Err("Choose two readings from the same boot.".into());
    }

    if before.place.name() == after.place.name() {
        return Err("Choose two different readings.".into());
    }

    let rows = read_rows(&before, &after);

    Ok(Pair {
        first: before.place,
        last: after.place,
        process_rows_incomplete: before.process_rows_incomplete || after.process_rows_incomplete,
        rows,
    })
}

pub(super) struct Pair {
    pub first: Place,
    pub last: Place,
    pub process_rows_incomplete: bool,
    pub rows: Vec<Row>,
}

#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub(super) struct Row {
    #[cfg_attr(feature = "automation", serde(rename = "name"))]
    pub label: String,
    pub before: String,
    pub after: String,
    pub change: String,
}

struct Tick {
    place: Place,
    values: BTreeMap<Line, f64>,
    process_rows_incomplete: bool,
}

fn read_tick(
    reader: &mut Reader,
    path: &Path,
    &(second, name): &(u64, Option<ReadingName>),
) -> Result<Tick, String> {
    if second >= WALL_DAY_END * Period::Day.seconds() {
        return Err("The selected time is outside the recording.".into());
    }

    let mut lines = vec![
        Line::CpuBusy,
        Line::GpuActive,
        Line::Power,
        Line::SocCelsius,
        Line::CpuCelsius,
        Line::GpuCelsius,
        Line::MemoryUsed,
        Line::DiskWritten,
    ];
    lines.extend((0..FANS_MAX).map(Line::FanSpeed));
    let footprint = measure_index("footprint_bytes");
    let mut points = Points::with_apps(&lines, &[footprint]);
    let seconds = second..second + 1;
    match name {
        Some(name) => reader.read_run_seconds(path, seconds, name.run, &mut points),
        None => reader.read_seconds(path, seconds, &mut points),
    }
    .map_err(|error| format!("Cannot read the recording ({error:?})."))?;

    let index = (0..points.count())
        .rev()
        .find(|&index| name.is_none_or(|name| points.place(index).name() == name))
        .ok_or("No recording for this tick.")?;

    let place = *points.place(index);
    let apps = points
        .ranked_apps_of(footprint, place.name())
        .map_err(|error| format!("Cannot read process coverage ({error:?})."))?;
    let values = lines
        .into_iter()
        .filter(|&line| !points.evidence(index, line).incomplete())
        .filter_map(|line| Some((line, points.value(index, line)?)))
        .collect();

    Ok(Tick {
        place,
        values,
        process_rows_incomplete: apps.evidence().incomplete(),
    })
}

impl Tick {
    fn value(&self, line: Line) -> Option<f64> {
        self.values.get(&line).copied()
    }
}

fn read_rows(before: &Tick, after: &Tick) -> Vec<Row> {
    let row = |label: &str, unit: &str, line| {
        Row::new(label, unit, before.value(line), after.value(line))
    };
    let mut rows = vec![
        row("CPU", "%", Line::CpuBusy),
        row("GPU", "%", Line::GpuActive),
        row("Power", "W", Line::Power),
    ];
    for (label, line) in [
        ("CPU temperature", Line::CpuCelsius),
        ("GPU temperature", Line::GpuCelsius),
        ("SoC temperature", Line::SocCelsius),
    ] {
        if before.values.contains_key(&line) || after.values.contains_key(&line) {
            rows.push(row(label, "°C", line));
        }
    }
    let first_fan = rows.len();
    for channel in 0..FANS_MAX {
        let line = Line::FanSpeed(channel);
        if before.values.contains_key(&line) || after.values.contains_key(&line) {
            rows.push(row(&format!("Fan {channel}"), "rpm", line));
        }
    }
    if rows.len() == first_fan {
        rows.push(Row::new("Fan speed", "rpm", None, None));
    }

    rows.push(row("Memory used", "GiB", Line::MemoryUsed));
    rows.push(row("Disk writes", "MB/s", Line::DiskWritten));

    rows
}

impl Row {
    pub(super) fn new(label: &str, unit: &str, before: Option<f64>, after: Option<f64>) -> Self {
        let change = before.zip(after).map(|(before, after)| after - before);
        let change_unit = if unit == "%" { "pp" } else { unit };

        Self {
            label: label.to_owned(),
            before: reading(before, unit, false),
            after: reading(after, unit, false),
            change: reading(change, change_unit, true),
        }
    }
}

fn reading(value: Option<f64>, unit: &str, signed: bool) -> String {
    let divisor = match unit {
        "GiB" => 1_073_741_824.0,
        "MB/s" => 1_000_000.0,
        _ => 1.0,
    };
    let Some(value) = value
        .and_then(|value| (value / divisor).to_f32())
        .filter(|value| value.is_finite())
    else {
        return "Unavailable".to_owned();
    };

    if value != 0.0 && value.abs() < 0.000_001 && matches!(unit, "%" | "pp") {
        return if signed {
            format!("{value:+.2e} {unit}")
        } else {
            format!("{value:.2e} {unit}")
        };
    }
    let mut text = quantity_text(value, unit);
    if signed && value > 0.0 {
        text.insert(0, '+');
    }

    text
}
